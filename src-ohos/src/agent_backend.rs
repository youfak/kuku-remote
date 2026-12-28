//! HarmonyOS NEXT (`phone` / `tablet` H3 Screen-Share Assist + `2in1` H4 Conditional Desktop Agent)
//! native `RemoteHostBackend` implementation (`docs/12-HARMONYOS-REMOTE-ARCHITECTURE.md`).
//!
//! Honest capability & security boundaries:
//! - On retail HarmonyOS NEXT phones/tablets (`API 12+`), StarShield forbids third-party global
//!   touch injection (`INJECT_EVENTS` is `system_core`), so `OhosAgentHostBackend` advertises
//!   `TargetCapabilities::for_harmonyos_mobile_assist` (`multitouch_slots = 0`, view-only screen
//!   assist + clipboard + file transfer) once the user explicitly grants `OH_AVScreenCapture`.
//! - On HarmonyOS PC (`deviceType == "2in1"`), `OhosAgentHostBackend` advertises
//!   `TargetCapabilities::for_harmonyos_desktop(..., input_injection_authorized)` and routes
//!   `KrpInputPacket` events to the C++ `libohinput.so` (`OH_Input_Inject*`) callback **only** when
//!   `device_type == "2in1"` AND `ohos.permission.CONTROL_DEVICE` injection status is authorized.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use kuku_proto::{
    DEFAULT_DISCOVERY_UDP_PORT, KrpInputPacket, LanDiscoveryBeacon, RemoteAppEntry,
    RemoteTargetSummary, TargetCapabilities, TrustedControllerEntry, VideoFrameCodec,
    account_hint_for_user,
};
use kuku_remote::{
    HostIdentityKeypair, RemoteHostBackend, TrustedControllerVault, append_security_audit_record,
    clear_host_auth_brute_force_lockout, default_trusted_controller_scopes, detect_local_lan_ips,
    is_sealed_secret_at_rest, now_epoch_ms, open_secret_at_rest, read_recent_security_audit_records,
    rotate_host_reconnect_secret_epoch, seal_secret_at_rest, spawn_krp_host_server,
    spawn_lan_discovery_responder, verify_dynamic_token_channel_binding,
    verify_exact_pin_channel_binding, zeroize_bytes,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot, watch};

use crate::{OhosEventSink, load_or_create_ohos_pin_key};

const DYNAMIC_TOKEN_TTL_MS: u64 = 5 * 60 * 1000;
const MAX_ENCODED_RING_FRAMES: usize = 96;
const HOST_SECURITY_FILE: &str = "ohos_host_security.json";

/// Extracts Annex-B parameter-set NAL units (`SPS=7`/`PPS=8` for H.264, `VPS=32`/`SPS=33`/`PPS=34`
/// for HEVC) normalized with 4-byte `00 00 00 01` start codes, plus flags indicating whether
/// complete parameter sets and/or VCL slice NALs are present.
fn inspect_annex_b_parameter_sets(
    data: &[u8],
    is_hevc: bool,
) -> (Vec<u8>, bool, bool) {
    let mut param_bytes = Vec::new();
    let mut has_vps = !is_hevc;
    let mut has_sps = false;
    let mut has_pps = false;
    let mut has_vcl = false;

    let find_start_code = |buf: &[u8], from: usize| -> Option<(usize, usize)> {
        let mut i = from;
        while i + 3 <= buf.len() {
            if buf[i] == 0 && buf[i + 1] == 0 {
                if buf[i + 2] == 1 {
                    return Some((i, 3));
                }
                if i + 4 <= buf.len() && buf[i + 2] == 0 && buf[i + 3] == 1 {
                    return Some((i, 4));
                }
            }
            i += 1;
        }
        None
    };

    let mut cursor = 0usize;
    while let Some((sc_pos, sc_len)) = find_start_code(data, cursor) {
        let nal_start = sc_pos + sc_len;
        if nal_start >= data.len() {
            break;
        }
        let nal_end = find_start_code(data, nal_start)
            .map(|(next_pos, _)| next_pos)
            .unwrap_or(data.len());
        let nal = &data[nal_start..nal_end];
        if !nal.is_empty() {
            if is_hevc {
                let nal_type = (nal[0] >> 1) & 0x3F;
                match nal_type {
                    32 => {
                        has_vps = true;
                        param_bytes.extend_from_slice(&[0, 0, 0, 1]);
                        param_bytes.extend_from_slice(nal);
                    }
                    33 => {
                        has_sps = true;
                        param_bytes.extend_from_slice(&[0, 0, 0, 1]);
                        param_bytes.extend_from_slice(nal);
                    }
                    34 => {
                        has_pps = true;
                        param_bytes.extend_from_slice(&[0, 0, 0, 1]);
                        param_bytes.extend_from_slice(nal);
                    }
                    0..=31 => has_vcl = true,
                    _ => {}
                }
            } else {
                let nal_type = nal[0] & 0x1F;
                match nal_type {
                    7 => {
                        has_sps = true;
                        param_bytes.extend_from_slice(&[0, 0, 0, 1]);
                        param_bytes.extend_from_slice(nal);
                    }
                    8 => {
                        has_pps = true;
                        param_bytes.extend_from_slice(&[0, 0, 0, 1]);
                        param_bytes.extend_from_slice(nal);
                    }
                    1..=5 => has_vcl = true,
                    _ => {}
                }
            }
        }
        cursor = nal_end;
    }

    (param_bytes, has_vps && has_sps && has_pps, has_vcl)
}

fn param_sets_absent_fallback(data: &[u8]) -> bool {
    !data.starts_with(&[0, 0, 0, 1]) && !data.starts_with(&[0, 0, 1])
}

/// Display topology descriptor for HarmonyOS PC (`2in1`) multi-monitor global input mapping.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OhosDisplayTarget {
    pub id: String,
    pub name: String,
    pub origin_x: i32,
    pub origin_y: i32,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

/// C ABI event kind constants shared with `kuku-remote/ohos/entry/src/main/cpp/pc_input_injector.h`.
pub const OHOS_INPUT_KIND_MOUSE: u8 = 1;
pub const OHOS_INPUT_KIND_WHEEL: u8 = 2;
pub const OHOS_INPUT_KIND_KEY: u8 = 3;
pub const OHOS_INPUT_KIND_TOUCH: u8 = 4;
pub const OHOS_INPUT_KIND_RELEASE_ALL: u8 = 5;

/// Fixed-layout C ABI packet passed from `OhosAgentHostBackend::dispatch_input` into `libkuku_ohos_ndk.so`
/// (`pc_input_injector.cpp`) on HarmonyOS PC (`2in1`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OhosInjectedInputEvent {
    pub kind: u8,
    pub flags: u8,
    pub modifiers: u8,
    pub lock_flags: u8,
    pub code_or_buttons: u32,
    pub x_or_dx: i32,
    pub y_or_dy: i32,
    pub wheel_dx: f32,
    pub wheel_dy: f32,
    pub slot_or_finger: i32,
}

/// Callback registered by `libkuku_ohos_ndk.so` (`H4` `OH_Input_Inject*` dynamic loader).
/// Returns `0` on success, negative error code on failure.
pub type OhosInputInjectFn = extern "C" fn(ev: *const OhosInjectedInputEvent) -> i32;

/// Callback registered by `libkuku_ohos_ndk.so` (`H3` `OH_VideoEncoder`) to request an immediate IDR frame.
pub type OhosRequestKeyframeFn = extern "C" fn() -> i32;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedOhosHostSettings {
    #[serde(default)]
    security_pin: Option<String>,
    #[serde(default = "default_true")]
    dynamic_token_enabled: bool,
    #[serde(default = "default_true")]
    manual_approval_enabled: bool,
    #[serde(default)]
    require_verify_for_same_account: bool,
    #[serde(default)]
    mobile_antifraud_acked_user_id: Option<String>,
    #[serde(default)]
    mobile_antifraud_acked_at_ms: u64,
    #[serde(default = "default_true")]
    remember_hosting_state: bool,
    #[serde(default)]
    hosting_remembered: bool,
    #[serde(default = "default_true")]
    close_to_tray: bool,
    #[serde(default = "default_true")]
    silent_autostart: bool,
    #[serde(default)]
    allow_remote_terminal: bool,
    #[serde(default)]
    mcp_allowed: bool,
    #[serde(default)]
    mcp_allow_terminal_exec: bool,
    #[serde(default = "default_true")]
    mcp_allow_file_read: bool,
    #[serde(default)]
    mcp_allow_file_write: bool,
    #[serde(default)]
    mcp_allow_screen_capture: bool,
    #[serde(default)]
    mcp_allow_gui_input: bool,
}

impl Default for PersistedOhosHostSettings {
    fn default() -> Self {
        Self {
            security_pin: None,
            dynamic_token_enabled: true,
            manual_approval_enabled: true,
            require_verify_for_same_account: false,
            mobile_antifraud_acked_user_id: None,
            mobile_antifraud_acked_at_ms: 0,
            remember_hosting_state: true,
            hosting_remembered: false,
            close_to_tray: true,
            silent_autostart: true,
            allow_remote_terminal: false,
            mcp_allowed: false,
            mcp_allow_terminal_exec: false,
            mcp_allow_file_read: true,
            mcp_allow_file_write: false,
            mcp_allow_screen_capture: false,
            mcp_allow_gui_input: false,
        }
    }
}

#[derive(Debug, Clone)]
struct DynamicTokenState {
    current_token: String,
    expires_at_ms: u64,
    prev_token: Option<String>,
    prev_grace_until_ms: u64,
}

impl DynamicTokenState {
    fn generate_random_code() -> String {
        use rand::Rng;
        const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let mut rng = rand::rng();
        let mut out = String::with_capacity(8);
        for _ in 0..8 {
            let idx = rng.random_range(0..ALPHABET.len());
            out.push(ALPHABET[idx] as char);
        }
        out
    }

    fn new_fresh(now_ms: u64) -> Self {
        Self {
            current_token: Self::generate_random_code(),
            expires_at_ms: now_ms + DYNAMIC_TOKEN_TTL_MS,
            prev_token: None,
            prev_grace_until_ms: 0,
        }
    }

    fn ensure_current(&mut self, now_ms: u64) {
        if now_ms >= self.expires_at_ms || self.current_token.is_empty() {
            let old = std::mem::replace(&mut self.current_token, Self::generate_random_code());
            if !old.is_empty() {
                self.prev_token = Some(old);
                self.prev_grace_until_ms = now_ms + 15_000;
            }
            self.expires_at_ms = now_ms + DYNAMIC_TOKEN_TTL_MS;
        }
    }

    fn rotate_now(&mut self, now_ms: u64) {
        self.current_token = Self::generate_random_code();
        self.expires_at_ms = now_ms + DYNAMIC_TOKEN_TTL_MS;
        self.prev_token = None;
        self.prev_grace_until_ms = 0;
    }

    fn matches(&mut self, given: &str, now_ms: u64) -> bool {
        self.ensure_current(now_ms);
        let normalized: String = given
            .trim()
            .chars()
            .filter(|c| *c != '-' && !c.is_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if normalized.is_empty() {
            return false;
        }
        if normalized == self.current_token {
            return true;
        }
        if now_ms <= self.prev_grace_until_ms
            && let Some(ref prev) = self.prev_token
            && &normalized == prev
        {
            return true;
        }
        false
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingControlApprovalView {
    pub request_id: String,
    pub client_name: String,
    pub client_platform: String,
    pub peer_addr: String,
    pub is_self_hosted: bool,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveControllerSessionView {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_device_id: Option<String>,
    pub client_name: String,
    pub client_platform: String,
    pub peer_addr: String,
    pub is_relay: bool,
    #[serde(default)]
    pub is_lan: bool,
    pub connected_at_ms: u64,
    pub last_activity_kind: String,
    #[serde(default)]
    pub last_activity_detail: Option<String>,
    pub last_activity_at_ms: u64,
}

struct PendingApprovalSlot {
    view: PendingControlApprovalView,
    tx: oneshot::Sender<bool>,
}

#[derive(Debug, Clone)]
pub struct OhosEncodedVideoUnit {
    pub codec: VideoFrameCodec,
    pub width: u32,
    pub height: u32,
    pub seq: u32,
    pub rotation_deg: u16,
    pub keyframe: bool,
    pub annex_b: Arc<Vec<u8>>,
}

pub struct OhosAgentHostBackend {
    data_dir: RwLock<PathBuf>,
    host_id: RwLock<String>,
    host_name: RwLock<String>,
    device_type: RwLock<String>,
    os_full_name: RwLock<String>,
    bound_user_id: RwLock<Option<String>>,
    settings: RwLock<PersistedOhosHostSettings>,
    dynamic_token: Mutex<DynamicTokenState>,
    self_hosted_enforced: AtomicBool,
    trusted_controllers: RwLock<TrustedControllerVault>,
    host_identity_key: RwLock<HostIdentityKeypair>,
    pending_approvals: Mutex<Vec<PendingApprovalSlot>>,
    active_controllers: RwLock<Vec<ActiveControllerSessionView>>,
    session_client_ids: RwLock<HashMap<String, String>>,
    #[allow(clippy::type_complexity)]
    active_outbound_client_checker: RwLock<Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>>,
    shield_paused: AtomicBool,
    blackout_enabled: AtomicBool,
    krp_port: AtomicU16,
    krp_shutdown_tx: Mutex<Option<watch::Sender<bool>>>,
    session_kick_epoch: AtomicU64,
    emergency_revoked_count: AtomicU64,
    input_events_received: AtomicU64,
    last_disconnect_reason: RwLock<Option<String>>,
    // Native H3/H4 NDK state
    screen_capture_supported: AtomicBool,
    screen_capture_active: AtomicBool,
    input_injection_authorized: AtomicBool,
    video_width: AtomicU32,
    video_height: AtomicU32,
    refresh_hz: AtomicU32,
    displays: RwLock<Vec<OhosDisplayTarget>>,
    topology_epoch: AtomicU64,
    encoded_seq: AtomicU32,
    encoded_ring: Mutex<VecDeque<OhosEncodedVideoUnit>>,
    latest_idr_unit: Mutex<Option<OhosEncodedVideoUnit>>,
    cached_codec_header: Mutex<Option<(VideoFrameCodec, Vec<u8>)>>,
    last_proactive_idr_req_ms: AtomicU64,
    keyframe_requests_count: AtomicU64,
    standby_rgba: Arc<Vec<u8>>,
    frame_notify: Arc<Notify>,
    identity_epoch: AtomicU64,
    identity_notify: Arc<Notify>,
    clipboard: RwLock<String>,
    clipboard_seq: AtomicU64,
    clipboard_updated_at_ms: AtomicU64,
    input_injector: RwLock<Option<OhosInputInjectFn>>,
    keyframe_requester: RwLock<Option<OhosRequestKeyframeFn>>,
    events: Arc<OhosEventSink>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentHostStatusView {
    pub supported: bool,
    pub host_id: String,
    pub host_name: String,
    pub listening: bool,
    pub shield_paused: bool,
    pub krp_port: u16,
    pub hosting_remembered: bool,
    pub remember_hosting_state: bool,
    pub launch_at_login: bool,
    pub close_to_tray: bool,
    pub silent_autostart: bool,
    pub active_controllers: Vec<ActiveControllerSessionView>,
    pub requires_pin: bool,
    pub has_static_pin: bool,
    pub has_custom_password: bool,
    pub dynamic_token_enabled: bool,
    pub dynamic_token: Option<String>,
    pub dynamic_token_expires_at_ms: u64,
    pub manual_approval_enabled: bool,
    pub require_verify_for_same_account: bool,
    pub self_hosted_security_enforced: bool,
    pub pending_approval: Option<PendingControlApprovalView>,
    pub restricted_settings_likely: bool,
    pub harmony_os_compat: bool,
    pub harmony_os_version: Option<String>,
    pub screen_capture_granted: bool,
    pub input_control_granted: bool,
    pub bound_account_user_id: Option<String>,
    pub blackout_enabled: bool,
    pub emergency_revoked_count: u64,
    pub last_disconnect_reason: Option<String>,
    pub input_events_received: u64,
    pub launched_packages: Vec<String>,
    pub allow_remote_terminal: bool,
    pub mcp_allowed: bool,
    pub mcp_allow_terminal_exec: bool,
    pub mcp_allow_file_read: bool,
    pub mcp_allow_file_write: bool,
    pub mcp_allow_screen_capture: bool,
    pub mcp_allow_gui_input: bool,
    pub active_pty_sessions: u32,
    pub host_identity_pubkey_hex: Option<String>,
    pub trusted_controller_count: usize,
    #[serde(default)]
    pub lan_only_mode: bool,
    #[serde(default)]
    pub guard_banner_mode: String,
    #[serde(default)]
    pub mobile_guard_overlay_mode: String,
    #[serde(default)]
    pub local_lan_ips: Vec<String>,
    #[serde(default)]
    pub mobile_antifraud_acked: bool,
    #[serde(default)]
    pub mobile_antifraud_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_client_country: Option<String>,
}

fn collect_clean_local_lan_ips() -> Vec<String> {
    let mut out = Vec::new();
    for raw in detect_local_lan_ips(0) {
        let ip_opt = raw
            .parse::<std::net::SocketAddr>()
            .map(|sa| sa.ip())
            .ok()
            .or_else(|| raw.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok());
        if let Some(ip) = ip_opt
            && !ip.is_loopback()
            && !ip.is_unspecified()
            && kuku_remote::is_lan_only_allowed_ip(ip)
        {
            let s = ip.to_string();
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

impl OhosAgentHostBackend {
    pub fn new(
        data_dir: PathBuf,
        host_id: String,
        host_name: String,
        device_type: String,
        os_full_name: String,
        events: Arc<OhosEventSink>,
    ) -> Self {
        let _ = fs::create_dir_all(&data_dir);
        let settings = load_host_settings(&data_dir);
        let vault = TrustedControllerVault::load_or_create(&data_dir)
            .unwrap_or_else(|_| TrustedControllerVault::in_memory());
        let host_key = HostIdentityKeypair::load_or_generate(&data_dir)
            .unwrap_or_else(|_| HostIdentityKeypair::generate_ephemeral());
        let is_2in1 = device_type.eq_ignore_ascii_case("2in1");
        let (def_w, def_h) = if is_2in1 { (1920, 1280) } else { (1080, 2400) };
        let mut standby = vec![18u8; 64 * 64 * 4];
        for px in standby.as_chunks_mut::<4>().0 {
            px[0] = 11;
            px[1] = 15;
            px[2] = 25;
            px[3] = 255;
        }
        Self {
            data_dir: RwLock::new(data_dir),
            host_id: RwLock::new(host_id),
            host_name: RwLock::new(host_name),
            device_type: RwLock::new(device_type),
            os_full_name: RwLock::new(os_full_name),
            bound_user_id: RwLock::new(None),
            settings: RwLock::new(settings),
            dynamic_token: Mutex::new(DynamicTokenState::new_fresh(now_epoch_ms())),
            self_hosted_enforced: AtomicBool::new(false),
            trusted_controllers: RwLock::new(vault),
            host_identity_key: RwLock::new(host_key),
            pending_approvals: Mutex::new(Vec::new()),
            active_controllers: RwLock::new(Vec::new()),
            session_client_ids: RwLock::new(HashMap::new()),
            active_outbound_client_checker: RwLock::new(None),
            shield_paused: AtomicBool::new(true),
            blackout_enabled: AtomicBool::new(false),
            krp_port: AtomicU16::new(0),
            krp_shutdown_tx: Mutex::new(None),
            session_kick_epoch: AtomicU64::new(0),
            emergency_revoked_count: AtomicU64::new(0),
            input_events_received: AtomicU64::new(0),
            last_disconnect_reason: RwLock::new(None),
            screen_capture_supported: AtomicBool::new(false),
            screen_capture_active: AtomicBool::new(false),
            input_injection_authorized: AtomicBool::new(false),
            video_width: AtomicU32::new(def_w),
            video_height: AtomicU32::new(def_h),
            refresh_hz: AtomicU32::new(120),
            displays: RwLock::new(Vec::new()),
            topology_epoch: AtomicU64::new(1),
            encoded_seq: AtomicU32::new(0),
            encoded_ring: Mutex::new(VecDeque::with_capacity(MAX_ENCODED_RING_FRAMES)),
            latest_idr_unit: Mutex::new(None),
            cached_codec_header: Mutex::new(None),
            last_proactive_idr_req_ms: AtomicU64::new(0),
            keyframe_requests_count: AtomicU64::new(0),
            standby_rgba: Arc::new(standby),
            frame_notify: Arc::new(Notify::new()),
            identity_epoch: AtomicU64::new(0),
            identity_notify: Arc::new(Notify::new()),
            clipboard: RwLock::new(String::new()),
            clipboard_seq: AtomicU64::new(0),
            clipboard_updated_at_ms: AtomicU64::new(0),
            input_injector: RwLock::new(None),
            keyframe_requester: RwLock::new(None),
            events,
        }
    }

    pub fn reload_context(
        &self,
        data_dir: PathBuf,
        host_id: String,
        host_name: String,
        device_type: String,
        os_full_name: String,
    ) {
        let _ = fs::create_dir_all(&data_dir);
        let settings = load_host_settings(&data_dir);
        let vault = TrustedControllerVault::load_or_create(&data_dir)
            .unwrap_or_else(|_| TrustedControllerVault::in_memory());
        let host_key = HostIdentityKeypair::load_or_generate(&data_dir)
            .unwrap_or_else(|_| HostIdentityKeypair::generate_ephemeral());
        let is_2in1 = device_type.eq_ignore_ascii_case("2in1");
        if self.encoded_seq.load(Ordering::Relaxed) == 0 {
            let (w, h) = if is_2in1 { (1920, 1280) } else { (1080, 2400) };
            self.video_width.store(w, Ordering::Relaxed);
            self.video_height.store(h, Ordering::Relaxed);
        }
        if let Ok(mut g) = self.data_dir.write() {
            *g = data_dir;
        }
        if let Ok(mut g) = self.host_id.write() {
            *g = host_id;
        }
        if let Ok(mut g) = self.host_name.write() {
            *g = host_name;
        }
        if let Ok(mut g) = self.device_type.write() {
            *g = device_type;
        }
        if let Ok(mut g) = self.os_full_name.write() {
            *g = os_full_name;
        }
        if let Ok(mut g) = self.settings.write() {
            *g = settings;
        }
        if let Ok(mut g) = self.trusted_controllers.write() {
            *g = vault;
        }
        if let Ok(mut g) = self.host_identity_key.write() {
            *g = host_key;
        }
        self.topology_epoch.fetch_add(1, Ordering::SeqCst);
    }

    pub fn is_2in1(&self) -> bool {
        self.device_type
            .read()
            .ok()
            .is_some_and(|t| t.eq_ignore_ascii_case("2in1"))
    }

    pub fn is_runtime_capture_ready(&self) -> bool {
        self.screen_capture_active.load(Ordering::SeqCst)
    }

    pub fn is_shield_paused(&self) -> bool {
        self.shield_paused.load(Ordering::SeqCst)
    }

    pub fn krp_port(&self) -> u16 {
        self.krp_port.load(Ordering::SeqCst)
    }

    pub fn lan_addrs_if_listening(&self) -> Vec<String> {
        let port = self.krp_port();
        if port == 0 || self.is_shield_paused() {
            Vec::new()
        } else {
            detect_local_lan_ips(port)
        }
    }

    pub fn set_bound_user_id(&self, uid: Option<String>) {
        if let Ok(mut g) = self.bound_user_id.write() {
            *g = uid;
        }
    }

    pub fn set_self_hosted_enforced(&self, enforced: bool) {
        self.self_hosted_enforced.store(enforced, Ordering::SeqCst);
    }

    pub fn set_host_name(&self, name: String) {
        let changed = if let Ok(mut g) = self.host_name.write() {
            if *g == name {
                false
            } else {
                *g = name;
                true
            }
        } else {
            false
        };
        if changed {
            self.identity_epoch.fetch_add(1, Ordering::SeqCst);
            self.identity_notify.notify_waiters();
        }
        self.topology_epoch.fetch_add(1, Ordering::SeqCst);
    }

    pub fn sync_local_clipboard(&self, text: &str) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let changed = if let Ok(mut g) = self.clipboard.write() {
            let diff = *g != text;
            *g = text.to_owned();
            diff
        } else {
            false
        };
        if changed {
            self.clipboard_seq.fetch_add(1, Ordering::SeqCst);
            self.clipboard_updated_at_ms.store(now_ms, Ordering::SeqCst);
        }
    }

    pub fn note_local_clipboard_updated(&self, updated_at_ms: u64) {
        let ts = if updated_at_ms > 0 {
            updated_at_ms
        } else {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0)
        };
        self.clipboard_seq.fetch_add(1, Ordering::SeqCst);
        self.clipboard_updated_at_ms.store(ts, Ordering::SeqCst);
    }

    pub fn read_local_clipboard_snapshot(&self) -> (String, u64, u64) {
        let txt = self.read_local_clipboard();
        let seq = self.clipboard_seq.load(Ordering::SeqCst);
        let updated_at_ms = self.clipboard_updated_at_ms.load(Ordering::SeqCst);
        (txt, seq, updated_at_ms)
    }

    pub fn read_local_clipboard(&self) -> String {
        self.clipboard
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn register_input_injector(&self, cb: Option<OhosInputInjectFn>) {
        if let Ok(mut g) = self.input_injector.write() {
            *g = cb;
        }
    }

    pub fn register_keyframe_requester(&self, cb: Option<OhosRequestKeyframeFn>) {
        if let Ok(mut g) = self.keyframe_requester.write() {
            *g = cb;
        }
    }

    pub fn keyframe_requests_count(&self) -> u64 {
        self.keyframe_requests_count.load(Ordering::Relaxed)
    }

    fn request_proactive_keyframe_throttled(&self, min_interval_ms: u64) {
        let now = now_epoch_ms();
        let prev = self.last_proactive_idr_req_ms.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < min_interval_ms {
            return;
        }
        if self
            .last_proactive_idr_req_ms
            .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
        {
            self.request_h264_keyframe("");
        }
    }

    /// Updates multi-display desktop layout on HarmonyOS PC (`2in1`), supporting negative-origin
    /// secondary monitors and heterogeneous resolutions.
    pub fn set_displays(&self, displays: Vec<OhosDisplayTarget>) {
        let cleaned: Vec<OhosDisplayTarget> = displays
            .into_iter()
            .filter(|d| d.width >= 64 && d.height >= 64 && !d.id.trim().is_empty())
            .collect();
        if let Some(primary) = cleaned.first() {
            self.video_width.store(primary.width, Ordering::Relaxed);
            self.video_height.store(primary.height, Ordering::Relaxed);
            if (24..=240).contains(&primary.refresh_hz) {
                self.refresh_hz.store(primary.refresh_hz, Ordering::Relaxed);
            }
        }
        if let Ok(mut g) = self.displays.write() {
            *g = cleaned;
        }
        self.topology_epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn resolve_display_target(&self, target_id: &str) -> OhosDisplayTarget {
        if let Ok(list) = self.displays.read()
            && !list.is_empty()
        {
            if let Some(found) = list.iter().find(|d| d.id == target_id) {
                return found.clone();
            }
            return list[0].clone();
        }
        let hname = self
            .host_name
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "HarmonyOS".to_owned());
        OhosDisplayTarget {
            id: "display-0".to_owned(),
            name: hname,
            origin_x: 0,
            origin_y: 0,
            width: self.video_width.load(Ordering::Relaxed).max(1),
            height: self.video_height.load(Ordering::Relaxed).max(1),
            refresh_hz: self.refresh_hz.load(Ordering::Relaxed).clamp(30, 120),
        }
    }

    /// Releases all held modifiers (`Ctrl`/`Shift`/`Alt`/`Meta`), mouse buttons, and touch slots
    /// on HarmonyOS PC (`2in1`) whenever the active controller disconnects or hosting stops.
    pub fn release_all_injected_inputs(&self) {
        if !self.is_2in1() || !self.input_injection_authorized.load(Ordering::SeqCst) {
            return;
        }
        if let Some(cb) = self.input_injector.read().ok().and_then(|g| *g) {
            let ev = OhosInjectedInputEvent {
                kind: OHOS_INPUT_KIND_RELEASE_ALL,
                flags: 0,
                modifiers: 0,
                lock_flags: 0,
                code_or_buttons: 0,
                x_or_dx: 0,
                y_or_dy: 0,
                wheel_dx: 0.0,
                wheel_dy: 0.0,
                slot_or_finger: 0,
            };
            let _ = cb(&ev);
        }
    }

    pub fn clear_encoded_stream_cache(&self) {
        if let Ok(mut ring) = self.encoded_ring.lock() {
            ring.clear();
        }
        if let Ok(mut anchor) = self.latest_idr_unit.lock() {
            *anchor = None;
        }
        if let Ok(mut hdr) = self.cached_codec_header.lock() {
            *hdr = None;
        }
    }

    /// Caches out-of-band Annex-B `SPS/PPS` (or `VPS/SPS/PPS` for HEVC) codec configuration data
    /// (`AVCODEC_BUFFER_FLAGS_CODEC_DATA`) so subsequent IDR slices are guaranteed self-contained.
    pub fn cache_codec_config(&self, annex_b: &[u8], is_hevc: bool) {
        if annex_b.is_empty() {
            return;
        }
        let codec = if is_hevc {
            VideoFrameCodec::HevcAnnexB
        } else {
            VideoFrameCodec::H264AnnexB
        };
        let (extracted, _, has_vcl) = inspect_annex_b_parameter_sets(annex_b, is_hevc);
        let to_store = if !extracted.is_empty() {
            extracted
        } else if !has_vcl {
            if annex_b.starts_with(&[0, 0, 0, 1]) {
                annex_b.to_vec()
            } else if annex_b.starts_with(&[0, 0, 1]) {
                let mut v = Vec::with_capacity(annex_b.len() + 1);
                v.push(0);
                v.extend_from_slice(annex_b);
                v
            } else {
                let mut v = Vec::with_capacity(annex_b.len() + 4);
                v.extend_from_slice(&[0, 0, 0, 1]);
                v.extend_from_slice(annex_b);
                v
            }
        } else {
            return;
        };
        if let Ok(mut hdr) = self.cached_codec_header.lock() {
            *hdr = Some((codec, to_store));
        }
    }

    pub fn update_native_capabilities(
        &self,
        capture_supported: Option<bool>,
        capture_active: Option<bool>,
        input_authorized: Option<bool>,
        width: Option<u32>,
        height: Option<u32>,
        refresh_hz: Option<u32>,
    ) {
        if let Some(sup) = capture_supported {
            self.screen_capture_supported.store(sup, Ordering::SeqCst);
        }
        if let Some(act) = capture_active {
            if act {
                self.screen_capture_supported.store(true, Ordering::SeqCst);
            } else {
                self.clear_encoded_stream_cache();
            }
            self.screen_capture_active.store(act, Ordering::SeqCst);
        }
        if let Some(inp) = input_authorized {
            // Strictly enforce `2in1` boundary: mobile/tablet NEVER reports input_injection_authorized = true.
            let effective = inp && self.is_2in1();
            if !effective {
                self.release_all_injected_inputs();
            }
            self.input_injection_authorized
                .store(effective, Ordering::SeqCst);
        }
        if let Some(w) = width.filter(|&v| v >= 64) {
            self.video_width.store(w, Ordering::Relaxed);
        }
        if let Some(h) = height.filter(|&v| v >= 64) {
            self.video_height.store(h, Ordering::Relaxed);
        }
        if let Some(hz) = refresh_hz.filter(|&v| (24..=240).contains(&v)) {
            self.refresh_hz.store(hz, Ordering::Relaxed);
        }
        self.topology_epoch.fetch_add(1, Ordering::SeqCst);
        self.events.emit("agent-host-guard-updated", json!({}));
    }

    /// Pushes an encoded Annex-B video access unit from `H3` (`OH_AVScreenCapture` + `OH_VideoEncoder`)
    /// into the bounded KRP v1 ring buffer and wakes subscribed controllers immediately.
    ///
    /// Guarantees:
    /// 1. Rejects orphan P-frames before any initial IDR has arrived (nudging `OH_VideoEncoder` for an IDR).
    /// 2. Extracts/caches `SPS/PPS` (`VPS/SPS/PPS`) and prepends cached parameter sets to bare IDR slices.
    /// 3. Preserves `latest_idr_unit` across arbitrarily long P-frame runs so static-screen reconnects
    ///    (`after_seq == 0`) always receive an immediate WebCodecs-decodable anchor IDR.
    pub fn push_encoded_frame(
        &self,
        mut annex_b: Vec<u8>,
        width: u32,
        height: u32,
        rotation_deg: u16,
        keyframe: bool,
        is_hevc: bool,
    ) -> u32 {
        if annex_b.is_empty() {
            return self.encoded_seq.load(Ordering::Relaxed);
        }
        if width >= 64 && height >= 64 {
            self.video_width.store(width, Ordering::Relaxed);
            self.video_height.store(height, Ordering::Relaxed);
        }
        self.screen_capture_supported.store(true, Ordering::Relaxed);
        self.screen_capture_active.store(true, Ordering::Relaxed);

        let codec = if is_hevc {
            VideoFrameCodec::HevcAnnexB
        } else {
            VideoFrameCodec::H264AnnexB
        };

        let (param_sets, has_complete_params, has_vcl) =
            inspect_annex_b_parameter_sets(&annex_b, is_hevc);
        if !param_sets.is_empty()
            && let Ok(mut hdr) = self.cached_codec_header.lock()
        {
            *hdr = Some((codec, param_sets));
        }

        // Pure parameter-set buffer (`CODEC_DATA` without any VCL slice): cache header only.
        if !has_vcl && !param_sets_absent_fallback(&annex_b) {
            return self.encoded_seq.load(Ordering::Relaxed);
        }

        if !keyframe {
            let has_anchor = self
                .latest_idr_unit
                .lock()
                .ok()
                .is_some_and(|g| g.is_some());
            if !has_anchor {
                // Never allow orphan P-frames before the first IDR to poison `encoded_ring`.
                self.request_proactive_keyframe_throttled(100);
                return self.encoded_seq.load(Ordering::Relaxed);
            }
        } else if !has_complete_params
            && let Ok(hdr_guard) = self.cached_codec_header.lock()
            && let Some((hdr_codec, ref hdr_bytes)) = *hdr_guard
            && hdr_codec == codec
            && !hdr_bytes.is_empty()
        {
            let needs_sc = !annex_b.starts_with(&[0, 0, 0, 1]) && !annex_b.starts_with(&[0, 0, 1]);
            let mut combined =
                Vec::with_capacity(hdr_bytes.len() + annex_b.len() + if needs_sc { 4 } else { 0 });
            combined.extend_from_slice(hdr_bytes);
            if needs_sc {
                combined.extend_from_slice(&[0, 0, 0, 1]);
            }
            combined.extend_from_slice(&annex_b);
            annex_b = combined;
        }

        let seq = self.encoded_seq.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        let unit = OhosEncodedVideoUnit {
            codec,
            width: self.video_width.load(Ordering::Relaxed),
            height: self.video_height.load(Ordering::Relaxed),
            seq,
            rotation_deg,
            keyframe,
            annex_b: Arc::new(annex_b),
        };
        if keyframe
            && let Ok(mut anchor) = self.latest_idr_unit.lock()
        {
            *anchor = Some(unit.clone());
        }

        let mut need_proactive_idr = false;
        if let Ok(mut ring) = self.encoded_ring.lock() {
            if keyframe {
                // On IDR, evict stale P-frames so newly subscribed or recovering viewers start cleanly.
                ring.clear();
            } else if ring.len() >= MAX_ENCODED_RING_FRAMES {
                ring.pop_front();
                need_proactive_idr = true;
            } else if ring.len() >= (MAX_ENCODED_RING_FRAMES * 3) / 4 {
                need_proactive_idr = true;
            }
            ring.push_back(unit);
        }
        if need_proactive_idr {
            self.request_proactive_keyframe_throttled(250);
        }
        self.frame_notify.notify_waiters();
        seq
    }

    pub fn encoded_ring_len(&self) -> usize {
        self.encoded_ring.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn desktop_permission_status(&self) -> Value {
        let is_2in1 = self.is_2in1();
        let platform = if is_2in1 {
            "harmonyos_2in1"
        } else {
            "harmonyos"
        };
        json!({
            "supported": is_2in1 || self.screen_capture_supported.load(Ordering::Relaxed),
            "platform": platform,
            "is_desktop": is_2in1,
            "os": platform,
            "screen_capture_granted": self.screen_capture_active.load(Ordering::Relaxed),
            "input_control_granted": is_2in1 && self.input_injection_authorized.load(Ordering::Relaxed),
            "firewall_ready": true,
            "firewall_configured": true,
            "is_elevated": false,
        })
    }

    pub fn status_view(&self) -> Value {
        let now = now_epoch_ms();
        let is_2in1 = self.is_2in1();
        let host_id = self.host_id.read().map(|g| g.clone()).unwrap_or_default();
        let host_name = self
            .host_name
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "HarmonyOS Device".to_owned());
        let os_ver = self.os_full_name.read().ok().map(|g| g.clone());
        let settings = self.settings.read().map(|g| g.clone()).unwrap_or_default();
        let (dyn_tok, dyn_exp) = if settings.dynamic_token_enabled {
            if let Ok(mut dt) = self.dynamic_token.lock() {
                dt.ensure_current(now);
                (Some(dt.current_token.clone()), dt.expires_at_ms)
            } else {
                (None, 0)
            }
        } else {
            (None, 0)
        };
        let has_static_pin = settings
            .security_pin
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let requires_pin =
            has_static_pin || settings.dynamic_token_enabled || settings.manual_approval_enabled;
        let pending_approval = self.pending_approvals.lock().ok().and_then(|mut list| {
            list.retain(|s| s.view.expires_at_ms > now);
            list.first().map(|s| s.view.clone())
        });
        let active_ctrls = self.resolve_active_controller_views();
        let pubkey_hex = self.host_identity_key.read().ok().map(|k| k.pubkey_hex());
        let trusted_count = self
            .trusted_controllers
            .read()
            .ok()
            .map(|v| v.list_active(now).len())
            .unwrap_or(0);
        let bound_uid = self.bound_user_id.read().ok().and_then(|g| g.clone());
        let mobile_antifraud_acked = settings.mobile_antifraud_acked_at_ms > 0
            && match (
                settings.mobile_antifraud_acked_user_id.as_deref(),
                bound_uid.as_deref(),
            ) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
        let last_reason = self
            .last_disconnect_reason
            .read()
            .ok()
            .and_then(|g| g.clone());
        let port = self.krp_port();
        let paused = self.is_shield_paused();

        let view = AgentHostStatusView {
            supported: is_2in1 || self.screen_capture_supported.load(Ordering::Relaxed),
            host_id,
            host_name,
            listening: !paused && port > 0,
            shield_paused: paused,
            krp_port: port,
            hosting_remembered: settings.hosting_remembered,
            remember_hosting_state: settings.remember_hosting_state,
            launch_at_login: false,
            close_to_tray: settings.close_to_tray,
            silent_autostart: settings.silent_autostart,
            active_controllers: active_ctrls,
            requires_pin,
            has_static_pin,
            has_custom_password: has_static_pin,
            dynamic_token_enabled: settings.dynamic_token_enabled,
            dynamic_token: dyn_tok,
            dynamic_token_expires_at_ms: dyn_exp,
            manual_approval_enabled: settings.manual_approval_enabled,
            require_verify_for_same_account: settings.require_verify_for_same_account,
            self_hosted_security_enforced: self.self_hosted_enforced.load(Ordering::Relaxed),
            pending_approval,
            restricted_settings_likely: false,
            harmony_os_compat: false,
            harmony_os_version: os_ver,
            screen_capture_granted: self.screen_capture_active.load(Ordering::Relaxed),
            input_control_granted: is_2in1
                && self.input_injection_authorized.load(Ordering::Relaxed),
            bound_account_user_id: bound_uid,
            blackout_enabled: self.blackout_enabled.load(Ordering::Relaxed),
            emergency_revoked_count: self.emergency_revoked_count.load(Ordering::Relaxed),
            last_disconnect_reason: last_reason,
            input_events_received: self.input_events_received.load(Ordering::Relaxed),
            launched_packages: Vec::new(),
            allow_remote_terminal: false,
            mcp_allowed: settings.mcp_allowed,
            mcp_allow_terminal_exec: false,
            mcp_allow_file_read: settings.mcp_allow_file_read,
            mcp_allow_file_write: settings.mcp_allow_file_write,
            mcp_allow_screen_capture: settings.mcp_allow_screen_capture,
            mcp_allow_gui_input: is_2in1 && settings.mcp_allow_gui_input,
            active_pty_sessions: 0,
            host_identity_pubkey_hex: pubkey_hex,
            trusted_controller_count: trusted_count,
            lan_only_mode: false,
            guard_banner_mode: "lan_silent".to_owned(),
            mobile_guard_overlay_mode: "expanded".to_owned(),
            local_lan_ips: collect_clean_local_lan_ips(),
            mobile_antifraud_acked,
            mobile_antifraud_required: false,
            observed_client_country: None,
        };
        serde_json::to_value(view).unwrap_or_else(|_| json!({}))
    }

    fn persist_settings(&self, settings: &PersistedOhosHostSettings) {
        if let Ok(dir) = self.data_dir.read() {
            save_host_settings(&dir, settings);
        }
    }

    pub fn set_security_pin(&self, pin: Option<String>) -> Result<Value, String> {
        let cleaned = pin.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        if let Some(ref p) = cleaned {
            kuku_proto::validate_strong_security_pin(p)?;
        }
        if let Ok(mut g) = self.settings.write() {
            g.security_pin = cleaned;
            self.persist_settings(&g);
        }
        if let Ok(hid) = self.host_id.read() {
            clear_host_auth_brute_force_lockout(&hid);
        }
        Ok(self.status_view())
    }

    pub fn set_security_options(
        &self,
        dynamic_token_enabled: Option<bool>,
        manual_approval_enabled: Option<bool>,
        require_verify_for_same_account: Option<bool>,
    ) -> Value {
        if let Ok(mut g) = self.settings.write() {
            if let Some(v) = dynamic_token_enabled {
                g.dynamic_token_enabled = v;
            }
            if let Some(v) = manual_approval_enabled {
                g.manual_approval_enabled = v;
            }
            if let Some(v) = require_verify_for_same_account {
                g.require_verify_for_same_account = v;
            }
            self.persist_settings(&g);
        }
        self.status_view()
    }

    pub fn rotate_dynamic_token(&self) -> Value {
        if let Ok(mut dt) = self.dynamic_token.lock() {
            dt.rotate_now(now_epoch_ms());
        }
        if let Ok(hid) = self.host_id.read() {
            clear_host_auth_brute_force_lockout(&hid);
        }
        self.status_view()
    }

    pub fn record_mobile_antifraud_ack(&self, user_id: Option<&str>) {
        let clean_uid = user_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Ok(mut g) = self.settings.write() {
            g.mobile_antifraud_acked_user_id = clean_uid;
            g.mobile_antifraud_acked_at_ms = now_epoch_ms().max(1);
            self.persist_settings(&g);
        }
        self.events.emit("agent-host-guard-updated", json!({}));
    }

    pub fn clear_mobile_antifraud_ack(&self) {
        if let Ok(mut g) = self.settings.write() {
            g.mobile_antifraud_acked_user_id = None;
            g.mobile_antifraud_acked_at_ms = 0;
            self.persist_settings(&g);
        }
        self.events.emit("agent-host-guard-updated", json!({}));
    }

    pub fn has_valid_mobile_antifraud_ack(
        &self,
        current_user_id: Option<&str>,
        self_account_only: bool,
    ) -> bool {
        let Ok(g) = self.settings.read() else {
            return false;
        };
        if g.mobile_antifraud_acked_at_ms == 0 {
            return false;
        }
        let cur_uid = current_user_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if self_account_only {
            matches!(
                (g.mobile_antifraud_acked_user_id.as_deref(), cur_uid),
                (Some(a), Some(b)) if a == b
            )
        } else {
            g.mobile_antifraud_acked_user_id.as_deref() == cur_uid
        }
    }

    pub fn set_host_preferences(
        &self,
        remember_hosting_state: Option<bool>,
        close_to_tray: Option<bool>,
        silent_autostart: Option<bool>,
    ) -> Value {
        if let Ok(mut g) = self.settings.write() {
            if let Some(v) = remember_hosting_state {
                g.remember_hosting_state = v;
            }
            if let Some(v) = close_to_tray {
                g.close_to_tray = v;
            }
            if let Some(v) = silent_autostart {
                g.silent_autostart = v;
            }
            self.persist_settings(&g);
        }
        self.status_view()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_terminal_and_mcp_options(
        &self,
        mcp_allowed: Option<bool>,
        mcp_allow_file_read: Option<bool>,
        mcp_allow_file_write: Option<bool>,
        mcp_allow_screen_capture: Option<bool>,
        mcp_allow_gui_input: Option<bool>,
    ) -> Value {
        if let Ok(mut g) = self.settings.write() {
            if let Some(v) = mcp_allowed {
                g.mcp_allowed = v;
            }
            if let Some(v) = mcp_allow_file_read {
                g.mcp_allow_file_read = v;
            }
            if let Some(v) = mcp_allow_file_write {
                g.mcp_allow_file_write = v;
            }
            if let Some(v) = mcp_allow_screen_capture {
                g.mcp_allow_screen_capture = v;
            }
            if let Some(v) = mcp_allow_gui_input {
                g.mcp_allow_gui_input = v;
            }
            self.persist_settings(&g);
        }
        self.status_view()
    }

    pub fn resolve_manual_approval(&self, request_id: &str, approved: bool) -> Value {
        if let Ok(mut list) = self.pending_approvals.lock()
            && let Some(pos) = list.iter().position(|s| s.view.request_id == request_id)
        {
            let slot = list.remove(pos);
            let _ = slot.tx.send(approved);
        }
        self.events.emit("agent-host-guard-updated", json!({}));
        self.status_view()
    }

    pub fn list_trusted_controllers(&self) -> Vec<TrustedControllerEntry> {
        self.trusted_controllers
            .read()
            .ok()
            .map(|v| v.list_active(now_epoch_ms()))
            .unwrap_or_default()
    }

    pub fn revoke_trusted_controller(&self, id_or_pubkey: &str) -> Vec<TrustedControllerEntry> {
        let now = now_epoch_ms();
        if let Ok(v) = self.trusted_controllers.read() {
            let _ = v.revoke(id_or_pubkey, now);
            return v.list_active(now);
        }
        Vec::new()
    }

    pub fn clear_trusted_controllers(&self) -> usize {
        let now = now_epoch_ms();
        self.trusted_controllers
            .read()
            .ok()
            .map(|v| v.clear_all(now))
            .unwrap_or(0)
    }

    pub fn list_security_audit_logs(&self, limit: usize) -> Vec<kuku_proto::SecurityAuditRecord> {
        let Ok(dir) = self.data_dir.read() else {
            return Vec::new();
        };
        read_recent_security_audit_records(&dir, limit.clamp(1, 300))
    }

    pub fn start_hosting(self: &Arc<Self>, preferred_port: u16) -> Result<u16, String> {
        if !self.screen_capture_active.load(Ordering::SeqCst) {
            return Err(if self.is_2in1() {
                "请先在鸿蒙电脑上授权屏幕捕获（OH_AVScreenCapture），如需远程键鼠控制还需企业版 ohos.permission.CONTROL_DEVICE 授权".into()
            } else {
                "请先点击开启鸿蒙屏幕共享（OH_AVScreenCapture 系统隐私弹窗确认后方可推流协助）".into()
            });
        }
        let has_auth = self.has_credential_auth()
            || self.allows_manual_approval()
            || self
                .bound_user_id
                .read()
                .ok()
                .is_some_and(|u| u.is_some());
        if !has_auth {
            return Err("请先登录账号，或开启安全码 / 5分钟安全令牌 / 手动接收申请".into());
        }

        self.shield_paused.store(false, Ordering::SeqCst);
        let cur = self.krp_port.load(Ordering::SeqCst);
        if cur > 0 {
            return Ok(cur);
        }

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let backend_dyn: Arc<dyn RemoteHostBackend> = Arc::clone(self) as Arc<dyn RemoteHostBackend>;
        let bind_addr = format!("0.0.0.0:{preferred_port}");
        let port = spawn_krp_host_server(&bind_addr, Arc::clone(&backend_dyn), shutdown_rx.clone())
            .or_else(|_| spawn_krp_host_server("0.0.0.0:0", backend_dyn, shutdown_rx.clone()))?;

        let beacon_self = Arc::clone(self);
        spawn_lan_discovery_responder(
            DEFAULT_DISCOVERY_UDP_PORT,
            Arc::new(move || {
                let (hid, hname, plat) = beacon_self.host_identity();
                let hint = beacon_self
                    .bound_account_user_id()
                    .as_deref()
                    .map(account_hint_for_user);
                LanDiscoveryBeacon {
                    protocol_version: kuku_proto::KRP_PROTOCOL_VERSION,
                    host_id: hid,
                    host_name: hname,
                    platform: plat,
                    krp_port: port,
                    requires_pin: beacon_self.requires_pin(),
                    target_count: 1,
                    running_count: usize::from(beacon_self.is_runtime_capture_ready()),
                    account_id_hint: hint,
                    candidate_addrs: kuku_remote::p2p::candidate::collect_local_beacon_candidate_addrs(
                        port,
                        beacon_self.allow_overlay_lan_direct(),
                    ),
                }
            }),
            shutdown_rx,
        );

        self.krp_port.store(port, Ordering::SeqCst);
        if let Ok(mut g) = self.krp_shutdown_tx.lock() {
            if let Some(prev) = g.take() {
                let _ = prev.send(true);
            }
            *g = Some(shutdown_tx);
        }
        if let Ok(mut g) = self.settings.write()
            && g.remember_hosting_state
        {
            g.hosting_remembered = true;
            self.persist_settings(&g);
        }
        self.events.emit("agent-host-guard-updated", json!({}));
        Ok(port)
    }

    pub fn set_active_outbound_client_checker(
        &self,
        checker: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ) {
        if let Ok(mut g) = self.active_outbound_client_checker.write() {
            *g = Some(checker);
        }
    }

    fn resolve_active_controller_views(&self) -> Vec<ActiveControllerSessionView> {
        let meta_map: HashMap<String, String> = self
            .session_client_ids
            .read()
            .ok()
            .map(|m| m.clone())
            .unwrap_or_default();
        let mut list = self
            .active_controllers
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        for item in &mut list {
            if item.client_device_id.is_none()
                && let Some(cid) = meta_map.get(&item.session_id)
            {
                item.client_device_id = Some(cid.clone());
            }
        }
        list
    }

    pub fn is_active_controller_device_id(
        &self,
        target_id_or_code: &str,
    ) -> Option<ActiveControllerSessionView> {
        let clean = target_id_or_code.trim();
        if clean.is_empty() {
            return None;
        }
        let norm_code = kuku_proto::normalize_peer_code(clean);
        let has_nine_digit_code =
            norm_code.len() == 9 && norm_code.chars().all(|c| c.is_ascii_digit());
        self.resolve_active_controller_views()
            .into_iter()
            .find(|sess| {
                let Some(cid) = sess
                    .client_device_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != sess.session_id)
                else {
                    return false;
                };
                cid.eq_ignore_ascii_case(clean)
                    || (has_nine_digit_code && kuku_proto::derive_peer_code(cid) == norm_code)
            })
    }

    pub fn disconnect_active_controllers(&self, reason: &str) -> Value {
        rotate_host_reconnect_secret_epoch();
        self.session_kick_epoch.fetch_add(1, Ordering::SeqCst);
        self.release_all_injected_inputs();
        if let Ok(mut ctrls) = self.active_controllers.write() {
            ctrls.clear();
        }
        if let Ok(mut cids) = self.session_client_ids.write() {
            cids.clear();
        }
        if let Ok(mut r) = self.last_disconnect_reason.write() {
            *r = Some(reason.to_owned());
        }
        self.events.emit("agent-host-guard-updated", json!({}));
        self.status_view()
    }

    pub fn emergency_stop(&self, reason: &str) -> Value {
        self.release_all_injected_inputs();
        self.shield_paused.store(true, Ordering::SeqCst);
        self.blackout_enabled.store(false, Ordering::SeqCst);
        self.krp_port.store(0, Ordering::SeqCst);
        self.clear_encoded_stream_cache();
        rotate_host_reconnect_secret_epoch();
        self.session_kick_epoch.fetch_add(1, Ordering::SeqCst);
        self.emergency_revoked_count.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut g) = self.krp_shutdown_tx.lock()
            && let Some(tx) = g.take()
        {
            let _ = tx.send(true);
        }
        if let Ok(mut ctrls) = self.active_controllers.write() {
            ctrls.clear();
        }
        if let Ok(mut cids) = self.session_client_ids.write() {
            cids.clear();
        }
        if let Ok(mut list) = self.pending_approvals.lock() {
            for slot in list.drain(..) {
                let _ = slot.tx.send(false);
            }
        }
        if let Ok(mut g) = self.settings.write() {
            g.hosting_remembered = false;
            self.persist_settings(&g);
        }
        if let Ok(mut r) = self.last_disconnect_reason.write() {
            *r = Some(reason.to_owned());
        }
        self.events.emit("agent-host-guard-updated", json!({}));
        self.status_view()
    }
}

impl RemoteHostBackend for OhosAgentHostBackend {
    fn host_identity(&self) -> (String, String, String) {
        let hid = self.host_id.read().map(|g| g.clone()).unwrap_or_default();
        let hname = self
            .host_name
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "HarmonyOS Device".to_owned());
        let plat = if self.is_2in1() {
            "harmonyos_2in1".to_owned()
        } else {
            "harmonyos".to_owned()
        };
        (hid, hname, plat)
    }

    fn requires_pin(&self) -> bool {
        let Ok(s) = self.settings.read() else {
            return true;
        };
        s.security_pin
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
            || s.dynamic_token_enabled
            || s.manual_approval_enabled
    }

    fn has_credential_auth(&self) -> bool {
        let Ok(s) = self.settings.read() else {
            return false;
        };
        s.security_pin
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
            || s.dynamic_token_enabled
    }

    fn verify_pin(&self, pin: Option<&str>) -> bool {
        let Some(given) = pin.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        if let Ok(s) = self.settings.read() {
            if let Some(ref expected) = s.security_pin
                && !expected.trim().is_empty()
                && expected.trim() == given
            {
                return true;
            }
            if s.dynamic_token_enabled
                && let Ok(mut dt) = self.dynamic_token.lock()
                && dt.matches(given, now_epoch_ms())
            {
                return true;
            }
        }
        false
    }

    fn verify_pin_or_token(&self, credential: Option<&str>) -> bool {
        self.verify_pin(credential)
    }

    fn verify_pin_channel_bound(&self, transcript_id: &[u8; 32], proof: &str) -> Option<bool> {
        let Ok(s) = self.settings.read() else {
            return Some(false);
        };
        if let Some(ref static_pin) = s.security_pin
            && !static_pin.trim().is_empty()
            && verify_exact_pin_channel_binding(transcript_id, proof, static_pin.trim())
        {
            return Some(true);
        }
        if s.dynamic_token_enabled
            && let Ok(mut dt) = self.dynamic_token.lock()
        {
            let now = now_epoch_ms();
            dt.ensure_current(now);
            let prev = dt
                .prev_token
                .as_deref()
                .filter(|_| now <= dt.prev_grace_until_ms);
            if verify_dynamic_token_channel_binding(transcript_id, proof, &dt.current_token)
                || prev.is_some_and(|p| {
                    verify_dynamic_token_channel_binding(transcript_id, proof, p)
                })
            {
                return Some(true);
            }
        }
        Some(false)
    }

    fn bound_account_user_id(&self) -> Option<String> {
        self.bound_user_id.read().ok().and_then(|g| g.clone())
    }

    fn allows_manual_approval(&self) -> bool {
        self.settings
            .read()
            .map(|s| s.manual_approval_enabled)
            .unwrap_or(false)
    }

    fn enqueue_manual_approval(
        &self,
        _client_id: &str,
        client_name: &str,
        client_platform: &str,
        peer_addr: &str,
    ) -> Option<(String, oneshot::Receiver<bool>)> {
        if !self.allows_manual_approval() {
            return None;
        }
        let req_id = format!("apr-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let view = PendingControlApprovalView {
            request_id: req_id.clone(),
            client_name: client_name.to_owned(),
            client_platform: client_platform.to_owned(),
            peer_addr: peer_addr.to_owned(),
            is_self_hosted: self.self_hosted_enforced.load(Ordering::Relaxed),
            expires_at_ms: now_epoch_ms() + 30_000,
        };
        let (tx, rx) = oneshot::channel();
        if let Ok(mut list) = self.pending_approvals.lock() {
            list.push(PendingApprovalSlot {
                view: view.clone(),
                tx,
            });
        }
        self.events.emit("incoming-control-approval", json!(view));
        self.events.emit("agent-host-guard-updated", json!({}));
        Some((req_id, rx))
    }

    fn cancel_manual_approval(&self, request_id: &str) {
        if let Ok(mut list) = self.pending_approvals.lock() {
            list.retain(|s| s.view.request_id != request_id);
        }
        self.events.emit("agent-host-guard-updated", json!({}));
    }

    fn check_connection_allowed(&self) -> Result<(), (String, String)> {
        if self.is_shield_paused() {
            return Err((
                "HOST_SHIELD_PAUSED".into(),
                "被控端当前已暂停允许远程连接".into(),
            ));
        }
        Ok(())
    }

    fn session_kick_epoch(&self) -> u64 {
        self.session_kick_epoch.load(Ordering::SeqCst)
    }

    fn verify_trusted_controller(&self, pubkey_hex: &str) -> Option<TrustedControllerEntry> {
        self.trusted_controllers
            .read()
            .ok()
            .and_then(|v| v.verify_and_touch(pubkey_hex, now_epoch_ms()))
    }

    fn enroll_trusted_controller(
        &self,
        controller_id: &str,
        pubkey_hex: &str,
        client_name: &str,
        client_platform: &str,
    ) -> Option<TrustedControllerEntry> {
        self.trusted_controllers.read().ok().and_then(|v| {
            v.enroll(
                controller_id,
                pubkey_hex,
                client_name,
                client_platform,
                default_trusted_controller_scopes(),
                now_epoch_ms(),
            )
        })
    }

    fn on_security_event(&self, event: &str, session_id: &str, detail: Option<&str>) {
        if let Ok(dir) = self.data_dir.read() {
            append_security_audit_record(&dir, event, session_id, detail);
        }
    }

    fn is_actively_controlling_device(&self, client_device_id: &str) -> bool {
        let clean = client_device_id.trim();
        if clean.is_empty() {
            return false;
        }
        let checker = self
            .active_outbound_client_checker
            .read()
            .ok()
            .and_then(|g| g.clone());
        checker.is_some_and(|f| f(clean))
    }

    fn update_controller_session_state(
        &self,
        session_id: &str,
        client_id: Option<&str>,
        _controller_pubkey_hex: Option<&str>,
        _account_user_id: Option<&str>,
        _monitor_id: Option<&str>,
        _stream_quality: Option<kuku_proto::StreamQualityPreset>,
        _max_fps: Option<u32>,
        _cursor_capture: Option<bool>,
    ) {
        if let Some(cid) = client_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != session_id)
            && let Ok(mut map) = self.session_client_ids.write()
        {
            map.insert(session_id.to_owned(), cid.to_owned());
        }
    }

    fn on_controller_connected(
        &self,
        session_id: &str,
        client_name: &str,
        client_platform: &str,
        peer_desc: &str,
        is_relay: bool,
    ) {
        let now = now_epoch_ms();
        let is_lan = !is_relay
            && (kuku_remote::is_endpoint_on_local_lan(peer_desc, false)
                || kuku_remote::is_lan_only_allowed_peer_desc(peer_desc));
        if let Ok(mut list) = self.active_controllers.write() {
            list.retain(|c| c.session_id != session_id);
            list.push(ActiveControllerSessionView {
                session_id: session_id.to_owned(),
                client_device_id: None,
                client_name: client_name.to_owned(),
                client_platform: client_platform.to_owned(),
                peer_addr: peer_desc.to_owned(),
                is_relay,
                is_lan,
                connected_at_ms: now,
                last_activity_kind: "connected".to_owned(),
                last_activity_detail: None,
                last_activity_at_ms: now,
            });
        }
        self.events.emit("agent-host-guard-updated", json!({}));
    }

    fn on_controller_activity(&self, session_id: &str, activity_kind: &str, detail: Option<&str>) {
        let now = now_epoch_ms();
        if let Ok(mut list) = self.active_controllers.write()
            && let Some(c) = list.iter_mut().find(|c| c.session_id == session_id)
        {
            c.last_activity_kind = activity_kind.to_owned();
            c.last_activity_detail = detail.map(str::to_owned);
            c.last_activity_at_ms = now;
        }
    }

    fn on_controller_disconnected(&self, session_id: &str) {
        let mut no_remaining_controllers = true;
        if let Ok(mut list) = self.active_controllers.write() {
            list.retain(|c| c.session_id != session_id);
            no_remaining_controllers = list.is_empty();
        }
        if let Ok(mut map) = self.session_client_ids.write() {
            map.remove(session_id);
        }
        if no_remaining_controllers {
            // Release any held Ctrl/Shift/Alt/Meta keys, mouse buttons, or touch points on disconnect!
            self.release_all_injected_inputs();
        }
        self.events.emit("agent-host-guard-updated", json!({}));
    }

    fn staging_dir(&self) -> PathBuf {
        let base = self
            .data_dir
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| std::env::temp_dir().join("kuku-remote-ohos"));
        let dir = base.join("staging");
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn list_targets(&self) -> Vec<RemoteTargetSummary> {
        let is_2in1 = self.is_2in1();
        let status_str = if self.is_runtime_capture_ready() {
            "online".to_owned()
        } else {
            "standby".to_owned()
        };
        let input_ok = is_2in1 && self.input_injection_authorized.load(Ordering::Relaxed);
        if is_2in1
            && let Ok(list) = self.displays.read()
            && !list.is_empty()
        {
            let monitor_count = list.len().min(usize::from(u8::MAX)) as u8;
            return list
                .iter()
                .map(|d| {
                    let hz = d.refresh_hz.clamp(30, 144);
                    RemoteTargetSummary {
                        id: d.id.clone(),
                        name: d.name.clone(),
                        status: status_str.clone(),
                        resolution: (d.width, d.height),
                        refresh_rate: hz,
                        android_api: None,
                        capabilities: TargetCapabilities::for_harmonyos_desktop(
                            monitor_count,
                            hz,
                            input_ok,
                        ),
                        battery_percent: None,
                    }
                })
                .collect();
        }

        let w = self.video_width.load(Ordering::Relaxed);
        let h = self.video_height.load(Ordering::Relaxed);
        let hz = self.refresh_hz.load(Ordering::Relaxed).clamp(30, 120);
        let caps = if is_2in1 {
            TargetCapabilities::for_harmonyos_desktop(1, hz, input_ok)
        } else {
            TargetCapabilities::for_harmonyos_mobile_assist(hz)
        };
        let hname = self
            .host_name
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "HarmonyOS".to_owned());
        vec![RemoteTargetSummary {
            id: "display-0".to_owned(),
            name: hname,
            status: status_str,
            resolution: (w, h),
            refresh_rate: hz,
            android_api: None,
            capabilities: caps,
            battery_percent: None,
        }]
    }

    fn targets_topology_epoch(&self) -> u64 {
        self.topology_epoch.load(Ordering::SeqCst)
    }

    fn host_identity_epoch(&self) -> u64 {
        self.identity_epoch.load(Ordering::SeqCst)
    }

    fn host_identity_notify(&self) -> Option<&Notify> {
        Some(&self.identity_notify)
    }

    fn start_target(&self, _target_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn stop_target(&self, _target_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn clone_target(&self, _target_id: &str, _new_name: Option<&str>) -> Result<String, String> {
        Err("HarmonyOS physical device cannot be cloned".into())
    }

    fn list_apps(&self, _target_id: &str) -> Result<Vec<RemoteAppEntry>, String> {
        Ok(Vec::new())
    }

    fn launch_app(
        &self,
        _target_id: &str,
        _package_name: &str,
        _auto_start: bool,
        _orientation: Option<&str>,
    ) -> Result<String, String> {
        Err("HarmonyOS NEXT does not install or launch Android .apk packages locally".into())
    }

    fn install_staged_package(
        &self,
        _target_id: &str,
        _package_path: &Path,
        _auto_launch: bool,
    ) -> Result<(Option<String>, String), String> {
        Err("HarmonyOS NEXT does not natively install Android .apk packages; forward to KuKuVM or an Android device".into())
    }

    fn get_clipboard(&self, _target_id: &str) -> Result<String, String> {
        Ok(self.read_local_clipboard())
    }

    fn set_clipboard(&self, _target_id: &str, text: &str) -> Result<(), String> {
        self.sync_local_clipboard(text);
        self.events.emit(
            "ohos-native-action",
            json!({ "action": "clipboard_write", "text": text }),
        );
        Ok(())
    }

    fn get_clipboard_bundle_with_meta(
        &self,
        _target_id: &str,
    ) -> Option<(Option<String>, Vec<kuku_proto::ClipboardFileItem>, u64, u64)> {
        let (txt, seq, updated_at_ms) = self.read_local_clipboard_snapshot();
        Some((Some(txt), Vec::new(), seq, updated_at_ms))
    }

    fn has_native_h264_ring(&self, _target_id: &str) -> bool {
        self.encoded_ring_len() > 0
            || self
                .latest_idr_unit
                .lock()
                .ok()
                .is_some_and(|g| g.is_some())
    }

    fn latest_video_frame(
        &self,
        _target_id: &str,
        after_seq: u32,
    ) -> Option<(VideoFrameCodec, u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
        let (chosen_opt, need_fresh_idr) = {
            let guard = self.encoded_ring.lock().ok()?;
            if after_seq == 0 {
                // Reconnecting / newly subscribed viewer (`after_seq == 0`): ALWAYS serve the
                // newest self-contained SPS/PPS+IDR anchor (even if evicted from `encoded_ring`
                // on a static screen after >96 P-frames) and nudge `OH_VideoEncoder` if P-frames followed!
                let idr = guard
                    .iter()
                    .rev()
                    .find(|u| u.keyframe)
                    .cloned()
                    .or_else(|| self.latest_idr_unit.lock().ok().and_then(|g| g.clone()));
                let stale_or_missing = match &idr {
                    None => true,
                    Some(anchor) => guard.back().is_some_and(|tail| tail.seq > anchor.seq),
                };
                (idr, stale_or_missing)
            } else if guard.is_empty() {
                (None, false)
            } else if let Some(newer_idr) = guard.iter().rev().find(|u| u.seq > after_seq && u.keyframe) {
                (Some(newer_idr.clone()), false)
            } else if guard
                .front()
                .is_some_and(|front| front.seq <= after_seq.saturating_add(1))
            {
                (guard.iter().find(|u| u.seq > after_seq).cloned(), false)
            } else {
                // Intermediate P-frames were evicted before a fresh IDR arrived; request an IDR immediately.
                (None, true)
            }
        };

        if need_fresh_idr {
            if chosen_opt.is_some() {
                self.request_proactive_keyframe_throttled(100);
            } else {
                self.request_h264_keyframe("");
            }
        }
        let found = chosen_opt?;
        Some((
            found.codec,
            found.width,
            found.height,
            found.seq,
            found.rotation_deg,
            found.keyframe,
            Arc::clone(&found.annex_b),
        ))
    }

    fn latest_h264_frame(
        &self,
        target_id: &str,
        after_seq: u32,
    ) -> Option<(u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
        let (codec, w, h, seq, rot, keyframe, bytes) =
            self.latest_video_frame(target_id, after_seq)?;
        (codec == VideoFrameCodec::H264AnnexB).then_some((w, h, seq, rot, keyframe, bytes))
    }

    fn request_h264_keyframe(&self, _target_id: &str) {
        self.keyframe_requests_count.fetch_add(1, Ordering::Relaxed);
        if let Ok(guard) = self.keyframe_requester.read()
            && let Some(cb) = *guard
        {
            let _ = cb();
        }
    }

    fn frame_notify(&self) -> Option<&Notify> {
        Some(&self.frame_notify)
    }

    fn latest_frame_seq(&self, _target_id: &str) -> Option<u32> {
        let seq = self.encoded_seq.load(Ordering::Relaxed);
        Some(seq.max(1))
    }

    fn latest_rgba_frame(
        &self,
        _target_id: &str,
    ) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        Some((64, 64, 1, 0, Arc::clone(&self.standby_rgba)))
    }

    fn dispatch_input(&self, target_id: &str, packet: KrpInputPacket) -> Result<(), String> {
        if !self.is_2in1() {
            return Err(
                "OHOS_ASSIST_VIEW_ONLY: HarmonyOS NEXT phone/tablet supports screen-share assist only (no global touch injection)".into(),
            );
        }
        if !self.input_injection_authorized.load(Ordering::SeqCst) {
            return Err(
                "OHOS_CONTROL_DEVICE_UNAUTHORIZED: HarmonyOS PC global input injection requires authorized ohos.permission.CONTROL_DEVICE".into(),
            );
        }
        let cb_opt = self.input_injector.read().ok().and_then(|g| *g);
        let Some(cb) = cb_opt else {
            return Err("OHOS_NDK_INJECTOR_NOT_BOUND: libohinput.so injector callback is not registered".into());
        };

        self.input_events_received.fetch_add(1, Ordering::Relaxed);
        match packet {
            KrpInputPacket::PointerMouse {
                relative,
                buttons,
                x_or_dx,
                y_or_dy,
            } => {
                // Scale 16-bit normalized absolute coordinates (`0..=65535`) onto the resolved
                // HarmonyOS PC `2in1` display target (`origin_x..origin_x+width-1`, supporting multi-display!).
                let (mapped_x, mapped_y) = if relative {
                    (x_or_dx, y_or_dy)
                } else {
                    let mon = self.resolve_display_target(target_id);
                    let nx = f64::from(x_or_dx.clamp(0, 65_535)) / 65_535.0;
                    let ny = f64::from(y_or_dy.clamp(0, 65_535)) / 65_535.0;
                    let span_w = f64::from(mon.width.saturating_sub(1).max(1));
                    let span_h = f64::from(mon.height.saturating_sub(1).max(1));
                    let gx = (f64::from(mon.origin_x) + nx * span_w).round() as i32;
                    let gy = (f64::from(mon.origin_y) + ny * span_h).round() as i32;
                    (gx, gy)
                };
                let ev = OhosInjectedInputEvent {
                    kind: OHOS_INPUT_KIND_MOUSE,
                    flags: u8::from(relative),
                    modifiers: 0,
                    lock_flags: 0,
                    code_or_buttons: u32::from(buttons),
                    x_or_dx: mapped_x,
                    y_or_dy: mapped_y,
                    wheel_dx: 0.0,
                    wheel_dy: 0.0,
                    slot_or_finger: 0,
                };
                let rc = cb(&ev);
                if rc != 0 {
                    return Err(format!("OH_Input_InjectMouseEventGlobal failed: {rc}"));
                }
            }
            KrpInputPacket::WheelScroll {
                line_units,
                dx,
                dy,
                ..
            } => {
                let ev = OhosInjectedInputEvent {
                    kind: OHOS_INPUT_KIND_WHEEL,
                    flags: u8::from(line_units),
                    modifiers: 0,
                    lock_flags: 0,
                    code_or_buttons: 0,
                    x_or_dx: 0,
                    y_or_dy: 0,
                    wheel_dx: dx,
                    wheel_dy: dy,
                    slot_or_finger: 0,
                };
                let rc = cb(&ev);
                if rc != 0 {
                    return Err(format!("OH_Input wheel axis injection failed: {rc}"));
                }
            }
            KrpInputPacket::HidKey {
                usb_hid_usage,
                pressed,
                modifiers,
                lock_flags,
            } => {
                let ev = OhosInjectedInputEvent {
                    kind: OHOS_INPUT_KIND_KEY,
                    flags: u8::from(pressed),
                    modifiers,
                    lock_flags,
                    code_or_buttons: u32::from(usb_hid_usage),
                    x_or_dx: 0,
                    y_or_dy: 0,
                    wheel_dx: 0.0,
                    wheel_dy: 0.0,
                    slot_or_finger: 0,
                };
                let rc = cb(&ev);
                if rc != 0 {
                    return Err(format!("OH_Input_InjectKeyEvent failed: {rc}"));
                }
            }
            KrpInputPacket::Multitouch { normalized, slots } => {
                let mon = self.resolve_display_target(target_id);
                let span_w = f64::from(mon.width.saturating_sub(1).max(1));
                let span_h = f64::from(mon.height.saturating_sub(1).max(1));
                for s in slots {
                    let (px, py) = if normalized {
                        (
                            (f64::from(mon.origin_x) + (f64::from(s.x) / 65_535.0) * span_w)
                                .round() as i32,
                            (f64::from(mon.origin_y) + (f64::from(s.y) / 65_535.0) * span_h)
                                .round() as i32,
                        )
                    } else {
                        (mon.origin_x.saturating_add(s.x as i32), mon.origin_y.saturating_add(s.y as i32))
                    };
                    let active = s.tracking_id >= 0 && s.pressure > 0;
                    let ev = OhosInjectedInputEvent {
                        kind: OHOS_INPUT_KIND_TOUCH,
                        flags: u8::from(active),
                        modifiers: 0,
                        lock_flags: 0,
                        code_or_buttons: u32::from(s.pressure),
                        x_or_dx: px,
                        y_or_dy: py,
                        wheel_dx: 0.0,
                        wheel_dy: 0.0,
                        slot_or_finger: s.slot as i32,
                    };
                    let rc = cb(&ev);
                    if rc != 0 {
                        return Err(format!("OH_Input_InjectTouchEvent failed: {rc}"));
                    }
                }
            }
            KrpInputPacket::ReleaseAll => {
                self.release_all_injected_inputs();
            }
            KrpInputPacket::TextCommit(txt) => {
                self.sync_local_clipboard(&txt);
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "clipboard_write", "text": txt }),
                );
            }
            KrpInputPacket::NavAction(_)
            | KrpInputPacket::Gamepad { .. }
            | KrpInputPacket::TrackpadGesture { .. }
            | KrpInputPacket::TargetBind { .. } => {}
        }
        Ok(())
    }
}

fn load_host_settings(dir: &Path) -> PersistedOhosHostSettings {
    let mut cfg: PersistedOhosHostSettings = fs::read_to_string(dir.join(HOST_SECURITY_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let key_opt = load_or_create_ohos_pin_key(dir).ok();
    if let Some(raw_pin) = cfg.security_pin.as_deref() {
        let trimmed = raw_pin.trim();
        if trimmed.is_empty() {
            cfg.security_pin = None;
        } else if is_sealed_secret_at_rest(trimmed) {
            if let Some(ref key) = key_opt
                && let Ok(plain) = open_secret_at_rest(key, trimmed)
            {
                cfg.security_pin = if plain.is_empty() { None } else { Some(plain) };
            } else {
                cfg.security_pin = None;
            }
        }
    }
    if let Some(mut key) = key_opt {
        zeroize_bytes(&mut key);
    }
    cfg
}

fn save_host_settings(dir: &Path, cfg: &PersistedOhosHostSettings) {
    let _ = fs::create_dir_all(dir);
    let mut disk_cfg = cfg.clone();
    let key_opt = load_or_create_ohos_pin_key(dir).ok();
    if let Some(raw_pin) = disk_cfg.security_pin.as_deref() {
        let trimmed = raw_pin.trim();
        if trimmed.is_empty() {
            disk_cfg.security_pin = None;
        } else if let Some(ref key) = key_opt
            && let Ok(sealed) = seal_secret_at_rest(key, trimmed)
        {
            disk_cfg.security_pin = Some(sealed);
        }
    }
    if let Some(mut key) = key_opt {
        zeroize_bytes(&mut key);
    }
    if let Ok(raw) = serde_json::to_string_pretty(&disk_cfg) {
        let tmp = dir.join(".ohos_host_security.json.tmp");
        if fs::write(&tmp, &raw).is_ok() {
            let _ = fs::rename(&tmp, dir.join(HOST_SECURITY_FILE));
        } else {
            let _ = fs::write(dir.join(HOST_SECURITY_FILE), raw);
        }
    }
}
