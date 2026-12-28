//! SEAM-2: Programmable `FaultHostBackend` for deterministic L3 loopback E2E testing.
//! Supports first-frame delay / 0-frame blackhole toggling, slow blocking RPC injection
//! (`list_display_modes`, `get_clipboard_bundle`, `list_targets`), pre-login DPMS rounds,
//! `lan_only_mode` + `allow_overlay_lan_direct`, and handoff token verification.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kuku_proto::{
    ClipboardFileItem, DisplayModesSnapshot, DisplayResolutionOption, KrpInputPacket,
    RemoteAppEntry, RemoteNodeKind, RemoteTargetSummary, TargetCapabilities, VideoFrameCodec,
};
use kuku_remote::e2ee::verify_exact_pin_channel_binding;
use kuku_remote::server::RemoteHostBackend;

type VideoRingEntry = (u32, bool, Arc<Vec<u8>>);

pub struct FaultHostBackend {
    pub host_id: String,
    pub pin: String,
    pub owner_uid: Option<String>,
    pub ring: Mutex<VecDeque<VideoRingEntry>>,
    pub next_seq: AtomicU32,
    pub suppress_frames: AtomicBool,
    pub slow_list_targets_ms: AtomicU64,
    pub slow_display_modes_ms: AtomicU64,
    pub slow_clipboard_ms: AtomicU64,
    pub lan_only_mode: AtomicBool,
    pub allow_overlay: AtomicBool,
    pub connect_events: AtomicUsize,
    pub disconnect_events: AtomicUsize,
    pub keyframe_requests: AtomicUsize,
    pub prelogin_dpms_off_after_disconnect: AtomicBool,
    pub extra_display_enabled: AtomicBool,
    /// Simulates macOS SCStream zero-frame false-alive (`_active == true, _lastPixelBuf == None, _h264Seq == 0`)
    /// recovering via throttled single-shot capture fallback when `request_h264_keyframe` fires.
    pub zero_frame_single_shot_fallback: AtomicBool,
    pub zero_frame_fallback_shots: AtomicUsize,
    pub zero_frame_fallback_deliver_on_shot: AtomicUsize,
    pub last_zero_frame_shot_ms: AtomicU64,
    pub started_at: std::time::Instant,
    pub handoff_token: Mutex<Option<String>>,
    staging: PathBuf,
}

impl FaultHostBackend {
    pub fn new(host_id: &str, pin: &str) -> Arc<Self> {
        let staging = std::env::temp_dir().join(format!(
            "kuku_fault_host_{}_{}",
            host_id,
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&staging);
        Arc::new(Self {
            host_id: host_id.to_owned(),
            pin: pin.to_owned(),
            owner_uid: Some("u-test-owner".to_owned()),
            ring: Mutex::new(VecDeque::new()),
            next_seq: AtomicU32::new(0),
            suppress_frames: AtomicBool::new(false),
            slow_list_targets_ms: AtomicU64::new(0),
            slow_display_modes_ms: AtomicU64::new(0),
            slow_clipboard_ms: AtomicU64::new(0),
            lan_only_mode: AtomicBool::new(false),
            allow_overlay: AtomicBool::new(true),
            connect_events: AtomicUsize::new(0),
            disconnect_events: AtomicUsize::new(0),
            keyframe_requests: AtomicUsize::new(0),
            prelogin_dpms_off_after_disconnect: AtomicBool::new(false),
            extra_display_enabled: AtomicBool::new(false),
            zero_frame_single_shot_fallback: AtomicBool::new(false),
            zero_frame_fallback_shots: AtomicUsize::new(0),
            zero_frame_fallback_deliver_on_shot: AtomicUsize::new(1),
            last_zero_frame_shot_ms: AtomicU64::new(0),
            started_at: std::time::Instant::now(),
            handoff_token: Mutex::new(None),
            staging,
        })
    }

    pub fn push_idr_frame(&self) -> u32 {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let annex_b = Arc::new(vec![
            0,
            0,
            0,
            1,
            0x67,
            0x42,
            0xE0,
            0x28,
            0,
            0,
            0,
            1,
            0x68,
            0xCE,
            0x38,
            0x80,
            0,
            0,
            0,
            1,
            0x65,
            0x88,
            (seq & 0xFF) as u8,
        ]);
        let mut q = self.ring.lock().unwrap();
        if q.len() >= 16 {
            q.pop_front();
        }
        q.push_back((seq, true, annex_b));
        seq
    }

    pub fn set_suppress_frames(&self, suppress: bool) {
        self.suppress_frames.store(suppress, Ordering::SeqCst);
    }

    pub fn set_handoff_token(&self, tok: Option<&str>) {
        if let Ok(mut g) = self.handoff_token.lock() {
            *g = tok.map(str::to_owned);
        }
    }
}

impl RemoteHostBackend for FaultHostBackend {
    fn host_identity(&self) -> (String, String, String) {
        (
            self.host_id.clone(),
            format!("FaultHost-{}", self.host_id),
            "macos".into(),
        )
    }

    fn requires_pin(&self) -> bool {
        !self.pin.is_empty()
    }

    fn verify_pin(&self, candidate: Option<&str>) -> bool {
        if self.pin.is_empty() {
            return true;
        }
        if candidate == Some(self.pin.as_str()) {
            return true;
        }
        if let Ok(g) = self.handoff_token.lock()
            && let Some(ref ht) = *g
            && candidate == Some(ht.as_str())
        {
            return true;
        }
        false
    }

    fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
        if self.pin.is_empty() {
            return Some(true);
        }
        if verify_exact_pin_channel_binding(tid, proof, &self.pin) {
            return Some(true);
        }
        if let Ok(g) = self.handoff_token.lock()
            && let Some(ref ht) = *g
            && verify_exact_pin_channel_binding(tid, proof, ht)
        {
            return Some(true);
        }
        Some(false)
    }

    fn bound_account_user_id(&self) -> Option<String> {
        self.owner_uid.clone()
    }

    fn is_lan_only_mode(&self) -> bool {
        self.lan_only_mode.load(Ordering::Relaxed)
    }

    fn allow_overlay_lan_direct(&self) -> bool {
        self.allow_overlay.load(Ordering::Relaxed)
    }

    fn staging_dir(&self) -> PathBuf {
        self.staging.clone()
    }

    fn on_controller_connected(
        &self,
        _session_id: &str,
        _client_name: &str,
        _client_platform: &str,
        _peer_addr: &str,
        _is_relay: bool,
    ) {
        self.connect_events.fetch_add(1, Ordering::SeqCst);
        // Simulate DPMS wake on reconnect: once a controller connects, resume pushing frames.
        if self.prelogin_dpms_off_after_disconnect.load(Ordering::SeqCst) {
            self.suppress_frames.store(false, Ordering::SeqCst);
            self.push_idr_frame();
        }
    }

    fn on_controller_disconnected(&self, _session_id: &str) {
        self.disconnect_events.fetch_add(1, Ordering::SeqCst);
        if self.prelogin_dpms_off_after_disconnect.load(Ordering::SeqCst) {
            self.suppress_frames.store(true, Ordering::SeqCst);
        }
    }

    fn list_targets(&self) -> Vec<RemoteTargetSummary> {
        let delay = self.slow_list_targets_ms.load(Ordering::Relaxed);
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        let mut out = vec![RemoteTargetSummary {
            id: "display-0".into(),
            name: "Main Display".into(),
            status: "online".into(),
            resolution: (1920, 1080),
            refresh_rate: 60,
            android_api: None,
            capabilities: TargetCapabilities::for_desktop_host(
                RemoteNodeKind::MacOsDesktop,
                if self.extra_display_enabled.load(Ordering::Relaxed) { 2 } else { 1 },
                60,
            ),
            battery_percent: None,
        }];
        if self.extra_display_enabled.load(Ordering::Relaxed) {
            out.push(RemoteTargetSummary {
                id: "display-1".into(),
                name: "Secondary Display".into(),
                status: "online".into(),
                resolution: (1920, 1080),
                refresh_rate: 60,
                android_api: None,
                capabilities: TargetCapabilities::for_desktop_host(
                    RemoteNodeKind::MacOsDesktop,
                    2,
                    60,
                ),
                battery_percent: None,
            });
        }
        out
    }

    fn list_display_modes(&self, _target_id: &str) -> Result<DisplayModesSnapshot, String> {
        let delay = self.slow_display_modes_ms.load(Ordering::Relaxed);
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        Ok(DisplayModesSnapshot {
            current: (1920, 1080),
            original: (1920, 1080),
            modes: vec![DisplayResolutionOption {
                width: 1920,
                height: 1080,
                is_native: true,
                has_hi_dpi: false,
                has_lo_dpi: true,
            }],
            current_hi_dpi: false,
            supports_hi_dpi: false,
            current_scale_percent: Some(100),
            recommended_scale_percent: Some(100),
            scale_options: vec![100],
        })
    }

    fn get_clipboard_bundle(
        &self,
        _target_id: &str,
    ) -> Option<(Option<String>, Vec<ClipboardFileItem>, u64)> {
        let delay = self.slow_clipboard_ms.load(Ordering::Relaxed);
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        Some((Some("ok".into()), Vec::new(), 1))
    }

    fn start_target(&self, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn stop_target(&self, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
        Err("unsupported".into())
    }

    fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
        Ok(vec![])
    }

    fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> {
        Ok("ok".into())
    }

    fn install_staged_package(
        &self,
        _: &str,
        _: &Path,
        _: bool,
    ) -> Result<(Option<String>, String), String> {
        Ok((None, "ok".into()))
    }

    fn latest_frame_seq(&self, _: &str) -> Option<u32> {
        if self.suppress_frames.load(Ordering::Relaxed) {
            return None;
        }
        self.ring.lock().unwrap().back().map(|(s, _, _)| *s)
    }

    fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        None
    }

    fn has_native_h264_ring(&self, _: &str) -> bool {
        true
    }

    fn latest_video_frame(
        &self,
        _: &str,
        after_seq: u32,
    ) -> Option<(VideoFrameCodec, u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
        if self.suppress_frames.load(Ordering::Relaxed) {
            return None;
        }
        let q = self.ring.lock().unwrap();
        let chosen = if after_seq == 0 {
            q.iter().rev().find(|(_, k, _)| *k)
        } else {
            q.iter().find(|(s, _, _)| *s > after_seq)
        }?;
        Some((
            VideoFrameCodec::H264AnnexB,
            1920,
            1080,
            chosen.0,
            0,
            chosen.1,
            Arc::clone(&chosen.2),
        ))
    }

    fn request_h264_keyframe(&self, _: &str) {
        self.keyframe_requests.fetch_add(1, Ordering::SeqCst);
        if self.suppress_frames.load(Ordering::Relaxed) {
            // Blind Spot #3: Simulate macOS SCStream zero-frame single-shot fallback
            // throttled to >= 1000ms so a static/locked display recovers Frame-0 cleanly
            // without infinite capture restart loops.
            if self.zero_frame_single_shot_fallback.load(Ordering::SeqCst)
                && self.next_seq.load(Ordering::SeqCst) == 0
            {
                let now_ms = self.started_at.elapsed().as_millis().max(1) as u64;
                let last_ms = self.last_zero_frame_shot_ms.load(Ordering::SeqCst);
                if last_ms == 0 || now_ms.saturating_sub(last_ms) >= 1_000 {
                    self.last_zero_frame_shot_ms.store(now_ms, Ordering::SeqCst);
                    let shot_n = self.zero_frame_fallback_shots.fetch_add(1, Ordering::SeqCst) + 1;
                    let deliver_at = self
                        .zero_frame_fallback_deliver_on_shot
                        .load(Ordering::SeqCst)
                        .max(1);
                    if shot_n >= deliver_at {
                        self.suppress_frames.store(false, Ordering::SeqCst);
                        self.push_idr_frame();
                    }
                }
            }
            return;
        }
        self.push_idr_frame();
    }

    fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
        Ok(())
    }
}
