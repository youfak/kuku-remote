//! Security, E2EE, Relay-lock, KRP-UDP framing, and `lan_only_mode` pinning tests for
//! `kuku-remote` (Plan §4.1, §4.2, §4.3 & §5.2).

use std::net::{IpAddr, SocketAddr};

use kuku_proto::{
    DirectCipherMode, DynamicNetworkProfile, OP_AUDIO_FRAME, OP_AUDIO_UPLINK_FRAME,
    OP_CURSOR_SHAPE_SYNC, OP_EXT_ENVELOPE, OP_INPUT_ACK, OP_INPUT_GAMEPAD, OP_INPUT_HID_KEY,
    OP_INPUT_MULTITOUCH, OP_INPUT_NAV_ACTION, OP_INPUT_POINTER_MOUSE, OP_INPUT_RELEASE_ALL,
    OP_INPUT_TARGET_BIND, OP_INPUT_TEXT_COMMIT, OP_INPUT_TRACKPAD_GESTURE, OP_INPUT_WHEEL_SCROLL,
    OP_QOS_TELEMETRY, OP_TERM_ACK, OP_TERM_DATA, OP_TERM_RESIZE, OP_TERM_SIGNAL, OP_TUNNEL_ACK,
    OP_TUNNEL_CLOSE, OP_TUNNEL_DATA, OP_VIDEO_ACK, OP_VIDEO_FRAME,
};
use kuku_remote::client::{
    DirectNetwork, KRP_HELLO_FLAG_AUTO_RECONNECT, KRP_HELLO_FLAG_LARGE_UDP_FRAGS,
    KRP_HELLO_FLAG_USER_INITIATED,
};
use kuku_remote::e2ee::{
    E2EE_HANDSHAKE_LEN, E2EE_HANDSHAKE_MAGIC, E2EE_INNER_BINARY, E2EE_INNER_TEXT,
    E2EE_SEALED_FRAME_MAGIC, E2eeClientHandshake, KRP_CLEAR_FRAME_MAGIC, KRP_WEAK_FRAME_MAGIC,
    WEAK_SPLIT_HEAD_BUF_LEN, accept_client_e2ee_init, compute_host_totp_channel_binding,
    compute_pin_channel_binding, is_client_e2ee_init_frame, is_direct_bulk_media_binary,
    is_relay_allowed_krp_ws_frame, transcript_sas_code, verify_exact_pin_channel_binding,
};
use kuku_remote::net_profile::{
    LocalNetworkProfileOverride, active_network_profile, apply_network_profile,
    get_local_network_profile_override, set_local_network_profile_override,
    shared_cloud_network_profile,
};
use kuku_remote::p2p_config::{
    ConnectionRouteMode, RelayTransportMode, sanitize_custom_p2p_port,
};
use kuku_remote::server::{
    is_lan_only_allowed_ip_with_policy, is_lan_only_allowed_peer_desc_with_policy,
    is_lan_or_private_ip, is_lan_or_private_peer_desc,
};
use kuku_remote::udp_fast::{
    FecSuppressionController, FecSuppressionReason, KRP_UDP_CLEAR_MAGIC, KRP_UDP_MAGIC,
    KRP_UDP_WEAK_MAGIC, KrpUdpCipher, LEGACY_MAX_VIDEO_FRAGS_PER_FRAME, MAX_UDP_VIDEO_CHUNK,
    MAX_VIDEO_FRAGS_PER_FRAME, UDP_PKT_AUDIO_FRAME, UDP_PKT_CTRL_INPUT, UDP_PKT_EDGE_ECHO_REQ,
    UDP_PKT_EDGE_ECHO_RESP, UDP_PKT_PROBE, UDP_PKT_PROBE_ACK, UDP_PKT_RELAY_BIND,
    UDP_PKT_RELAY_BIND_ACK, UDP_PKT_VIDEO_FEC_PARITY, UDP_PKT_VIDEO_FRAG, UDP_PKT_VIDEO_NACK,
    UDP_PKT_VIDEO_RTX, UDP_PROBE_WIRE_LEN, build_edge_echo_request, build_edge_echo_response,
    derive_relay_udp_bind_mac, derive_relay_udp_session_id, generate_udp_session_key,
    parse_edge_echo_response, parse_udp_session_key,
};

#[test]
fn pin_ws_e2ee_handshake_relay_lock_replay_protection_and_c2h_full_aead() {
    let (client_hs, client_init) = E2eeClientHandshake::start().expect("start X25519");
    assert_eq!(client_init.len(), E2EE_HANDSHAKE_LEN);
    assert!(is_client_e2ee_init_frame(&client_init));
    assert!(is_relay_allowed_krp_ws_frame(&client_init));

    let (host_accept, mut host_rx, mut host_tx, host_tid) =
        accept_client_e2ee_init(&client_init).expect("host accept");
    assert!(is_relay_allowed_krp_ws_frame(&host_accept));

    let (mut client_tx, mut client_rx, client_tid) =
        client_hs.finish(&host_accept).expect("client finish");
    assert_eq!(host_tid, client_tid);
    assert_eq!(transcript_sas_code(&host_tid), transcript_sas_code(&client_tid));

    // Stateless O(1) relay WS whitelist permits ONLY 0x7E & 0x7F
    assert!(is_relay_allowed_krp_ws_frame(&[E2EE_HANDSHAKE_MAGIC, 0x01]));
    assert!(is_relay_allowed_krp_ws_frame(&[E2EE_SEALED_FRAME_MAGIC, 0x00]));
    assert!(!is_relay_allowed_krp_ws_frame(&[KRP_WEAK_FRAME_MAGIC, 0x00]));
    assert!(!is_relay_allowed_krp_ws_frame(&[KRP_CLEAR_FRAME_MAGIC, 0x00]));
    assert!(!is_relay_allowed_krp_ws_frame(b"{\"method\":\"hello\"}"));
    assert!(!is_relay_allowed_krp_ws_frame(&[OP_VIDEO_FRAME, 0x01]));
    assert!(!is_relay_allowed_krp_ws_frame(&[]));

    // Direct bulk media eligibility: ONLY downstream video, cursor shape, and system audio!
    assert!(is_direct_bulk_media_binary(&[OP_VIDEO_FRAME, 0]));
    assert!(is_direct_bulk_media_binary(&[OP_CURSOR_SHAPE_SYNC, 0]));
    assert!(is_direct_bulk_media_binary(&[OP_AUDIO_FRAME, 0]));
    // All C2H / tool / control / mic-uplink / terminal / tunnel / ext opcodes MUST stay 0x7F Full AEAD
    for full_only_opcode in [
        OP_INPUT_MULTITOUCH,
        OP_INPUT_HID_KEY,
        OP_INPUT_NAV_ACTION,
        OP_INPUT_TEXT_COMMIT,
        OP_INPUT_GAMEPAD,
        OP_INPUT_POINTER_MOUSE,
        OP_INPUT_WHEEL_SCROLL,
        OP_INPUT_ACK,
        OP_INPUT_RELEASE_ALL,
        OP_INPUT_TRACKPAD_GESTURE,
        OP_INPUT_TARGET_BIND,
        OP_VIDEO_ACK,
        OP_QOS_TELEMETRY,
        OP_AUDIO_UPLINK_FRAME,
        OP_TERM_DATA,
        OP_TERM_RESIZE,
        OP_TERM_ACK,
        OP_TERM_SIGNAL,
        OP_TUNNEL_DATA,
        OP_TUNNEL_ACK,
        OP_TUNNEL_CLOSE,
        OP_EXT_ENVELOPE,
    ] {
        assert!(
            !is_direct_bulk_media_binary(&[full_only_opcode, 1, 2, 3]),
            "opcode 0x{full_only_opcode:02X} must never be eligible for Weak/Clear offload"
        );
    }

    // Normal full AEAD round-trip + monotonic replay rejection + tamper rejection
    let sealed_0 = client_tx
        .seal(E2EE_INNER_TEXT, br#"{"type":"ping"}"#)
        .expect("seal 0");
    assert_eq!(sealed_0[0], E2EE_SEALED_FRAME_MAGIC);
    let (op, plain) = host_rx.open(&sealed_0).expect("open 0");
    assert_eq!(op, E2EE_INNER_TEXT);
    assert_eq!(plain, br#"{"type":"ping"}"#);

    // Exact replay of frame 0 must fail
    assert!(
        host_rx.open(&sealed_0).is_err(),
        "replayed E2EE frame must be rejected"
    );

    // Bit-flipped ciphertext must fail without advancing seq
    let mut sealed_1 = client_tx
        .seal(E2EE_INNER_BINARY, b"secret-keystrokes")
        .expect("seal 1");
    let mut tampered = sealed_1.clone();
    let mid = tampered.len() - 4;
    tampered[mid] ^= 0xFF;
    assert!(host_rx.open(&tampered).is_err());
    // Legitimate frame 1 still opens cleanly after rejected tamper
    let (op1, plain1) = host_rx.open_full_in_place(&mut sealed_1).expect("open 1");
    assert_eq!(op1, E2EE_INNER_BINARY);
    assert_eq!(plain1, b"secret-keystrokes");

    // Relay lock is irreversible and rejects Weak/Clear downgrade attempts
    host_tx.lock_relay_full_only();
    client_rx.lock_relay_full_only();
    assert!(host_tx.is_relay_locked());
    assert_eq!(host_tx.direct_cipher_mode(), DirectCipherMode::Full);
    assert!(host_tx.set_direct_cipher_mode(DirectCipherMode::Weak).is_err());
    assert!(host_tx.set_direct_cipher_mode(DirectCipherMode::None).is_err());
    assert!(host_tx.set_direct_cipher_mode(DirectCipherMode::Full).is_ok());

    let bulk_payload = vec![0x5Au8; 1024];
    let mut head_buf = [0u8; WEAK_SPLIT_HEAD_BUF_LEN];
    let mut scratch = Vec::new();
    let (head, tail) = host_tx
        .seal_bulk_split(E2EE_INNER_BINARY, &bulk_payload, &mut head_buf, &mut scratch)
        .expect("relay-locked bulk seal");
    assert_eq!(head[0], E2EE_SEALED_FRAME_MAGIC);
    assert!(tail.is_empty());
    let (_, opened_bulk, is_full) = client_rx
        .open_with_auth_tier(head)
        .expect("client_rx opens full frame");
    assert!(is_full);
    assert_eq!(opened_bulk, bulk_payload);

    // Relay-locked receiver must reject forged Weak (0x7D) or Clear (0x7C) frames
    let mut forged_clear = vec![KRP_CLEAR_FRAME_MAGIC];
    forged_clear.extend_from_slice(&1u64.to_le_bytes());
    forged_clear.push(E2EE_INNER_BINARY);
    forged_clear.extend_from_slice(&[OP_VIDEO_FRAME, 0, 1, 2]);
    assert!(client_rx.open_with_auth_tier(&forged_clear).is_err());

    // Anti-MITM transcript channel binding for PIN and Host TOTP
    let pin_proof = compute_pin_channel_binding(&client_tid, "Abc#2026");
    assert!(verify_exact_pin_channel_binding(
        &host_tid,
        &pin_proof,
        "Abc#2026"
    ));
    let mut mitm_tid = host_tid;
    mitm_tid[0] ^= 0x01;
    assert!(
        !verify_exact_pin_channel_binding(&mitm_tid, &pin_proof, "Abc#2026"),
        "MITM transcript mismatch must deterministically fail PIN binding"
    );
    assert_ne!(
        compute_host_totp_channel_binding(&client_tid, "123456"),
        compute_host_totp_channel_binding(&mitm_tid, "123456")
    );
}

#[test]
fn pin_krp_udp_wire_constants_cipher_relay_lock_and_edge_echo() {
    assert_eq!(KRP_UDP_MAGIC, *b"KU");
    assert_eq!(KRP_UDP_WEAK_MAGIC, *b"KW");
    assert_eq!(KRP_UDP_CLEAR_MAGIC, *b"KC");
    assert_eq!(UDP_PROBE_WIRE_LEN, 1008);
    assert_eq!(MAX_UDP_VIDEO_CHUNK, 960);
    assert_eq!(LEGACY_MAX_VIDEO_FRAGS_PER_FRAME, 1200);
    assert_eq!(MAX_VIDEO_FRAGS_PER_FRAME, 2800);
    assert_eq!(KRP_HELLO_FLAG_USER_INITIATED, 1 << 2);
    assert_eq!(KRP_HELLO_FLAG_AUTO_RECONNECT, 1 << 3);
    assert_eq!(KRP_HELLO_FLAG_LARGE_UDP_FRAGS, 1 << 4);

    assert_eq!(UDP_PKT_PROBE, 0x01);
    assert_eq!(UDP_PKT_PROBE_ACK, 0x02);
    assert_eq!(UDP_PKT_CTRL_INPUT, 0x03);
    assert_eq!(UDP_PKT_VIDEO_FRAG, 0x04);
    assert_eq!(UDP_PKT_RELAY_BIND, 0x05);
    assert_eq!(UDP_PKT_RELAY_BIND_ACK, 0x06);
    assert_eq!(UDP_PKT_VIDEO_FEC_PARITY, 0x07);
    assert_eq!(UDP_PKT_VIDEO_NACK, 0x08);
    assert_eq!(UDP_PKT_VIDEO_RTX, 0x09);
    assert_eq!(UDP_PKT_EDGE_ECHO_REQ, 0x0A);
    assert_eq!(UDP_PKT_EDGE_ECHO_RESP, 0x0B);
    assert_eq!(UDP_PKT_AUDIO_FRAME, 0x0C);

    // Key generation & hex roundtrip
    let (key, sid, hex) = generate_udp_session_key();
    let (parsed_key, parsed_sid) = parse_udp_session_key(&hex).expect("parse hex key");
    assert_eq!(parsed_key, key);
    assert_eq!(parsed_sid, sid);
    assert_eq!(
        derive_relay_udp_session_id("sess-123"),
        derive_relay_udp_session_id("sess-123")
    );
    assert_ne!(
        derive_relay_udp_bind_mac(true, "sess-123", "tok"),
        derive_relay_udp_bind_mac(false, "sess-123", "tok")
    );

    // Relay-locked UDP cipher forbids Weak/Clear downgrade and rejects KW/KC datagrams
    let relay_cipher =
        KrpUdpCipher::new_with_mode(&key, DirectCipherMode::Full, true).expect("relay cipher");
    assert!(relay_cipher.is_relay_locked());
    assert!(
        relay_cipher
            .set_direct_cipher_mode(DirectCipherMode::Weak)
            .is_err()
    );
    assert!(
        relay_cipher
            .set_direct_cipher_mode(DirectCipherMode::None)
            .is_err()
    );

    // Direct Weak cipher: media uses KW, control/input MUST stay KU Full AEAD
    let direct_weak =
        KrpUdpCipher::new_with_mode(&key, DirectCipherMode::Weak, false).expect("direct weak");
    let media_pkt = direct_weak
        .seal_media_datagram(UDP_PKT_VIDEO_FRAG, 1, &[0xAB; 200])
        .expect("seal weak video");
    assert_eq!(&media_pkt[0..2], &KRP_UDP_WEAK_MAGIC);
    assert_eq!(
        direct_weak.open_datagram(1, &media_pkt).map(|(k, _)| k),
        Some(UDP_PKT_VIDEO_FRAG)
    );
    // Relay-locked peer MUST drop KW datagrams
    assert!(
        relay_cipher.open_datagram(1, &media_pkt).is_none(),
        "relay-locked UDP cipher must reject KW weak datagrams"
    );

    // Control input ALWAYS sealed with KU Full AEAD even when cipher mode is Weak
    let ctrl_pkt = direct_weak
        .seal_datagram(UDP_PKT_CTRL_INPUT, 0, b"mouse-hover")
        .expect("seal ctrl input");
    assert_eq!(&ctrl_pkt[0..2], &KRP_UDP_MAGIC);
    let (opened_kind, opened_data) = relay_cipher
        .open_datagram(0, &ctrl_pkt)
        .expect("KU full datagram opens");
    assert_eq!(opened_kind, UDP_PKT_CTRL_INPUT);
    assert_eq!(opened_data, b"mouse-hover");

    // Edge echo request/response round-trip and nonce validation
    let observed: SocketAddr = "203.0.113.42:54321".parse().unwrap();
    let req = build_edge_echo_request(0xCAFE_BABE_1234_5678, 987_654);
    let resp = build_edge_echo_response(&req, observed).expect("edge echo resp");
    let (echoed_ts, parsed_obs) =
        parse_edge_echo_response(&resp, 0xCAFE_BABE_1234_5678).expect("parse matching nonce");
    assert_eq!(echoed_ts, 987_654);
    assert_eq!(parsed_obs, Some(observed));
    assert!(parse_edge_echo_response(&resp, 0xDEAD_BEEF).is_none());

    // FecSuppressionController basic state machine
    let mut fec = FecSuppressionController::default();
    assert!(!fec.is_active());
    fec.on_packet_loss(true);
    assert!(fec.is_active());
    assert!(fec.active_group_size() > 0);
    assert_eq!(fec.last_reason(), FecSuppressionReason::PacketLossDetected);
    fec.on_sustained_overuse();
    assert!(fec.is_active());
    assert_eq!(fec.last_reason(), FecSuppressionReason::SustainedOveruse);
    fec.reset();
    assert!(!fec.is_active());
    assert_eq!(fec.last_reason(), FecSuppressionReason::Reset);
}

#[test]
fn pin_lan_only_mode_and_overlay_mesh_inbound_policy_matrix() {
    // Always allowed regardless of allow_overlay
    for always_ok in [
        "127.0.0.1",
        "::1",
        "10.0.0.5",
        "172.16.10.20",
        "192.168.1.99",
        "169.254.10.20",
        "fe80::1",
        "fd12:3456:789a::1",
        "::ffff:192.168.1.50",
    ] {
        let ip: IpAddr = always_ok.parse().unwrap();
        assert!(is_lan_or_private_ip(ip), "{always_ok} should be lan/private");
        assert!(is_lan_only_allowed_ip_with_policy(ip, false));
        assert!(is_lan_only_allowed_ip_with_policy(ip, true));
    }

    // Always rejected regardless of allow_overlay
    for always_denied in [
        "8.8.8.8",
        "1.1.1.1",
        "0.0.0.0",
        "::",
        "224.0.0.1",
        "255.255.255.255",
        "198.18.0.1",
        "198.19.255.1",
        "fdfe:dcba:9876::1",
        "2606:4700:4700::1111",
    ] {
        let ip: IpAddr = always_denied.parse().unwrap();
        assert!(
            !is_lan_only_allowed_ip_with_policy(ip, false),
            "{always_denied} must be rejected when allow_overlay=false"
        );
        assert!(
            !is_lan_only_allowed_ip_with_policy(ip, true),
            "{always_denied} must be rejected when allow_overlay=true"
        );
    }

    // Overlay IPs: Tailscale ULA `fd7a:115c::/32` gated cleanly by `allow_overlay`
    let ts_v6: IpAddr = "fd7a:115c:a1e0::5".parse().unwrap();
    assert!(!is_lan_or_private_ip(ts_v6));
    assert!(!is_lan_only_allowed_ip_with_policy(ts_v6, false));
    assert!(is_lan_only_allowed_ip_with_policy(ts_v6, true));

    // CGNAT & Radmin strictly blocked when allow_overlay=false
    for overlay_v4 in ["100.64.1.10", "100.127.255.1", "26.74.12.34"] {
        let ip: IpAddr = overlay_v4.parse().unwrap();
        assert!(!is_lan_or_private_ip(ip));
        assert!(
            !is_lan_only_allowed_ip_with_policy(ip, false),
            "{overlay_v4} must be blocked when allow_overlay=false"
        );
    }

    // Descriptor parsing (schemes, relay URLs, IPv6 zones)
    assert!(is_lan_or_private_peer_desc("udp://192.168.1.5:17582"));
    assert!(is_lan_or_private_peer_desc("ws://[fd12::1]:17582"));
    assert!(is_lan_or_private_peer_desc("[fe80::1%en0]:17582"));
    assert!(!is_lan_or_private_peer_desc("relay"));
    assert!(!is_lan_only_allowed_peer_desc_with_policy(
        "wss://relay.kukuvm.com/v1/relay/sess-1",
        true
    ));
    assert!(!is_lan_only_allowed_peer_desc_with_policy(
        "ws://192.168.1.5:17690/v1/self-relay/sess-1",
        true
    ));
    assert!(is_lan_only_allowed_peer_desc_with_policy(
        "ws://[fd7a:115c:a1e0::5]:17582",
        true
    ));
    assert!(!is_lan_only_allowed_peer_desc_with_policy(
        "ws://[fd7a:115c:a1e0::5]:17582",
        false
    ));
}

#[test]
fn pin_direct_network_strings_p2p_config_and_local_profile_override_isolation() {
    // Exact JSON strings expected by frontend badges (Plan §4.1)
    assert_eq!(DirectNetwork::Lan.as_str(), "lan");
    assert_eq!(DirectNetwork::RoutedLan.as_str(), "routed_lan");
    assert_eq!(DirectNetwork::Wan.as_str(), "wan");
    assert_eq!(DirectNetwork::Overlay.as_str(), "overlay");
    assert_eq!(DirectNetwork::Other.as_str(), "other");
    assert!(DirectNetwork::Lan.is_lan());
    assert!(DirectNetwork::RoutedLan.is_lan());
    assert!(!DirectNetwork::Wan.is_lan());
    assert!(!DirectNetwork::Overlay.is_lan());
    assert!(!DirectNetwork::Other.is_lan());

    // p2p_config parsers & privileged port guard
    assert_eq!(ConnectionRouteMode::parse("force_relay"), ConnectionRouteMode::ForceRelay);
    assert_eq!(ConnectionRouteMode::parse("p2p_first"), ConnectionRouteMode::P2pFirst);
    assert_eq!(ConnectionRouteMode::parse("unknown"), ConnectionRouteMode::P2pFirst);
    assert_eq!(RelayTransportMode::parse("tcp_ws_only"), RelayTransportMode::TcpWsOnly);
    assert_eq!(RelayTransportMode::parse("auto"), RelayTransportMode::Auto);
    assert_eq!(sanitize_custom_p2p_port(0), 0);
    assert_eq!(sanitize_custom_p2p_port(80), 0);
    assert_eq!(sanitize_custom_p2p_port(1023), 0);
    assert_eq!(sanitize_custom_p2p_port(1024), 1024);
    assert_eq!(sanitize_custom_p2p_port(17582), 17582);

    // LocalNetworkProfileOverride stays strictly local and never leaks into shared cloud profile
    let prev_override = get_local_network_profile_override();
    let baseline_cloud = shared_cloud_network_profile();
    let _ = apply_network_profile(
        DynamicNetworkProfile {
            revision: baseline_cloud.revision + 1,
            lan_auto_bitrate_kbps: 50_000,
            wan_p2p_auto_bitrate_kbps: 24_000,
            relay_auto_bitrate_kbps: 12_000,
            ..baseline_cloud.clone()
        },
        false,
    );
    let _ = set_local_network_profile_override(LocalNetworkProfileOverride {
        lan_auto_bitrate_kbps: Some(200_000), // clamps to 100_000
        wan_p2p_auto_bitrate_kbps: Some(15_000),
        relay_auto_bitrate_kbps: Some(100), // clamps to 800
    });
    let eff = active_network_profile();
    assert_eq!(eff.lan_auto_bitrate_kbps, 100_000);
    assert_eq!(eff.wan_p2p_auto_bitrate_kbps, 15_000);
    assert_eq!(eff.relay_auto_bitrate_kbps, 800);
    // Outbound shared profile for P2P Welcome propagation must NOT carry user local override
    let shared_after = shared_cloud_network_profile();
    assert_eq!(shared_after.wan_p2p_auto_bitrate_kbps, 24_000);
    assert_eq!(shared_after.relay_auto_bitrate_kbps, 12_000);

    // Restore original override
    let _ = set_local_network_profile_override(prev_override);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tc_008_e2ee_handshake_timeout_and_plaintext_rejection_fast_fail() {
    use kuku_remote::client::KrpRemoteClient;
    use kuku_remote::ws::{
        WsFrame, accept_ws_upgrade_with_leftover, try_pop_ws_frame_stateful, write_ws_frame,
    };
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    // Part A: Mock server replies with plaintext JSON instead of [0x7E, 0x02] E2EE accept.
    // Client MUST reject immediately (< 500ms) with E2EE_REQUIRED without hanging.
    let plain_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind plain");
    let plain_port = plain_listener.local_addr().unwrap().port();
    let plain_srv = tokio::spawn(async move {
        let Ok((sock, _)) = plain_listener.accept().await else {
            return;
        };
        let Ok((_path, mut ws_sock, mut buf)) = accept_ws_upgrade_with_leftover(sock).await else {
            return;
        };
        let mut frag = None;
        let mut tmp = [0u8; 4096];
        loop {
            if let Ok(Some(WsFrame::Binary(_))) = try_pop_ws_frame_stateful(&mut buf, &mut frag) {
                let _ = write_ws_frame(&mut ws_sock, 0x1, br#"{"type":"welcome"}"#, false).await;
                return;
            }
            match ws_sock.read(&mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
    });

    let t0 = std::time::Instant::now();
    let err = KrpRemoteClient::connect(
        &format!("127.0.0.1:{plain_port}"),
        "Controller-TC008",
        "macos",
        None,
        None,
    )
    .await
    .err()
    .expect("plaintext reply during E2EE handshake must fail");
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(2),
        "plaintext rejection must fast-fail, took {:?}",
        t0.elapsed()
    );
    assert!(
        err.contains("E2EE_REQUIRED") || err.contains("unencrypted"),
        "expected E2EE_REQUIRED error, got: {err}"
    );
    let _ = plain_srv.await;

    // Part B: Mock server silently drops the first [0x7E, 0x01] client E2EE init frame,
    // verifying the S04 idempotent 1.5s resend fires cleanly.
    let resend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind resend");
    let resend_port = resend_listener.local_addr().unwrap().port();
    let (resent_tx, resent_rx) = tokio::sync::oneshot::channel::<(Vec<u8>, Vec<u8>)>();
    let resend_srv = tokio::spawn(async move {
        let Ok((sock, _)) = resend_listener.accept().await else {
            return;
        };
        let Ok((_path, mut ws_sock, mut buf)) = accept_ws_upgrade_with_leftover(sock).await else {
            return;
        };
        let mut frag = None;
        let mut tmp = [0u8; 4096];
        let mut seen: Vec<Vec<u8>> = Vec::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(4);
        loop {
            while let Ok(Some(WsFrame::Binary(payload))) =
                try_pop_ws_frame_stateful(&mut buf, &mut frag)
            {
                if is_client_e2ee_init_frame(&payload) {
                    seen.push(payload);
                    if seen.len() >= 2 {
                        let _ = resent_tx.send((seen[0].clone(), seen[1].clone()));
                        // Close cleanly so the client does not wait for the full connect timeout.
                        let _ = write_ws_frame(&mut ws_sock, 0x8, &[], false).await;
                        return;
                    }
                }
            }
            match tokio::time::timeout_at(deadline, ws_sock.read(&mut tmp)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
                Ok(Ok(n)) => buf.extend_from_slice(&tmp[..n]),
            }
        }
    });

    let _ = KrpRemoteClient::connect(
        &format!("127.0.0.1:{resend_port}"),
        "Controller-TC008-Resend",
        "macos",
        None,
        None,
    )
    .await;
    let (first_init, second_init) = tokio::time::timeout(std::time::Duration::from_secs(4), resent_rx)
        .await
        .expect("S04 must resend [0x7E, 0x01] within 4s when host drops first packet")
        .expect("resend channel closed");
    assert_eq!(
        first_init, second_init,
        "S04 idempotent E2EE resend must transmit the exact same [0x7E, 0x01] init frame"
    );
    let _ = resend_srv.await;
}

#[test]
fn tc_030_lan_only_with_overlay_enabled_switches_from_dead_wifi_to_tailscale_or_easytier() {
    // S13: When allow_overlay=true, userspace Tailscale CGNAT (100.64.0.0/10), Tailscale ULA
    // (fd7a:115c::/32), EasyTier (10.126.126.0/24), and Radmin (26.0.0.0/8) MUST all be accepted
    // even when no local kernel interface matches (userspace TUN / dead Wi-Fi switchover),
    // while public WAN IPs remain strictly blocked.
    for overlay_ip in [
        "100.64.10.2",
        "100.100.200.5",
        "fd7a:115c:1234::7",
        "10.126.126.2",
        "26.10.20.30",
    ] {
        let ip: IpAddr = overlay_ip.parse().unwrap();
        assert!(
            is_lan_only_allowed_ip_with_policy(ip, true),
            "S13 overlay IP {overlay_ip} must be allowed when allow_overlay=true"
        );
        assert!(
            !is_lan_only_allowed_ip_with_policy(ip, false),
            "S13 overlay IP {overlay_ip} must be blocked when allow_overlay=false"
        );
    }

    // Descriptor-level check for direct udp:// & ws:// overlay endpoints
    assert!(is_lan_only_allowed_peer_desc_with_policy(
        "udp://100.64.10.2:17582",
        true
    ));
    assert!(is_lan_only_allowed_peer_desc_with_policy(
        "ws://10.126.126.2:17582",
        true
    ));
    assert!(!is_lan_only_allowed_peer_desc_with_policy(
        "ws://10.126.126.2:17582",
        false
    ));
    assert!(!is_lan_only_allowed_peer_desc_with_policy(
        "ws://203.0.113.5:17582",
        true
    ));
}
