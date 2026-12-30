//! Tier-3 Behavioral Tests (Gap #12): `kuku-remote-backend::session_orchestrator`
//! - `build_live_connected_host_view` projection & override priority
//! - `resolve_silent_upgrade_probe_node` fallback from bookmark LAN/Overlay endpoints
//! - `race_bookmark_direct_endpoints` MITM pinned-pubkey rejection + winning valid endpoint

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kuku_proto::{
    EntitlementPolicy, KrpInputPacket, RemoteAppEntry, RemoteNodeKind, RemoteTargetSummary,
    TargetCapabilities, TransportPathKind,
};
use kuku_remote::SavedHostBookmark;
use kuku_remote::e2ee::verify_exact_pin_channel_binding;
use kuku_remote::server::{RemoteHostBackend, spawn_krp_host_server};
use kuku_remote_backend::RemoteAppState;
use kuku_remote_backend::session_orchestrator::{
    SilentUpgradePrecheck, build_live_connected_host_view, race_bookmark_direct_endpoints,
    resolve_silent_upgrade_probe_node, try_inband_or_prepare_silent_upgrade,
};
use tokio::sync::watch;

struct MinimalTestHost {
    host_id: String,
    pin: String,
    staging: PathBuf,
}

impl MinimalTestHost {
    fn new(host_id: &str, pin: &str) -> Arc<Self> {
        let staging = std::env::temp_dir().join(format!(
            "kuku-orch-host-{host_id}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&staging);
        Arc::new(Self {
            host_id: host_id.to_owned(),
            pin: pin.to_owned(),
            staging,
        })
    }
}

impl RemoteHostBackend for MinimalTestHost {
    fn host_identity(&self) -> (String, String, String) {
        (
            self.host_id.clone(),
            format!("Host-{}", self.host_id),
            "macos".into(),
        )
    }
    fn requires_pin(&self) -> bool {
        !self.pin.is_empty()
    }
    fn verify_pin(&self, candidate: Option<&str>) -> bool {
        candidate == Some(self.pin.as_str())
    }
    fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
        Some(verify_exact_pin_channel_binding(tid, proof, &self.pin))
    }
    fn staging_dir(&self) -> PathBuf {
        self.staging.clone()
    }
    fn list_targets(&self) -> Vec<RemoteTargetSummary> {
        vec![RemoteTargetSummary {
            id: "display-0".into(),
            name: "Main Display".into(),
            status: "online".into(),
            resolution: (1920, 1080),
            refresh_rate: 60,
            android_api: None,
            capabilities: TargetCapabilities::for_desktop_host(
                RemoteNodeKind::MacOsDesktop,
                1,
                60,
            ),
            battery_percent: None,
        }]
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
        Ok(Vec::new())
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
        None
    }
    fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        None
    }
    fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
        Ok(())
    }
}

#[tokio::test]
async fn session_orchestrator_races_bookmarks_rejects_mitm_pubkey_and_builds_live_view() {
    let dir = std::env::temp_dir().join(format!(
        "kuku-orch-test-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let state = RemoteAppState::with_data_dir_headless_mcp(dir.clone());

    let host = MinimalTestHost::new("orch-host-1", "135790");
    let (stop_tx, stop_rx) = watch::channel(false);
    let port = spawn_krp_host_server("127.0.0.1:0", host.clone(), stop_rx).unwrap();
    let good_addr = format!("127.0.0.1:{port}");

    // 1. Bookmark with a valid loopback endpoint races and connects successfully!
    let mut bm = SavedHostBookmark {
        host_id: "orch-host-1".into(),
        host_name: "Host-orch-host-1".into(),
        addr: good_addr.clone(),
        security_pin: Some("135790".into()),
        ..Default::default()
    };

    let cli = race_bookmark_direct_endpoints(
        &bm,
        "orch-host-1",
        "ctrl-orch-1",
        "Controller",
        Some("135790"),
        None,
        None,
        None,
        3,
    )
    .await
    .expect("race succeeds")
    .expect("matched host client");
    assert_eq!(cli.host_id, "orch-host-1");

    // 2. build_live_connected_host_view reflects live client metadata & leg-1 overrides.
    let view = build_live_connected_host_view(
        &cli,
        Some("override:17582".into()),
        true,
        Some(TransportPathKind::DirectP2p),
        EntitlementPolicy::default(),
    );
    assert_eq!(view.host_id, "orch-host-1");
    assert_eq!(view.addr, "override:17582");
    assert_eq!(view.transport_kind, TransportPathKind::DirectP2p);
    assert!(view.connected);

    // 3. resolve_silent_upgrade_probe_node falls back to saved bookmark endpoints when directory is empty.
    {
        let mut bms = state.bookmarks.write().unwrap();
        bms.push(bm.clone());
    }
    let probe_node = resolve_silent_upgrade_probe_node(
        &state,
        "orch-host-1",
        &cli,
        Some("u1"),
        true,
        None,
        None,
    );
    assert_eq!(probe_node.device_id, "orch-host-1");
    assert!(
        probe_node.lan_addrs.iter().any(|a| a == &good_addr)
            || probe_node.wan_addrs.iter().any(|a| a == &good_addr),
        "fallback probe node must inherit bookmark direct endpoints"
    );

    // 4. try_inband_or_prepare_silent_upgrade without disruptive workloads does not defer.
    let precheck = try_inband_or_prepare_silent_upgrade(&cli, None).await;
    assert!(
        !matches!(precheck, SilentUpgradePrecheck::DeferredForLiveWorkloads),
        "idle session without live workloads must not defer silent upgrade"
    );
    cli.disconnect();

    // 5. MITM protection: pinning a mismatched host_identity_pubkey_hex MUST return Err!
    bm.host_identity_pubkey_hex = Some("00".repeat(32));
    let mitm_res = race_bookmark_direct_endpoints(
        &bm,
        "orch-host-1",
        "ctrl-orch-2",
        "Controller",
        Some("135790"),
        None,
        None,
        None,
        3,
    )
    .await;
    assert!(
        mitm_res.is_err(),
        "race_bookmark_direct_endpoints must reject host whose identity pubkey mismatches bookmark pin"
    );

    // 6. Empty bookmark endpoints cleanly return Ok(None) without error.
    let empty_bm = SavedHostBookmark {
        host_id: "orch-host-1".into(),
        ..Default::default()
    };
    let none_res = race_bookmark_direct_endpoints(
        &empty_bm,
        "orch-host-1",
        "ctrl-orch-3",
        "Controller",
        None,
        None,
        None,
        None,
        1,
    )
    .await
    .expect("empty candidates returns Ok(None)");
    assert!(none_res.is_none());

    let _ = stop_tx.send(true);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&host.staging);
}
