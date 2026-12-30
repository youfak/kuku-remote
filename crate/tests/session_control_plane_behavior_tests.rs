//! Tier-3 Real Behavioral Control-Plane Tests (Gap #12 — replacing source-grep theater):
//! Exercises live loopback E2EE KRP client <-> server sessions using `FaultHostBackend` to verify:
//! - `BUG-D01-10`: Host-triggered `SessionKicked` immediately disconnects the client with
//!   `was_kicked_by_host() == true` and preserves the exact kick reason code & message
//!   (awaited deterministically via `subscribe_disconnect()`, zero sleeps).
//! - `Pinned host identity MITM protection`: `verify_pinned_host_identity` accepts exact host
//!   identity pubkey and hard-rejects a mismatched pubkey.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::fault_host::FaultHostBackend;
use kuku_proto::{
    ClipboardFileItem, DisplayModesSnapshot, KrpInputPacket, RemoteAppEntry, RemoteTargetSummary,
    VideoFrameCodec,
};
use kuku_remote::KrpRemoteClient;
use kuku_remote::server::{RemoteHostBackend, spawn_krp_host_server};
use tokio::sync::{Notify, watch};

/// Thin wrapper around `FaultHostBackend` exposing a deterministic `trigger_kick()` handle
/// backed by `session_kick_epoch()` + `session_kick_notify()` (zero polling / zero sleep).
struct KickableHostBackend {
    inner: Arc<FaultHostBackend>,
    kick_epoch: AtomicU64,
    kick_notify: Notify,
}

impl KickableHostBackend {
    fn new(host_id: &str, pin: &str) -> Arc<Self> {
        Arc::new(Self {
            inner: FaultHostBackend::new(host_id, pin),
            kick_epoch: AtomicU64::new(0),
            kick_notify: Notify::new(),
        })
    }

    fn trigger_kick(&self) {
        self.kick_epoch.fetch_add(1, Ordering::SeqCst);
        self.kick_notify.notify_waiters();
    }
}

impl RemoteHostBackend for KickableHostBackend {
    fn host_identity(&self) -> (String, String, String) {
        self.inner.host_identity()
    }
    fn requires_pin(&self) -> bool {
        self.inner.requires_pin()
    }
    fn verify_pin(&self, candidate: Option<&str>) -> bool {
        self.inner.verify_pin(candidate)
    }
    fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
        self.inner.verify_pin_channel_bound(tid, proof)
    }
    fn bound_account_user_id(&self) -> Option<String> {
        self.inner.bound_account_user_id()
    }
    fn staging_dir(&self) -> PathBuf {
        self.inner.staging_dir()
    }
    fn list_targets(&self) -> Vec<RemoteTargetSummary> {
        self.inner.list_targets()
    }
    fn list_display_modes(&self, target_id: &str) -> Result<DisplayModesSnapshot, String> {
        self.inner.list_display_modes(target_id)
    }
    fn get_clipboard_bundle(
        &self,
        target_id: &str,
    ) -> Option<(Option<String>, Vec<ClipboardFileItem>, u64)> {
        self.inner.get_clipboard_bundle(target_id)
    }
    fn start_target(&self, target_id: &str) -> Result<(), String> {
        self.inner.start_target(target_id)
    }
    fn stop_target(&self, target_id: &str) -> Result<(), String> {
        self.inner.stop_target(target_id)
    }
    fn clone_target(&self, target_id: &str, new_name: Option<&str>) -> Result<String, String> {
        self.inner.clone_target(target_id, new_name)
    }
    fn list_apps(&self, target_id: &str) -> Result<Vec<RemoteAppEntry>, String> {
        self.inner.list_apps(target_id)
    }
    fn launch_app(
        &self,
        target_id: &str,
        package_name: &str,
        standalone: bool,
        orientation: Option<&str>,
    ) -> Result<String, String> {
        self.inner
            .launch_app(target_id, package_name, standalone, orientation)
    }
    fn install_staged_package(
        &self,
        target_id: &str,
        staged_path: &Path,
        launch_after: bool,
    ) -> Result<(Option<String>, String), String> {
        self.inner
            .install_staged_package(target_id, staged_path, launch_after)
    }
    fn latest_frame_seq(&self, target_id: &str) -> Option<u32> {
        self.inner.latest_frame_seq(target_id)
    }
    fn latest_rgba_frame(&self, target_id: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        self.inner.latest_rgba_frame(target_id)
    }
    fn has_native_h264_ring(&self, target_id: &str) -> bool {
        self.inner.has_native_h264_ring(target_id)
    }
    fn latest_video_frame(
        &self,
        target_id: &str,
        after_seq: u32,
    ) -> Option<(VideoFrameCodec, u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
        self.inner.latest_video_frame(target_id, after_seq)
    }
    fn request_h264_keyframe(&self, target_id: &str) {
        self.inner.request_h264_keyframe(target_id)
    }
    fn dispatch_input(&self, target_id: &str, packet: KrpInputPacket) -> Result<(), String> {
        self.inner.dispatch_input(target_id, packet)
    }
    fn session_kick_epoch(&self) -> u64 {
        self.kick_epoch.load(Ordering::SeqCst)
    }
    fn session_kick_notify(&self) -> Option<&Notify> {
        Some(&self.kick_notify)
    }
    fn session_kick_message(&self) -> (String, String) {
        (
            "kicked_by_host_user".into(),
            "Host user terminated remote session".into(),
        )
    }
}

#[tokio::test]
async fn bug_d01_10_session_kicked_frame_disconnects_client_and_sets_kicked_state_immediately() {
    let backend = KickableHostBackend::new("kickable-host-1", "246810");
    backend.inner.push_idr_frame();
    let (stop_tx, stop_rx) = watch::channel(false);
    let port = spawn_krp_host_server("127.0.0.1:0", backend.clone(), stop_rx)
        .expect("spawn kickable host server");
    let addr = format!("127.0.0.1:{port}");

    let client = KrpRemoteClient::connect(&addr, "ctrl-kick-1", "macos", Some("246810".into()), None)
        .await
        .expect("connect to kickable host");
    assert!(client.is_connected());
    assert!(!client.was_kicked_by_host());

    // Verify pinned identity check: matches real pubkey, rejects forged/MITM pubkey!
    let real_pk = client
        .host_identity_pubkey_hex
        .clone()
        .expect("host must advertise Ed25519 identity pubkey");
    assert!(!real_pk.is_empty());
    assert!(client.verify_pinned_host_identity(&real_pk).is_ok());
    let wrong_pk = "ff".repeat(32);
    assert!(
        client.verify_pinned_host_identity(&wrong_pk).is_err(),
        "mismatched host identity pubkey must be hard-rejected"
    );

    let mut disc_rx = client.subscribe_disconnect();

    // Host triggers kick -> SessionKicked control frame must wake and disconnect client cleanly!
    backend.trigger_kick();

    tokio::time::timeout(Duration::from_secs(3), async {
        while !*disc_rx.borrow() {
            if disc_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("client must disconnect promptly upon SessionKicked frame");

    assert!(!client.is_connected(), "client must not remain connected after SessionKicked");
    assert!(
        client.was_kicked_by_host(),
        "BUG-D01-10 regression: was_kicked_by_host() must be true so auto-reconnect halts"
    );
    assert_eq!(
        client.kicked_by_host_reason_code().as_deref(),
        Some("kicked_by_host_user")
    );
    assert!(
        client
            .kicked_by_host_reason()
            .as_deref()
            .is_some_and(|r| r.contains("terminated"))
    );

    let _ = stop_tx.send(true);
}
