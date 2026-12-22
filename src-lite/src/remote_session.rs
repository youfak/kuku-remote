//! Active remote control session management, video stream pumping, and input forwarding.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cpui::{Key, KeyCode, Mods, Rect, Response, Shortcut, Ui};
use kuku_proto::{
    InputAckStatus, RemoteTargetSummary, SelfHostedRelayNode, StreamQualityPreset,
    TransportPathKind, VideoFrameAck, VideoFrameCodec,
};
#[cfg(any(feature = "cloud", test))]
use kuku_proto::MeshNodeSummary;
#[cfg(feature = "cloud")]
use kuku_remote::{CloudClient, smart_connect_mesh_node_with_options};
#[cfg(all(not(feature = "cloud"), test))]
use kuku_remote::smart_connect_local_peer;
#[cfg(any(feature = "cloud", test))]
use kuku_remote::SELF_HOSTED_FALLBACK_CONSENT_PREFIX;
use kuku_remote::{KrpRemoteClient, smart_connect_self_hosted_peer_with_mode};
use kuku_remote_backend::RemoteAppState;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

use crate::state::{LiteMsg, LiteUiPort};
use crate::video_decoder::{RemoteVideoBuffer, SoftwareVideoDecoder};

static LAST_INPUT_ERR_DIAG_MS: AtomicU64 = AtomicU64::new(0);
static PENDING_HOST_LOGS_EXPORT_RESULT: std::sync::Mutex<
    Option<Result<kuku_remote_backend::ops::ExportedDiagnosticZip, String>>,
> = std::sync::Mutex::new(None);

/// Starts an asynchronous remote-host diagnostic log `.zip` export on Lite's Tokio runtime.
/// Returns `false` if another export is already in flight.
pub fn spawn_export_remote_host_logs(
    state: &mut crate::state::LiteAppState,
    host_id: String,
) -> bool {
    if state.is_busy("export_host_logs") {
        return false;
    }
    state.set_busy("export_host_logs", true);
    let backend = Arc::clone(&state.backend);
    let ui_port = Arc::clone(&state.ui_port);
    state.rt.spawn(async move {
        struct ExportGuard {
            ui_port: Arc<LiteUiPort>,
            finished: bool,
        }
        impl Drop for ExportGuard {
            fn drop(&mut self) {
                if !self.finished {
                    if let Ok(mut slot) = PENDING_HOST_LOGS_EXPORT_RESULT.lock() {
                        *slot = Some(Err(
                            "Remote host log export task terminated unexpectedly".to_owned(),
                        ));
                    }
                    self.ui_port.wake();
                }
            }
        }
        let mut guard = ExportGuard {
            ui_port: Arc::clone(&ui_port),
            finished: false,
        };
        let res = kuku_remote_backend::ops::export_remote_host_diagnostic_logs_zip(
            &backend,
            &host_id,
            true,
        )
        .await;
        if let Ok(mut slot) = PENDING_HOST_LOGS_EXPORT_RESULT.lock() {
            *slot = Some(res);
        }
        guard.finished = true;
        ui_port.wake();
    });
    true
}

/// Drains any completed remote-host log export result, clears the busy flag, and emits a toast.
pub fn drain_host_logs_export_result(state: &mut crate::state::LiteAppState) {
    let res = PENDING_HOST_LOGS_EXPORT_RESULT
        .lock()
        .ok()
        .and_then(|mut slot| slot.take());
    let Some(res) = res else {
        return;
    };
    state.set_busy("export_host_logs", false);
    match res {
        Ok(exported) => state.toast(
            format!(
                "{}: {}",
                state
                    .lang
                    .pick("被控端日志包已导出", "Host logs exported"),
                exported.zip_path
            ),
            false,
        ),
        Err(err) => state.toast(err, true),
    }
}

pub fn session_supports_mic_uplink(session: &ActiveRemoteSession) -> bool {
    session
        .targets
        .iter()
        .find(|t| t.id == session.selected_target_id)
        .or_else(|| session.targets.first())
        .is_some_and(|t| t.capabilities.media.supports_mic_uplink)
}

fn record_input_send_error_throttled(op: &str, err: &str) {
    let now = kuku_remote::now_epoch_ms();
    let prev = LAST_INPUT_ERR_DIAG_MS.load(Ordering::Relaxed);
    if now.saturating_sub(prev) >= 2_000
        && LAST_INPUT_ERR_DIAG_MS
            .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
    {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "lite.input",
            &format!("{op} failed: {err}"),
        );
    }
}

pub const REMOTE_SCREEN_TAG: u32 = 0x4B55_4B55;

pub const ALL_REMOTE_KEYS: &[Key] = &[
    Key::Backspace,
    Key::Delete,
    Key::Insert,
    Key::Left,
    Key::Right,
    Key::Up,
    Key::Down,
    Key::WordLeft,
    Key::WordRight,
    Key::SelectAll,
    Key::Copy,
    Key::Cut,
    Key::Undo,
    Key::Redo,
    Key::Home,
    Key::End,
    Key::Enter,
    Key::Tab,
    Key::Space,
    Key::Escape,
    Key::PageUp,
    Key::PageDown,
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
];

/// Converts `cpui` scroll deltas into KRP wire wheel scroll parameters `(line_units, dx, dy)`,
/// returning `None` when both axes are effectively zero.
pub fn compute_remote_wheel_scroll(
    scroll_x: f32,
    scroll_y: f32,
    scroll_notches: bool,
) -> Option<(bool, f32, f32)> {
    let has_x = scroll_x.is_finite() && scroll_x.abs() > 0.01;
    let has_y = scroll_y.is_finite() && scroll_y.abs() > 0.01;
    if !has_x && !has_y {
        return None;
    }
    let mult = if scroll_notches || cfg!(target_os = "windows") {
        2.2
    } else {
        4.2
    };
    let dx = if has_x {
        (-scroll_x * mult).clamp(-480.0, 480.0)
    } else {
        0.0
    };
    let dy = if has_y {
        (-scroll_y * mult).clamp(-480.0, 480.0)
    } else {
        0.0
    };
    Some((false, dx, dy))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecPref {
    AutoH264,
    LosslessZlib,
}

impl CodecPref {
    pub fn codecs(self) -> Vec<VideoFrameCodec> {
        match self {
            CodecPref::AutoH264 => vec![
                VideoFrameCodec::H264AnnexB,
                VideoFrameCodec::H264Yuv444Dual,
                VideoFrameCodec::ZlibRgb565Delta,
                VideoFrameCodec::ZlibRgb565,
                VideoFrameCodec::ZlibRgba,
                VideoFrameCodec::RawRgba,
            ],
            CodecPref::LosslessZlib => vec![
                VideoFrameCodec::ZlibRgb565Delta,
                VideoFrameCodec::ZlibRgb565,
                VideoFrameCodec::ZlibRgba,
                VideoFrameCodec::RawRgba,
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    Fit,
    OneToOne,
}

#[derive(Clone)]
struct ClientRegistryGuard {
    clients: Arc<std::sync::Mutex<std::collections::HashMap<String, Arc<KrpRemoteClient>>>>,
    host_id: String,
    client: Arc<KrpRemoteClient>,
}

impl ClientRegistryGuard {
    fn unregister(&self) {
        if let Ok(mut g) = self.clients.lock()
            && g.get(&self.host_id).is_some_and(|c| Arc::ptr_eq(c, &self.client))
        {
            g.remove(&self.host_id);
        }
    }
}

impl Drop for ClientRegistryGuard {
    fn drop(&mut self) {
        self.unregister();
    }
}

static NEXT_SESSION_UID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct ActiveRemoteSession {
    pub session_uid: u64,
    pub host_id: String,
    pub host_name: String,
    pub host_platform: String,
    pub addr: String,
    pub source_node: Option<MeshNodeSummary>,
    pub transport_kind: TransportPathKind,
    pub targets: Vec<RemoteTargetSummary>,
    pub selected_target_id: String,
    pub client: Arc<KrpRemoteClient>,
    pub video_buf: Arc<RemoteVideoBuffer>,
    pub stop_tx: watch::Sender<bool>,
    registry_guard: Arc<ClientRegistryGuard>,
    pub codec_pref: CodecPref,
    pub quality_preset: StreamQualityPreset,
    pub max_fps: u32,
    pub scale_mode: ScaleMode,
    pub manual_rotation_deg: u16,
    pub last_frame_landscape: Option<bool>,
    pub yuv444_enabled: bool,
    pub live_yuv444: bool,
    pub data_saver: bool,
    pub hybrid_gfx_enabled: bool,
    pub live_hybrid_mode: kuku_proto::HybridGfxPipelineMode,
    pub hybrid_max_patch_kbps: u32,
    pub display_modes: Option<kuku_proto::DisplayModesSnapshot>,
    pub display_modes_target_id: String,
    pub display_modes_loading: bool,
    pub display_modes_applying: bool,
    pub display_resolution_scope: crate::host_display_prefs::LiteDisplayScope,
    pub virtual_display_busy: bool,
    pub virtual_display_hidpi: bool,
    pub first_click_logged: bool,
    pub first_key_logged: bool,
    pub first_ack_logged: bool,
    pub prev_command_held: bool,
    pub prev_shift_held: bool,
    pub use_local_ime: bool,
    pub auto_clipboard: bool,
    pub auto_clipboard_flag: Arc<AtomicBool>,
    pub hibernated_flag: Arc<AtomicBool>,
    pub hibernation_epoch: Arc<AtomicU64>,
    pub hibernation_rpc_lock: Arc<tokio::sync::Mutex<()>>,
    pub last_synced_local_clip_seq: Arc<AtomicU64>,
    pub last_remote_written_clip_seq: Arc<AtomicU64>,
    pub clip_sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub prev_window_focused: bool,
    pub capture_system_shortcuts: bool,
    pub last_click_local_pos: Option<(f32, f32)>,
    pub last_input_ack_gen: u64,
    pub last_input_reject_note: Option<String>,
    pub rotated_frame_cache:
        Option<(u64, u16, std::sync::Weak<Vec<u8>>, crate::video_decoder::SharedVideoFrame)>,
}

pub fn default_use_local_ime_for_host_platform(platform: &str) -> bool {
    let p = platform.trim().to_ascii_lowercase();
    p.contains("android") || p.contains("ios") || p.contains("harmony")
}

impl std::fmt::Debug for ActiveRemoteSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveRemoteSession")
            .field("host_id", &self.host_id)
            .field("host_name", &self.host_name)
            .field("addr", &self.addr)
            .field("selected_target_id", &self.selected_target_id)
            .finish()
    }
}

impl ActiveRemoteSession {
    pub fn transport_label(&self) -> &'static str {
        if self.client.is_local_lan_session() {
            "LAN"
        } else {
            match self.transport_kind {
                TransportPathKind::DirectP2p => "Direct P2P",
                TransportPathKind::OfficialRelay => "Official Relay",
                TransportPathKind::SelfHostedRelay => "Self-Hosted Relay",
            }
        }
    }

    pub fn cycle_manual_rotation(&mut self) {
        self.manual_rotation_deg = cycle_rotation_deg(self.manual_rotation_deg);
    }

    /// Tracks incoming stream orientation and resets manual rotation whenever the
    /// host flips between landscape and portrait so automatic rotation never double-rotates.
    pub fn sync_frame_orientation(&mut self, frame_w: u32, frame_h: u32) -> bool {
        update_frame_orientation_state(
            &mut self.last_frame_landscape,
            &mut self.manual_rotation_deg,
            frame_w,
            frame_h,
        )
    }

    pub fn is_hibernated(&self) -> bool {
        self.hibernated_flag.load(Ordering::Acquire)
    }

    /// Moves a session between active foreground decoding and low-CPU background hibernation.
    /// Keeps `video_buf.latest()` intact so switching back paints the last frame instantly (0 ms).
    pub fn set_hibernated(&self, hibernated: bool, rt: &tokio::runtime::Runtime) {
        let prev = self.hibernated_flag.swap(hibernated, Ordering::AcqRel);
        if prev == hibernated {
            return;
        }
        let my_epoch = self.hibernation_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let rpc_lock = Arc::clone(&self.hibernation_rpc_lock);
        let hib_epoch = Arc::clone(&self.hibernation_epoch);
        if hibernated {
            self.auto_clipboard_flag.store(false, Ordering::Release);
            self.client.release_held_inputs_now();
            let cli = Arc::clone(&self.client);
            rt.spawn(async move {
                let _rpc_guard = rpc_lock.lock().await;
                if hib_epoch.load(Ordering::Acquire) != my_epoch {
                    return;
                }
                let _ = cli.set_auto_clipboard(false).await;
                if hib_epoch.load(Ordering::Acquire) != my_epoch {
                    return;
                }
                let _ = cli.unsubscribe_stream().await;
            });
        } else {
            let seq = kuku_remote_backend::desktop_host::poll_clipboard_seq_probe();
            if seq > 0 {
                self.last_synced_local_clip_seq.store(seq, Ordering::Release);
            }
            self.auto_clipboard_flag
                .store(self.auto_clipboard, Ordering::Release);
            let cli = Arc::clone(&self.client);
            let tid = self.selected_target_id.clone();
            let fps = self.max_fps;
            let codecs = self.codec_pref.codecs();
            let quality = self.quality_preset;
            let yuv444 = self.yuv444_enabled;
            let data_saver = self.data_saver;
            let hybrid_enabled = self.hybrid_gfx_enabled;
            let hybrid_max_kbps = self.hybrid_max_patch_kbps;
            let auto_clip = self.auto_clipboard;
            let target_supports_hybrid_v1 = self
                .targets
                .iter()
                .find(|t| t.id == tid)
                .is_some_and(|t| t.capabilities.media.supports_hybrid_gfx_v1);
            let allow_pure_tile_lite = hybrid_enabled
                && (self.codec_pref == CodecPref::LosslessZlib || !target_supports_hybrid_v1);
            rt.spawn(async move {
                let _rpc_guard = rpc_lock.lock().await;
                if hib_epoch.load(Ordering::Acquire) != my_epoch {
                    return;
                }
                let _ = cli.subscribe_stream_with_codecs(&tid, fps, codecs).await;
                if hib_epoch.load(Ordering::Acquire) != my_epoch {
                    return;
                }
                let max_height_px =
                    crate::ui_remote::stream_quality_max_height_px(quality, data_saver);
                let _ = cli
                    .set_stream_quality_with_saver(
                        &tid,
                        quality,
                        Some(fps),
                        max_height_px,
                        None,
                        Some(true),
                        Some(yuv444 && !data_saver),
                        Some(data_saver),
                    )
                    .await;
                if hib_epoch.load(Ordering::Acquire) != my_epoch {
                    return;
                }
                if hybrid_enabled {
                    let _ = cli
                        .set_hybrid_gfx_mode(
                            &tid,
                            None,
                            true,
                            true,
                            Some(hybrid_max_kbps),
                            allow_pure_tile_lite,
                        )
                        .await;
                    if hib_epoch.load(Ordering::Acquire) != my_epoch {
                        return;
                    }
                }
                let _ = cli.set_auto_clipboard(auto_clip).await;
                if hib_epoch.load(Ordering::Acquire) != my_epoch {
                    return;
                }
                let _ = cli.request_keyframe();
            });
        }
    }

    pub fn shutdown(&self) {
        self.client.set_clipboard_bundle_callback(None);
        let _ = self.stop_tx.send(true);
        self.client.release_held_inputs_now();
        self.client.disconnect();
        self.registry_guard.unregister();
    }
}

pub async fn connect_direct(
    addr: String,
    pin: Option<String>,
    backend: Arc<RemoteAppState>,
    ui_port: Arc<LiteUiPort>,
    tx: UnboundedSender<LiteMsg>,
) -> Result<ActiveRemoteSession, String> {
    let clean_addr = kuku_remote::vault::normalize_direct_endpoint_candidate(&addr)
        .unwrap_or_else(|| addr.trim().to_owned());
    if clean_addr.is_empty() {
        return Err("Host address (IP:port) is required".to_owned());
    }
    kuku_remote_backend::ops::ensure_active_cloud_lease_synced(&backend);
    let clean_pin = pin.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let (tok, uid, lease_opt, piv_client_id) = account_credentials(&backend);
    let client_name = kuku_remote_backend::resolve_local_device_name(&backend.data_dir);
    let os_label = kuku_remote_backend::current_os_label();

    let client = if let Some(ref cid) = piv_client_id {
        KrpRemoteClient::connect_probe_with_handoff(
            &clean_addr,
            None,
            cid,
            &client_name,
            clean_pin.as_deref(),
            tok.as_deref(),
            uid.as_deref(),
            lease_opt.as_ref(),
            true,
            None,
            15,
        )
        .await
        .map_err(|e| e.to_string())?
    } else {
        KrpRemoteClient::connect_with_account(
            &clean_addr,
            &client_name,
            os_label,
            clean_pin.clone(),
            tok,
            uid,
        )
        .await?
    };

    let transport_kind = client.transport_kind;
    let bookmark_pin = (!client.trusted_device_enrolled)
        .then_some(clean_pin.as_deref())
        .flatten()
        .map(str::to_owned);
    let derived_code = kuku_proto::derive_peer_code(&client.host_id);
    let candidates = client.peer_candidate_addrs().to_vec();
    let session = setup_session_after_connect(client, transport_kind, &backend, ui_port, tx).await?;
    kuku_remote_backend::ops::record_connected_host_bookmark_with_candidates(
        &backend,
        &session.host_id,
        &session.host_name,
        &clean_addr,
        Some(&derived_code),
        bookmark_pin.as_deref(),
        session.client.host_identity_pubkey_hex.as_deref(),
        &candidates,
    );
    Ok(session)
}

#[cfg(any(feature = "cloud", test))]
fn is_peer_connect_auth_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("invalid_pin_or_token")
        || lower.contains("auth_locked")
        || lower.contains("manual_rejected")
        || lower.contains("manual_approval_rejected")
        || lower.contains("manual_approval_timeout")
        || lower.contains("remote_control_disabled")
        || lower.contains("host_unconfigured_security")
        || lower.contains("agent_shield_paused")
        || lower.contains("不能远程连接本机自身")
}

#[cfg(any(feature = "cloud", test))]
#[allow(clippy::too_many_arguments)]
pub async fn connect_mesh_node(
    node: MeshNodeSummary,
    pin: Option<String>,
    preferred_official_node_id: Option<String>,
    route_mode_override: Option<kuku_remote::p2p_config::ConnectionRouteMode>,
    preferred_direct_addr: Option<String>,
    backend: Arc<RemoteAppState>,
    ui_port: Arc<LiteUiPort>,
    tx: UnboundedSender<LiteMsg>,
) -> Result<ActiveRemoteSession, String> {
    kuku_remote_backend::ops::ensure_active_cloud_lease_synced(&backend);
    let clean_pin = pin.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let clean_official = preferred_official_node_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let (cloud_url, tok, uid) = {
        let g = backend
            .account
            .read()
            .map_err(|_| "account lock poisoned".to_owned())?;
        (
            g.cloud_url.clone(),
            g.access_token.clone(),
            g.lease.as_ref().map(|l| l.user_id.clone()),
        )
    };
    #[cfg(feature = "cloud")]
    let cloud_client = cloud_url.as_deref().map(CloudClient::new);
    #[cfg(not(feature = "cloud"))]
    let _ = (&cloud_url, &tok);
    let self_device_id = effective_local_device_id(&backend);
    let self_name = kuku_remote_backend::resolve_local_device_name(&backend.data_dir);
    let self_os = kuku_remote_backend::current_os_label();
    let preferred_sh = kuku_remote_backend::ops::resolve_preferred_self_hosted_relay(&backend, None);
    #[cfg(feature = "cloud")]
    let effective_uid = if cloud_client.is_none() {
        uid.or_else(|| {
            preferred_sh
                .as_ref()
                .map(|sh| kuku_proto::private_node_scope_id(sh.access_token.as_deref()))
        })
    } else {
        uid
    };
    #[cfg(not(feature = "cloud"))]
    let effective_uid = uid.or_else(|| {
        preferred_sh
            .as_ref()
            .map(|sh| kuku_proto::private_node_scope_id(sh.access_token.as_deref()))
    });

    let allow_overlay = !backend.is_lan_only_mode() || backend.is_lan_allow_overlay_mesh();
    let mut effective_node = node.clone();
    let mut explicit_custom_addrs: Vec<String> = Vec::new();
    let push_node_addr = |dest: &mut Vec<String>, raw: &str| {
        let Some(norm) = kuku_remote::vault::normalize_direct_endpoint_candidate(raw) else {
            return;
        };
        if !dest.iter().any(|a| a.eq_ignore_ascii_case(&norm)) {
            dest.push(norm);
        }
    };
    if let Ok(bms) = backend.bookmarks.read()
        && let Some(bm) = bms.iter().find(|b| b.host_id == effective_node.device_id)
    {
        if !bm.addr.trim().is_empty() {
            explicit_custom_addrs.push(bm.addr.trim().to_owned());
        }
        push_node_addr(&mut effective_node.lan_addrs, &bm.addr);
        for ep in &bm.endpoints {
            if !ep.addr.trim().is_empty() {
                explicit_custom_addrs.push(ep.addr.trim().to_owned());
            }
            push_node_addr(&mut effective_node.lan_addrs, &ep.addr);
        }
    }
    for cached in kuku_remote_backend::ops::load_cached_mesh_peers(&backend) {
        if cached.device_id == effective_node.device_id {
            for addr in &cached.lan_addrs {
                push_node_addr(&mut effective_node.lan_addrs, addr);
            }
        }
    }
    if !effective_node.online {
        let mut hints = kuku_remote_backend::ops::collect_known_lan_unicast_hints(&backend);
        for a in &effective_node.lan_addrs {
            if !hints.contains(a) {
                hints.push(a.clone());
            }
        }
        let lan_peers =
            kuku_remote::discovery::scan_lan_peers_with_hints_excluding_self_with_policy(
                kuku_proto::DEFAULT_DISCOVERY_UDP_PORT,
                350,
                &hints,
                Some(&backend.device_id),
                allow_overlay,
            )
            .await;
        for p in lan_peers {
            if p.beacon.host_id == effective_node.device_id {
                push_node_addr(&mut effective_node.lan_addrs, &p.addr);
                for cand in &p.beacon.candidate_addrs {
                    push_node_addr(&mut effective_node.lan_addrs, cand);
                }
            }
        }
    }
    if !allow_overlay {
        effective_node
            .lan_addrs
            .retain(|a| !kuku_remote::is_overlay_peer_desc(a));
    }

    let effective_pinned_addr =
        if route_mode_override == Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay) {
            None
        } else {
            preferred_direct_addr
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
    if let Some(ref addr) = effective_pinned_addr {
        explicit_custom_addrs.push(addr.clone());
    }

    let (client, transport_kind) = {
        #[cfg(feature = "cloud")]
        let res = kuku_remote::with_pinned_direct_addr(
            effective_pinned_addr.clone(),
            kuku_remote::with_explicit_custom_direct_addrs(
                explicit_custom_addrs.clone(),
                smart_connect_mesh_node_with_options(
                    cloud_client.as_ref(),
                    tok.as_deref(),
                    effective_uid.as_deref(),
                    &self_device_id,
                    &self_name,
                    self_os,
                    &effective_node,
                    clean_pin.clone(),
                    preferred_sh.as_ref(),
                    clean_official.as_deref(),
                    false,
                    route_mode_override,
                    None,
                ),
            ),
        )
        .await;
        #[cfg(not(feature = "cloud"))]
        let res = {
            let _ = &clean_official;
            kuku_remote::with_pinned_direct_addr(
                effective_pinned_addr.clone(),
                kuku_remote::with_explicit_custom_direct_addrs(
                    explicit_custom_addrs.clone(),
                    smart_connect_local_peer(
                        effective_uid.as_deref(),
                        &self_device_id,
                        &self_name,
                        self_os,
                        &effective_node,
                        clean_pin.clone(),
                        preferred_sh.as_ref(),
                        route_mode_override,
                        None,
                    ),
                ),
            )
            .await
        };
        let mapped_res = match res {
            Ok(pair) => Ok(pair),
            Err(err)
                if !effective_node.online
                    && !effective_node.lan_addrs.is_empty()
                    && !is_peer_connect_auth_error(&err)
                    && !err.contains("pin_or_token_required")
                    && !err.contains("AUTH_HOST_KEY_MISMATCH")
                    && !err.contains("self_connection_forbidden")
                    && !err.contains(SELF_HOSTED_FALLBACK_CONSENT_PREFIX)
                    && !err.contains(kuku_remote::PINNED_DIRECT_FAILED_PREFIX) =>
            {
                kuku_remote::cloud::probe_lan_only_direct_mesh_node(
                    effective_uid.as_deref(),
                    &self_device_id,
                    &self_name,
                    self_os,
                    &effective_node,
                    clean_pin.clone(),
                )
                .await
                .map(|c| (c, TransportPathKind::DirectP2p))
                .or(Err(err))
            }
            Err(err) => Err(err),
        };
        mapped_res.map_err(|err| {
            if let Some(rest) = err.strip_prefix(SELF_HOSTED_FALLBACK_CONSENT_PREFIX) {
                let mut parts = rest.trim_start_matches('|').splitn(2, '|');
                let sh_label = parts.next().unwrap_or("Self-Hosted Relay");
                let detail = parts.next().unwrap_or("unavailable");
                format!(
                    "Self-hosted relay '{sh_label}' failed ({detail}). Switch the relay selector to Official Relay if you want to route via official nodes."
                )
            } else {
                err
            }
        })?
    };

    let derived_code = kuku_proto::derive_peer_code(&client.host_id);
    let bm_addr = if transport_kind == TransportPathKind::DirectP2p
        && !client.addr.trim().is_empty()
        && !client.addr.starts_with("ws")
        && !client.addr.starts_with("peer:")
    {
        client.addr.clone()
    } else {
        format!("peer:{derived_code}")
    };
    let bookmark_pin = (!client.trusted_device_enrolled)
        .then_some(clean_pin.as_deref())
        .flatten()
        .map(str::to_owned);
    let mut candidates = client.peer_candidate_addrs().to_vec();
    if transport_kind == TransportPathKind::DirectP2p
        && let Some(direct_norm) =
            kuku_remote::vault::normalize_direct_endpoint_candidate(&client.addr)
        && !candidates.iter().any(|c| c.eq_ignore_ascii_case(&direct_norm))
    {
        candidates.push(direct_norm);
    }
    let mut session =
        setup_session_after_connect(client, transport_kind, &backend, ui_port, tx).await?;
    session.source_node = Some(node);
    kuku_remote_backend::ops::record_connected_host_bookmark_with_candidates(
        &backend,
        &session.host_id,
        &session.host_name,
        &bm_addr,
        Some(&derived_code),
        bookmark_pin.as_deref(),
        session.client.host_identity_pubkey_hex.as_deref(),
        &candidates,
    );
    Ok(session)
}

pub async fn connect_self_hosted_peer(
    relay: SelfHostedRelayNode,
    peer_code_or_room: String,
    pin: Option<String>,
    backend: Arc<RemoteAppState>,
    ui_port: Arc<LiteUiPort>,
    tx: UnboundedSender<LiteMsg>,
) -> Result<ActiveRemoteSession, String> {
    let clean_code = peer_code_or_room.trim().to_owned();
    if clean_code.is_empty() {
        return Err("Peer code or host ID is required".to_owned());
    }
    kuku_remote_backend::ops::ensure_active_cloud_lease_synced(&backend);
    let clean_pin = pin.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let self_device_id = effective_local_device_id(&backend);
    let self_name = kuku_remote_backend::resolve_local_device_name(&backend.data_dir);
    let self_os = kuku_remote_backend::current_os_label();

    let (client, transport_kind) = smart_connect_self_hosted_peer_with_mode(
        &relay.ws_url,
        &clean_code,
        relay.access_token.as_deref(),
        relay.server_pubkey_hex.as_deref(),
        relay.connection_mode.as_deref(),
        &self_device_id,
        &self_name,
        self_os,
        clean_pin.clone(),
    )
    .await?;

    let norm_code = kuku_proto::normalize_peer_code(&clean_code);
    let effective_code = if norm_code.len() == 9 && norm_code.chars().all(|c| c.is_ascii_digit()) {
        norm_code
    } else {
        kuku_proto::derive_peer_code(&client.host_id)
    };
    let bm_addr = if transport_kind == TransportPathKind::DirectP2p
        && !client.addr.trim().is_empty()
        && !client.addr.starts_with("ws")
        && !client.addr.starts_with("peer:")
    {
        client.addr.clone()
    } else {
        format!("peer:{effective_code}")
    };
    let bookmark_pin = (!client.trusted_device_enrolled)
        .then_some(clean_pin.as_deref())
        .flatten()
        .map(str::to_owned);
    let mut candidates = client.peer_candidate_addrs().to_vec();
    if transport_kind == TransportPathKind::DirectP2p
        && let Some(direct_norm) =
            kuku_remote::vault::normalize_direct_endpoint_candidate(&client.addr)
        && !candidates.iter().any(|c| c.eq_ignore_ascii_case(&direct_norm))
    {
        candidates.push(direct_norm);
    }
    let session =
        setup_session_after_connect(client, transport_kind, &backend, ui_port, tx).await?;
    kuku_remote_backend::ops::record_connected_host_bookmark_with_candidates(
        &backend,
        &session.host_id,
        &session.host_name,
        &bm_addr,
        Some(&effective_code),
        bookmark_pin.as_deref(),
        session.client.host_identity_pubkey_hex.as_deref(),
        &candidates,
    );
    Ok(session)
}

pub fn is_kcremote_host_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() > "kcremote-".len()
        && trimmed
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("kcremote-"))
        && !trimmed.contains('.')
        && !trimmed.contains(':')
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Splits user-entered Peer ID / Host ID into `(cloud_lookup_id, relay_lookup_code)`.
/// Preserves `kcremote-*` Host IDs verbatim (with hyphens) for Official Cloud resolution
/// while deriving the 9-digit Peer Code for self-hosted relay and LAN lookup.
pub fn resolve_peer_lookup_targets(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_kcremote_host_id(trimmed) {
        Some((trimmed.to_owned(), kuku_proto::derive_peer_code(trimmed)))
    } else {
        let clean = kuku_proto::normalize_peer_code(trimmed);
        if clean.is_empty() {
            None
        } else {
            Some((clean.clone(), clean))
        }
    }
}

/// Returns `true` when quick-connect direct input is a 9-digit Peer Code or `kcremote-*` Host ID
/// (without `:` or `.`) that should route through `connect_by_peer_id`.
pub fn is_quick_connect_peer_input(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(':') || trimmed.contains('.') {
        return false;
    }
    if is_kcremote_host_id(trimmed) {
        return true;
    }
    let compact = kuku_proto::normalize_peer_code(trimmed);
    compact.len() == 9 && compact.bytes().all(|b| b.is_ascii_digit())
}

pub async fn connect_quick_peer_id(
    peer_code_or_host_id: String,
    pin: Option<String>,
    preferred_official_node_id: Option<String>,
    backend: Arc<RemoteAppState>,
    ui_port: Arc<LiteUiPort>,
    tx: UnboundedSender<LiteMsg>,
) -> Result<ActiveRemoteSession, String> {
    let bm = kuku_remote::SavedHostBookmark::default();
    connect_by_peer_id(
        &bm,
        &peer_code_or_host_id,
        pin,
        preferred_official_node_id,
        backend,
        ui_port,
        tx,
    )
    .await
}

pub async fn connect_by_peer_id(
    bm: &kuku_remote::SavedHostBookmark,
    peer_code: &str,
    pin: Option<String>,
    preferred_official_node_id: Option<String>,
    backend: Arc<RemoteAppState>,
    ui_port: Arc<LiteUiPort>,
    tx: UnboundedSender<LiteMsg>,
) -> Result<ActiveRemoteSession, String> {
    let Some((cloud_lookup_id, relay_lookup_code)) = resolve_peer_lookup_targets(peer_code) else {
        return Err("Peer ID is empty".to_owned());
    };
    let is_host_id = is_kcremote_host_id(&cloud_lookup_id);
    let allow_overlay = !backend.is_lan_only_mode() || backend.is_lan_allow_overlay_mesh();

    let (cloud_url, tok) = backend
        .account
        .read()
        .map(|g| (g.cloud_url.clone(), g.access_token.clone()))
        .unwrap_or((None, None));
    #[allow(unused_mut)]
    let mut cloud_err: Option<String> = None;
    #[cfg(not(feature = "cloud"))]
    let _ = (&cloud_url, &tok, &preferred_official_node_id);
    #[cfg(feature = "cloud")]
    if let (Some(c_url), Some(c_tok)) = (
        cloud_url.filter(|s| !s.trim().is_empty()),
        tok.filter(|s| !s.trim().is_empty()),
    ) {
        let cached_live_match = kuku_remote_backend::ops::live_cloud_mesh_nodes_snapshot(&backend)
            .and_then(|nodes| {
                nodes.into_iter().find(|n| {
                    (n.online || !n.lan_addrs.is_empty())
                        && (n.device_id.eq_ignore_ascii_case(&cloud_lookup_id)
                            || (!relay_lookup_code.is_empty()
                                && kuku_proto::derive_peer_code(&n.device_id) == relay_lookup_code))
                })
            });
        if let Some(matched) = cached_live_match {
            match connect_mesh_node(
                matched,
                pin.clone(),
                preferred_official_node_id.clone(),
                None,
                None,
                Arc::clone(&backend),
                Arc::clone(&ui_port),
                tx.clone(),
            )
            .await
            {
                Ok(ok) => return Ok(ok),
                Err(cache_err) => {
                    let low = cache_err.to_ascii_lowercase();
                    let is_auth_or_cancel = low.contains("pin")
                        || low.contains("password")
                        || low.contains("auth")
                        || low.contains("totp")
                        || low.contains("rejected")
                        || low.contains("cancel")
                        || low.contains("host_key_changed")
                        || low.contains("密码")
                        || low.contains("安全码")
                        || low.contains("拒绝");
                    if is_auth_or_cancel {
                        return Err(cache_err);
                    }
                }
            }
        }
        let cloud_client = CloudClient::new(&c_url);
        match cloud_client.resolve_mesh_peer(&c_tok, &cloud_lookup_id).await {
            Ok(matched) => {
                return connect_mesh_node(
                    matched,
                    pin,
                    preferred_official_node_id,
                    None,
                    None,
                    backend,
                    ui_port,
                    tx,
                )
                .await;
            }
            Err(err) => {
                cloud_err = Some(err);
            }
        }
    }

    if let Some(relay) =
        kuku_remote_backend::ops::resolve_preferred_self_hosted_relay(&backend, None).or_else(
            || {
                kuku_remote_backend::ops::list_self_hosted_relays(&backend)
                    .into_iter()
                    .next()
            },
        )
    {
        return connect_self_hosted_peer(relay, relay_lookup_code, pin, backend, ui_port, tx).await;
    }

    let mut hints = kuku_remote_backend::ops::collect_known_lan_unicast_hints(&backend);
    if let Some(norm) = kuku_remote::vault::normalize_direct_endpoint_candidate(&bm.addr)
        && !hints.iter().any(|h| h.eq_ignore_ascii_case(&norm))
    {
        hints.push(norm);
    }
    let exclude_self = backend.device_id.clone();
    let lan_peers = kuku_remote::discovery::scan_lan_peers_with_hints_excluding_self_with_policy(
        kuku_proto::DEFAULT_DISCOVERY_UDP_PORT,
        600,
        &hints,
        Some(&exclude_self),
        allow_overlay,
    )
    .await;
    let host_id_hint = bm.host_id.trim();
    if let Some(p) = lan_peers.into_iter().find(|p| {
        kuku_proto::derive_peer_code(&p.beacon.host_id) == relay_lookup_code
            || (is_host_id && p.beacon.host_id.eq_ignore_ascii_case(&cloud_lookup_id))
            || (!host_id_hint.is_empty() && p.beacon.host_id == host_id_hint)
    }) {
        return connect_direct(p.addr, pin, backend, ui_port, tx).await;
    }

    if let Some(err) = cloud_err {
        return Err(err);
    }
    Err("No signed-in cloud account, self-hosted relay, or LAN peer found for this Peer ID".to_owned())
}

pub async fn connect_bookmark(
    bm: kuku_remote::SavedHostBookmark,
    preferred_official_node_id: Option<String>,
    backend: Arc<RemoteAppState>,
    ui_port: Arc<LiteUiPort>,
    tx: UnboundedSender<LiteMsg>,
) -> Result<ActiveRemoteSession, String> {
    let pin = bm
        .security_pin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let peer_code = bm
        .peer_code
        .as_deref()
        .map(kuku_proto::normalize_peer_code)
        .filter(|c| !c.is_empty())
        .or_else(|| {
            bm.addr
                .trim()
                .strip_prefix("peer:")
                .and_then(|raw| resolve_peer_lookup_targets(raw).map(|(cloud_id, _)| cloud_id))
        })
        .or_else(|| {
            let hid = bm.host_id.trim();
            (!hid.is_empty() && !hid.starts_with("direct-") && !hid.starts_with("peer-"))
                .then(|| kuku_proto::derive_peer_code(hid))
        });

    let clean_addr = bm.addr.trim();
    let mut direct_candidates: Vec<String> = Vec::new();
    let mut push_direct = |raw: &str| {
        let Some(norm) = kuku_remote::vault::normalize_direct_endpoint_candidate(raw) else {
            return;
        };
        if !direct_candidates.iter().any(|c| c.eq_ignore_ascii_case(&norm)) {
            direct_candidates.push(norm);
        }
    };
    if !clean_addr.starts_with("peer:") && !clean_addr.is_empty() {
        push_direct(clean_addr);
    }
    let mut sorted_eps = bm.endpoints.clone();
    sorted_eps.sort_by_key(|ep| std::cmp::Reverse(ep.last_ok_ms));
    for ep in &sorted_eps {
        push_direct(&ep.addr);
    }

    if direct_candidates.is_empty() {
        let code = peer_code.ok_or_else(|| "Bookmark has no Peer ID or address".to_owned())?;
        return connect_by_peer_id(
            &bm,
            &code,
            pin,
            preferred_official_node_id,
            backend,
            ui_port,
            tx,
        )
        .await;
    }

    let mut last_direct_err: Option<String> = None;
    for cand in &direct_candidates {
        match connect_direct(
            cand.clone(),
            pin.clone(),
            Arc::clone(&backend),
            Arc::clone(&ui_port),
            tx.clone(),
        )
        .await
        {
            Ok(session) => return Ok(session),
            Err(err) => {
                last_direct_err = Some(err);
            }
        }
    }

    let direct_err = last_direct_err.unwrap_or_else(|| "direct connect failed".to_owned());
    if let Some(code) = peer_code {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "lite.remote",
            &format!(
                "bookmark direct connect to {clean_addr} failed ({direct_err}); falling back to peer_code={code}"
            ),
        );
        match connect_by_peer_id(
            &bm,
            &code,
            pin,
            preferred_official_node_id,
            backend,
            ui_port,
            tx,
        )
        .await
        {
            Ok(session) => Ok(session),
            Err(peer_err) => Err(format!("{direct_err} (Peer ID fallback: {peer_err})")),
        }
    } else {
        Err(direct_err)
    }
}

async fn setup_session_after_connect(
    client: Arc<KrpRemoteClient>,
    transport_kind: TransportPathKind,
    backend: &Arc<RemoteAppState>,
    ui_port: Arc<LiteUiPort>,
    tx: UnboundedSender<LiteMsg>,
) -> Result<ActiveRemoteSession, String> {
    let host_id = client.host_id.clone();
    if let Ok(mut g) = backend.clients.lock() {
        g.insert(host_id.clone(), Arc::clone(&client));
    }
    let registry_guard = Arc::new(ClientRegistryGuard {
        clients: Arc::clone(&backend.clients),
        host_id,
        client: Arc::clone(&client),
    });

    let saved_prefs =
        crate::host_display_prefs::load_lite_host_display_prefs(&backend.data_dir, &client.host_id);
    let targets = client
        .targets
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let selected_target_id = saved_prefs
        .as_ref()
        .and_then(|p| p.selected_target_id.as_deref())
        .filter(|saved_id| targets.iter().any(|t| t.id == *saved_id))
        .map(ToOwned::to_owned)
        .or_else(|| targets.first().map(|t| t.id.clone()))
        .unwrap_or_else(|| "host-desktop".to_owned());
    let display_resolution_scope =
        if crate::host_display_prefs::load_lite_preferred_display_scope_on_connect(&backend.data_dir)
        {
            crate::host_display_prefs::LiteDisplayScope::OnConnect
        } else {
            crate::host_display_prefs::LiteDisplayScope::SessionOnly
        };
    let quality_preset = saved_prefs
        .as_ref()
        .map(|p| crate::host_display_prefs::quality_preset_from_key(&p.quality_preset))
        .unwrap_or(StreamQualityPreset::Auto);
    let codec_pref = saved_prefs
        .as_ref()
        .map(|p| crate::host_display_prefs::codec_pref_from_key(&p.codec_pref))
        .unwrap_or(CodecPref::AutoH264);
    let max_fps = saved_prefs
        .as_ref()
        .map(|p| p.max_fps.clamp(15, 240))
        .unwrap_or(60u32);
    let scale_mode = saved_prefs
        .as_ref()
        .map(|p| crate::host_display_prefs::scale_mode_from_key(&p.scale_mode))
        .unwrap_or(ScaleMode::Fit);
    let yuv444_enabled = saved_prefs.as_ref().is_some_and(|p| p.yuv444_enabled);
    let data_saver = saved_prefs.as_ref().is_some_and(|p| p.data_saver);
    let max_height_px = crate::ui_remote::stream_quality_max_height_px(quality_preset, data_saver);

    client
        .subscribe_stream_with_codecs(&selected_target_id, max_fps, codec_pref.codecs())
        .await?;
    // Pure single-threaded CPU OpenH264 software decoder (`kuku-lite-vdec`): cap default `Auto`
    // short edge at `1440p` (2K QHD; 1080p/2K monitors remain 1:1 native) so connecting to a
    // 4K/5K Retina host on LAN/Private Cloud never saturates legacy Win7 / Kylin ARM64 CPUs with
    // 80–100 Mbps 4K CABAC software decode; selecting `Ultra` or `Original` in Lite HUD unlocks 4K+.
    let _ = client
        .set_stream_quality_with_saver(
            &selected_target_id,
            quality_preset,
            Some(max_fps),
            max_height_px,
            None,
            Some(true),
            Some(yuv444_enabled && !data_saver),
            Some(data_saver),
        )
        .await;
    if let Some(ref p) = saved_prefs
        && let (Some(w), Some(h)) = (p.display_res_width, p.display_res_height)
        && w > 0
        && h > 0
    {
        let _ = client
            .set_display_resolution_with_options(
                &selected_target_id,
                w,
                h,
                p.display_res_hi_dpi,
                false,
                p.display_res_scale_percent,
            )
            .await;
    }
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "lite.video",
        &format!(
            "stream subscribed host={} target={} quality={:?} fps={max_fps} restored={}",
            client.host_id,
            selected_target_id,
            quality_preset,
            saved_prefs.is_some()
        ),
    );

    let video_buf = Arc::new(RemoteVideoBuffer::new());
    let (stop_tx, stop_rx) = watch::channel(false);

    let ui_prefs = kuku_remote_backend::ops::get_ui_preferences(backend);
    let hybrid_gfx_enabled = ui_prefs.experimental_hybrid_gfx;
    let hybrid_max_patch_kbps = ui_prefs.hybrid_gfx_max_patch_kbps.clamp(512, 80_000);
    let target_supports_hybrid_v1 = targets
        .iter()
        .find(|t| t.id == selected_target_id)
        .is_some_and(|t| t.capabilities.media.supports_hybrid_gfx_v1);
    let allow_pure_tile_lite = codec_pref == CodecPref::LosslessZlib || !target_supports_hybrid_v1;
    let mut live_hybrid_mode = kuku_proto::HybridGfxPipelineMode::ClassicVideo;
    if hybrid_gfx_enabled
        && let Ok((mode, reason)) = client
            .set_hybrid_gfx_mode(
                &selected_target_id,
                None,
                true,
                true,
                Some(hybrid_max_patch_kbps),
                allow_pure_tile_lite,
            )
            .await
    {
        kuku_proto::record_diag(
            if mode == kuku_proto::HybridGfxPipelineMode::ClassicVideo {
                kuku_proto::DiagLevel::Warn
            } else {
                kuku_proto::DiagLevel::Info
            },
            "lite.gfx",
            &format!(
                "negotiated host={} target={} allow_pure={} max_kbps={} active={:?} reason={:?}",
                client.host_id,
                selected_target_id,
                allow_pure_tile_lite,
                hybrid_max_patch_kbps,
                mode,
                reason
            ),
        );
        live_hybrid_mode = mode;
    }
    video_buf.set_hybrid_active(live_hybrid_mode != kuku_proto::HybridGfxPipelineMode::ClassicVideo);

    let use_local_ime = default_use_local_ime_for_host_platform(&client.host_platform);
    let auto_clipboard_flag = Arc::new(AtomicBool::new(true));
    let initial_clip_seq = kuku_remote_backend::desktop_host::poll_clipboard_seq_probe();
    let last_synced_local_clip_seq = Arc::new(AtomicU64::new(initial_clip_seq));
    let last_remote_written_clip_seq = Arc::new(AtomicU64::new(0));
    let clip_sync_lock = Arc::new(tokio::sync::Mutex::new(()));
    {
        let cb_enabled = Arc::clone(&auto_clipboard_flag);
        let cb_last_remote = Arc::clone(&last_remote_written_clip_seq);
        let cb_last_synced = Arc::clone(&last_synced_local_clip_seq);
        let cb_clip_lock = Arc::clone(&clip_sync_lock);
        client.set_clipboard_bundle_callback(Some(Arc::new(move |bundle| {
            if !cb_enabled.load(Ordering::Acquire) {
                return;
            }
            let enabled = Arc::clone(&cb_enabled);
            let lr = Arc::clone(&cb_last_remote);
            let ls = Arc::clone(&cb_last_synced);
            let cl = Arc::clone(&cb_clip_lock);
            drop(kuku_remote_backend::spawn_bg(async move {
                let _clip_guard = cl.lock().await;
                if !enabled.load(Ordering::Acquire) {
                    return;
                }
                let enabled_blk = Arc::clone(&enabled);
                let _ = tokio::task::spawn_blocking(move || {
                    if !enabled_blk.load(Ordering::Acquire) {
                        return;
                    }
                    let wrote = if let Some(ref b64) = bundle.image_png_base64
                        && !b64.trim().is_empty()
                        && let Some(png) = kuku_remote::ws::base64_decode(b64.trim())
                        && png.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES
                    {
                        kuku_remote_backend::desktop_host::write_local_clipboard_image(&png).is_ok()
                    } else if !bundle.text.is_empty() {
                        kuku_remote_backend::desktop_host::set_clipboard(&bundle.text).is_ok()
                    } else {
                        false
                    };
                    if wrote {
                        let new_seq = kuku_remote_backend::desktop_host::poll_clipboard_seq_probe();
                        if new_seq > 0 {
                            lr.store(new_seq, Ordering::Release);
                            ls.store(new_seq, Ordering::Release);
                        }
                    }
                })
                .await;
            }));
        })));
        let _ = client.set_auto_clipboard(true).await;
    }
    let host_plat_lower = client.host_platform.to_ascii_lowercase();
    let virtual_display_hidpi =
        host_plat_lower.contains("mac") || host_plat_lower.contains("darwin");
    let session = ActiveRemoteSession {
        session_uid: NEXT_SESSION_UID.fetch_add(1, Ordering::Relaxed),
        host_id: client.host_id.clone(),
        host_name: if client.host_name.is_empty() {
            client.host_id.clone()
        } else {
            client.host_name.clone()
        },
        host_platform: client.host_platform.clone(),
        addr: client.addr.clone(),
        source_node: None,
        transport_kind,
        targets,
        selected_target_id,
        client,
        video_buf,
        stop_tx,
        registry_guard,
        codec_pref,
        quality_preset,
        max_fps,
        scale_mode,
        manual_rotation_deg: 0,
        last_frame_landscape: None,
        yuv444_enabled,
        live_yuv444: false,
        data_saver,
        hybrid_gfx_enabled,
        live_hybrid_mode,
        hybrid_max_patch_kbps,
        display_modes: None,
        display_modes_target_id: String::new(),
        display_modes_loading: false,
        display_modes_applying: false,
        display_resolution_scope,
        virtual_display_busy: false,
        virtual_display_hidpi,
        first_click_logged: false,
        first_key_logged: false,
        first_ack_logged: false,
        prev_command_held: false,
        prev_shift_held: false,
        use_local_ime,
        auto_clipboard: true,
        auto_clipboard_flag,
        hibernated_flag: Arc::new(AtomicBool::new(false)),
        hibernation_epoch: Arc::new(AtomicU64::new(0)),
        hibernation_rpc_lock: Arc::new(tokio::sync::Mutex::new(())),
        last_synced_local_clip_seq,
        last_remote_written_clip_seq,
        clip_sync_lock,
        prev_window_focused: false,
        capture_system_shortcuts: true,
        last_click_local_pos: None,
        last_input_ack_gen: 0,
        last_input_reject_note: None,
        rotated_frame_cache: None,
    };

    spawn_video_pump(&session, stop_rx, ui_port, tx);
    Ok(session)
}

fn effective_local_device_id(backend: &RemoteAppState) -> String {
    if let Ok(acc) = backend.account.read()
        && acc.signed_in
        && acc.trust_mode == "piv_portable"
        && !acc.device_id.trim().is_empty()
    {
        return acc.device_id.trim().to_owned();
    }
    backend.device_id.clone()
}

type DirectAccountCredentials = (
    Option<String>,
    Option<String>,
    Option<kuku_proto::DeviceMeshLease>,
    Option<String>,
);

fn account_credentials(backend: &RemoteAppState) -> DirectAccountCredentials {
    backend
        .account
        .read()
        .map(|g| {
            let piv_client_id = (g.signed_in
                && g.trust_mode == "piv_portable"
                && !g.device_id.trim().is_empty())
            .then(|| g.device_id.trim().to_owned());
            (
                g.access_token.clone(),
                g.lease.as_ref().map(|l| l.user_id.clone()),
                g.lease.clone(),
                piv_client_id,
            )
        })
        .unwrap_or((None, None, None, None))
}

enum DecodeJob {
    H264 {
        hib_epoch: u64,
        seq: u32,
        is_keyframe: bool,
        annex_b: Arc<Vec<u8>>,
        hybrid_mask: Option<(u8, Vec<u8>)>,
        reset_decoder: bool,
        is_yuv444_dual: bool,
    },
    TilePatch {
        hib_epoch: u64,
        pkt: Arc<Vec<u8>>,
        reset_decoder: bool,
    },
    Raw {
        hib_epoch: u64,
        frame: kuku_remote::DecodedRemoteFrame,
    },
}

fn spawn_video_pump(
    session: &ActiveRemoteSession,
    mut stop_rx: watch::Receiver<bool>,
    ui_port: Arc<LiteUiPort>,
    tx: UnboundedSender<LiteMsg>,
) {
    let client = Arc::clone(&session.client);
    let video_buf = Arc::clone(&session.video_buf);
    let host_id = session.host_id.clone();

    // Bounded sync_channel(16): preserves contiguous H.264 P-frame sequences while capping decode backlog.
    let (dec_tx, dec_rx) = std::sync::mpsc::sync_channel::<DecodeJob>(16);
    let dec_buf = Arc::clone(&video_buf);
    let dec_ui_port = Arc::clone(&ui_port);
    let dec_client = Arc::clone(&client);
    let dec_ready = Arc::new(tokio::sync::Notify::new());
    let dec_ready_worker = Arc::clone(&dec_ready);
    let dec_host_id = host_id.clone();
    let dec_target_id = session.selected_target_id.clone();
    let pump_target_id = session.selected_target_id.clone();
    let dec_hibernated = Arc::clone(&session.hibernated_flag);
    let dec_hib_epoch = Arc::clone(&session.hibernation_epoch);
    let pump_hibernated = Arc::clone(&session.hibernated_flag);
    let pump_hib_epoch = Arc::clone(&session.hibernation_epoch);
    let pump_auto_clip = Arc::clone(&session.auto_clipboard_flag);
    let pump_last_synced_clip = Arc::clone(&session.last_synced_local_clip_seq);
    let pump_last_remote_clip = Arc::clone(&session.last_remote_written_clip_seq);
    let pump_clip_lock = Arc::clone(&session.clip_sync_lock);
    let mut last_clip_poll = Instant::now();
    std::thread::Builder::new()
        .name("kuku-lite-vdec".to_owned())
        .spawn(move || {
            let mut decoder = SoftwareVideoDecoder::new();
            let mut tile_history_cache = kuku_remote::gfx_hybrid::KukuTileHistoryCache::new();
            let mut first_h264_logged = false;
            let mut first_raw_logged = false;
            let mut last_dims: Option<(u32, u32)> = None;
            let mut last_err_diag = Instant::now() - Duration::from_secs(10);
            let mut last_pli_req = Instant::now() - Duration::from_secs(10);
            let mut consecutive_h264_errs: u32 = 0;
            let mut consecutive_h264_none: u32 = 0;
            let is_stale_job = |job_epoch: u64| {
                dec_hibernated.load(Ordering::Acquire)
                    || dec_hib_epoch.load(Ordering::Acquire) != job_epoch
            };
            while let Ok(job) = dec_rx.recv() {
                let job_epoch = match &job {
                    DecodeJob::H264 { hib_epoch, .. }
                    | DecodeJob::TilePatch { hib_epoch, .. }
                    | DecodeJob::Raw { hib_epoch, .. } => *hib_epoch,
                };
                if is_stale_job(job_epoch) {
                    dec_ready_worker.notify_one();
                    continue;
                }
                let t0 = Instant::now();
                match job {
                    DecodeJob::H264 {
                        hib_epoch,
                        seq,
                        is_keyframe,
                        annex_b,
                        hybrid_mask,
                        reset_decoder,
                        is_yuv444_dual,
                    } => {
                        if reset_decoder {
                            decoder.reset();
                            tile_history_cache.clear();
                            consecutive_h264_errs = 0;
                            consecutive_h264_none = 0;
                        }
                        let decode_res = if is_yuv444_dual {
                            decoder.decode_h264_yuv444_dual(&annex_b, 0)
                        } else {
                            decoder.decode_h264_annex_b(&annex_b, 0)
                        };
                        match decode_res {
                            Ok(Some(frame)) => {
                                consecutive_h264_errs = 0;
                                consecutive_h264_none = 0;
                                let render_delay_ms =
                                    t0.elapsed().as_millis().min(u16::MAX as u128) as u16;
                                let dims = (frame.width, frame.height);
                                let mask_ref = hybrid_mask
                                    .as_ref()
                                    .map(|(gc, bm)| (*gc, bm.as_slice()));
                                let composited = decoder.composite_hybrid_video_frame(
                                    frame,
                                    seq,
                                    is_keyframe,
                                    reset_decoder,
                                    dec_buf.is_hybrid_active(),
                                    mask_ref,
                                );
                                if is_stale_job(hib_epoch) {
                                    dec_ready_worker.notify_one();
                                    continue;
                                }
                                dec_buf.set_hybrid_telemetry(
                                    decoder.sharp_coverage_pct(),
                                    decoder.last_tile_decode_us(),
                                );
                                if !first_h264_logged || last_dims != Some(dims) {
                                    first_h264_logged = true;
                                    last_dims = Some(dims);
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Info,
                                        "lite.video",
                                        &format!(
                                            "decoded frame host={} seq={seq} size={}x{} codec={} decode_ms={render_delay_ms}",
                                            dec_host_id, composited.width, composited.height, composited.codec_label
                                        ),
                                    );
                                }
                                dec_buf.publish(composited);
                                dec_ui_port.wake();
                                let _ = dec_client.send_video_ack(VideoFrameAck {
                                    acked_seq: seq,
                                    flags: 0,
                                    render_delay_ms,
                                    ..Default::default()
                                });
                            }
                            Ok(None) => {
                                if is_stale_job(hib_epoch) {
                                    dec_ready_worker.notify_one();
                                    continue;
                                }
                                consecutive_h264_none = consecutive_h264_none.saturating_add(1);
                                let _ = dec_client.send_video_ack(VideoFrameAck {
                                    acked_seq: seq,
                                    flags: 0,
                                    render_delay_ms: 0,
                                    ..Default::default()
                                });
                                if consecutive_h264_none == 6 {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "lite.video",
                                        &format!(
                                            "h264 decoder returned None 6x in a row host={} seq={seq} bytes={}; requesting keyframe",
                                            dec_host_id,
                                            annex_b.len()
                                        ),
                                    );
                                }
                                if consecutive_h264_none >= 6
                                    && last_pli_req.elapsed() >= Duration::from_millis(500)
                                {
                                    let _ = dec_client.request_keyframe_with_loss_hint();
                                    last_pli_req = Instant::now();
                                }
                            }
                            Err(err) => {
                                if is_stale_job(hib_epoch) {
                                    dec_ready_worker.notify_one();
                                    continue;
                                }
                                consecutive_h264_errs = consecutive_h264_errs.saturating_add(1);
                                consecutive_h264_none = 0;
                                if last_err_diag.elapsed() >= Duration::from_secs(2) {
                                    last_err_diag = Instant::now();
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "lite.video",
                                        &format!(
                                            "h264 decode error seq={seq} bytes={}: {err}",
                                            annex_b.len()
                                        ),
                                    );
                                }
                                dec_buf.set_error(err);
                                dec_ui_port.wake();
                                if consecutive_h264_errs >= 3 {
                                    consecutive_h264_errs = 0;
                                    decoder.reset();
                                }
                                if last_pli_req.elapsed() >= Duration::from_millis(500) {
                                    let _ = dec_client.request_keyframe_with_loss_hint();
                                    last_pli_req = Instant::now();
                                }
                            }
                        }
                    }
                    DecodeJob::TilePatch {
                        hib_epoch,
                        pkt,
                        reset_decoder,
                    } => {
                        if reset_decoder {
                            decoder.reset();
                            tile_history_cache.clear();
                        }
                        if pkt.len() >= 22 {
                            let ext_id = u16::from_le_bytes([pkt[4], pkt[5]]);
                            if ext_id == kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V1
                                || ext_id == kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V2
                            {
                                match kuku_remote::gfx_hybrid::decode_tile_patch_ext_payload_with_cache(
                                    ext_id,
                                    &pkt[8..],
                                    Some(&mut tile_history_cache),
                                ) {
                                    Ok(batch) => match decoder.apply_tile_patch_batch(&batch) {
                                        Ok(Some(converged)) => {
                                            if is_stale_job(hib_epoch) {
                                                dec_ready_worker.notify_one();
                                                continue;
                                            }
                                            dec_buf.set_hybrid_telemetry(
                                                decoder.sharp_coverage_pct(),
                                                decoder.last_tile_decode_us(),
                                            );
                                            dec_buf.publish(converged);
                                            dec_ui_port.wake();
                                        }
                                        Ok(None) => {}
                                        Err(err) => {
                                            if is_stale_job(hib_epoch) {
                                                dec_ready_worker.notify_one();
                                                continue;
                                            }
                                            tile_history_cache.clear();
                                            dec_buf.set_hybrid_active(false);
                                            kuku_proto::record_diag(
                                                kuku_proto::DiagLevel::Warn,
                                                "lite.gfx",
                                                &format!(
                                                    "tile apply failed host={} target={} ext_id=0x{ext_id:04x}: {err}; falling back to classic video",
                                                    dec_host_id, dec_target_id
                                                ),
                                            );
                                            let fb_client = Arc::clone(&dec_client);
                                            let fb_tid = dec_target_id.clone();
                                            kuku_remote_backend::spawn_bg(async move {
                                                let _ = fb_client
                                                    .set_hybrid_gfx_mode(&fb_tid, None, false, true, None, false)
                                                    .await;
                                            });
                                        }
                                    },
                                    Err(err) => {
                                        if is_stale_job(hib_epoch) {
                                            dec_ready_worker.notify_one();
                                            continue;
                                        }
                                        tile_history_cache.clear();
                                        dec_buf.set_hybrid_active(false);
                                        kuku_proto::record_diag(
                                            kuku_proto::DiagLevel::Warn,
                                            "lite.gfx",
                                            &format!(
                                                "tile batch decode failed host={} target={} ext_id=0x{ext_id:04x}: {err}; falling back to classic video",
                                                dec_host_id, dec_target_id
                                            ),
                                        );
                                        let fb_client = Arc::clone(&dec_client);
                                        let fb_tid = dec_target_id.clone();
                                        kuku_remote_backend::spawn_bg(async move {
                                            let _ = fb_client
                                                .set_hybrid_gfx_mode(&fb_tid, None, false, true, None, false)
                                                .await;
                                        });
                                    }
                                }
                            }
                        }
                    }
                    DecodeJob::Raw {
                        hib_epoch,
                        frame: raw_frame,
                    } => {
                        let seq = raw_frame.seq;
                        if let Some(frame) = decoder.convert_raw_frame(raw_frame) {
                            if is_stale_job(hib_epoch) {
                                dec_ready_worker.notify_one();
                                continue;
                            }
                            let render_delay_ms =
                                t0.elapsed().as_millis().min(u16::MAX as u128) as u16;
                            let dims = (frame.width, frame.height);
                            if !first_raw_logged || last_dims != Some(dims) {
                                first_raw_logged = true;
                                last_dims = Some(dims);
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Info,
                                    "lite.video",
                                    &format!(
                                        "decoded frame host={} seq={seq} size={}x{} codec={} decode_ms={render_delay_ms}",
                                        dec_host_id, frame.width, frame.height, frame.codec_label
                                    ),
                                );
                            }
                            dec_buf.publish(frame);
                            dec_ui_port.wake();
                            let _ = dec_client.send_video_ack(VideoFrameAck {
                                acked_seq: seq,
                                flags: 0,
                                render_delay_ms,
                                ..Default::default()
                            });
                        }
                    }
                }
                dec_ready_worker.notify_one();
            }
        })
        .ok();

    let mut ctrl_rx = client.subscribe_control_events();
    let ctrl_host_id = host_id.clone();
    let ctrl_tx = tx.clone();
    let ctrl_ui_port = Arc::clone(&ui_port);
    let ctrl_video_buf = Arc::clone(&video_buf);
    let mut ctrl_stop_rx = stop_rx.clone();
    kuku_remote_backend::spawn_bg(async move {
        loop {
            tokio::select! {
                biased;
                _ = ctrl_stop_rx.changed() => {
                    if *ctrl_stop_rx.borrow() {
                        break;
                    }
                }
                msg = ctrl_rx.recv() => {
                    match msg {
                        Ok(kuku_proto::KrpRpcMessage::HybridGfxModeAck {
                            target_id,
                            stream_slot: 0,
                            active_pipeline,
                            fallback_reason,
                        }) => {
                            ctrl_video_buf.set_hybrid_active(
                                active_pipeline != kuku_proto::HybridGfxPipelineMode::ClassicVideo,
                            );
                            let _ = ctrl_tx.send(LiteMsg::RemoteHybridGfxAck {
                                host_id: ctrl_host_id.clone(),
                                target_id,
                                active_pipeline,
                                fallback_reason,
                            });
                            ctrl_ui_port.wake();
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        _ => {}
                    }
                }
            }
        }
    });

    kuku_remote_backend::spawn_bg(async move {
        let active_frames = Arc::clone(&client.frames);
        let mut seq_rx = active_frames.subscribe_seq();
        let mut disc_rx = client.subscribe_disconnect();
        let mut last_h264_seq = 0u32;
        let mut last_tile_seq = 0u32;
        let mut last_raw_seq = 0u32;
        let mut observed_epoch = active_frames.stream_epoch();
        let mut reset_decoder = false;
        let mut observed_hib_epoch = pump_hib_epoch.load(Ordering::Acquire);
        let mut last_kf_req = Instant::now() - Duration::from_secs(5);
        let mut tick = tokio::time::interval(Duration::from_millis(200));

        loop {
            if *stop_rx.borrow() {
                break;
            }
            if !client.is_connected() || *disc_rx.borrow() {
                let reason = client
                    .kicked_by_host_reason()
                    .unwrap_or_else(|| "Connection closed by remote host".to_owned());
                let _ = tx.send(LiteMsg::RemoteDisconnected { host_id, reason });
                ui_port.wake();
                break;
            }

            if pump_hibernated.load(Ordering::Acquire) {
                tokio::select! {
                    biased;
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = disc_rx.changed() => {}
                    _ = tick.tick() => {}
                }
                continue;
            }
            let cur_hib_epoch = pump_hib_epoch.load(Ordering::Acquire);
            if cur_hib_epoch != observed_hib_epoch {
                observed_hib_epoch = cur_hib_epoch;
                last_h264_seq = 0;
                last_tile_seq = 0;
                last_raw_seq = 0;
                reset_decoder = true;
                observed_epoch = active_frames.stream_epoch();
            }

            let cur_epoch = active_frames.stream_epoch();
            if cur_epoch != observed_epoch {
                observed_epoch = cur_epoch;
                last_h264_seq = 0;
                last_tile_seq = 0;
                last_raw_seq = 0;
                reset_decoder = true;
            }

            if active_frames.has_h264_frames() {
                for _ in 0..8 {
                    let (parts_opt, next_seq, needs_kf) =
                        active_frames.next_magic_h264_parts(last_h264_seq);
                    if needs_kf {
                        if last_kf_req.elapsed() >= Duration::from_millis(220) {
                            if last_h264_seq == 0 {
                                let _ = client.request_keyframe();
                            } else {
                                let _ = client.request_keyframe_with_loss_hint();
                            }
                            last_kf_req = Instant::now();
                        }
                        break;
                    }
                    let Some((hdr, annex_b)) = parts_opt else {
                        break;
                    };
                    let flags = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
                    let is_keyframe = (flags & 0x01) != 0;
                    let is_hevc = (flags & 0x02) != 0;
                    let is_yuv444_dual = (flags & 0x04) != 0;
                    let has_hybrid_mask =
                        (flags & kuku_remote::gfx_hybrid::LIVE_H264_FLAG_HYBRID_MASK) != 0;
                    if is_hevc {
                        last_h264_seq = next_seq;
                        video_buf.set_error("Host sent HEVC; switch to Lossless Zlib or H.264");
                        continue;
                    }
                    let (clean_annex_b, hybrid_mask) = if has_hybrid_mask && annex_b.len() >= 4 {
                        let mask_len = u16::from_le_bytes([annex_b[0], annex_b[1]]) as usize;
                        let grid_cols = annex_b[3];
                        if 4 + mask_len <= annex_b.len() {
                            (
                                Arc::new(annex_b[4 + mask_len..].to_vec()),
                                Some((grid_cols, annex_b[4..4 + mask_len].to_vec())),
                            )
                        } else {
                            (annex_b, None)
                        }
                    } else {
                        (annex_b, None)
                    };
                    if pump_hibernated.load(Ordering::Acquire)
                        || pump_hib_epoch.load(Ordering::Acquire) != cur_hib_epoch
                    {
                        break;
                    }
                    if dec_tx
                        .try_send(DecodeJob::H264 {
                            hib_epoch: cur_hib_epoch,
                            seq: next_seq,
                            is_keyframe,
                            annex_b: clean_annex_b,
                            hybrid_mask,
                            reset_decoder,
                            is_yuv444_dual,
                        })
                        .is_err()
                    {
                        break;
                    }
                    // Advance seq ONLY after queuing succeeds so contiguous P-frames are never dropped.
                    last_h264_seq = next_seq;
                    reset_decoder = false;
                }
            } else if let Some(raw_frame) = active_frames.latest()
                && raw_frame.seq != last_raw_seq
            {
                let seq = raw_frame.seq;
                if !pump_hibernated.load(Ordering::Acquire)
                    && pump_hib_epoch.load(Ordering::Acquire) == cur_hib_epoch
                    && dec_tx
                        .try_send(DecodeJob::Raw {
                            hib_epoch: cur_hib_epoch,
                            frame: raw_frame,
                        })
                        .is_ok()
                {
                    last_raw_seq = seq;
                }
            } else if last_h264_seq == 0 && last_raw_seq == 0 && last_kf_req.elapsed() >= Duration::from_millis(500) {
                let _ = client.request_keyframe();
                last_kf_req = Instant::now();
            }

            let (tile_pkts, tile_gap) = active_frames.drain_tile_packets_with_seq(last_tile_seq);
            if tile_gap {
                video_buf.set_hybrid_active(false);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "lite.gfx",
                    &format!(
                        "tile ring overflow host={} target={}; falling back to classic video",
                        host_id, pump_target_id
                    ),
                );
                let fb_client = Arc::clone(&client);
                let fb_tid = pump_target_id.clone();
                kuku_remote_backend::spawn_bg(async move {
                    let _ = fb_client
                        .set_hybrid_gfx_mode(&fb_tid, None, false, true, None, false)
                        .await;
                });
                if let Some(&(newest_seq, _)) = tile_pkts.last() {
                    last_tile_seq = newest_seq;
                }
            } else if !tile_pkts.is_empty() {
                for (pseq, tpkt) in tile_pkts {
                    if pump_hibernated.load(Ordering::Acquire)
                        || pump_hib_epoch.load(Ordering::Acquire) != cur_hib_epoch
                    {
                        break;
                    }
                    if dec_tx
                        .try_send(DecodeJob::TilePatch {
                            hib_epoch: cur_hib_epoch,
                            pkt: tpkt,
                            reset_decoder,
                        })
                        .is_err()
                    {
                        break;
                    }
                    last_tile_seq = pseq;
                    reset_decoder = false;
                }
            }

            if last_clip_poll.elapsed() >= Duration::from_millis(600) {
                last_clip_poll = Instant::now();
                if pump_auto_clip.load(Ordering::Acquire)
                    && kuku_remote_backend::desktop_host::supports_passive_clipboard_poll()
                {
                    let seq = kuku_remote_backend::desktop_host::poll_clipboard_seq_probe();
                    if seq > 0
                        && seq != pump_last_synced_clip.load(Ordering::Acquire)
                        && seq != pump_last_remote_clip.load(Ordering::Acquire)
                    {
                        let cli = Arc::clone(&client);
                        let tid = pump_target_id.clone();
                        let ls = Arc::clone(&pump_last_synced_clip);
                        let lr = Arc::clone(&pump_last_remote_clip);
                        let cl = Arc::clone(&pump_clip_lock);
                        kuku_remote_backend::spawn_bg(async move {
                            sync_local_clipboard_if_changed(cli, tid, ls, lr, cl).await;
                        });
                    }
                }
            }

            tokio::select! {
                biased;
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                _ = disc_rx.changed() => {}
                _ = dec_ready.notified() => {}
                _ = seq_rx.changed() => {}
                _ = tick.tick() => {}
            }
        }
    });
}

/// Normalizes a manual rotation angle to one of `0 | 90 | 180 | 270`.
pub fn normalize_rotation_deg(deg: u16) -> u16 {
    match deg % 360 {
        90 => 90,
        180 => 180,
        270 => 270,
        _ => 0,
    }
}

/// Cycles manual clockwise rotation in `0 -> 90 -> 180 -> 270 -> 0` steps.
pub fn cycle_rotation_deg(deg: u16) -> u16 {
    match normalize_rotation_deg(deg) {
        0 => 90,
        90 => 180,
        180 => 270,
        _ => 0,
    }
}

/// Combines video buffer revision and manual rotation into a single cache/repaint key.
pub fn video_paint_revision(video_rev: u64, manual_rotation_deg: u16) -> u64 {
    let slot = u64::from((normalize_rotation_deg(manual_rotation_deg) / 90) & 3);
    video_rev.wrapping_mul(4).wrapping_add(slot)
}

/// Mixes `session_uid` with `video_rev` and `manual_rotation_deg` so `cpui::custom_area`
/// always repaints immediately when switching between concurrent session tabs even if
/// both sessions share the same `video_rev` and rotation angle.
pub fn video_paint_revision_for_session(
    session_uid: u64,
    video_rev: u64,
    manual_rotation_deg: u16,
) -> u64 {
    let base = video_paint_revision(video_rev, manual_rotation_deg);
    let mix = session_uid.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    base ^ mix ^ mix.rotate_left(17)
}

/// Updates tracked stream orientation and resets `manual_rotation_deg` to `0`
/// when incoming frames flip between landscape and portrait.
/// Returns `true` if a non-zero manual rotation was reset.
pub fn update_frame_orientation_state(
    last_frame_landscape: &mut Option<bool>,
    manual_rotation_deg: &mut u16,
    frame_w: u32,
    frame_h: u32,
) -> bool {
    if frame_w == 0 || frame_h == 0 || frame_w == frame_h {
        return false;
    }
    let is_landscape = frame_w > frame_h;
    let flipped = last_frame_landscape.is_some_and(|prev| prev != is_landscape);
    *last_frame_landscape = Some(is_landscape);
    if flipped && normalize_rotation_deg(*manual_rotation_deg) != 0 {
        *manual_rotation_deg = 0;
        return true;
    }
    false
}

/// Inverse-maps normalized displayed coordinates `(u, v)` back to source frame coordinates
/// under clockwise manual display rotation (`0 | 90 | 180 | 270`).
pub fn inverse_rotate_norm_coords(u: f32, v: f32, manual_rotation_deg: u16) -> (f32, f32) {
    match normalize_rotation_deg(manual_rotation_deg) {
        90 => (v, 1.0 - u),
        180 => (1.0 - u, 1.0 - v),
        270 => (1.0 - v, u),
        _ => (u, v),
    }
}

/// Inverse-rotates wheel scroll deltas `(dx, dy)` back to source frame coordinates
/// under clockwise manual display rotation (`0 | 90 | 180 | 270`).
pub fn inverse_rotate_wheel_delta(dx: f32, dy: f32, manual_rotation_deg: u16) -> (f32, f32) {
    match normalize_rotation_deg(manual_rotation_deg) {
        90 => (dy, -dx),
        180 => (-dx, -dy),
        270 => (-dy, dx),
        _ => (dx, dy),
    }
}

/// Computes the exact letterboxed destination rectangle inside `viewport` used by BOTH
/// `App::paint` blitting and pointer coordinate mapping so cursor alignment stays pixel-accurate.
pub fn compute_video_dst_rect(
    viewport: Rect,
    frame_w: u32,
    frame_h: u32,
    scale_mode: ScaleMode,
    manual_rotation_deg: u16,
) -> Rect {
    if viewport.w <= 1.0 || viewport.h <= 1.0 || frame_w == 0 || frame_h == 0 {
        return viewport;
    }
    let rot = normalize_rotation_deg(manual_rotation_deg);
    let (eff_w, eff_h) = if rot == 90 || rot == 270 {
        (frame_h, frame_w)
    } else {
        (frame_w, frame_h)
    };
    let fw = eff_w as f32;
    let fh = eff_h as f32;
    let (draw_w, draw_h) = match scale_mode {
        ScaleMode::OneToOne if fw <= viewport.w && fh <= viewport.h => (fw, fh),
        ScaleMode::Fit | ScaleMode::OneToOne => {
            let scale = (viewport.w / fw).min(viewport.h / fh);
            (fw * scale, fh * scale)
        }
    };
    let dx = viewport.x + (viewport.w - draw_w) * 0.5;
    let dy = viewport.y + (viewport.h - draw_h) * 0.5;
    Rect::new(dx, dy, draw_w, draw_h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerAction {
    pub buttons: u8,
    pub nx: i32,
    pub ny: i32,
}

#[allow(clippy::too_many_arguments)]
pub fn compute_remote_pointer_actions(
    hovered: bool,
    pointer: Option<(f32, f32)>,
    dst: Rect,
    pressed: bool,
    released: bool,
    down: bool,
    secondary: bool,
    middle_pressed: bool,
    middle_released: bool,
    middle_down: bool,
    manual_rotation_deg: u16,
    prev_buttons: &mut u8,
    prev_norm: &mut Option<(i32, i32)>,
) -> Vec<PointerAction> {
    let mut actions = Vec::new();
    if (hovered || *prev_buttons != 0)
        && let Some((px, py)) = pointer
        && dst.w > 1.0
        && dst.h > 1.0
    {
        let u = ((px - dst.x) / dst.w).clamp(0.0, 1.0);
        let v = ((py - dst.y) / dst.h).clamp(0.0, 1.0);
        let (src_u, src_v) = inverse_rotate_norm_coords(u, v, manual_rotation_deg);
        let nx = (src_u.clamp(0.0, 1.0) * 65_535.0).round() as i32;
        let ny = (src_v.clamp(0.0, 1.0) * 65_535.0).round() as i32;

        let mut buttons = 0u8;
        if down {
            buttons |= 0x01;
        }
        if middle_down {
            buttons |= 0x04;
        }

        // Single-frame tap / quick click: press and release arrived in the same frame so `down` is already false.
        let quick_left = pressed && released && !down;
        let quick_middle = middle_pressed && middle_released && !middle_down;
        let mut pulse_bits = 0u8;
        if quick_left {
            pulse_bits |= 0x01;
        }
        if secondary {
            pulse_bits |= 0x02;
        }
        if quick_middle {
            pulse_bits |= 0x04;
        }

        // Fast double-click can release and re-press in the same frame while `down` stays true.
        let mut repress_bits = 0u8;
        if pressed && released && down && (*prev_buttons & 0x01) != 0 {
            repress_bits |= 0x01;
        }
        if middle_pressed && middle_released && middle_down && (*prev_buttons & 0x04) != 0 {
            repress_bits |= 0x04;
        }
        if repress_bits != 0 {
            actions.push(PointerAction {
                buttons: buttons & !repress_bits,
                nx,
                ny,
            });
        }

        if pulse_bits != 0 {
            actions.push(PointerAction {
                buttons: buttons | pulse_bits,
                nx,
                ny,
            });
            actions.push(PointerAction { buttons, nx, ny });
        } else if repress_bits != 0 || *prev_norm != Some((nx, ny)) || *prev_buttons != buttons {
            actions.push(PointerAction { buttons, nx, ny });
        }
        *prev_buttons = buttons;
        *prev_norm = Some((nx, ny));
    } else if *prev_buttons != 0 {
        if let Some((nx, ny)) = *prev_norm {
            actions.push(PointerAction { buttons: 0, nx, ny });
        }
        *prev_buttons = 0;
    }
    actions
}

pub fn handle_remote_input(
    session: &mut ActiveRemoteSession,
    area: &Response,
    ui: &mut Ui<'_>,
    viewport: Rect,
    prev_buttons: &mut u8,
    prev_norm: &mut Option<(i32, i32)>,
    needs_focus: &mut bool,
) {
    if let Some((ack_gen, ack)) = session.client.latest_input_ack()
        && ack_gen > session.last_input_ack_gen
    {
        session.last_input_ack_gen = ack_gen;
        match ack.status {
            InputAckStatus::Acked => {
                session.last_input_reject_note = None;
                if !session.first_ack_logged {
                    session.first_ack_logged = true;
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "lite.input",
                        &format!(
                            "host acked remote input host={} target={} native_ms={:.1}",
                            session.host_id,
                            session.selected_target_id,
                            f32::from(ack.native_tenths_ms) / 10.0,
                        ),
                    );
                }
            }
            InputAckStatus::RejectedPaused => {
                let note = "Host paused remote control (shield paused)".to_owned();
                session.last_input_reject_note = Some(note.clone());
                record_input_send_error_throttled("host_input_ack", &note);
            }
            InputAckStatus::RejectedPermission => {
                let note =
                    "Host rejected input permission (check host scope / accessibility / UAC)"
                        .to_owned();
                session.last_input_reject_note = Some(note.clone());
                record_input_send_error_throttled("host_input_ack", &note);
            }
            InputAckStatus::Unsupported => {
                let note = "Host reported input packet unsupported".to_owned();
                session.last_input_reject_note = Some(note.clone());
                record_input_send_error_throttled("host_input_ack", &note);
            }
        }
    }

    if *needs_focus || area.pressed() || area.clicked() || area.secondary_clicked() {
        *needs_focus = false;
        ui.focus(area);
    }

    let latest = session.video_buf.latest();
    if let Some(ref f) = latest {
        session.sync_frame_orientation(f.width, f.height);
    }
    let dst = match latest {
        Some(ref f) => compute_video_dst_rect(
            viewport,
            f.width,
            f.height,
            session.scale_mode,
            session.manual_rotation_deg,
        ),
        None => viewport,
    };

    session
        .client
        .ensure_input_target_bound(Some(&session.selected_target_id));

    let input = ui.input();
    let win_focused = ui.window_focused();
    let focus_just_gained = win_focused && !session.prev_window_focused;
    session.prev_window_focused = win_focused;
    if session.auto_clipboard && focus_just_gained {
        let cli = Arc::clone(&session.client);
        let tid = session.selected_target_id.clone();
        let ls = Arc::clone(&session.last_synced_local_clip_seq);
        let lr = Arc::clone(&session.last_remote_written_clip_seq);
        let cl = Arc::clone(&session.clip_sync_lock);
        kuku_remote_backend::spawn_bg(async move {
            sync_local_clipboard_if_changed(cli, tid, ls, lr, cl).await;
        });
    }
    let pointer_active = area.hovered()
        || area.pressed()
        || area.clicked()
        || area.secondary_clicked()
        || area.middle_clicked();
    if session.auto_clipboard && pointer_active && input.secondary {
        let cli = Arc::clone(&session.client);
        let tid = session.selected_target_id.clone();
        let ls = Arc::clone(&session.last_synced_local_clip_seq);
        let lr = Arc::clone(&session.last_remote_written_clip_seq);
        let cl = Arc::clone(&session.clip_sync_lock);
        kuku_remote_backend::spawn_bg(async move {
            sync_local_clipboard_if_changed(cli, tid, ls, lr, cl).await;
        });
    }
    if pointer_active
        && (input.pressed || input.secondary)
        && let Some((px, py)) = input.pointer
    {
        session.last_click_local_pos = Some((
            (px - viewport.x).clamp(0.0, viewport.w.max(0.0)),
            (py - viewport.y).clamp(0.0, viewport.h.max(0.0)),
        ));
    }
    let actions = compute_remote_pointer_actions(
        pointer_active,
        input.pointer,
        dst,
        input.pressed,
        input.released,
        input.down,
        input.secondary,
        input.middle_pressed,
        input.middle_released,
        input.middle_down,
        session.manual_rotation_deg,
        prev_buttons,
        prev_norm,
    );
    for act in actions {
        if act.buttons != 0 && !session.first_click_logged {
            session.first_click_logged = true;
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "lite.input",
                &format!(
                    "first pointer click sent host={} target={} buttons=0x{:02x} norm=({},{}) udp_active={}",
                    session.host_id,
                    session.selected_target_id,
                    act.buttons,
                    act.nx,
                    act.ny,
                    session.client.is_udp_active(),
                ),
            );
        }
        if let Err(err) = session
            .client
            .send_pointer_mouse(false, act.buttons, act.nx, act.ny)
        {
            record_input_send_error_throttled("send_pointer_mouse", &err);
        }
    }

    if pointer_active
        && let Some((line_units, dx, dy)) =
            compute_remote_wheel_scroll(input.scroll_x, input.scroll, input.scroll_notches)
    {
        let (dx, dy) = inverse_rotate_wheel_delta(dx, dy, session.manual_rotation_deg);
        if let Err(err) = session.client.send_wheel_scroll(line_units, dx, dy) {
            record_input_send_error_throttled("send_wheel_scroll", &err);
        }
    }

    if !area.focused() {
        crate::win_key_hook::update_capture_state(false, None);
        if session.prev_command_held {
            session.prev_command_held = false;
            let _ = session.client.send_hid_key(0xE0, false);
        }
        if session.prev_shift_held {
            session.prev_shift_held = false;
            let _ = session.client.send_hid_key(0xE1, false);
        }
        return;
    }
    crate::win_key_hook::update_capture_state(
        session.capture_system_shortcuts && win_focused && !session.use_local_ime,
        Some(Arc::clone(&session.client)),
    );

    let shortcuts = input.shortcuts.clone();
    let input_text = input.text.clone();
    let input_command = input.command;
    let input_shift = input.shift;
    let remote_is_macos = {
        let p = session.host_platform.to_ascii_lowercase();
        p.contains("mac") || p.contains("darwin")
    };
    let space_key_pressed = ui.key_pressed_on(area, Key::Space);
    let paste_shortcut_seen = shortcuts.iter().any(|&sc| is_local_paste_shortcut(sc));
    let mut ime_committed = false;

    if let Some(ime) = ui.ime_on(area) {
        let text = ime.text();
        if !(text.is_empty() || (space_key_pressed && text == " ")) {
            ime_committed = true;
            if !session.first_key_logged {
                session.first_key_logged = true;
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "lite.input",
                    &format!(
                        "first text commit sent host={} target={} bytes={}",
                        session.host_id,
                        session.selected_target_id,
                        text.len(),
                    ),
                );
            }
            if let Err(err) = session.client.send_text_commit(text) {
                record_input_send_error_throttled("send_text_commit", &err);
            }
        }
    }

    let mut handled_named_with_mods: Vec<Key> = Vec::new();
    let mut shortcut_used_ctrl = ime_committed || shortcuts.iter().any(|sc| sc.mods.ctrl);
    let mut shortcut_used_shift = ime_committed || shortcuts.iter().any(|sc| sc.mods.shift);
    for sc in &shortcuts {
        if session.auto_clipboard && !session.use_local_ime && is_local_paste_shortcut(*sc) {
            let cli = Arc::clone(&session.client);
            let tid = session.selected_target_id.clone();
            let ls = Arc::clone(&session.last_synced_local_clip_seq);
            let lr = Arc::clone(&session.last_remote_written_clip_seq);
            let cl = Arc::clone(&session.clip_sync_lock);
            let (usage, mask) = resolve_remote_paste_hid_chord(*sc, remote_is_macos);
            shortcut_used_ctrl = shortcut_used_ctrl || (mask & 0x01) != 0;
            shortcut_used_shift = shortcut_used_shift || (mask & 0x02) != 0;
            kuku_remote_backend::spawn_bg(async move {
                let _ = tokio::time::timeout(
                    Duration::from_millis(600),
                    sync_local_clipboard_if_changed(Arc::clone(&cli), tid, ls, lr, cl),
                )
                .await;
                if let Err(err) = cli.send_hid_key_with_modifiers(usage, true, mask) {
                    record_input_send_error_throttled("send_hid_paste_down", &err);
                }
                if let Err(err) = cli.send_hid_key_with_modifiers(usage, false, 0) {
                    record_input_send_error_throttled("send_hid_paste_up", &err);
                }
            });
            if let KeyCode::Named(k) = sc.key {
                handled_named_with_mods.push(k);
            }
            continue;
        }
        if let Some((handled_key, usage, mask)) =
            dispatch_cpui_shortcut(&session.client, *sc, !session.use_local_ime, remote_is_macos)
        {
            if (mask & 0x01) != 0 {
                shortcut_used_ctrl = true;
            }
            if (mask & 0x02) != 0 {
                shortcut_used_shift = true;
            }
            if !session.first_key_logged {
                session.first_key_logged = true;
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "lite.input",
                    &format!(
                        "first shortcut sent host={} target={} hid=0x{:02x} mods=0x{:02x}",
                        session.host_id, session.selected_target_id, usage, mask,
                    ),
                );
            }
            if let Some(k) = handled_key {
                handled_named_with_mods.push(k);
            }
        }
    }

    // Win7/Win10/Win11 `winit 0.30.13` computes `key_without_modifiers()` with `num_lock_on=false`,
    // causing `cpui` to drop `VK_NUMPAD0..9` / `VK_DECIMAL` from `input.shortcuts` and place them
    // solely in `input.text`. Recover un-dispatched chars here and emit genuine USB HID Numpad
    // usages with `HID_LOCK_FLAG_NUM_SYNC | HID_LOCK_FLAG_NUM_ON`.
    if !session.use_local_ime && !ime_committed {
        let leftovers = extract_unhandled_remote_text_chars(
            &input_text,
            &shortcuts,
            space_key_pressed,
            paste_shortcut_seen,
        );
        for ch in leftovers {
            if let Some(usage) = numpad_char_to_hid_usage(ch) {
                let lock_flags =
                    kuku_proto::HID_LOCK_FLAG_NUM_SYNC | kuku_proto::HID_LOCK_FLAG_NUM_ON;
                if let Err(err) = session
                    .client
                    .send_hid_key_with_locks(usage, true, 0, lock_flags)
                {
                    record_input_send_error_throttled("send_hid_numpad_down", &err);
                }
                if let Err(err) = session
                    .client
                    .send_hid_key_with_locks(usage, false, 0, lock_flags)
                {
                    record_input_send_error_throttled("send_hid_numpad_up", &err);
                }
                if !session.first_key_logged {
                    session.first_key_logged = true;
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "lite.input",
                        &format!(
                            "first numpad key sent host={} target={} hid=0x{:02x}",
                            session.host_id, session.selected_target_id, usage,
                        ),
                    );
                }
            } else if let Some((usage, needs_shift)) = char_to_hid_usage_with_shift(ch) {
                let mods = if needs_shift { 0x02 } else { 0 };
                let _ = session.client.send_hid_key_with_modifiers(usage, true, mods);
                let _ = session.client.send_hid_key_with_modifiers(usage, false, 0);
            } else {
                let _ = session.client.send_text_commit(&ch.to_string());
            }
        }
    }

    for &key in ALL_REMOTE_KEYS {
        if handled_named_with_mods.contains(&key) {
            continue;
        }
        if ui.key_pressed_on(area, key)
            && let Some((usage, mods)) = dispatch_cpui_key(&session.client, key, remote_is_macos)
        {
            if (mods & 0x01) != 0 {
                shortcut_used_ctrl = true;
            }
            if (mods & 0x02) != 0 {
                shortcut_used_shift = true;
            }
            if !session.first_key_logged {
                session.first_key_logged = true;
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "lite.input",
                    &format!(
                        "first key sent host={} target={} hid=0x{:02x} mods=0x{:02x}",
                        session.host_id, session.selected_target_id, usage, mods,
                    ),
                );
            }
        }
    }

    // Forward standalone Ctrl (non-macOS) and Shift press/release edges so double-tap Ctrl and
    // Shift IME toggles reach remote hosts without duplicating modifier-chord shortcuts.
    if !cfg!(target_os = "macos")
        && let Some(pressed) = compute_standalone_modifier_edge(
            input_command,
            &mut session.prev_command_held,
            shortcut_used_ctrl,
        )
        && let Err(err) = session.client.send_hid_key(0xE0, pressed)
    {
        record_input_send_error_throttled("send_hid_ctrl", &err);
    }
    if let Some(pressed) = compute_standalone_modifier_edge(
        input_shift,
        &mut session.prev_shift_held,
        shortcut_used_shift,
    ) && let Err(err) = session.client.send_hid_key(0xE1, pressed)
    {
        record_input_send_error_throttled("send_hid_shift", &err);
    }
}

pub fn compute_standalone_modifier_edge(
    held_now: bool,
    prev_held: &mut bool,
    consumed_by_chord: bool,
) -> Option<bool> {
    if !held_now {
        if *prev_held {
            *prev_held = false;
            return Some(false);
        }
        return None;
    }
    if !*prev_held && !consumed_by_chord {
        *prev_held = true;
        return Some(true);
    }
    None
}

fn mods_to_hid_mask(mods: Mods) -> u8 {
    let mut mask = 0u8;
    if mods.ctrl {
        mask |= 0x01;
    }
    if mods.shift {
        mask |= 0x02;
    }
    if mods.alt {
        mask |= 0x04;
    }
    if mods.cmd {
        mask |= 0x08;
    }
    mask
}

fn named_key_to_hid_usage(key: Key) -> Option<u16> {
    Some(match key {
        Key::Backspace => 0x2A,
        Key::Delete => 0x4C,
        Key::Insert => 0x49,
        Key::Left => 0x50,
        Key::Right => 0x4F,
        Key::Up => 0x52,
        Key::Down => 0x51,
        Key::Home => 0x4A,
        Key::End => 0x4D,
        Key::Enter => 0x28,
        Key::Tab => 0x2B,
        Key::Space => 0x2C,
        Key::Escape => 0x29,
        Key::PageUp => 0x4B,
        Key::PageDown => 0x4E,
        Key::F1 => 0x3A,
        Key::F2 => 0x3B,
        Key::F3 => 0x3C,
        Key::F4 => 0x3D,
        Key::F5 => 0x3E,
        Key::F6 => 0x3F,
        Key::F7 => 0x40,
        Key::F8 => 0x41,
        Key::F9 => 0x42,
        Key::F10 => 0x43,
        Key::F11 => 0x44,
        Key::F12 => 0x45,
        _ => return None,
    })
}

pub fn char_to_hid_usage_with_shift(ch: char) -> Option<(u16, bool)> {
    match ch {
        'a'..='z' => Some((0x04 + (ch as u16 - b'a' as u16), false)),
        'A'..='Z' => Some((0x04 + (ch as u16 - b'A' as u16), true)),
        '1'..='9' => Some((0x1E + (ch as u16 - b'1' as u16), false)),
        '0' => Some((0x27, false)),
        '-' => Some((0x2D, false)),
        '=' => Some((0x2E, false)),
        '[' => Some((0x2F, false)),
        ']' => Some((0x30, false)),
        '\\' => Some((0x31, false)),
        ';' => Some((0x33, false)),
        '\'' => Some((0x34, false)),
        '`' => Some((0x35, false)),
        ',' => Some((0x36, false)),
        '.' => Some((0x37, false)),
        '/' => Some((0x38, false)),
        '!' => Some((0x1E, true)),
        '@' => Some((0x1F, true)),
        '#' => Some((0x20, true)),
        '$' => Some((0x21, true)),
        '%' => Some((0x22, true)),
        '^' => Some((0x23, true)),
        '&' => Some((0x24, true)),
        '*' => Some((0x25, true)),
        '(' => Some((0x26, true)),
        ')' => Some((0x27, true)),
        '_' => Some((0x2D, true)),
        '+' => Some((0x2E, true)),
        '{' => Some((0x2F, true)),
        '}' => Some((0x30, true)),
        '|' => Some((0x31, true)),
        ':' => Some((0x33, true)),
        '"' => Some((0x34, true)),
        '~' => Some((0x35, true)),
        '<' => Some((0x36, true)),
        '>' => Some((0x37, true)),
        '?' => Some((0x38, true)),
        _ => None,
    }
}

pub fn char_to_hid_usage(ch: char) -> Option<u16> {
    char_to_hid_usage_with_shift(ch).map(|(usage, _)| usage)
}

pub fn numpad_char_to_hid_usage(ch: char) -> Option<u16> {
    match ch {
        '0' => Some(0x62),
        '1'..='9' => Some(0x59 + (ch as u16 - b'1' as u16)),
        '.' => Some(0x63),
        '/' => Some(0x54),
        '*' => Some(0x55),
        '-' => Some(0x56),
        '+' => Some(0x57),
        _ => None,
    }
}

pub fn is_local_paste_shortcut(sc: Shortcut) -> bool {
    let local_cmd = if cfg!(target_os = "macos") {
        sc.mods.cmd
    } else {
        sc.mods.ctrl
    };
    (matches!(sc.key, KeyCode::Char('v' | 'V')) && local_cmd && !sc.mods.alt)
        || (!cfg!(target_os = "macos")
            && matches!(sc.key, KeyCode::Named(Key::Insert))
            && sc.mods.shift
            && !sc.mods.ctrl
            && !sc.mods.alt)
}

fn resolve_remote_paste_hid_chord(sc: Shortcut, remote_is_macos: bool) -> (u16, u8) {
    let remote_mod = if remote_is_macos { 0x08 } else { 0x01 };
    if matches!(sc.key, KeyCode::Named(Key::Insert)) {
        (0x19, remote_mod)
    } else {
        let shift_mod = if sc.mods.shift { 0x02 } else { 0 };
        (0x19, remote_mod | shift_mod)
    }
}

fn char_matches_shortcut_key(text_ch: char, sc_ch: char) -> bool {
    if text_ch.eq_ignore_ascii_case(&sc_ch) {
        return true;
    }
    matches!(
        (sc_ch, text_ch),
        ('1', '!')
            | ('2', '@')
            | ('3', '#')
            | ('4', '$')
            | ('5', '%')
            | ('6', '^')
            | ('7', '&')
            | ('8', '*')
            | ('9', '(')
            | ('0', ')')
            | ('-', '_')
            | ('=', '+')
            | ('[', '{')
            | (']', '}')
            | ('\\', '|')
            | (';', ':')
            | ('\'', '"')
            | ('`', '~')
            | (',', '<')
            | ('.', '>')
            | ('/', '?')
    )
}

/// Filters `input.text` against text-producing `shortcuts` already dispatched in the same frame,
/// returning only chars whose `Shortcut` was dropped by `winit`/`cpui` (e.g. Windows Numpad digits).
pub fn extract_unhandled_remote_text_chars(
    input_text: &str,
    shortcuts: &[Shortcut],
    space_pressed: bool,
    paste_shortcut_seen: bool,
) -> Vec<char> {
    if paste_shortcut_seen || input_text.is_empty() {
        return Vec::new();
    }
    let mut remaining: Vec<char> = input_text.chars().collect();
    if space_pressed
        && let Some(pos) = remaining.iter().position(|&c| c == ' ')
    {
        remaining.remove(pos);
    }
    for sc in shortcuts {
        if sc.mods.ctrl || sc.mods.cmd || sc.mods.alt {
            continue;
        }
        if let KeyCode::Char(sc_ch) = sc.key {
            if let Some(pos) = remaining
                .iter()
                .position(|&c| char_matches_shortcut_key(c, sc_ch))
            {
                remaining.remove(pos);
            } else if !remaining.is_empty() {
                // Non-US keyboard layout produced a different glyph for the same shortcut key;
                // consume one char so main-keyboard keys are never double-typed.
                remaining.remove(0);
            }
        }
    }
    remaining
}

async fn sync_local_clipboard_if_changed(
    client: Arc<KrpRemoteClient>,
    target_id: String,
    last_synced: Arc<AtomicU64>,
    last_remote_written: Arc<AtomicU64>,
    sync_lock: Arc<tokio::sync::Mutex<()>>,
) {
    let _guard = sync_lock.lock().await;
    let seq = kuku_remote_backend::desktop_host::poll_clipboard_seq_probe();
    if seq == 0
        || seq == last_synced.load(Ordering::Acquire)
        || seq == last_remote_written.load(Ordering::Acquire)
    {
        return;
    }
    let Ok(Ok(bundle)) = tokio::task::spawn_blocking(|| {
        kuku_remote_backend::desktop_host::read_local_clipboard_bundle_ex(false)
    })
    .await
    else {
        return;
    };
    let eff_seq = if bundle.seq > 0 { bundle.seq } else { seq };
    if eff_seq == last_remote_written.load(Ordering::Acquire) {
        last_synced.store(eff_seq, Ordering::Release);
        return;
    }
    let ok = if let Some(ref b64) = bundle.image_png_base64
        && !b64.trim().is_empty()
        && b64.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BASE64_LEN
    {
        client.set_clipboard_image(&target_id, b64).await.is_ok()
    } else if !bundle.text.is_empty() {
        client.set_clipboard(&target_id, &bundle.text).await.is_ok()
    } else {
        true
    };
    if ok {
        last_synced.store(eff_seq, Ordering::Release);
    }
}

fn is_builtin_editing_or_paste_shortcut(sc: Shortcut) -> bool {
    let command = if cfg!(target_os = "macos") {
        sc.mods.cmd
    } else {
        sc.mods.ctrl
    };
    let word = if cfg!(target_os = "macos") {
        sc.mods.alt
    } else {
        sc.mods.ctrl
    };
    match sc.key {
        KeyCode::Char('a' | 'c' | 'x' | 'v' | 'z') => command && !sc.mods.alt,
        KeyCode::Char('y') => command && !sc.mods.alt && !cfg!(target_os = "macos"),
        KeyCode::Named(Key::Left | Key::Right) => {
            word || (cfg!(target_os = "macos") && sc.mods.cmd)
        }
        KeyCode::Named(Key::Insert) => !cfg!(target_os = "macos") && (sc.mods.ctrl || sc.mods.shift),
        KeyCode::Named(Key::Delete) => !cfg!(target_os = "macos") && sc.mods.shift && !sc.mods.ctrl,
        _ => false,
    }
}

pub fn resolve_cpui_shortcut_hid_for_mode(
    sc: Shortcut,
    raw_hid_chars: bool,
    remote_is_macos: bool,
) -> Option<(u16, u8, Option<Key>)> {
    let mut mask = mods_to_hid_mask(sc.mods);
    if raw_hid_chars {
        let local_paste_cmd = if cfg!(target_os = "macos") {
            sc.mods.cmd
        } else {
            sc.mods.ctrl
        };
        if matches!(sc.key, KeyCode::Char('v' | 'V')) && local_paste_cmd && !sc.mods.alt {
            let remote_mod = if remote_is_macos { 0x08 } else { 0x01 };
            let shift_mod = if sc.mods.shift { 0x02 } else { 0 };
            return Some((0x19, remote_mod | shift_mod, None));
        }
        if !cfg!(target_os = "macos")
            && matches!(sc.key, KeyCode::Named(Key::Insert))
            && sc.mods.shift
            && !sc.mods.ctrl
            && !sc.mods.alt
        {
            return Some((0x49, 0x02, Some(Key::Insert)));
        }
        if is_builtin_editing_or_paste_shortcut(sc) {
            return None;
        }
        return match sc.key {
            KeyCode::Char(c) => {
                let (usage, needs_shift) = char_to_hid_usage_with_shift(c)?;
                if needs_shift {
                    mask |= 0x02;
                }
                Some((usage, mask, None))
            }
            KeyCode::Named(k) if mask != 0 => {
                named_key_to_hid_usage(k).map(|usage| (usage, mask, Some(k)))
            }
            _ => None,
        };
    }
    if mask == 0 || is_builtin_editing_or_paste_shortcut(sc) {
        return None;
    }
    match sc.key {
        KeyCode::Char(c) if sc.mods.ctrl || sc.mods.cmd || sc.mods.alt => {
            char_to_hid_usage(c).map(|usage| (usage, mask, None))
        }
        KeyCode::Named(k) => named_key_to_hid_usage(k).map(|usage| (usage, mask, Some(k))),
        _ => None,
    }
}

fn dispatch_cpui_shortcut(
    client: &KrpRemoteClient,
    sc: Shortcut,
    raw_hid_chars: bool,
    remote_is_macos: bool,
) -> Option<(Option<Key>, u16, u8)> {
    let (usage, mask, handled_named) =
        resolve_cpui_shortcut_hid_for_mode(sc, raw_hid_chars, remote_is_macos)?;
    if let Err(err) = client.send_hid_key_with_modifiers(usage, true, mask) {
        record_input_send_error_throttled("send_hid_shortcut_down", &err);
    }
    if let Err(err) = client.send_hid_key_with_modifiers(usage, false, 0) {
        record_input_send_error_throttled("send_hid_shortcut_up", &err);
    }
    Some((handled_named, usage, mask))
}

pub fn resolve_cpui_key_hid(key: Key, remote_is_macos: bool) -> Option<(u16, u8)> {
    let cmd_or_ctrl = if remote_is_macos { 0x08 } else { 0x01 };
    let word_mod = if remote_is_macos { 0x04 } else { 0x01 };
    let (usage, mods): (u16, u8) = match key {
        Key::WordLeft => (0x50, word_mod),
        Key::WordRight => (0x4F, word_mod),
        Key::SelectAll => (0x04, cmd_or_ctrl),
        Key::Copy => (0x06, cmd_or_ctrl),
        Key::Cut => (0x1B, cmd_or_ctrl),
        Key::Undo => (0x1D, cmd_or_ctrl),
        Key::Redo => {
            if remote_is_macos {
                (0x1D, 0x08 | 0x02) // Cmd+Shift+Z
            } else {
                (0x1C, 0x01) // Ctrl+Y
            }
        }
        other => (named_key_to_hid_usage(other)?, 0),
    };
    Some((usage, mods))
}

fn dispatch_cpui_key(
    client: &KrpRemoteClient,
    key: Key,
    remote_is_macos: bool,
) -> Option<(u16, u8)> {
    let (usage, mods) = resolve_cpui_key_hid(key, remote_is_macos)?;
    if let Err(err) = client.send_hid_key_with_modifiers(usage, true, mods) {
        record_input_send_error_throttled("send_hid_key_down", &err);
    }
    if let Err(err) = client.send_hid_key_with_modifiers(usage, false, 0) {
        record_input_send_error_throttled("send_hid_key_up", &err);
    }
    Some((usage, mods))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen, Sizing, Theme, Ui};

    #[test]
    fn single_frame_left_and_middle_click_emit_down_then_up() {
        let dst = Rect::new(100.0, 50.0, 400.0, 200.0);
        let mut prev_buttons = 0u8;
        let mut prev_norm = None;

        // Single-frame left click (`pressed=true, released=true, down=false`)
        let left_actions = compute_remote_pointer_actions(
            true,
            Some((300.0, 150.0)),
            dst,
            true,
            true,
            false,
            false,
            false,
            false,
            false,
            0,
            &mut prev_buttons,
            &mut prev_norm,
        );
        assert_eq!(
            left_actions,
            vec![
                PointerAction {
                    buttons: 0x01,
                    nx: 32_768,
                    ny: 32_768,
                },
                PointerAction {
                    buttons: 0x00,
                    nx: 32_768,
                    ny: 32_768,
                },
            ]
        );
        assert_eq!(prev_buttons, 0);

        // Single-frame middle click (`middle_pressed=true, middle_released=true, middle_down=false`)
        let middle_actions = compute_remote_pointer_actions(
            true,
            Some((300.0, 150.0)),
            dst,
            false,
            false,
            false,
            false,
            true,
            true,
            false,
            0,
            &mut prev_buttons,
            &mut prev_norm,
        );
        assert_eq!(
            middle_actions,
            vec![
                PointerAction {
                    buttons: 0x04,
                    nx: 32_768,
                    ny: 32_768,
                },
                PointerAction {
                    buttons: 0x00,
                    nx: 32_768,
                    ny: 32_768,
                },
            ]
        );

        // Secondary (right) click
        let right_actions = compute_remote_pointer_actions(
            true,
            Some((300.0, 150.0)),
            dst,
            false,
            false,
            false,
            true,
            false,
            false,
            false,
            0,
            &mut prev_buttons,
            &mut prev_norm,
        );
        assert_eq!(
            right_actions,
            vec![
                PointerAction {
                    buttons: 0x02,
                    nx: 32_768,
                    ny: 32_768,
                },
                PointerAction {
                    buttons: 0x00,
                    nx: 32_768,
                    ny: 32_768,
                },
            ]
        );
    }

    #[test]
    fn drag_continues_outside_hovered_area_until_release() {
        let dst = Rect::new(100.0, 50.0, 400.0, 200.0);
        let mut prev_buttons = 0u8;
        let mut prev_norm = None;

        // Press inside viewport
        let start = compute_remote_pointer_actions(
            true,
            Some((200.0, 100.0)),
            dst,
            true,
            false,
            true,
            false,
            false,
            false,
            false,
            0,
            &mut prev_buttons,
            &mut prev_norm,
        );
        assert_eq!(start.len(), 1);
        assert_eq!(start[0].buttons, 0x01);
        assert_eq!(prev_buttons, 0x01);

        // Move past the bottom-right edge (`hovered = false` while `down = true`)
        let drag_out = compute_remote_pointer_actions(
            false,
            Some((600.0, 400.0)),
            dst,
            false,
            false,
            true,
            false,
            false,
            false,
            false,
            0,
            &mut prev_buttons,
            &mut prev_norm,
        );
        assert_eq!(
            drag_out,
            vec![PointerAction {
                buttons: 0x01,
                nx: 65_535,
                ny: 65_535,
            }]
        );
        assert_eq!(prev_buttons, 0x01);

        // Release while outside (`down = false`)
        let release_out = compute_remote_pointer_actions(
            false,
            Some((600.0, 400.0)),
            dst,
            false,
            true,
            false,
            false,
            false,
            false,
            false,
            0,
            &mut prev_buttons,
            &mut prev_norm,
        );
        assert_eq!(
            release_out,
            vec![PointerAction {
                buttons: 0x00,
                nx: 65_535,
                ny: 65_535,
            }]
        );
        assert_eq!(prev_buttons, 0);
    }

    #[test]
    fn shortcut_hid_mapping_covers_ctrl_and_macos_cmd() {
        // Ctrl+S
        let ctrl_s = Shortcut {
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            key: KeyCode::Char('s'),
        };
        assert_eq!(
            resolve_cpui_shortcut_hid_for_mode(ctrl_s, false, false),
            Some((0x16, 0x01, None))
        );

        // Alt+F4
        let alt_f4 = Shortcut {
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
            key: KeyCode::Named(Key::F4),
        };
        assert_eq!(
            resolve_cpui_shortcut_hid_for_mode(alt_f4, false, false),
            Some((0x3D, 0x04, Some(Key::F4)))
        );

        // Editing shortcuts adapt modifier bit to remote host OS
        assert_eq!(resolve_cpui_key_hid(Key::SelectAll, false), Some((0x04, 0x01)));
        assert_eq!(resolve_cpui_key_hid(Key::SelectAll, true), Some((0x04, 0x08)));
        assert_eq!(resolve_cpui_key_hid(Key::Copy, false), Some((0x06, 0x01)));
        assert_eq!(resolve_cpui_key_hid(Key::Copy, true), Some((0x06, 0x08)));
    }

    #[test]
    fn compute_remote_wheel_scroll_scales_and_clamps_axes() {
        assert_eq!(compute_remote_wheel_scroll(0.0, 0.0, true), None);
        assert_eq!(compute_remote_wheel_scroll(0.005, -0.009, false), None);

        let notched = compute_remote_wheel_scroll(0.0, 40.0, true).expect("notched y");
        assert!(!notched.0);
        assert_eq!(notched.1, 0.0);
        assert!((notched.2 - (-88.0)).abs() < 0.01);

        let expected_smooth_mult = if cfg!(target_os = "windows") { 2.2 } else { 4.2 };
        let smooth = compute_remote_wheel_scroll(-10.0, 20.0, false).expect("smooth xy");
        assert!(!smooth.0);
        assert!((smooth.1 - 10.0 * expected_smooth_mult).abs() < 0.01);
        assert!((smooth.2 - (-20.0 * expected_smooth_mult)).abs() < 0.01);

        let clamped = compute_remote_wheel_scroll(-500.0, 500.0, true).expect("clamped");
        assert_eq!(clamped, (false, 480.0, -480.0));
    }

    #[test]
    fn manual_rotation_cycles_and_auto_resets_on_orientation_flip() {
        let mut deg = 0u16;
        deg = cycle_rotation_deg(deg);
        assert_eq!(deg, 90);
        deg = cycle_rotation_deg(deg);
        assert_eq!(deg, 180);
        deg = cycle_rotation_deg(deg);
        assert_eq!(deg, 270);
        deg = cycle_rotation_deg(deg);
        assert_eq!(deg, 0);

        let mut last_landscape = None;
        let mut manual_deg = 90u16;
        // First portrait frame establishes orientation without resetting.
        assert!(!update_frame_orientation_state(
            &mut last_landscape,
            &mut manual_deg,
            1080,
            1920,
        ));
        assert_eq!(last_landscape, Some(false));
        assert_eq!(manual_deg, 90);

        // Same orientation keeps manual rotation.
        assert!(!update_frame_orientation_state(
            &mut last_landscape,
            &mut manual_deg,
            720,
            1280,
        ));
        assert_eq!(manual_deg, 90);

        // Square frame does not flip orientation.
        assert!(!update_frame_orientation_state(
            &mut last_landscape,
            &mut manual_deg,
            1000,
            1000,
        ));
        assert_eq!(last_landscape, Some(false));
        assert_eq!(manual_deg, 90);

        // Flip to landscape auto-resets manual rotation to 0.
        assert!(update_frame_orientation_state(
            &mut last_landscape,
            &mut manual_deg,
            1920,
            1080,
        ));
        assert_eq!(last_landscape, Some(true));
        assert_eq!(manual_deg, 0);

        // Flip back to portrait with 180° set also auto-resets.
        manual_deg = 180;
        assert!(update_frame_orientation_state(
            &mut last_landscape,
            &mut manual_deg,
            1080,
            1920,
        ));
        assert_eq!(last_landscape, Some(false));
        assert_eq!(manual_deg, 0);
    }

    #[test]
    fn compute_video_dst_rect_swaps_aspect_for_90_and_270() {
        let viewport = Rect::new(0.0, 0.0, 1000.0, 1000.0);
        // Source frame is portrait 500x1000.
        let r0 = compute_video_dst_rect(viewport, 500, 1000, ScaleMode::Fit, 0);
        let r90 = compute_video_dst_rect(viewport, 500, 1000, ScaleMode::Fit, 90);
        let r180 = compute_video_dst_rect(viewport, 500, 1000, ScaleMode::Fit, 180);
        let r270 = compute_video_dst_rect(viewport, 500, 1000, ScaleMode::Fit, 270);

        assert!((r0.w - 500.0).abs() < 0.1 && (r0.h - 1000.0).abs() < 0.1);
        assert!((r90.w - 1000.0).abs() < 0.1 && (r90.h - 500.0).abs() < 0.1);
        assert!((r180.w - 500.0).abs() < 0.1 && (r180.h - 1000.0).abs() < 0.1);
        assert!((r270.w - 1000.0).abs() < 0.1 && (r270.h - 500.0).abs() < 0.1);

        // OneToOne inside a larger viewport also swaps draw dimensions for 90°/270°.
        let big_vp = Rect::new(0.0, 0.0, 1600.0, 1200.0);
        let one0 = compute_video_dst_rect(big_vp, 400, 800, ScaleMode::OneToOne, 0);
        let one90 = compute_video_dst_rect(big_vp, 400, 800, ScaleMode::OneToOne, 90);
        assert!((one0.w - 400.0).abs() < 0.1 && (one0.h - 800.0).abs() < 0.1);
        assert!((one90.w - 800.0).abs() < 0.1 && (one90.h - 400.0).abs() < 0.1);
    }

    #[test]
    fn compute_remote_pointer_actions_and_wheel_inverse_map_rotation() {
        let dst = Rect::new(0.0, 0.0, 1000.0, 1000.0);
        let px = 200.0; // u = 0.2
        let py = 700.0; // v = 0.7

        let expected = [
            (0u16, 0.2f32, 0.7f32),
            (90, 0.7, 0.8),
            (180, 0.8, 0.3),
            (270, 0.3, 0.2),
        ];
        for (deg, eu, ev) in expected {
            let mut prev_buttons = 0u8;
            let mut prev_norm = None;
            let acts = compute_remote_pointer_actions(
                true,
                Some((px, py)),
                dst,
                false,
                false,
                false,
                false,
                false,
                false,
                false,
                deg,
                &mut prev_buttons,
                &mut prev_norm,
            );
            assert_eq!(acts.len(), 1, "deg={deg}");
            let exp_nx = (eu * 65_535.0).round() as i32;
            let exp_ny = (ev * 65_535.0).round() as i32;
            assert!((acts[0].nx - exp_nx).abs() <= 1, "deg={deg} nx={}", acts[0].nx);
            assert!((acts[0].ny - exp_ny).abs() <= 1, "deg={deg} ny={}", acts[0].ny);
        }

        // Wheel deltas follow the same inverse rotation Jacobian.
        assert_eq!(inverse_rotate_wheel_delta(10.0, -25.0, 0), (10.0, -25.0));
        assert_eq!(inverse_rotate_wheel_delta(10.0, -25.0, 90), (-25.0, -10.0));
        assert_eq!(inverse_rotate_wheel_delta(10.0, -25.0, 180), (-10.0, 25.0));
        assert_eq!(inverse_rotate_wheel_delta(10.0, -25.0, 270), (25.0, 10.0));
    }

    #[test]
    fn cpui_offscreen_button_and_custom_area_receive_clicks() {
        struct Harness {
            button_clicks: u32,
            area_actions: Vec<PointerAction>,
            prev_buttons: u8,
            prev_norm: Option<(i32, i32)>,
            area_rect: Rect,
            button_rect: Rect,
        }

        impl App for Harness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().p(12).gap(10).children(|ui| {
                    let btn = ui.button("Connect").response();
                    if btn.rect().w > 0.0 {
                        self.button_rect = btn.rect();
                    }
                    if btn.clicked() {
                        self.button_clicks += 1;
                    }
                    let area = ui
                        .custom_area(REMOTE_SCREEN_TAG, Sizing::FILL, Sizing::FILL)
                        .focusable()
                        .ime()
                        .keys(ALL_REMOTE_KEYS)
                        .response();
                    if area.rect().w > 0.0 {
                        self.area_rect = area.rect();
                    }
                    let input = ui.input();
                    let acts = compute_remote_pointer_actions(
                        area.hovered(),
                        input.pointer,
                        area.rect(),
                        input.pressed,
                        input.released,
                        input.down,
                        input.secondary,
                        input.middle_pressed,
                        input.middle_released,
                        input.middle_down,
                        0,
                        &mut self.prev_buttons,
                        &mut self.prev_norm,
                    );
                    self.area_actions.extend(acts);
                });
            }
        }

        let mut target = Offscreen::new(640.0, 480.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        let mut app = Harness {
            button_clicks: 0,
            area_actions: Vec::new(),
            prev_buttons: 0,
            prev_norm: None,
            area_rect: Rect::default(),
            button_rect: Rect::default(),
        };

        // Frame 1: initial layout
        ctx.frame(&mut target, &mut app);
        assert!(app.button_rect.w > 0.0 && app.button_rect.h > 0.0);
        assert!(app.area_rect.w > 10.0 && app.area_rect.h > 10.0);

        // Single-frame click on the button
        let bx = app.button_rect.x + app.button_rect.w * 0.5;
        let by = app.button_rect.y + app.button_rect.h * 0.5;
        ctx.input.pointer = Some((bx, by));
        ctx.input.pressed = true;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.button_clicks, 1);

        // Single-frame click on the remote custom area
        let ax = app.area_rect.x + app.area_rect.w * 0.5;
        let ay = app.area_rect.y + app.area_rect.h * 0.5;
        ctx.input.pointer = Some((ax, ay));
        ctx.frame(&mut target, &mut app); // hover update
        ctx.input.pressed = true;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        assert!(
            app.area_actions.iter().any(|a| a.buttons == 0x01)
                && app.area_actions.iter().any(|a| a.buttons == 0x00),
            "expected down+up pointer actions on custom_area, got {:?}",
            app.area_actions
        );
    }

    #[test]
    fn end_to_end_lite_viewer_clicks_and_keys_reach_krp_host() {
        use std::path::{Path, PathBuf};
        use std::sync::Mutex;

        use cpui::{App, Context, Offscreen, Sizing, Theme, Ui};
        use kuku_proto::{KrpInputPacket, RemoteAppEntry, TargetCapabilities};
        use kuku_remote::{RemoteHostBackend, spawn_krp_host_server};

        struct MockWindowsHost {
            staging: PathBuf,
            received: Arc<Mutex<Vec<(String, KrpInputPacket)>>>,
        }

        impl RemoteHostBackend for MockWindowsHost {
            fn host_identity(&self) -> (String, String, String) {
                (
                    "win-host-e2e".into(),
                    "Win11 Test Host".into(),
                    "windows".into(),
                )
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("654321")
            }
            fn verify_pin_channel_bound(
                &self,
                transcript_id: &[u8; 32],
                proof: &str,
            ) -> Option<bool> {
                Some(kuku_remote::verify_exact_pin_channel_binding(
                    transcript_id,
                    proof,
                    "654321",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: "Primary Monitor".into(),
                    status: "online".into(),
                    resolution: (1920, 1080),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: TargetCapabilities::for_desktop_host(
                        kuku_proto::RemoteNodeKind::WindowsDesktop,
                        1,
                        60,
                    ),
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _t: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _t: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _t: &str, _n: Option<&str>) -> Result<String, String> {
                Err("unsupported".into())
            }
            fn list_apps(&self, _t: &str) -> Result<Vec<RemoteAppEntry>, String> {
                Ok(Vec::new())
            }
            fn launch_app(
                &self,
                _t: &str,
                _p: &str,
                _a: bool,
                _o: Option<&str>,
            ) -> Result<String, String> {
                Ok("ok".into())
            }
            fn install_staged_package(
                &self,
                _t: &str,
                _p: &Path,
                _a: bool,
            ) -> Result<(Option<String>, String), String> {
                Ok((None, "ok".into()))
            }
            fn get_clipboard(&self, _t: &str) -> Result<String, String> {
                Ok(String::new())
            }
            fn set_clipboard(&self, _t: &str, _text: &str) -> Result<(), String> {
                Ok(())
            }
            fn latest_frame_seq(&self, _t: &str) -> Option<u32> {
                None
            }
            fn latest_rgba_frame(&self, _t: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn send_key_combo(&self, _t: &str, combo: &str) -> Result<String, String> {
                Ok(format!("combo:{combo}"))
            }
            fn dispatch_input(&self, target_id: &str, packet: KrpInputPacket) -> Result<(), String> {
                self.received
                    .lock()
                    .unwrap()
                    .push((target_id.to_owned(), packet));
                Ok(())
            }
        }

        let tmp_dir = std::env::temp_dir().join(format!(
            "kuku-lite-e2e-input-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let staging_dir = tmp_dir.join("staging");
        let data_dir = tmp_dir.join("data");
        std::fs::create_dir_all(&staging_dir).expect("create staging");
        std::fs::create_dir_all(&data_dir).expect("create data");

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build test tokio runtime");
        kuku_remote_backend::register_runtime_handle(rt.handle().clone());

        let received = Arc::new(Mutex::new(Vec::new()));
        let mock_host = Arc::new(MockWindowsHost {
            staging: staging_dir,
            received: Arc::clone(&received),
        });
        let (stop_tx, stop_rx) = watch::channel(false);
        let port = rt
            .block_on(async {
                spawn_krp_host_server(
                    "127.0.0.1:0",
                    Arc::clone(&mock_host) as Arc<dyn RemoteHostBackend>,
                    stop_rx,
                )
            })
            .expect("spawn_krp_host_server");

        let backend = Arc::new(RemoteAppState::with_data_dir_headless_mcp(data_dir));
        let (msg_tx, _msg_rx) = tokio::sync::mpsc::unbounded_channel::<LiteMsg>();
        let ui_port = Arc::new(LiteUiPort::new(msg_tx.clone(), false));

        let session = rt
            .block_on(connect_direct(
                format!("127.0.0.1:{port}"),
                Some("654321".to_owned()),
                Arc::clone(&backend),
                ui_port,
                msg_tx,
            ))
            .expect("connect_direct to mock windows host");

        struct ViewerHarness {
            session: ActiveRemoteSession,
            prev_buttons: u8,
            prev_norm: Option<(i32, i32)>,
            needs_focus: bool,
            area_rect: Rect,
        }

        impl App for ViewerHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let area = ui
                    .custom_area(REMOTE_SCREEN_TAG, Sizing::FILL, Sizing::FILL)
                    .focusable()
                    .ime()
                    .keys(ALL_REMOTE_KEYS)
                    .response();
                if area.rect().w > 0.0 {
                    self.area_rect = area.rect();
                }
                handle_remote_input(
                    &mut self.session,
                    &area,
                    ui,
                    area.rect(),
                    &mut self.prev_buttons,
                    &mut self.prev_norm,
                    &mut self.needs_focus,
                );
            }
        }

        let mut target = Offscreen::new(800.0, 600.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        let mut harness = ViewerHarness {
            session,
            prev_buttons: 0,
            prev_norm: None,
            needs_focus: true,
            area_rect: Rect::default(),
        };

        // Initial frame to establish layout & focus
        ctx.frame(&mut target, &mut harness);
        assert!(harness.area_rect.w > 100.0 && harness.area_rect.h > 100.0);

        let cx = harness.area_rect.x + harness.area_rect.w * 0.5;
        let cy = harness.area_rect.y + harness.area_rect.h * 0.5;

        // 1. Hover move
        ctx.input.pointer = Some((cx, cy));
        ctx.frame(&mut target, &mut harness);

        // 2. Normal press + release click across two frames
        ctx.input.pointer = Some((cx + 20.0, cy + 10.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut harness);

        ctx.input.pointer = Some((cx + 20.0, cy + 10.0));
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut harness);

        // 3. Single-frame quick click (tap-to-click)
        ctx.input.pointer = Some((cx - 10.0, cy - 10.0));
        ctx.input.pressed = true;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut harness);

        // 4. Right click
        ctx.input.pointer = Some((cx, cy));
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut harness);

        // Desktop hosts default to raw HID key passthrough (`use_local_ime = false`) so the
        // remote host's native IME can compose directly at its text caret.
        assert!(!harness.session.use_local_ime);

        // 5. Enter key press
        ctx.input.keys.push(Key::Enter);
        ctx.frame(&mut target, &mut harness);

        // 6. Unmodified 'a' character shortcut reaches Windows host as raw HID 0x04
        ctx.input.shortcuts.push(Shortcut {
            mods: Mods::default(),
            key: KeyCode::Char('a'),
        });
        ctx.frame(&mut target, &mut harness);

        // 7. Standalone Shift press + release (IME toggle)
        ctx.input.shift = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.shift = false;
        ctx.frame(&mut target, &mut harness);

        let mut all_arrived = false;
        for _ in 0..100 {
            // Pump one more viewer frame so ack is polled into `last_input_ack_gen`
            ctx.frame(&mut target, &mut harness);
            let packets = received.lock().unwrap();
            let has_left_down = packets.iter().filter(|(_, p)| {
                matches!(p, KrpInputPacket::PointerMouse { relative: false, buttons, .. } if *buttons == 0x01)
            }).count() >= 2;
            let has_right_down = packets.iter().any(|(_, p)| {
                matches!(p, KrpInputPacket::PointerMouse { relative: false, buttons, .. } if *buttons == 0x02)
            });
            let has_left_up = packets.iter().filter(|(_, p)| {
                matches!(p, KrpInputPacket::PointerMouse { relative: false, buttons, .. } if *buttons == 0x00)
            }).count() >= 2;
            let has_enter_down = packets.iter().any(|(_, p)| {
                matches!(p, KrpInputPacket::HidKey { usb_hid_usage: 0x28, pressed: true, .. })
            });
            let has_letter_a_down = packets.iter().any(|(_, p)| {
                matches!(p, KrpInputPacket::HidKey { usb_hid_usage: 0x04, pressed: true, .. })
            });
            let has_shift_down = packets.iter().any(|(_, p)| {
                matches!(p, KrpInputPacket::HidKey { usb_hid_usage: 0xE1, pressed: true, .. })
            });
            let has_shift_up = packets.iter().any(|(_, p)| {
                matches!(p, KrpInputPacket::HidKey { usb_hid_usage: 0xE1, pressed: false, .. })
            });
            let acked = matches!(
                harness.session.client.latest_input_ack(),
                Some((_, ack)) if ack.status == InputAckStatus::Acked
            );
            if has_left_down
                && has_right_down
                && has_left_up
                && has_enter_down
                && has_letter_a_down
                && has_shift_down
                && has_shift_up
                && acked
            {
                all_arrived = true;
                break;
            }
            drop(packets);
            std::thread::sleep(Duration::from_millis(20));
        }

        let captured = received.lock().unwrap().clone();
        assert!(
            all_arrived,
            "expected left down+up (normal + single-frame), right click, Enter key, standalone Shift down+up, and InputAckStatus::Acked; got packets={captured:?}, ack={:?}",
            harness.session.client.latest_input_ack()
        );

        harness.session.shutdown();
        let _ = stop_tx.send(true);
        drop(rt);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn standalone_modifier_edge_avoids_duplicates_and_releases_cleanly() {
        let mut held = false;
        // Standalone press -> hold -> release
        assert_eq!(compute_standalone_modifier_edge(true, &mut held, false), Some(true));
        assert!(held);
        assert_eq!(compute_standalone_modifier_edge(true, &mut held, false), None);
        assert_eq!(compute_standalone_modifier_edge(false, &mut held, false), Some(false));
        assert!(!held);
        assert_eq!(compute_standalone_modifier_edge(false, &mut held, false), None);

        // Same-frame chord suppresses standalone down and avoids spurious up
        assert_eq!(compute_standalone_modifier_edge(true, &mut held, true), None);
        assert!(!held);
        assert_eq!(compute_standalone_modifier_edge(false, &mut held, false), None);

        // Multi-frame chord: press -> chord -> release (even if chord is true on release frame)
        assert_eq!(compute_standalone_modifier_edge(true, &mut held, false), Some(true));
        assert_eq!(compute_standalone_modifier_edge(true, &mut held, true), None);
        assert_eq!(compute_standalone_modifier_edge(false, &mut held, true), Some(false));
        assert!(!held);
    }

    #[test]
    fn kcremote_host_id_preserves_hyphens_for_cloud_and_derives_peer_code_for_relay() {
        let host_id = "kcremote-a1b2c3d4e5f6";
        assert!(is_kcremote_host_id(host_id));
        assert!(is_kcremote_host_id("  KCREMOTE-portable-1234abcd  "));
        assert!(!is_kcremote_host_id("kcremote-"));
        assert!(!is_kcremote_host_id("kcremote-host.local"));
        assert!(!is_kcremote_host_id("kcremote-host:19850"));
        assert!(!is_kcremote_host_id("384 920 174"));

        let expected_relay = kuku_proto::derive_peer_code(host_id);
        assert_eq!(
            resolve_peer_lookup_targets(&format!("  {host_id}  ")),
            Some((host_id.to_owned(), expected_relay))
        );
        assert_eq!(
            resolve_peer_lookup_targets("384 920 174"),
            Some(("384920174".to_owned(), "384920174".to_owned()))
        );
        assert_eq!(resolve_peer_lookup_targets("   "), None);

        assert!(is_quick_connect_peer_input(host_id));
        assert!(is_quick_connect_peer_input("384 920 174"));
        assert!(is_quick_connect_peer_input("384-920-174"));
        assert!(is_quick_connect_peer_input("384920174"));
        assert!(!is_quick_connect_peer_input("192.168.1.100:19850"));
        assert!(!is_quick_connect_peer_input("192.168.1.100"));
        assert!(!is_quick_connect_peer_input("my-lan-host:19850"));
        assert!(!is_quick_connect_peer_input("host.local"));
    }

    #[test]
    fn remote_ime_mode_and_raw_hid_shortcut_resolution_behave_cleanly() {
        assert!(!default_use_local_ime_for_host_platform("windows"));
        assert!(!default_use_local_ime_for_host_platform("macOS"));
        assert!(!default_use_local_ime_for_host_platform("linux"));
        assert!(default_use_local_ime_for_host_platform("android"));
        assert!(default_use_local_ime_for_host_platform("iOS"));
        assert!(default_use_local_ime_for_host_platform("HarmonyOS"));

        let plain_n = Shortcut {
            mods: Mods::default(),
            key: KeyCode::Char('n'),
        };
        assert_eq!(resolve_cpui_shortcut_hid_for_mode(plain_n, true, false), Some((0x11, 0, None)));
        assert_eq!(resolve_cpui_shortcut_hid_for_mode(plain_n, false, false), None);

        let shift_a = Shortcut {
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
            key: KeyCode::Char('a'),
        };
        assert_eq!(resolve_cpui_shortcut_hid_for_mode(shift_a, true, false), Some((0x04, 0x02, None)));

        let bang = Shortcut {
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
            key: KeyCode::Char('!'),
        };
        assert_eq!(resolve_cpui_shortcut_hid_for_mode(bang, true, false), Some((0x1E, 0x02, None)));

        let paste = Shortcut {
            mods: if cfg!(target_os = "macos") {
                Mods {
                    cmd: true,
                    ..Mods::default()
                }
            } else {
                Mods {
                    ctrl: true,
                    ..Mods::default()
                }
            },
            key: KeyCode::Char('v'),
        };
        assert_eq!(resolve_cpui_shortcut_hid_for_mode(paste, true, false), Some((0x19, 0x01, None)));
        assert_eq!(resolve_cpui_shortcut_hid_for_mode(paste, true, true), Some((0x19, 0x08, None)));

        let copy = Shortcut {
            mods: if cfg!(target_os = "macos") {
                Mods {
                    cmd: true,
                    ..Mods::default()
                }
            } else {
                Mods {
                    ctrl: true,
                    ..Mods::default()
                }
            },
            key: KeyCode::Char('c'),
        };
        assert_eq!(resolve_cpui_shortcut_hid_for_mode(copy, true, false), None);

        let plain_space = Shortcut {
            mods: Mods::default(),
            key: KeyCode::Named(Key::Space),
        };
        assert_eq!(resolve_cpui_shortcut_hid_for_mode(plain_space, true, false), None);

        let ctrl_space = Shortcut {
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            key: KeyCode::Named(Key::Space),
        };
        assert_eq!(
            resolve_cpui_shortcut_hid_for_mode(ctrl_space, true, false),
            Some((0x2C, 0x01, Some(Key::Space)))
        );
    }

    #[test]
    fn lan_only_mode_does_not_block_outbound_connect_mesh_node_wan_path() {
        use std::path::{Path, PathBuf};
        use kuku_proto::{KrpInputPacket, RemoteAppEntry, TargetCapabilities};
        use kuku_remote::{RemoteHostBackend, spawn_krp_host_server};

        struct MockWanTargetHost {
            staging: PathBuf,
        }

        impl RemoteHostBackend for MockWanTargetHost {
            fn host_identity(&self) -> (String, String, String) {
                (
                    "remote-wan-target-1".into(),
                    "Remote WAN Target".into(),
                    "windows".into(),
                )
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("654321")
            }
            fn verify_pin_channel_bound(
                &self,
                transcript_id: &[u8; 32],
                proof: &str,
            ) -> Option<bool> {
                Some(kuku_remote::verify_exact_pin_channel_binding(
                    transcript_id,
                    proof,
                    "654321",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: "Primary Monitor".into(),
                    status: "online".into(),
                    resolution: (1920, 1080),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: TargetCapabilities::for_desktop_host(
                        kuku_proto::RemoteNodeKind::WindowsDesktop,
                        1,
                        60,
                    ),
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _t: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _t: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _t: &str, _n: Option<&str>) -> Result<String, String> {
                Err("unsupported".into())
            }
            fn list_apps(&self, _t: &str) -> Result<Vec<RemoteAppEntry>, String> {
                Ok(Vec::new())
            }
            fn launch_app(
                &self,
                _t: &str,
                _p: &str,
                _a: bool,
                _o: Option<&str>,
            ) -> Result<String, String> {
                Ok("ok".into())
            }
            fn install_staged_package(
                &self,
                _t: &str,
                _p: &Path,
                _a: bool,
            ) -> Result<(Option<String>, String), String> {
                Ok((None, "ok".into()))
            }
            fn get_clipboard(&self, _t: &str) -> Result<String, String> {
                Ok(String::new())
            }
            fn set_clipboard(&self, _t: &str, _text: &str) -> Result<(), String> {
                Ok(())
            }
            fn latest_frame_seq(&self, _t: &str) -> Option<u32> {
                None
            }
            fn latest_rgba_frame(&self, _t: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn send_key_combo(&self, _t: &str, combo: &str) -> Result<String, String> {
                Ok(format!("combo:{combo}"))
            }
            fn dispatch_input(&self, _target_id: &str, _packet: KrpInputPacket) -> Result<(), String> {
                Ok(())
            }
        }

        let tmp_dir = std::env::temp_dir().join(format!(
            "kuku-lite-lan-only-outbound-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let staging_dir = tmp_dir.join("staging");
        let data_dir = tmp_dir.join("data");
        std::fs::create_dir_all(&staging_dir).expect("create staging");
        std::fs::create_dir_all(&data_dir).expect("create data");

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build test tokio runtime");
        kuku_remote_backend::register_runtime_handle(rt.handle().clone());

        let mock_host = Arc::new(MockWanTargetHost {
            staging: staging_dir,
        });
        let (stop_tx, stop_rx) = watch::channel(false);
        let port = rt
            .block_on(async {
                spawn_krp_host_server(
                    "127.0.0.1:0",
                    Arc::clone(&mock_host) as Arc<dyn RemoteHostBackend>,
                    stop_rx,
                )
            })
            .expect("spawn_krp_host_server");

        let backend = Arc::new(RemoteAppState::with_data_dir_headless_mcp(data_dir));
        backend
            .agent_backend
            .set_lan_only_and_guard_banner_options_with_overlay(Some(true), None, None);
        assert!(backend.is_lan_only_mode());

        let (msg_tx, _msg_rx) = tokio::sync::mpsc::unbounded_channel::<LiteMsg>();
        let ui_port = Arc::new(LiteUiPort::new(msg_tx.clone(), false));
        let wan_only_node = MeshNodeSummary {
            device_id: "remote-wan-target-1".to_owned(),
            user_id: String::new(),
            display_name: "Remote WAN Target".to_owned(),
            os_platform: "windows".to_owned(),
            node_kind: kuku_proto::RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: None,
            krp_port: port,
            lan_addrs: Vec::new(),
            wan_addrs: vec![format!("127.0.0.1:{port}")],
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: true,
            online: true,
            last_seen_ms: 1,
            targets: Vec::new(),
            ext: kuku_proto::KrpExtBag::new(),
        };

        let session = rt
            .block_on(connect_mesh_node(
                wan_only_node,
                Some("654321".to_owned()),
                None,
                None,
                None,
                Arc::clone(&backend),
                ui_port,
                msg_tx,
            ))
            .expect("outbound connect_mesh_node with wan_addrs must succeed even when local lan_only_mode=true");
        assert_eq!(session.host_id, "remote-wan-target-1");
        assert!(backend.is_lan_only_mode());

        session.client.disconnect();
        drop(session);
        let _ = stop_tx.send(true);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn numpad_text_recovery_avoids_double_typing_and_paste_injection() {
        let no_mods = Mods::default();
        let shift_mods = Mods {
            shift: true,
            ..Mods::default()
        };

        // Main-row digit `1` -> already dispatched via shortcut -> empty leftovers.
        assert!(extract_unhandled_remote_text_chars(
            "1",
            &[Shortcut { mods: no_mods, key: KeyCode::Char('1') }],
            false,
            false,
        )
        .is_empty());

        // Shifted `Shift+1` -> `!` matches `'1'` -> empty leftovers.
        assert!(extract_unhandled_remote_text_chars(
            "!",
            &[Shortcut { mods: shift_mods, key: KeyCode::Char('1') }],
            false,
            false,
        )
        .is_empty());

        // Windows Numpad `0..9` and `.` (no shortcut emitted by cpui/winit) -> recovered cleanly.
        let got = extract_unhandled_remote_text_chars("123.45", &[], false, false);
        assert_eq!(got, vec!['1', '2', '3', '.', '4', '5']);
        let usages: Vec<Option<u16>> = got.into_iter().map(numpad_char_to_hid_usage).collect();
        assert_eq!(
            usages,
            vec![
                Some(0x59),
                Some(0x5A),
                Some(0x5B),
                Some(0x63),
                Some(0x5C),
                Some(0x5D),
            ]
        );
        assert_eq!(numpad_char_to_hid_usage('0'), Some(0x62));

        // Mixed main `'a'` + Numpad `'5'` in same frame -> only `'5'` remains.
        assert_eq!(
            extract_unhandled_remote_text_chars(
                "a5",
                &[Shortcut { mods: no_mods, key: KeyCode::Char('a') }],
                false,
                false,
            ),
            vec!['5']
        );

        // Paste frame (`Ctrl+V` with clipboard text in `input.text`) -> never typed as digits.
        assert!(extract_unhandled_remote_text_chars("12345", &[], false, true).is_empty());
    }

    #[test]
    fn video_paint_revision_distinguishes_session_uids() {
        for &(video_rev, rot) in &[(0u64, 0u16), (1, 90), (42, 180), (u64::MAX / 8, 270)] {
            let r1 = video_paint_revision_for_session(1, video_rev, rot);
            let r2 = video_paint_revision_for_session(2, video_rev, rot);
            let r3 = video_paint_revision_for_session(100, video_rev, rot);
            assert_ne!(
                r1, r2,
                "expected distinct paint revision for session 1 vs 2 at rev={video_rev}, rot={rot}"
            );
            assert_ne!(
                r1, r3,
                "expected distinct paint revision for session 1 vs 100 at rev={video_rev}, rot={rot}"
            );
            assert_ne!(
                r2, r3,
                "expected distinct paint revision for session 2 vs 100 at rev={video_rev}, rot={rot}"
            );
            // Deterministic for identical inputs.
            assert_eq!(r1, video_paint_revision_for_session(1, video_rev, rot));
        }
    }
}
