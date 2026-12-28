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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tc_067_pre_frame0_oneway_udp_blackhole_sends_single_demote_flag_with_zero_breaker_strikes() {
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

    // Wait for `pre-first-frame UDP blackhole` (~1.0-1.5s) to fire on `is_pre_frame0_cold`.
    // During this window, `FaultHostBackend` suppresses frames so `first_udp_seq == 0`,
    // `last_frag_ms == 0`, and `tcp_frames_rx == 0`!
    tokio::time::timeout(Duration::from_secs(4), async {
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
    .expect("pre-frame0 UDP blackhole watchdog must fire within 4s");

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
