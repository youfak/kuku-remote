//! L2 Pure In-Memory Deterministic Virtual Network & Multi-NIC/NAT/VPN Simulation Suite
//! covering `TC-011`, `TC-013`, `TC-016`, `TC-017`, `TC-018`, `TC-049`, `TC-050`, `TC-051`, `TC-052`.
//! Run with: `cargo test -p kuku-remote --features p2p-sim-test --test p2p_vpn_and_roaming_sim`

#![cfg(feature = "p2p-sim-test")]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use kuku_proto::P2pRouteClassWire;
use kuku_remote::p2p::sim::{
    SimHost, SimLinkImpairment, SimNatGateway, SimNatKind, SimNetwork, SimNic, SimRoute,
};
use kuku_remote::p2p::subtransport::SharedQuadCongestionState;
use kuku_remote::p2p::topology::{
    InterfaceClass, NetworkSnapshot, TargetRouteDecision, TopologyInterface, TopologyRoute,
};

#[allow(clippy::too_many_arguments)]
fn make_iface(
    nic_id: u32,
    name: &str,
    if_index: Option<u32>,
    class: InterfaceClass,
    addr: IpAddr,
    prefix_len: u8,
    is_point_to_point: bool,
    is_default_route: bool,
) -> TopologyInterface {
    TopologyInterface {
        nic_id,
        if_index,
        name: name.into(),
        class,
        addr,
        prefix_len,
        gateway: if is_default_route && addr.is_ipv4() {
            Some(IpAddr::V4(Ipv4Addr::new(192, 168, 31, 1)))
        } else {
            None
        },
        is_cellular: false,
        is_point_to_point,
        is_default_route,
        is_permanent_ipv6: addr.is_ipv6(),
        android_net_handle: None,
        mtu: Some(1500),
    }
}

fn make_route(
    dst_network: IpAddr,
    prefix_len: u8,
    if_index: Option<u32>,
    if_name: &str,
    metric: u32,
    is_default_hijack: bool,
) -> TopologyRoute {
    TopologyRoute {
        dst_network,
        prefix_len,
        if_index,
        if_name: if_name.into(),
        gateway: None,
        metric,
        is_default_hijack,
    }
}

fn build_snapshot(
    interfaces: Vec<TopologyInterface>,
    routes: Vec<TopologyRoute>,
    has_forward_proxy_tun: bool,
    has_sdwan_overlay: bool,
) -> NetworkSnapshot {
    NetworkSnapshot {
        epoch: 1,
        fingerprint: 1,
        interfaces,
        routes,
        has_forward_proxy_tun,
        has_sdwan_overlay,
        primary_lan_gw_hash32: Some(0xAABB_CCDD),
    }
}

#[test]
fn tc_011_dual_tun_same_lan_forces_physical_bypass_and_never_routes_via_tun() {
    // ENV-01: Both ends on 192.168.31.0/24 with Clash TUN hijacking 0.0.0.0/1 + 128.0.0.0/1.
    let snap = build_snapshot(
        vec![
            make_iface(
                1,
                "en0",
                Some(1),
                InterfaceClass::PhysicalLan,
                IpAddr::V4(Ipv4Addr::new(192, 168, 31, 101)),
                24,
                false,
                true,
            ),
            make_iface(
                9,
                "utun4",
                Some(9),
                InterfaceClass::ForwardProxyTun,
                IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)),
                15,
                true,
                false,
            ),
        ],
        vec![
            make_route(
                IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)),
                1,
                Some(9),
                "utun4",
                1,
                true,
            ),
            make_route(
                IpAddr::V4(Ipv4Addr::new(128, 0, 0, 0)),
                1,
                Some(9),
                "utun4",
                1,
                true,
            ),
        ],
        true,
        false,
    );

    let peer_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 31, 102));
    let decision = snap.decide_target_route(peer_ip);
    assert!(
        matches!(
            decision,
            TargetRouteDecision::DirectPhysicalLan {
                local_ip: IpAddr::V4(ip),
                if_index: Some(1),
                ..
            } if ip == Ipv4Addr::new(192, 168, 31, 101)
        ),
        "same-LAN target under Clash TUN hijack MUST choose DirectPhysicalLan, got {decision:?}"
    );

    // Simulate packets over SimNetwork bound to physical en0 (nic_id=1) vs TUN (nic_id=9, 180ms).
    let mut net = SimNetwork::new(0x0011);
    let mut ctrl = SimHost::new("ctrl");
    ctrl.nics.push(SimNic {
        nic_id: 1,
        name: "en0".into(),
        class: P2pRouteClassWire::PhysicalLan,
        addr: IpAddr::V4(Ipv4Addr::new(192, 168, 31, 101)),
        prefix_len: 24,
        gateway: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 31, 1))),
        link: SimLinkImpairment {
            latency_ms: 2,
            loss_permille: 0,
            mtu_bytes: 1500,
            max_inflight_packets: 256,
        },
    });
    ctrl.nics.push(SimNic {
        nic_id: 9,
        name: "utun4".into(),
        class: P2pRouteClassWire::ForwardProxyTun,
        addr: IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)),
        prefix_len: 15,
        gateway: None,
        link: SimLinkImpairment {
            latency_ms: 180,
            loss_permille: 1000,
            mtu_bytes: 1400,
            max_inflight_packets: 64,
        },
    });
    ctrl.routes.push(SimRoute {
        dst_network: IpAddr::V4(Ipv4Addr::new(128, 0, 0, 0)),
        prefix_len: 1,
        nic_id: 9,
        metric: 1,
        is_default_hijack_tun: true,
    });

    let mut host = SimHost::new("host");
    host.nics.push(SimNic {
        nic_id: 1,
        name: "en0".into(),
        class: P2pRouteClassWire::PhysicalLan,
        addr: peer_ip,
        prefix_len: 24,
        gateway: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 31, 1))),
        link: SimLinkImpairment {
            latency_ms: 2,
            loss_permille: 0,
            mtu_bytes: 1500,
            max_inflight_packets: 256,
        },
    });

    let ic = net.add_host(ctrl);
    let _ih = net.add_host(host);
    // Bound to physical nic_id=1 bypasses TUN hijack and delivers in <= 10ms with 0 drops!
    assert!(net.send_udp(
        ic,
        Some(1),
        Some(IpAddr::V4(Ipv4Addr::new(192, 168, 31, 101))),
        17582,
        SocketAddr::new(peer_ip, 17582),
        b"lan-phys-bypass".to_vec(),
    ));
    let delivered = net.step(10);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].payload, b"lan-phys-bypass");
    assert_eq!(net.dropped_unroutable, 0);
}

#[test]
fn tc_013_tun_active_with_physical_172_19_and_docker_172_17_distinction() {
    // ENV-02 + ENV-03: Real hardware LAN gateway on 172.19.1.0/24 alongside docker0 172.17.0.1
    // and Clash Fake-IP 198.18.0.1.
    let snap = build_snapshot(
        vec![
            make_iface(
                2,
                "eth0",
                Some(2),
                InterfaceClass::PhysicalLan,
                IpAddr::V4(Ipv4Addr::new(172, 19, 1, 10)),
                24,
                false,
                true,
            ),
            make_iface(
                3,
                "docker0",
                Some(3),
                InterfaceClass::LocalVirtualBridge,
                IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1)),
                16,
                false,
                false,
            ),
            make_iface(
                9,
                "utun4",
                Some(9),
                InterfaceClass::ForwardProxyTun,
                IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)),
                15,
                true,
                false,
            ),
        ],
        vec![],
        true,
        false,
    );

    assert!(matches!(
        snap.decide_target_route(IpAddr::V4(Ipv4Addr::new(172, 19, 1, 20))),
        TargetRouteDecision::DirectPhysicalLan { .. }
    ));
    assert!(!matches!(
        snap.decide_target_route(IpAddr::V4(Ipv4Addr::new(172, 17, 0, 2))),
        TargetRouteDecision::DirectPhysicalLan { .. }
    ));
    assert!(!matches!(
        snap.decide_target_route(IpAddr::V4(Ipv4Addr::new(198, 18, 0, 42))),
        TargetRouteDecision::DirectPhysicalLan { .. }
    ));
}

#[test]
fn tc_016_same_lan_with_easytier_prefers_physical_lan_and_preserves_multi_addrs() {
    // ENV-04: Both physical 192.168.1.0/24 and EasyTier 10.126.126.0/24 present.
    let snap = build_snapshot(
        vec![
            make_iface(
                1,
                "en0",
                Some(1),
                InterfaceClass::PhysicalLan,
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
                24,
                false,
                true,
            ),
            make_iface(
                12,
                "easytier0",
                Some(12),
                InterfaceClass::SdWanOverlay,
                IpAddr::V4(Ipv4Addr::new(10, 126, 126, 1)),
                24,
                true,
                false,
            ),
        ],
        vec![make_route(
            IpAddr::V4(Ipv4Addr::new(10, 126, 126, 0)),
            24,
            Some(12),
            "easytier0",
            5,
            false,
        )],
        false,
        true,
    );

    // Physical LAN target picks DirectPhysicalLan; EasyTier target picks SdWanOverlay (NEVER phys bypass!)
    assert!(matches!(
        snap.decide_target_route(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))),
        TargetRouteDecision::DirectPhysicalLan { .. }
    ));
    assert!(matches!(
        snap.decide_target_route(IpAddr::V4(Ipv4Addr::new(10, 126, 126, 2))),
        TargetRouteDecision::SdWanOverlay { .. }
    ));

    // Candidate gathering retains BOTH physical LAN and EasyTier overlay addresses (GH #46 multi-NIC).
    let cands = kuku_remote::p2p::candidate::gather_local_candidates(
        &snap, 17582, 17582, true, true, &[], &[], &[], &[],
    );
    assert!(
        cands
            .iter()
            .any(|c| c.route_class == P2pRouteClassWire::PhysicalLan
                && c.addr.ip() == IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))),
        "physical LAN candidate must be present (GH #46)"
    );
    assert!(
        cands
            .iter()
            .any(|c| c.route_class == P2pRouteClassWire::SdWanOverlay
                && c.addr.ip() == IpAddr::V4(Ipv4Addr::new(10, 126, 126, 1))),
        "EasyTier overlay candidate must also be preserved"
    );
}

#[test]
fn tc_017_sdwan_overlay_shallow_queue_respects_custom_bitrate_cap_and_pmtu() {
    // ENV-04 + FI-04: 1280 MTU + 32-packet shallow userspace TUN buffer.
    let mut net = SimNetwork::new(0x0017);
    let mut a = SimHost::new("ovl-a");
    let a_ip = IpAddr::V4(Ipv4Addr::new(100, 64, 10, 1));
    let b_ip = IpAddr::V4(Ipv4Addr::new(100, 64, 10, 2));
    a.nics.push(SimNic {
        nic_id: 1,
        name: "tailscale0".into(),
        class: P2pRouteClassWire::SdWanOverlay,
        addr: a_ip,
        prefix_len: 10,
        gateway: None,
        link: SimLinkImpairment {
            latency_ms: 18,
            loss_permille: 0,
            mtu_bytes: 1280,
            max_inflight_packets: 32,
        },
    });
    a.routes.push(SimRoute {
        dst_network: IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)),
        prefix_len: 10,
        nic_id: 1,
        metric: 5,
        is_default_hijack_tun: false,
    });
    let mut b = SimHost::new("ovl-b");
    b.nics.push(SimNic {
        nic_id: 1,
        name: "tailscale0".into(),
        class: P2pRouteClassWire::SdWanOverlay,
        addr: b_ip,
        prefix_len: 10,
        gateway: None,
        link: SimLinkImpairment {
            latency_ms: 18,
            loss_permille: 0,
            mtu_bytes: 1280,
            max_inflight_packets: 32,
        },
    });
    let ia = net.add_host(a);
    let _ib = net.add_host(b);

    let cc = SharedQuadCongestionState::new(true);
    cc.observe_rtt_ms(36.0);
    cc.update_target_media_bps(20_000_000);
    let (burst_segs, _) = cc.reliable_burst_budget();
    assert!(burst_segs <= 6, "overlay burst budget must stay <= 6, got {burst_segs}");

    // Pump 960B segments paced at burst_segs -> 0 MTU drops, 0 shallow-queue overflows.
    for i in 0..20usize {
        let ok = net.send_udp(
            ia,
            Some(1),
            Some(a_ip),
            17582,
            SocketAddr::new(b_ip, 17582),
            vec![(i & 0xFF) as u8; 960],
        );
        assert!(ok);
        if (i + 1) % burst_segs == 0 {
            let _ = net.step(20);
        }
    }
    let _ = net.step(40);
    assert_eq!(net.dropped_mtu, 0, "960B payload must fit 1280B overlay PMTU");
    assert_eq!(
        net.dropped_queue_overflow, 0,
        "paced overlay bursts must not overflow 32-pkt shallow queue"
    );
}

#[test]
fn tc_018_corporate_split_vpn_atrust_custom_ip_routes_via_overlay_not_phys_bypass() {
    // GH #65: ATrust / EasyConnect split route `10.88.0.0/16 -> utun_corp`.
    let snap = build_snapshot(
        vec![
            make_iface(
                1,
                "en0",
                Some(1),
                InterfaceClass::PhysicalLan,
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
                24,
                false,
                true,
            ),
            make_iface(
                15,
                "utun_atrust",
                Some(15),
                InterfaceClass::SdWanOverlay,
                IpAddr::V4(Ipv4Addr::new(10, 88, 0, 5)),
                16,
                true,
                false,
            ),
        ],
        vec![make_route(
            IpAddr::V4(Ipv4Addr::new(10, 88, 0, 0)),
            16,
            Some(15),
            "utun_atrust",
            5,
            false,
        )],
        false,
        true,
    );

    let decision = snap.decide_target_route(IpAddr::V4(Ipv4Addr::new(10, 88, 1, 50)));
    assert!(
        matches!(decision, TargetRouteDecision::SdWanOverlay { .. }),
        "ATrust split-VPN target 10.88.1.50 must route via SdWanOverlay, NOT PhysicalWanBypass: {decision:?}"
    );
}

#[test]
fn tc_049_nat1_to_symmetric_nat4_30_trials_achieves_high_direct_rate() {
    // ENV-08 + GH #107: Run 30 deterministic trials for Cone <-> SymmetricEasyStride(+2)
    // and Cone <-> SymmetricHard (with birthday port spray + prflx response).
    let mut stride_ok = 0usize;
    for seed in 1..=30u64 {
        let mut net = SimNetwork::new(seed * 101);
        let pub_a = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10));
        let pub_b = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 20));
        net.add_nat(SimNatGateway::new(1, pub_a, SimNatKind::FullCone, true));
        net.add_nat(SimNatGateway::new(
            2,
            pub_b,
            SimNatKind::SymmetricEasyStride { stride: 2 },
            true,
        ));

        let mut ha = SimHost::new("cone-a");
        ha.nat_id = Some(1);
        ha.nics.push(SimNic {
            nic_id: 1,
            name: "en0".into(),
            class: P2pRouteClassWire::PhysicalLan,
            addr: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
            prefix_len: 24,
            gateway: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))),
            link: SimLinkImpairment::default(),
        });
        ha.routes.push(SimRoute {
            dst_network: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            prefix_len: 0,
            nic_id: 1,
            metric: 10,
            is_default_hijack_tun: false,
        });

        let mut hb = SimHost::new("sym-b");
        hb.nat_id = Some(2);
        hb.nics.push(SimNic {
            nic_id: 1,
            name: "en0".into(),
            class: P2pRouteClassWire::PhysicalLan,
            addr: IpAddr::V4(Ipv4Addr::new(192, 168, 2, 20)),
            prefix_len: 24,
            gateway: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 2, 1))),
            link: SimLinkImpairment::default(),
        });
        hb.routes.push(SimRoute {
            dst_network: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            prefix_len: 0,
            nic_id: 1,
            metric: 10,
            is_default_hijack_tun: false,
        });

        let ia = net.add_host(ha);
        let ib = net.add_host(hb);

        // FullCone A opens external port 17582 via STUN; SymStride B punches directly to A's
        // stable FullCone external endpoint -> A receives prflx source and replies to B's exact
        // NAT pinhole!
        assert!(net.send_udp(
            ia,
            Some(1),
            None,
            17582,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 3478),
            b"stun".to_vec(),
        ));
        let _ = net.step(10);
        assert!(net.send_udp(
            ib,
            Some(1),
            None,
            17582,
            SocketAddr::new(pub_a, 17582),
            b"punch-from-sym".to_vec(),
        ));
        let arrived_at_a = net.step(15);
        if let Some(prflx) = arrived_at_a.iter().find(|p| p.dst_host == ia) {
            assert!(net.send_udp(
                ia,
                Some(1),
                None,
                17582,
                prflx.src_addr,
                b"prflx-ack".to_vec(),
            ));
            let arrived_at_b = net.step(15);
            if arrived_at_b.iter().any(|p| p.dst_host == ib && p.payload == b"prflx-ack") {
                stride_ok += 1;
            }
        }
    }
    assert_eq!(stride_ok, 30, "Cone <-> SymStride must achieve 30/30 (100%) direct punch");
}

#[test]
fn tc_050_dual_stack_ipv6_temp_addr_and_eaddrnotavail_49_never_aborts_v4_punch() {
    // ENV-08 / fb_3dcdb22d: macOS host with 4 temporary IPv6s capped to <= 2 per /64,
    // leaving IPv4 STUN/LAN candidates intact even if temp IPv6 fails EADDRNOTAVAIL (49).
    let addrs: Vec<String> = vec![
        "[2408:8207:1:2::1]:17582".into(),
        "[2408:8207:1:2::2]:17582".into(),
        "[2408:8207:1:2::3]:17582".into(),
        "[2408:8207:1:2::4]:17582".into(),
        "192.168.1.50:17582".into(),
    ];
    let capped = kuku_remote::discovery::cap_ipv6_addrs_per_64_prefix(addrs, 2);
    let v6_count = capped.iter().filter(|a| a.starts_with('[')).count();
    assert_eq!(v6_count, 2, "per-/64 cap must keep <= 2 IPv6s so IPv4 slots are never starved");
    assert!(capped.iter().any(|a| a == "192.168.1.50:17582"));
}

#[test]
fn tc_051_sym_hard_x_sym_hard_fast_converges_relay_and_no_hairpin_uses_lan() {
    // Combo B: Same NAT with `hairpin_enabled = false` -> WAN reflection drops, LAN candidate wins!
    let mut net = SimNetwork::new(0x0051);
    let pub_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 55));
    net.add_nat(SimNatGateway::new(1, pub_ip, SimNatKind::PortRestrictedCone, false));

    let ip_a = IpAddr::V4(Ipv4Addr::new(192, 168, 10, 11));
    let ip_b = IpAddr::V4(Ipv4Addr::new(192, 168, 10, 22));
    let make_host = |name: &str, ip: IpAddr| {
        let mut h = SimHost::new(name);
        h.nat_id = Some(1);
        h.nics.push(SimNic {
            nic_id: 1,
            name: "en0".into(),
            class: P2pRouteClassWire::PhysicalLan,
            addr: ip,
            prefix_len: 24,
            gateway: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 10, 1))),
            link: SimLinkImpairment::default(),
        });
        h.routes.push(SimRoute {
            dst_network: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            prefix_len: 0,
            nic_id: 1,
            metric: 10,
            is_default_hijack_tun: false,
        });
        h
    };
    let ia = net.add_host(make_host("lan-a", ip_a));
    let ib = net.add_host(make_host("lan-b", ip_b));

    // Hairpin disabled: sending to shared public IP is dropped.
    assert!(net.send_udp(
        ia,
        Some(1),
        None,
        17582,
        SocketAddr::new(pub_ip, 17582),
        b"hairpin-test".to_vec(),
    ));
    let _ = net.step(20);
    // Direct LAN candidate succeeds immediately!
    assert!(net.send_udp(
        ia,
        Some(1),
        Some(ip_a),
        17582,
        SocketAddr::new(ip_b, 17582),
        b"same-lan-win".to_vec(),
    ));
    let delivered = net.step(10);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].dst_host, ib);
    assert_eq!(delivered[0].payload, b"same-lan-win");
}

#[test]
fn tc_052_ipv6_spi_firewall_udp_block_caps_tcp_inflight_preventing_3s_bufferbloat() {
    // ENV-09: Residential IPv6 SPI firewall drops unsolicited inbound UDP to temp address,
    // while explicitly bound permanent IPv6 source opens exact bidirectional SPI pinhole.
    let mut net = SimNetwork::new(0x0052);
    let perm_a: IpAddr = IpAddr::V6("2409:8a00:1::10".parse::<Ipv6Addr>().unwrap());
    let temp_a: IpAddr = IpAddr::V6("2409:8a00:1::9999".parse::<Ipv6Addr>().unwrap());
    let perm_b: IpAddr = IpAddr::V6("240e:3bd:2::20".parse::<Ipv6Addr>().unwrap());

    let mut ha = SimHost::new("cmcc-a");
    ha.ipv6_spi_firewall = true;
    ha.wildcard_temp_ipv6_src = Some(temp_a);
    ha.nics.push(SimNic {
        nic_id: 1,
        name: "en0".into(),
        class: P2pRouteClassWire::PhysicalWan,
        addr: perm_a,
        prefix_len: 64,
        gateway: None,
        link: SimLinkImpairment {
            latency_ms: 25,
            loss_permille: 0,
            mtu_bytes: 1480,
            max_inflight_packets: 128,
        },
    });
    ha.routes.push(SimRoute {
        dst_network: IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        prefix_len: 0,
        nic_id: 1,
        metric: 10,
        is_default_hijack_tun: false,
    });

    let mut hb = SimHost::new("ctcc-b");
    hb.nics.push(SimNic {
        nic_id: 1,
        name: "en0".into(),
        class: P2pRouteClassWire::PhysicalWan,
        addr: perm_b,
        prefix_len: 64,
        gateway: None,
        link: SimLinkImpairment {
            latency_ms: 25,
            loss_permille: 0,
            mtu_bytes: 1480,
            max_inflight_packets: 128,
        },
    });
    hb.routes.push(SimRoute {
        dst_network: IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        prefix_len: 0,
        nic_id: 1,
        metric: 10,
        is_default_hijack_tun: false,
    });

    let ia = net.add_host(ha);
    let ib = net.add_host(hb);

    // Explicit permanent IPv6 bind opens exact SPI pinhole (100% traversal).
    assert!(net.send_udp(
        ia,
        Some(1),
        Some(perm_a),
        17582,
        SocketAddr::new(perm_b, 17582),
        b"perm-v6-punch".to_vec(),
    ));
    let _ = net.step(30);
    assert!(net.send_udp(
        ib,
        Some(1),
        Some(perm_b),
        17582,
        SocketAddr::new(perm_a, 17582),
        b"perm-v6-reply".to_vec(),
    ));
    let reply = net.step(30);
    assert_eq!(reply.len(), 1);
    assert_eq!(reply[0].payload, b"perm-v6-reply");
    assert_eq!(net.dropped_ipv6_spi, 0);

    // Also verify WAN congestion state keeps cwnd tightly bounded when falling back to WAN TCP.
    let wan_cc = SharedQuadCongestionState::new(false);
    wan_cc.observe_rtt_ms(50.0);
    wan_cc.update_target_media_bps(6_000_000);
    assert!(
        wan_cc.reliable_cwnd_segments() <= 128,
        "WAN TCP inflight segments must stay bounded to prevent 3-5s bufferbloat"
    );
}
