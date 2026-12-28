//! Topology classification, IPv6/overlay rules, STUN/NAT classification, roaming security,
//! and stateful virtual-NAT `UdpReliableStream` hole-punching pinning tests for `kuku-remote`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use kuku_remote::discovery::{
    cap_ipv6_addrs_per_64_prefix, compute_local_nic_fingerprint, is_cgnat_or_sdwan_ipv4,
    is_global_unicast_ipv6, is_mobile_cellular_unix_iface_name, is_overlay_ula_ipv6,
    is_usable_direct_ipv6, rfc1918_campus_class_id,
};
use kuku_remote::portmap::PortMapSnapshot;
use kuku_remote::preflight::{
    HairpinSupport, LocalNatKind, NatBehaviorKind, UdpPreflightReport, UdpPreflightState,
    classify_nat_from_observed_endpoints, execute_udp_preflight, invalidate_udp_preflight_cache,
};
use kuku_remote::udp_stream::{
    HOLE_PUNCH_WIRE_LEN, HostUdpStreamAcceptor, UDP_PKT_HOLE_PUNCH, UDP_PKT_STREAM_ACK,
    UDP_PKT_STREAM_DATA, UDP_PKT_STREAM_FIN, UDP_PKT_STREAM_SYN, UDP_PKT_STREAM_SYN_ACK,
    build_hole_punch_probe_with_token, build_syn_neighbor_probe_ports, connect_udp_reliable_stream,
    connect_udp_reliable_stream_with_nat_stride, is_roaming_peer_ip_allowed,
    is_udp_stream_packet_kind, parse_hole_punch_probe_token, should_update_stream_peer_addr,
    stash_punched_client_socket_with_token,
};
use kuku_remote::vault::{
    SavedHostEndpointScope, classify_endpoint_scope, is_overlay_ip, is_overlay_peer_desc,
    normalize_direct_endpoint_candidate, parse_endpoint_ip,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UdpSocket;

#[test]
fn pin_endpoint_scope_overlay_fakeip_and_bookmark_normalization() {
    // Physical LAN scopes
    for lan in [
        "192.168.1.10:17582",
        "10.10.20.5:17582",
        "172.20.1.5:17582",
        "[fd12:3456:789a::1]:17582",
        "127.0.0.1:17582",
    ] {
        assert_eq!(
            classify_endpoint_scope(lan),
            SavedHostEndpointScope::LocalLan,
            "{lan} must classify as LocalLan"
        );
    }

    // SD-WAN Overlay scopes (Tailscale CGNAT + ULA, Radmin 26/8)
    for overlay in [
        "100.64.1.2:17582",
        "100.127.254.254:17582",
        "[fd7a:115c:a1e0::1]:17582",
        "26.74.12.34:17582",
        "udp://100.64.10.10:17582",
    ] {
        assert!(
            is_overlay_peer_desc(overlay),
            "{overlay} must be detected as overlay"
        );
        assert_eq!(
            classify_endpoint_scope(overlay),
            SavedHostEndpointScope::OverlayMesh,
            "{overlay} must classify as OverlayMesh"
        );
    }
    assert!(is_overlay_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
    assert!(is_overlay_ip(IpAddr::V4(Ipv4Addr::new(26, 1, 2, 3))));
    assert!(is_overlay_ip(
        "fd7a:115c:a1e0::1".parse::<IpAddr>().unwrap()
    ));
    assert!(!is_overlay_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));

    // Fake-IP TUN proxy pools MUST NOT classify as LocalLan
    for fakeip in [
        "198.18.0.5:17582",
        "198.19.255.1:17582",
        "[fdfe:dcba:9876::1]:17582",
    ] {
        assert_eq!(
            classify_endpoint_scope(fakeip),
            SavedHostEndpointScope::Custom,
            "Fake-IP {fakeip} must not be classified as LocalLan"
        );
    }

    // Bookmark direct candidate normalization red-lines:
    // - Public WAN `udp://` MUST NEVER be stripped and persisted as a bare TCP endpoint!
    assert_eq!(
        normalize_direct_endpoint_candidate("udp://203.0.113.5:51234"),
        None
    );
    // - Relay/WS/HTTP schemes rejected
    for rejected in [
        "ws://192.168.1.1:17582",
        "wss://relay.kukuvm.com/v1/relay/1",
        "https://kukuvm.com",
        "peer:ABC123",
        "192.168.1.1:0",
    ] {
        assert_eq!(normalize_direct_endpoint_candidate(rejected), None);
    }
    // - Valid LAN/Overlay/bare IP endpoints normalize cleanly
    assert_eq!(
        normalize_direct_endpoint_candidate("192.168.1.5"),
        Some("192.168.1.5:17582".to_owned())
    );
    assert_eq!(
        normalize_direct_endpoint_candidate("udp://192.168.1.5:17582"),
        Some("192.168.1.5:17582".to_owned())
    );
    assert_eq!(
        normalize_direct_endpoint_candidate("fd7a:115c::5"),
        Some("[fd7a:115c::5]:17582".to_owned())
    );
    assert_eq!(
        parse_endpoint_ip("[fe80::1%en0]:17582"),
        Some("fe80::1".parse().unwrap())
    );
}

#[test]
fn pin_ipv6_filtering_cgnat_campus_class_and_nic_fingerprint() {
    assert!(is_cgnat_or_sdwan_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
    assert!(is_cgnat_or_sdwan_ipv4(Ipv4Addr::new(100, 127, 255, 254)));
    assert!(!is_cgnat_or_sdwan_ipv4(Ipv4Addr::new(100, 63, 255, 255)));
    assert!(!is_cgnat_or_sdwan_ipv4(Ipv4Addr::new(100, 128, 0, 1)));

    assert_eq!(rfc1918_campus_class_id(Ipv4Addr::new(10, 1, 2, 3)), Some(10));
    assert_eq!(rfc1918_campus_class_id(Ipv4Addr::new(172, 16, 0, 1)), Some(172));
    assert_eq!(rfc1918_campus_class_id(Ipv4Addr::new(172, 31, 0, 1)), Some(172));
    assert_eq!(rfc1918_campus_class_id(Ipv4Addr::new(172, 19, 0, 1)), None); // Clash/sing-box TUN pool
    assert_eq!(rfc1918_campus_class_id(Ipv4Addr::new(192, 168, 1, 1)), None);

    // IPv6 usability & global unicast classification
    let global_v6: Ipv6Addr = "240e:3b0:1234:5678::100".parse().unwrap();
    let ts_ula: Ipv6Addr = "fd7a:115c:a1e0::1".parse().unwrap();
    assert!(is_usable_direct_ipv6(global_v6));
    assert!(is_global_unicast_ipv6(global_v6));
    assert!(!is_overlay_ula_ipv6(global_v6));

    assert!(is_usable_direct_ipv6(ts_ula));
    assert!(!is_global_unicast_ipv6(ts_ula));
    assert!(is_overlay_ula_ipv6(ts_ula));

    for unusable in [
        "::1",
        "::",
        "fe80::1",
        "2001:db8::1",
        "2001::1",
        "2002:c000:0201::1",
        "fc00::1",
        "fdfe:dcba:9876::1",
        "::ffff:192.168.1.1",
        "ff02::1",
    ] {
        let v6: Ipv6Addr = unusable.parse().unwrap();
        assert!(
            !is_usable_direct_ipv6(v6),
            "IPv6 {unusable} must not be usable for direct P2P"
        );
    }

    // Per-/64 IPv6 capping preserves order and IPv4 entries
    let capped = cap_ipv6_addrs_per_64_prefix(
        vec![
            "192.168.1.5:17582".into(),
            "[240e:1:2:3::1]:17582".into(),
            "[240e:1:2:3::2]:17582".into(),
            "[240e:1:2:3::3]:17582".into(),
            "[240e:1:2:4::1]:17582".into(),
        ],
        2,
    );
    assert_eq!(
        capped,
        vec![
            "192.168.1.5:17582",
            "[240e:1:2:3::1]:17582",
            "[240e:1:2:3::2]:17582",
            "[240e:1:2:4::1]:17582",
        ]
    );

    // NIC fingerprint is port-insensitive & order-insensitive, sensitive to IP set changes
    let fp_a = compute_local_nic_fingerprint(&[
        "192.168.1.10:17582".into(),
        "udp://10.0.0.5:51234".into(),
    ]);
    let fp_b = compute_local_nic_fingerprint(&[
        "10.0.0.5:0".into(),
        "192.168.1.10:9999".into(),
    ]);
    let fp_c = compute_local_nic_fingerprint(&["192.168.1.10:17582".into()]);
    assert_eq!(fp_a, fp_b);
    assert_ne!(fp_a, fp_c);

    // Mobile cellular Unix interface naming
    assert!(is_mobile_cellular_unix_iface_name("pdp_ip0"));
    assert!(is_mobile_cellular_unix_iface_name("rmnet_data0"));
    assert!(is_mobile_cellular_unix_iface_name("ccmni0"));
    assert!(!is_mobile_cellular_unix_iface_name("en0"));
    assert!(!is_mobile_cellular_unix_iface_name("wlan0"));
    assert!(!is_mobile_cellular_unix_iface_name("utun3"));
}

#[test]
fn pin_stun_nat_classification_preflight_policy_and_portmap_snapshot() {
    // classify_nat_from_observed_endpoints
    let ep1: SocketAddr = "203.0.113.10:40000".parse().unwrap();
    let ep2_same: SocketAddr = "203.0.113.10:40000".parse().unwrap();
    let ep2_diff_port: SocketAddr = "203.0.113.10:40002".parse().unwrap();
    let ep2_diff_ip: SocketAddr = "198.51.100.7:40000".parse().unwrap();

    assert_eq!(classify_nat_from_observed_endpoints(&[]), LocalNatKind::Unknown);
    assert_eq!(
        classify_nat_from_observed_endpoints(&[ep1]),
        LocalNatKind::Unknown
    );
    assert_eq!(
        classify_nat_from_observed_endpoints(&[ep1, ep2_same]),
        LocalNatKind::EndpointIndependentCone
    );
    assert_eq!(
        classify_nat_from_observed_endpoints(&[ep1, ep2_diff_port]),
        LocalNatKind::Symmetric
    );
    assert_eq!(
        classify_nat_from_observed_endpoints(&[ep1, ep2_diff_ip]),
        LocalNatKind::Symmetric
    );

    // Wire string roundtrips for NatBehaviorKind & HairpinSupport
    for kind in [
        NatBehaviorKind::Unknown,
        NatBehaviorKind::OpenInternet,
        NatBehaviorKind::Cone,
        NatBehaviorKind::SymmetricEasyInc,
        NatBehaviorKind::SymmetricEasyDec,
        NatBehaviorKind::SymmetricHard,
        NatBehaviorKind::Blocked,
    ] {
        assert_eq!(NatBehaviorKind::from_wire_str(kind.as_wire_str()), kind);
    }
    assert!(NatBehaviorKind::OpenInternet.is_easy_cone());
    assert!(NatBehaviorKind::Cone.is_easy_cone());
    assert!(NatBehaviorKind::SymmetricEasyInc.is_symmetric());
    assert!(NatBehaviorKind::SymmetricEasyDec.is_symmetric());
    assert!(NatBehaviorKind::SymmetricHard.is_symmetric());
    assert!(!NatBehaviorKind::Cone.is_symmetric());

    for hp in [
        HairpinSupport::Unknown,
        HairpinSupport::Supported,
        HairpinSupport::Unsupported,
    ] {
        assert_eq!(HairpinSupport::from_wire_str(hp.as_wire_str()), hp);
    }

    // UdpPreflightReport policy gates
    let lan_peer: SocketAddr = "192.168.1.20:17582".parse().unwrap();
    let wan_peer: SocketAddr = "203.0.113.99:17582".parse().unwrap();
    let avail = UdpPreflightReport {
        state: UdpPreflightState::Available,
        ipv4_route_ok: true,
        ipv6_route_ok: false,
        elapsed_us: 100,
    };
    assert!(avail.allows_peer(lan_peer));
    assert!(avail.allows_peer(wan_peer));
    assert!(avail.allows_wan_punch());
    assert!(avail.allows_punch_with_intranet(false));

    let loopback_only = UdpPreflightReport {
        state: UdpPreflightState::LoopbackOnly,
        ipv4_route_ok: false,
        ipv6_route_ok: false,
        elapsed_us: 100,
    };
    assert!(loopback_only.allows_peer(lan_peer));
    assert!(!loopback_only.allows_peer(wan_peer));
    assert!(!loopback_only.allows_wan_punch());
    assert!(!loopback_only.allows_punch_with_intranet(false));
    assert!(loopback_only.allows_punch_with_intranet(true));

    let blocked = UdpPreflightReport {
        state: UdpPreflightState::Blocked,
        ipv4_route_ok: false,
        ipv6_route_ok: false,
        elapsed_us: 100,
    };
    assert!(!blocked.allows_peer(lan_peer));
    assert!(!blocked.allows_wan_punch());
    assert!(!blocked.allows_punch_with_intranet(true));

    // Real local preflight executes cleanly without panicking and cache invalidates cleanly
    invalidate_udp_preflight_cache();
    let report = execute_udp_preflight();
    assert_ne!(report.state, UdpPreflightState::Blocked);

    // PortMapSnapshot filters out non-routable / CGNAT / RFC1918 double-NAT WAN IPs
    let double_nat = PortMapSnapshot {
        external_ip: Some(Ipv4Addr::new(100, 64, 1, 2)),
        external_tcp_port: Some(45000),
        external_udp_port: Some(45000),
        protocol: "upnp",
        updated_at: None,
    };
    assert!(double_nat.advertised_wan_addrs().is_empty());

    let public_map = PortMapSnapshot {
        external_ip: Some(Ipv4Addr::new(203, 0, 113, 8)),
        external_tcp_port: Some(45000),
        external_udp_port: Some(45001),
        protocol: "nat-pmp",
        updated_at: None,
    };
    assert_eq!(
        public_map.advertised_wan_addrs(),
        vec!["203.0.113.8:45000", "udp://203.0.113.8:45001"]
    );
}

#[test]
fn pin_udp_stream_packet_kinds_roaming_security_and_stride_probes() {
    for k in [
        UDP_PKT_STREAM_SYN,
        UDP_PKT_STREAM_SYN_ACK,
        UDP_PKT_STREAM_DATA,
        UDP_PKT_STREAM_ACK,
        UDP_PKT_STREAM_FIN,
        UDP_PKT_HOLE_PUNCH,
    ] {
        assert!(is_udp_stream_packet_kind(k));
    }
    assert!(!is_udp_stream_packet_kind(0x01));
    assert!(!is_udp_stream_packet_kind(0x04));
    assert!(!is_udp_stream_packet_kind(0xFF));

    // Hole punch probe token encode/decode
    let probe = build_hole_punch_probe_with_token(0x1122_3344_5566_7788, 0xAABB_CCDD_EEFF_0011);
    assert_eq!(probe.len(), HOLE_PUNCH_WIRE_LEN);
    assert_eq!(
        parse_hole_punch_probe_token(&probe),
        Some(0xAABB_CCDD_EEFF_0011)
    );
    assert_eq!(parse_hole_punch_probe_token(&probe[..19]), None);
    let mut bad_magic = probe;
    bad_magic[0] = b'X';
    assert_eq!(parse_hole_punch_probe_token(&bad_magic), None);

    // Mid-session roaming security gate
    let cur_v4: SocketAddr = "203.0.113.5:41000".parse().unwrap();
    let same_ip_new_port: SocketAddr = "203.0.113.5:41001".parse().unwrap();
    let priv_port: SocketAddr = "203.0.113.5:53".parse().unwrap();
    let attacker: SocketAddr = "198.51.100.9:41001".parse().unwrap();
    assert!(should_update_stream_peer_addr(cur_v4, same_ip_new_port, true));
    assert!(!should_update_stream_peer_addr(cur_v4, same_ip_new_port, false));
    assert!(!should_update_stream_peer_addr(cur_v4, priv_port, true));
    assert!(!should_update_stream_peer_addr(cur_v4, attacker, true));

    // IPv6 RFC 4941 /64 privacy address rotation allowed ONLY within same global /64
    let cur_v6: IpAddr = "240e:3b0:1234:5678::1".parse().unwrap();
    let same_64: IpAddr = "240e:3b0:1234:5678:abcd:ef01:2345:6789".parse().unwrap();
    let other_64: IpAddr = "240e:3b0:1234:9999::1".parse().unwrap();
    assert!(is_roaming_peer_ip_allowed(cur_v6, same_64));
    assert!(!is_roaming_peer_ip_allowed(cur_v6, other_64));
    assert!(!is_roaming_peer_ip_allowed(cur_v6, IpAddr::V6(Ipv6Addr::UNSPECIFIED)));

    // Stride-guided neighbor SYN probe ports
    let inc_ports = build_syn_neighbor_probe_ports(40_000, Some(2));
    assert!(inc_ports.contains(&40_002));
    assert!(inc_ports.contains(&40_004));
    let dec_ports = build_syn_neighbor_probe_ports(40_000, Some(-3));
    assert!(dec_ports.contains(&39_997));
    assert!(dec_ports.contains(&39_994));
    let clamped_low = build_syn_neighbor_probe_ports(1024, Some(-5));
    assert!(clamped_low.iter().all(|&p| p >= 1024));
}

#[tokio::test]
async fn pin_udp_reliable_stream_port_restricted_cone_nat_and_symmetric_stride_nat() {
    // 1. Port-Restricted Cone NAT pinhole test:
    //    Host listens on `host_sock`. A stateful NAT sits in front of `ctrl_sock`:
    //    - Controller sends to `nat_lan_sock` (which forwards to `host_addr` from `nat_wan_sock`,
    //      recording `host_addr` as an opened pinhole).
    //    - Host sends to `nat_wan_sock`, which ONLY forwards back to `ctrl_sock` if the pinhole
    //      for `host_addr` was already opened by an outbound packet from `ctrl_sock`!
    let host_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let host_addr = host_sock.local_addr().unwrap();
    let (acceptor, mut accepted_rx) = HostUdpStreamAcceptor::new();
    let host_rx_task = {
        let sock = Arc::clone(&host_sock);
        let acc = Arc::clone(&acceptor);
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = sock.recv_from(&mut buf).await {
                acc.handle_datagram(&buf[..n], peer, &sock);
            }
        })
    };

    let nat_lan = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let nat_lan_addr = nat_lan.local_addr().unwrap();
    let nat_wan = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let nat_wan_addr = nat_wan.local_addr().unwrap();

    let ctrl_punch_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let ctrl_addr = ctrl_punch_sock.local_addr().unwrap();

    let pinhole_open = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dropped_before_punch = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let nat_task = {
        let nat_lan = Arc::clone(&nat_lan);
        let nat_wan = Arc::clone(&nat_wan);
        let pinhole_open = Arc::clone(&pinhole_open);
        let dropped = Arc::clone(&dropped_before_punch);
        tokio::spawn(async move {
            let mut b1 = [0u8; 2048];
            let mut b2 = [0u8; 2048];
            loop {
                tokio::select! {
                    Ok((n, src)) = nat_lan.recv_from(&mut b1) => {
                        if src == ctrl_addr {
                            pinhole_open.store(true, std::sync::atomic::Ordering::SeqCst);
                            let _ = nat_wan.send_to(&b1[..n], host_addr).await;
                        }
                    }
                    Ok((n, src)) = nat_wan.recv_from(&mut b2) => {
                        if src == host_addr && pinhole_open.load(std::sync::atomic::Ordering::SeqCst) {
                            let _ = nat_lan.send_to(&b2[..n], ctrl_addr).await;
                        } else {
                            dropped.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                }
            }
        })
    };

    // Unsolicited packet from Host BEFORE punch MUST be dropped by Port-Restricted Cone NAT
    let punch_token = 0x55AA_1234_9988_7766u64;
    let host_probe = build_hole_punch_probe_with_token(1, punch_token);
    host_sock.send_to(&host_probe, nat_wan_addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        dropped_before_punch.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "Port-Restricted NAT must drop unsolicited inbound host probe before controller punches"
    );

    // Controller punches outbound through NAT and stashes its punched socket for `connect_udp_reliable_stream`
    let ctrl_probe = build_hole_punch_probe_with_token(2, punch_token);
    ctrl_punch_sock
        .send_to(&ctrl_probe, nat_lan_addr)
        .await
        .unwrap();
    stash_punched_client_socket_with_token(
        nat_lan_addr,
        Arc::clone(&ctrl_punch_sock),
        Some(punch_token),
    );

    let mut client_stream =
        connect_udp_reliable_stream(nat_lan_addr, Duration::from_secs(3))
            .await
            .expect("UdpReliableStream must succeed through punched Port-Restricted Cone NAT");
    let (mut host_stream, accepted_peer) =
        tokio::time::timeout(Duration::from_secs(3), accepted_rx.recv())
            .await
            .expect("host accept timeout")
            .expect("host accepted stream");
    assert_eq!(accepted_peer, nat_wan_addr);

    // Multi-segment reliable ordered transfer (> 64 KiB across 960B segments) in both directions
    let payload_c2h: Vec<u8> = (0..70_000usize).map(|i| (i.wrapping_mul(31) & 0xFF) as u8).collect();
    let payload_h2c: Vec<u8> = (0..70_000usize).map(|i| (i.wrapping_mul(17) & 0xFF) as u8).collect();

    let c2h_clone = payload_c2h.clone();
    let h2c_clone = payload_h2c.clone();
    let host_io = tokio::spawn(async move {
        let mut rx = vec![0u8; c2h_clone.len()];
        host_stream.read_exact(&mut rx).await.unwrap();
        assert_eq!(rx, c2h_clone);
        host_stream.write_all(&h2c_clone).await.unwrap();
        host_stream.flush().await.unwrap();
        host_stream
    });

    client_stream.write_all(&payload_c2h).await.unwrap();
    client_stream.flush().await.unwrap();
    let mut rx_h2c = vec![0u8; payload_h2c.len()];
    client_stream.read_exact(&mut rx_h2c).await.unwrap();
    assert_eq!(rx_h2c, payload_h2c);

    let _host_stream = host_io.await.unwrap();
    drop(client_stream);
    nat_task.abort();
    host_rx_task.abort();

    // 2. Symmetric +stride NAT test:
    //    Host binds on an actual port `actual_port` while controller is told `advertised_port = actual_port - 2`
    //    with `host_nat_stride = Some(+2)` and a stashed punched socket (`used_punched_sock = true`).
    //    `connect_udp_reliable_stream_with_nat_stride` must probe `+2` and latch onto `actual_host_addr`!
    let stride_host_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let actual_host_addr = stride_host_sock.local_addr().unwrap();
    assert!(actual_host_addr.port() >= 1026);
    let advertised_addr = SocketAddr::new(actual_host_addr.ip(), actual_host_addr.port() - 2);

    let (stride_acc, mut stride_rx) = HostUdpStreamAcceptor::new();
    let stride_host_task = {
        let sock = Arc::clone(&stride_host_sock);
        let acc = Arc::clone(&stride_acc);
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = sock.recv_from(&mut buf).await {
                acc.handle_datagram(&buf[..n], peer, &sock);
            }
        })
    };

    let stride_ctrl_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    stash_punched_client_socket_with_token(advertised_addr, stride_ctrl_sock, Some(0x1357_2468));

    let mut stride_client = connect_udp_reliable_stream_with_nat_stride(
        advertised_addr,
        Duration::from_secs(3),
        Some(2),
    )
    .await
    .expect("stride +2 SYN neighbor probe on punched socket must connect to actual host port");
    let (mut stride_host, _) = tokio::time::timeout(Duration::from_secs(3), stride_rx.recv())
        .await
        .expect("stride host accept timeout")
        .expect("stride host stream");
    assert_eq!(stride_client.current_peer_addr(), actual_host_addr);

    stride_client.write_all(b"stride-nat-ok").await.unwrap();
    stride_client.flush().await.unwrap();
    let mut small = [0u8; 13];
    stride_host.read_exact(&mut small).await.unwrap();
    assert_eq!(&small, b"stride-nat-ok");

    stride_host_task.abort();
}
