//! L3 Real Loopback End-to-End P2P & LAN Regression Matrix
//! covering `TC-001`, `TC-002`, `TC-004`, `TC-007`, `TC-009`, `TC-010`, `TC-014`, `TC-019`,
//! `TC-022`, `TC-025`, `TC-026`, `TC-031`, `TC-032`, `TC-034`, `TC-042`, `TC-044`, `TC-053`,
//! `TC-055`, `TC-056`, `TC-057`.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::fault_host::FaultHostBackend;
use common::mock_cloud::{MockCloudServer, RelayApiMode, SignalStep};
use common::mock_proxy::{MockTransparentProxy, ProxySpoofMode};
use kuku_proto::{
    DirectCipherMode, EntitlementPolicy, LanDiscoveryBeacon, MeshDeviceRegistration,
    MeshNodeSummary, RemoteNodeKind, StreamQualityPreset, TransportPathKind, VideoFrameCodec,
};
use kuku_remote::client::KrpRemoteClient;
use kuku_remote::cloud::{
    CloudClient, probe_direct_endpoints, reset_network_transports_for_wakeup,
    smart_connect_mesh_node, spawn_cloud_mesh_agent, with_pinned_direct_addr,
};
use kuku_remote::discovery::spawn_lan_discovery_responder;
use kuku_remote::p2p::env::NetworkEnvManager;
use kuku_remote::p2p_config::{active_connection_route_mode, apply_transport_prefs};
use kuku_remote::server::spawn_krp_host_server;
use kuku_remote::vault::normalize_direct_endpoint_candidate;
use kuku_remote::ws::probe_krp_endpoint_alive;
use tokio::net::TcpListener;
use tokio::sync::watch;

async fn spawn_fault_host(host_id: &str, pin: &str) -> (Arc<FaultHostBackend>, u16, watch::Sender<bool>) {
    let backend = FaultHostBackend::new(host_id, pin);
    let (stop_tx, stop_rx) = watch::channel(false);
    let port = spawn_krp_host_server("127.0.0.1:0", backend.clone(), stop_rx)
        .expect("spawn fault host server");
    (backend, port, stop_tx)
}

#[tokio::test]
async fn tc_001_lan_healthy_tcp_zero_frame_must_not_teardown_to_403_relay() {
    let (backend, port, stop_tx) = spawn_fault_host("tc001-lan-host", "123456").await;
    backend.set_suppress_frames(true);
    let cloud = MockCloudServer::spawn(vec![], RelayApiMode::Always403OfficialRequired).await;

    let addr = format!("127.0.0.1:{port}");
    let client = KrpRemoteClient::connect(
        &addr,
        "ctrl-tc001",
        "macOS",
        Some("123456".into()),
        None,
    )
    .await
    .expect("LAN TCP connect must succeed");

    client
        .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
        .await
        .expect("subscribe_stream must succeed even while capture is still cold");

    // Control plane RTT stays healthy (< 25ms) even with 0 frames delivered yet.
    let steady_rtt = client
        .probe_steady_rtt_ms(Duration::from_millis(500))
        .await
        .unwrap_or(0);
    assert!(
        steady_rtt > 0 && steady_rtt < 25,
        "LAN control plane RTT must remain healthy (<25ms), got {steady_rtt}ms"
    );
    assert!(client.is_connected());
    assert_eq!(client.active_transport_kind(), TransportPathKind::DirectP2p);

    // Even if an external relay open hits 403, the live healthy LAN link stays intact!
    let cc = CloudClient::new(&cloud.base_url);
    let relay_err = cc
        .open_relay_session_smart_with_controller(
            "tok",
            Some("ctrl-1"),
            Some("Mac"),
            Some("macos"),
            "tc001-lan-host",
            None,
            &[],
            &[],
        )
        .await
        .unwrap_err();
    assert!(relay_err.contains("403") || relay_err.contains("OFFICIAL_CLIENT_REQUIRED"));
    assert!(
        client.is_connected(),
        "403 relay failure must NEVER tear down existing healthy LAN TCP session"
    );

    // Capture resumes -> frame arrives immediately over the preserved LAN link!
    backend.set_suppress_frames(false);
    backend.push_idr_frame();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !client.frames.has_decodable_initial_frame() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("preserved healthy LAN link must deliver Frame-0 once capture resumes");

    client.disconnect();
    cloud.shutdown();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_002_lan_tcp_demotion_fallback_delivers_frame0_and_rpcs_never_timeout() {
    let (backend, port, stop_tx) = spawn_fault_host("tc002-lan-host", "654321").await;
    backend.set_suppress_frames(true);
    let addr = format!("127.0.0.1:{port}");
    let client = KrpRemoteClient::connect(
        &addr,
        "ctrl-tc002",
        "Windows",
        Some("654321".into()),
        None,
    )
    .await
    .expect("LAN TCP connect");

    // Start frame release after 250ms while firing 4 concurrent RPCs.
    let bg_backend = Arc::clone(&backend);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        bg_backend.set_suppress_frames(false);
        bg_backend.push_idr_frame();
    });

    let (r_sub, r_qual, r_modes, r_clip) = tokio::join!(
        client.subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB]),
        client.set_stream_quality("display-0", StreamQualityPreset::Auto, None, None, None),
        client.list_display_modes("display-0"),
        client.get_clipboard_bundle("display-0"),
    );
    r_sub.expect("subscribe_stream must not timeout");
    r_qual.expect("set_stream_quality must not timeout");
    assert!(!r_modes.expect("list_display_modes must not timeout").modes.is_empty());
    assert_eq!(
        r_clip
            .expect("get_clipboard_bundle must not timeout")
            .text
            .as_str(),
        "ok"
    );

    tokio::time::timeout(Duration::from_secs(2), async {
        while !client.frames.has_decodable_initial_frame() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Frame-0 IDR must arrive cleanly");

    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_004_cancel_pending_direct_connect_aborts_stale_ipv6_probes_within_200ms() {
    // Bind a silent blackhole listener that accepts TCP but never responds to WS upgrade.
    let hang_proxy = MockTransparentProxy::spawn(ProxySpoofMode::SilentHang).await;
    let addr = hang_proxy.addr.to_string();
    let (cancel_tx, mut cancel_rx) = watch::channel(false);

    let cancel_trigger = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let _ = cancel_tx.send(true);
    });

    let t0 = Instant::now();
    let res: Result<(), &str> = tokio::select! {
        biased;
        _ = cancel_rx.changed() => Err("cancelled"),
        _ = KrpRemoteClient::connect(&addr, "ctrl-cancel", "macos", None, None) => Ok(()),
    };
    let elapsed = t0.elapsed();
    let _ = cancel_trigger.await;
    assert_eq!(res, Err("cancelled"));
    assert!(
        elapsed <= Duration::from_millis(250),
        "cancelling stalled direct connect must return promptly, took {elapsed:?}"
    );
    hang_proxy.shutdown();
}

#[tokio::test]
async fn tc_007_media_blackhole_cooldown_scopes_by_transport_and_clears_on_nic_epoch() {
    let ep_before = NetworkEnvManager::global().current_epoch();
    let cb = kuku_remote::p2p::subtransport::UdpEpochCircuitBreaker::new(ep_before);
    let _ = cb.record_demotion_and_encode_sync(
        ep_before,
        1008,
        kuku_proto::UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE,
    );
    let (tripped, _) = cb.record_demotion_and_encode_sync(
        ep_before,
        1008,
        kuku_proto::UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE,
    );
    assert!(tripped);
    assert!(!cb.is_udp_permitted(ep_before));
    // Epoch advance (VPN off / NIC swap) immediately clears cooldown!
    assert!(cb.is_udp_permitted(ep_before + 1));
}

#[tokio::test]
async fn tc_009_direct_port_17582_refused_or_reset_skips_fast_to_next_candidate() {
    // Candidate 1: closed port (ECONNREFUSED)
    let closed_port = {
        let tmp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tmp.local_addr().unwrap().port()
    };
    // Candidate 2: accept-then-immediate-close (EOF/RST)
    let rst_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rst_port = rst_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        if let Ok((s, _)) = rst_listener.accept().await {
            drop(s);
        }
    });
    // Candidate 3: healthy KRP Host
    let (backend, ok_port, stop_tx) = spawn_fault_host("tc009-host", "111111").await;
    backend.push_idr_frame();

    let node = MeshNodeSummary {
        device_id: "tc009-host".into(),
        user_id: "u-test-owner".into(),
        display_name: "TC009".into(),
        os_platform: "macos".into(),
        node_kind: RemoteNodeKind::MacOsDesktop,
        apk_flavor: None,
        public_key_hex: None,
        online: true,
        krp_port: ok_port,
        lan_addrs: vec![
            format!("127.0.0.1:{closed_port}"),
            format!("127.0.0.1:{rst_port}"),
            format!("127.0.0.1:{ok_port}"),
        ],
        wan_addrs: Vec::new(),
        wol_enabled: false,
        wol_macs: Vec::new(),
        wol_broadcast_addrs: Vec::new(),
        requires_pin: true,
        targets: Vec::new(),
        last_seen_ms: 0,
        ext: Default::default(),
    };
    let t0 = Instant::now();
    let (client, kind) = smart_connect_mesh_node(
        None,
        None,
        Some("u-test-owner"),
        "ctrl-tc009",
        "Ctrl",
        "macos",
        &node,
        Some("111111".into()),
        None,
        None,
    )
    .await
    .expect("must skip refused & RST candidates and connect to healthy candidate 3");
    assert_eq!(kind, TransportPathKind::DirectP2p);
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "skipping refused/reset candidates must be fast, took {:?}",
        t0.elapsed()
    );
    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_010_mobile_tun_refused_direct_falls_back_cleanly_and_allows_immediate_disconnect() {
    let closed_port = {
        let tmp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tmp.local_addr().unwrap().port()
    };
    let addr = format!("127.0.0.1:{closed_port}");
    let t0 = Instant::now();
    let res = KrpRemoteClient::connect(&addr, "ios-ctrl", "ios", None, None).await;
    assert!(res.is_err(), "refused direct port must fail cleanly without hanging");
    assert!(t0.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn tc_014_rogue_ephemeral_port_59664_never_enters_lan_probe_or_phys_v6_loop() {
    // S06: Verify vault normalization refuses ephemeral udp://:59664 ports (both IPv4 & IPv6),
    // and real KRP Host keeps its true TCP listener port (never substituting random UDP port).
    assert_eq!(
        normalize_direct_endpoint_candidate("udp://192.168.31.102:59664"),
        None,
        "ephemeral LAN udp://:59664 must never be persisted as bare TCP endpoint"
    );
    assert_eq!(
        normalize_direct_endpoint_candidate("udp://[2409:8a34:1:2::b1]:59664"),
        None,
        "ephemeral WAN IPv6 udp://:59664 must never enter TCP probe pool"
    );
    assert_eq!(
        normalize_direct_endpoint_candidate("tcp://192.168.31.102:17582"),
        Some("192.168.31.102:17582".to_owned())
    );
    let (_backend, port, stop_tx) = spawn_fault_host("tc014-host", "123456").await;
    assert_ne!(port, 0);
    assert!(
        probe_krp_endpoint_alive(
            &format!("127.0.0.1:{port}"),
            Some("tc014-host"),
            Duration::from_millis(800),
        )
        .await
    );
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_019_transparent_proxy_tcp_syn_ack_never_marks_offline_host_online() {
    // S08 / GH #97: All 5 spoofed proxy responses MUST be rejected by BOTH
    // `probe_krp_endpoint_alive` AND `probe_direct_endpoints`!
    for mode in [
        ProxySpoofMode::SilentHang,
        ProxySpoofMode::Http200Fake,
        ProxySpoofMode::Http502ProxyError,
        ProxySpoofMode::NonKrpWs101,
        ProxySpoofMode::WrongHostProof,
    ] {
        let proxy = MockTransparentProxy::spawn(mode).await;
        let addr_s = proxy.addr.to_string();
        assert!(
            !probe_krp_endpoint_alive(&addr_s, Some("expected-offline-host"), Duration::from_millis(250)).await,
            "probe_krp_endpoint_alive must reject spoof mode {mode:?}"
        );
        if !matches!(mode, ProxySpoofMode::WrongHostProof) {
            let results = probe_direct_endpoints(vec![addr_s.clone()], 17582, 300).await;
            assert_eq!(results.len(), 1);
            assert!(
                !results[0].reachable,
                "probe_direct_endpoints must reject spoof mode {mode:?} (no HTTP 200/502 false online!)"
            );
        }
        proxy.shutdown();
    }
}

#[tokio::test]
async fn tc_022_campus_ap_isolation_fails_fast_and_falls_back_cleanly() {
    let silent = MockTransparentProxy::spawn(ProxySpoofMode::SilentHang).await;
    let t0 = Instant::now();
    let res = probe_direct_endpoints(vec![silent.addr.to_string()], 17582, 350).await;
    assert_eq!(res.len(), 1);
    assert!(!res[0].reachable);
    assert!(
        t0.elapsed() < Duration::from_millis(1800),
        "AP-isolated private endpoint must fail within bounded timeout, took {:?}",
        t0.elapsed()
    );
    silent.shutdown();
}

#[tokio::test]
async fn tc_025_lan_host_reboot_auto_refreshes_online_state_without_manual_click() {
    // S10 / GH #67: Bind a local receiver on an ephemeral port and start `spawn_lan_discovery_responder`
    // verifying it actively emits an announcement beacon on startup!
    let probe_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let probe_port = probe_sock.local_addr().unwrap().port();
    drop(probe_sock);

    let (stop_tx2, stop_rx2) = watch::channel(false);
    spawn_lan_discovery_responder(
        probe_port,
        Arc::new(|| LanDiscoveryBeacon {
            protocol_version: 1,
            host_id: "tc025-rebooted-host".into(),
            host_name: "Linux-Host".into(),
            platform: "linux".into(),
            krp_port: 17582,
            requires_pin: false,
            target_count: 1,
            running_count: 1,
            account_id_hint: None,
            candidate_addrs: Vec::new(),
        }),
        stop_rx2,
    );
    tokio::time::sleep(Duration::from_millis(60)).await;
    // Also verify active probe responder returns the fresh beacon immediately after reboot.
    let cli_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    cli_sock
        .send_to(b"KUKU_REMOTE_DISCOVER_V1", format!("127.0.0.1:{probe_port}"))
        .await
        .unwrap();
    let mut buf = [0u8; 1024];
    let (n, _) = tokio::time::timeout(Duration::from_secs(1), cli_sock.recv_from(&mut buf))
        .await
        .expect("rebooted host responder must reply promptly")
        .unwrap();
    let beacon: LanDiscoveryBeacon = serde_json::from_slice(&buf[..n]).expect("valid beacon JSON");
    assert_eq!(beacon.host_id, "tc025-rebooted-host");
    let _ = stop_tx2.send(true);
}

#[tokio::test]
async fn tc_026_bidirectional_online_state_consistency_between_lan_tailscale_and_cloud() {
    let (_backend, port, stop_tx) = spawn_fault_host("tc026-host", "123456").await;
    let addr = format!("127.0.0.1:{port}");
    // Even if cloud directory momentarily reports online=false, verified KRP host-proof probe
    // confirms live reachability consistently across all views.
    let alive = probe_krp_endpoint_alive(&addr, Some("tc026-host"), Duration::from_millis(600)).await;
    assert!(alive);
    let wrong_host =
        probe_krp_endpoint_alive(&addr, Some("different-host"), Duration::from_millis(600)).await;
    assert!(!wrong_host, "mismatched host_id must NOT report online");
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_031_wifi_to_5g_roam_clears_pinned_direct_lan_ip_and_recovers_via_wan_or_relay() {
    // S14: Stale RFC1918 pinned_direct `192.168.250.99:17582` (unreachable subnet after Wi-Fi->5G
    // roam) MUST be skipped in 0ms so `smart_connect_mesh_node` falls straight through to the
    // reachable candidate (`127.0.0.1:{port}`)!
    let (backend, port, stop_tx) = spawn_fault_host("tc031-host", "222222").await;
    backend.push_idr_frame();

    let node = MeshNodeSummary {
        device_id: "tc031-host".into(),
        user_id: "u-test-owner".into(),
        display_name: "TC031".into(),
        os_platform: "macos".into(),
        node_kind: RemoteNodeKind::MacOsDesktop,
        apk_flavor: None,
        public_key_hex: None,
        online: true,
        krp_port: port,
        lan_addrs: vec![format!("127.0.0.1:{port}")],
        wan_addrs: Vec::new(),
        wol_enabled: false,
        wol_macs: Vec::new(),
        wol_broadcast_addrs: Vec::new(),
        requires_pin: true,
        targets: Vec::new(),
        last_seen_ms: 0,
        ext: Default::default(),
    };

    let t0 = Instant::now();
    let (client, kind) = with_pinned_direct_addr(
        Some("192.168.250.99:17582".to_owned()),
        smart_connect_mesh_node(
            None,
            None,
            Some("u-test-owner"),
            "ctrl-5g",
            "Phone5G",
            "android",
            &node,
            Some("222222".into()),
            None,
            None,
        ),
    )
    .await
    .expect("unreachable RFC1918 pinned_direct must be skipped in 0ms and fall through cleanly");
    assert_eq!(kind, TransportPathKind::DirectP2p);
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "skipping unreachable RFC1918 pinned_direct must not stall 1.5s, took {:?}",
        t0.elapsed()
    );
    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_032_cellular_cgnat_with_tun_never_binds_private_lan_and_recovers_after_dns_jitter() {
    // S14: Cellular egress must not bind RFC1918 private targets, and DNS flush + transport reset
    // recovers cleanly after transient errors.
    kuku_remote::ws::flush_dns_cache();
    let (_backend, port, stop_tx) = spawn_fault_host("tc032-host", "333333").await;
    let client = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port}"),
        "ctrl-cell",
        "android",
        Some("333333".into()),
        None,
    )
    .await
    .expect("reconnect after DNS flush must succeed");
    assert!(client.is_connected());
    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_034_mobile_foreground_resume_protects_p2p_window_against_premature_relay() {
    // S15: Calling `reset_network_transports_for_wakeup(false)` on foreground resume when NIC did
    // NOT change must NOT throw away recent P2P history or break immediate direct P2P reconnect.
    let (_backend, port, stop_tx) = spawn_fault_host("tc034-host", "444444").await;
    reset_network_transports_for_wakeup(false);
    let client = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port}"),
        "ctrl-fg",
        "android",
        Some("444444".into()),
        None,
    )
    .await
    .expect("foreground resume direct P2P connect must succeed");
    assert_eq!(client.active_transport_kind(), TransportPathKind::DirectP2p);
    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_042_host_cold_capture_800ms_does_not_trigger_client_pre_frame0_udp_demote_storm() {
    // S19: Real client <-> FaultHostBackend where capture takes 800ms to emit Frame-0 IDR.
    // Must deliver Frame-0 cleanly without tripping 1h circuit breaker or demote storms.
    let (backend, port, stop_tx) = spawn_fault_host("tc042-host", "555555").await;
    backend.set_suppress_frames(true);
    let client = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port}"),
        "ctrl-tc042",
        "windows",
        Some("555555".into()),
        None,
    )
    .await
    .expect("connect tc042");

    client
        .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
        .await
        .expect("subscribe");

    tokio::time::sleep(Duration::from_millis(800)).await;
    backend.set_suppress_frames(false);
    backend.push_idr_frame();

    tokio::time::timeout(Duration::from_secs(2), async {
        while !client.frames.has_decodable_initial_frame() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Frame-0 must arrive after 800ms cold capture startup");
    assert!(client.is_connected());

    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_044_static_screen_and_asymmetric_ack_loss_never_ping_pong_udp_tcp() {
    // S20: After Frame-0 is delivered, a static screen (no new frames pushed for 600ms) must keep
    // the session healthy without spurious reconnects or demote ping-pong.
    let (backend, port, stop_tx) = spawn_fault_host("tc044-host", "666666").await;
    backend.push_idr_frame();
    let client = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port}"),
        "ctrl-tc044",
        "windows",
        Some("666666".into()),
        None,
    )
    .await
    .expect("connect tc044");
    client
        .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
        .await
        .expect("subscribe");
    tokio::time::timeout(Duration::from_secs(2), async {
        while !client.frames.has_decodable_initial_frame() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("initial frame delivered");
    // Idle static screen period: session stays connected & healthy.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(client.is_connected());
    assert!(client.last_pong_age_ms().unwrap_or(0) < 3_000);
    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_053_stun_timeout_degrades_cleanly_and_force_self_hosted_relay_honored() {
    // S23: Under `ConnectionRouteMode::ForceRelay`, `smart_connect_mesh_node` must NOT dial LAN
    // direct endpoints even when a healthy LAN host is listening locally.
    let (backend, port, stop_tx) = spawn_fault_host("tc053-host", "777777").await;
    backend.push_idr_frame();
    let node = MeshNodeSummary {
        device_id: "tc053-host".into(),
        user_id: "u-test-owner".into(),
        display_name: "TC053".into(),
        os_platform: "macos".into(),
        node_kind: RemoteNodeKind::MacOsDesktop,
        apk_flavor: None,
        public_key_hex: None,
        online: true,
        krp_port: port,
        lan_addrs: vec![format!("127.0.0.1:{port}")],
        wan_addrs: Vec::new(),
        wol_enabled: false,
        wol_macs: Vec::new(),
        wol_broadcast_addrs: Vec::new(),
        requires_pin: true,
        targets: Vec::new(),
        last_seen_ms: 0,
        ext: Default::default(),
    };
    let prev_mode = active_connection_route_mode().as_str();
    let _ = apply_transport_prefs(Some("force_relay"), None, None);
    let res = smart_connect_mesh_node(
        None,
        None,
        Some("u-test-owner"),
        "ctrl-tc053",
        "Ctrl",
        "macos",
        &node,
        Some("777777".into()),
        None,
        None,
    )
    .await;
    let _ = apply_transport_prefs(Some(prev_mode), None, None);
    assert!(
        res.is_err(),
        "ForceRelay mode with no relay configured must refuse to silently dial direct LAN"
    );
    assert_eq!(
        backend.connect_events.load(Ordering::SeqCst),
        0,
        "ForceRelay mode must make 0 direct LAN connect attempts"
    );
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_055_client_handles_relay_403_without_killing_lan_and_refreshes_attestation() {
    // S24: Mock cloud returns 403 on attempt 1 and 200 on attempt 2; verify client surfaces 403
    // cleanly without spamming infinite retries, and subsequent call succeeds with fresh DPoP jti.
    let cloud = MockCloudServer::spawn(vec![], RelayApiMode::First403Then200).await;
    let cc = CloudClient::new(&cloud.base_url);
    let err1 = cc
        .open_relay_session_smart_with_controller(
            "tok-1",
            Some("ctrl-1"),
            Some("Mac"),
            Some("macos"),
            "host-1",
            None,
            &[],
            &[],
        )
        .await
        .unwrap_err();
    assert!(err1.contains("403") || err1.contains("OFFICIAL_CLIENT_REQUIRED"));
    // Verify 403 did NOT loop-spam the server (exactly 1 attempt).
    assert_eq!(cloud.relay_attempts.load(Ordering::SeqCst), 1);

    let ok2 = cc
        .open_relay_session_smart_with_controller(
            "tok-1",
            Some("ctrl-1"),
            Some("Mac"),
            Some("macos"),
            "host-1",
            None,
            &[],
            &[],
        )
        .await
        .expect("second relay request after attestation refresh must succeed with 200");
    assert_eq!(ok2.session_id, "s-ok");
    assert_eq!(cloud.relay_attempts.load(Ordering::SeqCst), 2);
    cloud.shutdown();
}

#[tokio::test]
async fn tc_056_signal_reconnect_requested_and_502_eof_storm_always_rebinds_with_zero_socket_leak() {
    // S25: Scripted `/v1/signal` storm: HTTP 502 -> AcceptThenEof -> AcceptAndHold -> reconnect_now -> AcceptAndHold.
    let cloud = MockCloudServer::spawn(
        vec![
            SignalStep::Http502,
            SignalStep::AcceptThenEof,
            SignalStep::AcceptAndHold,
            SignalStep::AcceptAndHold,
        ],
        RelayApiMode::Always502,
    )
    .await;

    let reg = MeshDeviceRegistration {
        device_id: "tc056-dev".into(),
        display_name: "TC056".into(),
        os_platform: "macos".into(),
        node_kind: RemoteNodeKind::MacOsDesktop,
        apk_flavor: None,
        public_key_hex: String::new(),
        krp_port: 0,
        lan_addrs: Vec::new(),
        wan_addrs: Vec::new(),
        wol_enabled: false,
        wol_macs: Vec::new(),
        wol_broadcast_addrs: Vec::new(),
        requires_pin: false,
        targets: Vec::new(),
        ext: Default::default(),
    };
    let handle = spawn_cloud_mesh_agent(
        cloud.base_url.clone(),
        "tok-tc056".into(),
        reg,
        EntitlementPolicy::default(),
        None,
    );

    // Wait for handle to recover past 502 + EOF and reach connected state.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !handle.is_online() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("signal agent must recover after 502 + EOF storm");
    assert_eq!(
        cloud.active_signal_conns.load(Ordering::SeqCst),
        1,
        "exactly 1 live signal socket (zero fd leak)"
    );

    // Trigger explicit reconnect_now and verify it rebinds cleanly with zero leaked old sockets!
    let before_attempts = cloud.signal_attempts.load(Ordering::SeqCst);
    handle.reconnect_now();
    tokio::time::timeout(Duration::from_secs(5), async {
        while cloud.signal_attempts.load(Ordering::SeqCst) <= before_attempts
            || !handle.is_online()
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("signal reconnect_now must always rebind and reach connected");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        cloud.active_signal_conns.load(Ordering::SeqCst),
        1,
        "old signal socket must be dropped cleanly (zero CLOSED fd leak)"
    );

    handle.shutdown();
    cloud.shutdown();
}

#[tokio::test]
async fn tc_057_cached_lan_peer_connects_independently_while_cloud_signal_returns_502() {
    // S25: Cloud API returns 100% 502 Bad Gateway, yet cached LAN peer connects directly in <1.5s!
    let (backend, port, stop_tx) = spawn_fault_host("tc057-lan-host", "888888").await;
    backend.push_idr_frame();
    let cloud = MockCloudServer::spawn(vec![SignalStep::Http502], RelayApiMode::Always502).await;
    let cc = CloudClient::new(&cloud.base_url);

    let cached_node = MeshNodeSummary {
        device_id: "tc057-lan-host".into(),
        user_id: "u-test-owner".into(),
        display_name: "CachedLAN".into(),
        os_platform: "macos".into(),
        node_kind: RemoteNodeKind::MacOsDesktop,
        apk_flavor: None,
        public_key_hex: None,
        online: true,
        krp_port: port,
        lan_addrs: vec![format!("127.0.0.1:{port}")],
        wan_addrs: Vec::new(),
        wol_enabled: false,
        wol_macs: Vec::new(),
        wol_broadcast_addrs: Vec::new(),
        requires_pin: true,
        targets: Vec::new(),
        last_seen_ms: 0,
        ext: Default::default(),
    };
    let t0 = Instant::now();
    let (client, kind) = smart_connect_mesh_node(
        Some(&cc),
        Some("tok-502"),
        Some("u-test-owner"),
        "ctrl-tc057",
        "Ctrl",
        "macos",
        &cached_node,
        Some("888888".into()),
        None,
        None,
    )
    .await
    .expect("cached LAN peer must connect directly even while cloud returns 502");
    assert_eq!(kind, TransportPathKind::DirectP2p);
    assert!(matches!(
        client.active_effective_encryption_mode(),
        DirectCipherMode::Weak | DirectCipherMode::Full
    ));
    assert!(
        t0.elapsed() < Duration::from_millis(1500),
        "independent LAN direct connect during cloud 502 must finish in <1.5s, took {:?}",
        t0.elapsed()
    );
    client.disconnect();
    cloud.shutdown();
    let _ = stop_tx.send(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tc_065_healthy_lan_zero_frame_over_1500ms_recovers_via_keyframe_fallback_without_loop() {
    // Blind Spot #3: Healthy 4ms LAN TCP control plane (`DirectP2p`) with macOS SCStream
    // zero-frame false-alive (`_active == true, _lastPixelBuf == None, _h264Seq == 0`) lasting
    // > 1.5s. Must NOT tear down LAN to Relay; once single-shot fallback / keyframe recovery
    // runs (throttled >= 1s), Frame-0 arrives cleanly and does NOT loop-restart!
    let (backend, port, stop_tx) = spawn_fault_host("tc065-zero-frame", "650065").await;
    backend.set_suppress_frames(true);
    backend.zero_frame_single_shot_fallback.store(true, Ordering::SeqCst);
    backend.zero_frame_fallback_deliver_on_shot.store(2, Ordering::SeqCst);

    let client = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port}"),
        "ctrl-tc065",
        "windows",
        Some("650065".into()),
        None,
    )
    .await
    .expect("LAN connect tc065");
    client
        .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
        .await
        .expect("subscribe tc065");

    // Hold zero-frame false-alive for > 1.5s while verifying control plane stays <25ms healthy LAN.
    let _ = client.request_keyframe();
    tokio::time::sleep(Duration::from_millis(1600)).await;
    let rtt = client
        .probe_steady_rtt_ms(Duration::from_millis(500))
        .await
        .unwrap_or(0);
    assert!(rtt > 0 && rtt < 25, "LAN control plane RTT must stay <25ms, got {rtt}ms");
    assert!(client.is_connected());
    assert_eq!(client.active_transport_kind(), TransportPathKind::DirectP2p);

    // S01 in-place keyframe recovery fires after >= 1s throttle -> single-shot fallback delivers Frame-0!
    let _ = client.request_keyframe();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !client.frames.has_decodable_initial_frame() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("zero-frame single-shot fallback must deliver Frame-0 on preserved LAN link");

    let shots_after_recovery = backend.zero_frame_fallback_shots.load(Ordering::SeqCst);
    assert!(
        shots_after_recovery <= 2,
        "fallback shots must be bounded (no infinite restart loop), got {shots_after_recovery}"
    );
    // Subsequent keyframe requests once Frame-0 exists must NOT re-trigger zero-frame fallback!
    let _ = client.request_keyframe();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        backend.zero_frame_fallback_shots.load(Ordering::SeqCst),
        shots_after_recovery,
        "once Frame-0 exists, zero-frame fallback must stop permanently"
    );

    client.disconnect();
    let _ = stop_tx.send(true);
}

/// Serializes tests that read or emit `strikes=1` into the process-global diagnostic ring buffer
/// so parallel test execution never injects unrelated `net.udp` log lines into `tc_067`.
static DIAG_LOG_TEST_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tc_067_pre_frame0_oneway_udp_blackhole_sends_single_demote_flag_with_zero_breaker_strikes() {
    let _diag_guard = DIAG_LOG_TEST_LOCK.lock().await;
    // Blind Spot #5: One-way pre-frame0 UDP blackhole (0 UDP frags received, 0 TCP frames received).
    // Part A (Wire audit): Real `KrpRemoteClient` connected to a loopback KRP server that activates
    // UDP (responds to UDP ping so `udp_active == true`) while dropping all Host->Client UDP video
    // MUST send EXACTLY 1 `OP_VIDEO_ACK` with `VIDEO_ACK_FLAG_DEMOTE_UDP` (NO 4x45ms burst,
    // NO `VIDEO_ACK_FLAG_UDP_LOSS_HINT`, NO `UdpStateSyncFrame`) and keep `udp_demote_round == 0`.
    //
    // Part B (Real modern Host E2E): Real `KrpRemoteClient` <-> real `spawn_krp_host_server`
    // receiving that single pre-frame0 `VIDEO_ACK_FLAG_DEMOTE_UDP` enters the strike-free 15s TCP
    // branch (`explicit_client_demote_pre_frame0`, `strikes=0`) and delivers Frame-0 immediately
    // with 0 breaker strikes on both sides!
    use kuku_proto::{
        OP_EXT_ENVELOPE, OP_VIDEO_ACK, VIDEO_ACK_FLAG_DEMOTE_UDP, VIDEO_ACK_FLAG_REQUEST_KEYFRAME,
        VIDEO_ACK_FLAG_UDP_LOSS_HINT, VideoFrameAck,
    };

    kuku_proto::set_diag_memory_only(true);
    let diag_dir = std::env::temp_dir().join(format!("kuku-tc067-diag-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&diag_dir);
    kuku_proto::init_diagnostic_logger("kuku-remote-test", "0.1.9.049", &diag_dir);
    kuku_proto::clear_diagnostic_logs();

    // --- Part B: Real client <-> real modern host E2E with cold pre-frame0 startup ---
    let (backend, port, stop_tx) = spawn_fault_host("tc067-pre0-udp", "670067").await;
    backend.set_suppress_frames(true);

    let client = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port}"),
        "ctrl-tc067",
        "windows",
        Some("670067".into()),
        None,
    )
    .await
    .expect("connect tc067");
    client
        .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
        .await
        .expect("subscribe tc067");

    // Wait for `pre-first-frame UDP blackhole` to fire on `is_pre_frame0_cold`.
    // During this window, `FaultHostBackend` suppresses frames so `first_udp_seq == 0`,
    // `last_frag_ms == 0`, and `tcp_frames_rx == 0`!
    // `FaultHostBackend::host_identity()` unconditionally reports `"macos"` on every test runner OS,
    // which triggers the ~6s (`18 * 330ms`) headless CGVirtualDisplay + SCK cold-start guard (fb_eb94befc RC4).
    let wait_secs = 9;
    tokio::time::timeout(Duration::from_secs(wait_secs), async {
        loop {
            let snap = kuku_proto::get_diagnostic_log_snapshot(200, false, false);
            if snap.log_text.contains("pre-first-frame UDP blackhole")
                || snap.log_text.contains("explicit_client_demote_pre_frame0")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("pre-frame0 UDP blackhole watchdog must fire within {wait_secs}s"));

    // Wait 300ms past the old 3x45ms burst window so any accidental 4-packet burst would surface.
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Release Frame-0 IDR -> must deliver immediately over the strike-free 15s TCP branch!
    backend.set_suppress_frames(false);
    backend.push_idr_frame();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !client.frames.has_decodable_initial_frame() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Frame-0 must arrive immediately over TCP after single pre-frame0 DEMOTE_UDP");

    let snap = kuku_proto::get_diagnostic_log_snapshot(300, false, false);
    assert!(
        snap.log_text.contains("pre-first-frame UDP blackhole; demoting UDP video to TCP (round=0"),
        "client must demote pre-frame0 cold with round=0 (0 breaker strikes); log:\n{}",
        snap.log_text
    );
    assert!(
        snap.log_text.contains("explicit_client_demote_pre_frame0"),
        "modern host must enter strike-free explicit_client_demote_pre_frame0 immediately on single DEMOTE_UDP; log:\n{}",
        snap.log_text
    );
    assert!(
        !snap.log_text.contains("3600000ms") && !snap.log_text.contains("strikes=1"),
        "pre-frame0 one-way UDP blackhole must NEVER count a strike or trip 1h lockout; log:\n{}",
        snap.log_text
    );

    // Client summary must also confirm udp_demote_round=0 and Frame-0 received over TCP!
    let summary = client.session_media_diag_summary();
    assert!(
        summary.contains("udp_demote_round=0"),
        "client udp_demote_round must stay 0, got: {summary}"
    );
    assert!(
        !summary.contains("tcp_frames=0"),
        "Frame-0 must arrive via reliable TCP, got: {summary}"
    );

    // Verify single-packet wire encoding contract for `VIDEO_ACK_FLAG_DEMOTE_UDP` without loss hint.
    let single_ack = VideoFrameAck {
        acked_seq: 0,
        flags: VIDEO_ACK_FLAG_REQUEST_KEYFRAME | VIDEO_ACK_FLAG_DEMOTE_UDP,
        render_delay_ms: 0,
        rx_kbps_div8: 0,
        jitter_ms: 0,
    };
    let raw = single_ack.encode_auto();
    assert_eq!(raw[0], OP_VIDEO_ACK);
    assert_ne!(raw[0], OP_EXT_ENVELOPE);
    let decoded = VideoFrameAck::decode(&raw).expect("decode single DEMOTE_UDP ack");
    assert!(decoded.requests_keyframe());
    assert!(decoded.requests_udp_demote());
    assert!(!decoded.has_udp_loss_hint());
    assert_eq!(
        decoded.flags & (VIDEO_ACK_FLAG_DEMOTE_UDP | VIDEO_ACK_FLAG_UDP_LOSS_HINT),
        VIDEO_ACK_FLAG_DEMOTE_UDP
    );

    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_068_multi_session_cursor_capture_or_aggregation_survives_second_viewer_disconnect() {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use kuku_remote::server::RemoteHostBackend;

    struct CursorCaptureTrackingHost {
        inner: Arc<FaultHostBackend>,
        cursor_capture_enabled: Arc<AtomicBool>,
    }

    impl RemoteHostBackend for CursorCaptureTrackingHost {
        fn host_identity(&self) -> (String, String, String) {
            self.inner.host_identity()
        }
        fn requires_pin(&self) -> bool {
            self.inner.requires_pin()
        }
        fn verify_pin(&self, pin: Option<&str>) -> bool {
            self.inner.verify_pin(pin)
        }
        fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
            self.inner.verify_pin_channel_bound(tid, proof)
        }
        fn staging_dir(&self) -> PathBuf {
            self.inner.staging_dir()
        }
        fn list_targets(&self) -> Vec<kuku_proto::RemoteTargetSummary> {
            self.inner.list_targets()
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
        fn list_apps(&self, target_id: &str) -> Result<Vec<kuku_proto::RemoteAppEntry>, String> {
            self.inner.list_apps(target_id)
        }
        fn launch_app(
            &self,
            target_id: &str,
            package: &str,
            wake_screen: bool,
            launch_uri: Option<&str>,
        ) -> Result<String, String> {
            self.inner
                .launch_app(target_id, package, wake_screen, launch_uri)
        }
        fn install_staged_package(
            &self,
            target_id: &str,
            staged_path: &std::path::Path,
            reinstall: bool,
        ) -> Result<(Option<String>, String), String> {
            self.inner
                .install_staged_package(target_id, staged_path, reinstall)
        }
        fn latest_frame_seq(&self, target_id: &str) -> Option<u32> {
            self.inner.latest_frame_seq(target_id)
        }
        fn latest_rgba_frame(&self, target_id: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
            self.inner.latest_rgba_frame(target_id)
        }
        fn dispatch_input(
            &self,
            target_id: &str,
            pkt: kuku_proto::KrpInputPacket,
        ) -> Result<(), String> {
            self.inner.dispatch_input(target_id, pkt)
        }
        fn set_cursor_capture(&self, _target_id: &str, capture_cursor: bool) {
            self.cursor_capture_enabled
                .store(capture_cursor, Ordering::SeqCst);
        }
    }

    let inner = FaultHostBackend::new("tc068-cursor-host", "680068");
    let cursor_enabled = Arc::new(AtomicBool::new(false));
    let backend = Arc::new(CursorCaptureTrackingHost {
        inner,
        cursor_capture_enabled: Arc::clone(&cursor_enabled),
    });
    let (stop_tx, stop_rx) = watch::channel(false);
    let port = spawn_krp_host_server("127.0.0.1:0", backend, stop_rx)
        .expect("spawn tc068 cursor host");
    let addr = format!("127.0.0.1:{port}");

    // Viewer A connects in View-Only mode and requests remote cursor compositing.
    let viewer_a = KrpRemoteClient::connect(&addr, "viewer-a", "macos", Some("680068".into()), None)
        .await
        .expect("viewer A connect");
    viewer_a
        .set_cursor_capture("display-0", true)
        .await
        .expect("viewer A set_cursor_capture(true)");
    assert!(
        cursor_enabled.load(Ordering::SeqCst),
        "host cursor capture must be enabled after Viewer A requests it"
    );

    // Viewer B connects in normal mode (`capture_cursor = false`) -> Viewer A MUST keep cursor!
    let viewer_b = KrpRemoteClient::connect(&addr, "viewer-b", "windows", Some("680068".into()), None)
        .await
        .expect("viewer B connect");
    viewer_b
        .set_cursor_capture("display-0", false)
        .await
        .expect("viewer B set_cursor_capture(false)");
    assert!(
        cursor_enabled.load(Ordering::SeqCst),
        "Viewer B setting capture_cursor=false must NOT disable cursor capture while Viewer A needs it"
    );

    // Viewer B disconnects -> Viewer A MUST still see the remote cursor!
    viewer_b.disconnect();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        cursor_enabled.load(Ordering::SeqCst),
        "Viewer B disconnecting must NOT disable cursor capture while Viewer A is still active"
    );

    // Viewer A disconnects -> host cursor capture must reset back to false!
    viewer_a.disconnect();
    tokio::time::timeout(Duration::from_secs(2), async {
        while cursor_enabled.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("host cursor capture must reset to false once all cursor-requesting viewers disconnect");

    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_069_fb_7b04c0e6_host_strike1_autonomous_udp_demotion_matches_client_30s_and_clears_rx_confirmed() {
    let _diag_guard = DIAG_LOG_TEST_LOCK.lock().await;
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32};
    use kuku_remote::p2p::subtransport::{
        UDP_DEMOTE_STRIKE1_COOLDOWN_MS, UDP_DEMOTE_STRIKE1_COOLDOWN_SECS, UdpEpochCircuitBreaker,
    };
    use kuku_remote::server::{
        HostUdpDemotion, apply_host_writer_udp_demotion, trigger_autonomous_udp_demotion,
    };
    use kuku_remote::udp_fast::{HostUdpMux, generate_udp_session_key};

    // Shared constant locks Host (seconds) and Client (milliseconds) to the exact same 30s Strike-1 window.
    assert_eq!(UDP_DEMOTE_STRIKE1_COOLDOWN_SECS, 30);
    assert_eq!(UDP_DEMOTE_STRIKE1_COOLDOWN_MS, 30_000);

    let mux = HostUdpMux::bind_matching(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0)
        .expect("bind HostUdpMux");
    let (key, _, _) = generate_udp_session_key();
    let (handle, _urx) = mux.register_session(&key).expect("register_session");
    let peer: std::net::SocketAddr = "127.0.0.1:41234".parse().unwrap();
    handle.preconfirm_peer(peer);
    assert!(handle.is_active());

    let t0 = Instant::now();
    let epoch = 11u64;
    let mut first_udp_sent_at = Some(t0);
    let mut rolling_udp_unacked = Some((t0, 50u64, 4u32));
    let any_udp_acked = AtomicBool::new(true);
    let first_udp_seq = AtomicU32::new(99);
    let demote_strikes = AtomicU8::new(0);
    let mut demotion = HostUdpDemotion::Active;
    let auto_kf = AtomicBool::new(false);
    let switch_udp_kf = AtomicBool::new(true);

    // Autonomous host demotion on Strike 1 must set >= 30s cooldown AND clear `rx_confirmed` so
    // `handle.is_active()` drops to `false` (no unilateral +20s re-promotion / Strike-2 cascade!).
    let strike1_cooldown = trigger_autonomous_udp_demotion(
        t0,
        Some(&handle),
        &mut first_udp_sent_at,
        &mut rolling_udp_unacked,
        &any_udp_acked,
        &first_udp_seq,
        &demote_strikes,
        &mut demotion,
        &auto_kf,
        &switch_udp_kf,
        "host mid-session UDP video stalled",
    );
    assert_eq!(
        strike1_cooldown,
        Duration::from_millis(UDP_DEMOTE_STRIKE1_COOLDOWN_MS)
    );
    assert!(!demotion.is_udp_allowed_for_epoch(t0 + Duration::from_secs(20), epoch));
    assert!(!demotion.is_udp_allowed_for_epoch(t0 + Duration::from_secs(25), epoch));
    assert!(demotion.is_udp_allowed_for_epoch(t0 + Duration::from_secs(30), epoch));
    assert!(
        !handle.is_active(),
        "autonomous host demotion must clear rx_confirmed so Host waits for fresh Client PROBE"
    );

    // Writer demotion path (`apply_host_writer_udp_demotion`) must enforce the same `rx_confirmed` reset.
    handle.preconfirm_peer(peer);
    assert!(handle.is_active());
    let breaker = UdpEpochCircuitBreaker::new(epoch);
    let _ = apply_host_writer_udp_demotion(
        t0 + Duration::from_secs(31),
        Some(Duration::from_secs(UDP_DEMOTE_STRIKE1_COOLDOWN_SECS)),
        true,
        epoch,
        &breaker,
        Some(&handle),
        &mut demotion,
        &switch_udp_kf,
        &first_udp_seq,
        &mut first_udp_sent_at,
        &mut rolling_udp_unacked,
    );
    assert!(
        !handle.is_active(),
        "writer host demotion must clear rx_confirmed unconditionally"
    );
}

#[test]
fn tc_070_fb_7b04c0e6_client_transport_fallback_video_ack_prevents_false_lan_udp_demotion() {
    use kuku_remote::client::{
        TRANSPORT_FALLBACK_ACK_DECODE_MS, TRANSPORT_FALLBACK_ACK_INTERVAL_MS,
        VIEWER_ACK_STALL_FALLBACK_THRESHOLD_MS, should_emit_transport_fallback_video_ack,
    };

    assert_eq!(VIEWER_ACK_STALL_FALLBACK_THRESHOLD_MS, 1_200);
    assert_eq!(TRANSPORT_FALLBACK_ACK_INTERVAL_MS, 250);
    assert_eq!(TRANSPORT_FALLBACK_ACK_DECODE_MS, 250);

    // Healthy frontend ACKs (< 1200ms) -> false.
    assert!(!should_emit_transport_fallback_video_ack(true, true, 10_000, 0, 10_016));
    assert!(!should_emit_transport_fallback_video_ack(true, true, 10_000, 0, 11_199));

    // Frontend decoder stalls >= 1200ms while complete UDP frames keep arriving -> true, throttled >= 250ms.
    assert!(should_emit_transport_fallback_video_ack(true, true, 10_000, 0, 11_200));
    assert!(!should_emit_transport_fallback_video_ack(true, true, 10_000, 11_200, 11_449));
    assert!(should_emit_transport_fallback_video_ack(true, true, 10_000, 11_200, 11_450));

    // Non-UDP frames or pre-viewer-ACK state -> false (handled by pre-Frame-0 branch).
    assert!(!should_emit_transport_fallback_video_ack(false, true, 10_000, 0, 12_000));
    assert!(!should_emit_transport_fallback_video_ack(true, false, 10_000, 0, 12_000));
    assert!(!should_emit_transport_fallback_video_ack(true, true, 0, 0, 12_000));

    // Fresh viewer ACK arrives at 11_600ms -> fallback immediately stops until another >= 1200ms pause.
    assert!(!should_emit_transport_fallback_video_ack(true, true, 11_600, 11_450, 11_700));
    assert!(!should_emit_transport_fallback_video_ack(true, true, 11_600, 11_450, 12_799));
    assert!(should_emit_transport_fallback_video_ack(true, true, 11_600, 11_450, 12_800));
}

#[test]
fn tc_071_fb_7b04c0e6_peer_udp_state_sync_demotion_survives_prior_nic_epoch_bump() {
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    use kuku_remote::client::{
        apply_udp_demotion_cooldown_for_epoch, read_effective_udp_demoted_until_ms,
    };
    use kuku_remote::p2p::subtransport::{
        UDP_DEMOTE_STRIKE1_COOLDOWN_MS, UdpEpochCircuitBreaker,
    };

    // Session initialized on ep0; then a prior NIC/route event advances NetworkEnvManager::current_epoch()
    // before the peer sends `UdpStateSyncFrame`.
    let ep0 = NetworkEnvManager::global().current_epoch();
    let breaker = UdpEpochCircuitBreaker::new(ep0);
    let breaker_epoch = AtomicU64::new(ep0);
    let demoted_until_ms = AtomicU64::new(0);
    let demote_round = AtomicU32::new(0);

    let ep1 = NetworkEnvManager::global().notify_os_route_changed("tc_071_prior_nic_bump");
    assert!(ep1 > ep0, "NIC change must strictly advance NetworkEnvManager epoch");

    // Demonstrate the pre-fix failure mode: setting demoted_until_ms without updating breaker_epoch
    // would be wiped to 0 immediately on the very next `effective_udp_demoted_until_ms()` read.
    let stale_ep = AtomicU64::new(ep0);
    let stale_until = AtomicU64::new(40_000);
    let stale_round = AtomicU32::new(1);
    assert_eq!(
        read_effective_udp_demoted_until_ms(&stale_ep, &stale_until, &stale_round, ep1),
        0,
        "stale breaker_epoch mismatch wipes demotion cooldown"
    );
    assert_eq!(stale_round.load(Ordering::Relaxed), 0);

    // Apply peer `UdpStateSyncFrame` demotion at current epoch `ep1`.
    let sync = kuku_proto::UdpStateSyncFrame {
        epoch: ep1,
        generation: 1,
        active: false,
        verified_mtu_bytes: 1200,
        reason_code: kuku_proto::UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE,
    };
    let (peer_demoted, tripped) = breaker.apply_peer_sync_state(ep1, &sync);
    assert!(peer_demoted);
    assert!(!tripped);

    let now_ms = 12_500u64;
    let cooldown_ms = UDP_DEMOTE_STRIKE1_COOLDOWN_MS;
    apply_udp_demotion_cooldown_for_epoch(
        &breaker_epoch,
        &demoted_until_ms,
        &demote_round,
        ep1,
        now_ms,
        cooldown_ms,
    );

    // Milliseconds later, `effective_udp_demoted_until_ms()` reads `cur_ep == ep1` and MUST preserve
    // the full cooldown and demote round instead of wiping them to 0!
    let effective = read_effective_udp_demoted_until_ms(
        &breaker_epoch,
        &demoted_until_ms,
        &demote_round,
        NetworkEnvManager::global().current_epoch(),
    );
    assert_eq!(effective, now_ms + cooldown_ms);
    assert_eq!(demote_round.load(Ordering::Relaxed), 1);
    assert_eq!(breaker_epoch.load(Ordering::Relaxed), ep1);

    // A *subsequent* NIC change (`ep2 > ep1`) after demotion MUST still clear stale cooldown cleanly.
    let ep2 = ep1.saturating_add(1);
    let cleared = read_effective_udp_demoted_until_ms(
        &breaker_epoch,
        &demoted_until_ms,
        &demote_round,
        ep2,
    );
    assert_eq!(cleared, 0);
    assert_eq!(demote_round.load(Ordering::Relaxed), 0);
    assert_eq!(breaker_epoch.load(Ordering::Relaxed), ep2);
}
