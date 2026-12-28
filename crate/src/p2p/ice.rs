//! Non-blocking Trickle-ICE session coordinator, signaling-plane `"krp.p2p.trickle.v1"` router,
//! and proxy-immune `SameLan` / `Hairpin` topology resolver (`p2p::ice`).

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use kuku_proto::{
    EXT_SCHEMA_P2P_ICE_V2, EXT_SCHEMA_P2P_TRICKLE_V1, KrpExtPayload, P2pCandidateMetaV2,
    P2pIceEnvelopeV2, P2pNatSummaryV2, TrickleCandidateMsgV1,
};
use tokio::sync::mpsc;

use super::candidate::Candidate;
use crate::preflight::{HairpinSupport, NatBehaviorKind};

/// Maximum trickle batches emitted by a single ICE negotiation session.
pub const MAX_TRICKLE_SEQ_PER_SESSION: u32 = 12;
const TRICKLE_LISTENER_TTL: Duration = Duration::from_secs(15);

type TrickleRegistryMap =
    HashMap<String, (mpsc::UnboundedSender<TrickleCandidateMsgV1>, Instant)>;

static SIGNALING_TRICKLE_LISTENERS: OnceLock<Mutex<TrickleRegistryMap>> = OnceLock::new();

fn trickle_registry() -> &'static Mutex<TrickleRegistryMap> {
    SIGNALING_TRICKLE_LISTENERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// RAII subscription handle receiving asynchronous `TrickleCandidateMsgV1` updates for `session_id`
/// (or wildcard target `device_id`) arriving on `/v1/signal` or `/v1/self-hosted/signal`.
pub struct SignalingTrickleSubscription {
    key: String,
    pub rx: mpsc::UnboundedReceiver<TrickleCandidateMsgV1>,
}

impl Drop for SignalingTrickleSubscription {
    fn drop(&mut self) {
        if let Ok(mut g) = trickle_registry().lock() {
            g.remove(&self.key);
        }
    }
}

/// Registers a temporary signaling Trickle-ICE listener keyed by `key` (typically `session_id` or
/// `format!("dev:{target_device_id}")`).
pub fn subscribe_signaling_trickle(key: &str) -> SignalingTrickleSubscription {
    let clean = key.trim().to_owned();
    let (tx, rx) = mpsc::unbounded_channel();
    if let Ok(mut g) = trickle_registry().lock() {
        let now = Instant::now();
        g.retain(|_, (_, ts)| now.saturating_duration_since(*ts) < TRICKLE_LISTENER_TTL);
        if g.len() >= 128 {
            g.clear();
        }
        if !clean.is_empty() {
            g.insert(clean.clone(), (tx, now));
        }
    }
    SignalingTrickleSubscription { key: clean, rx }
}

/// Delivers an inbound `KrpExtension` signaling payload (`schema == "krp.p2p.trickle.v1"` or
/// `"krp.p2p.ice.v2"`) to any matching active [`SignalingTrickleSubscription`].
pub fn deliver_signaling_trickle_extension(
    schema: &str,
    from_device_id: Option<&str>,
    envelope_session_id: Option<&str>,
    payload: &KrpExtPayload,
) -> bool {
    if schema != EXT_SCHEMA_P2P_TRICKLE_V1 && schema != EXT_SCHEMA_P2P_ICE_V2 {
        return false;
    }
    let Ok(msg) = serde_json::from_value::<TrickleCandidateMsgV1>(payload.as_value().clone())
    else {
        return false;
    };
    if msg.cands.len() > 32 {
        return false;
    }
    let Ok(mut g) = trickle_registry().lock() else {
        return false;
    };
    let now = Instant::now();
    g.retain(|_, (_, ts)| now.saturating_duration_since(*ts) < TRICKLE_LISTENER_TTL);

    let mut delivered = false;
    let sid = if !msg.session_id.trim().is_empty() {
        Some(msg.session_id.trim())
    } else {
        envelope_session_id.map(str::trim).filter(|s| !s.is_empty())
    };
    if let Some(s) = sid
        && let Some((tx, _)) = g.get(s)
    {
        delivered |= tx.send(msg.clone()).is_ok();
    }
    if let Some(dev) = from_device_id.map(str::trim).filter(|d| !d.is_empty()) {
        let dev_key = format!("dev:{dev}");
        if let Some((tx, _)) = g.get(&dev_key) {
            delivered |= tx.send(msg).is_ok();
        }
    }
    delivered
}

/// Stateful per-attempt Trickle-ICE negotiator tracking local + remote `P2pIceEnvelopeV2`,
/// deduplicating newly discovered candidates, and computing proxy-immune `SameLan` locality.
pub struct IceNegotiator {
    pub session_id: String,
    local_envelope: P2pIceEnvelopeV2,
    remote_envelope: Option<P2pIceEnvelopeV2>,
    emitted_local_keys: HashSet<String>,
    seen_remote_keys: HashSet<String>,
    next_trickle_seq: u32,
}

impl IceNegotiator {
    pub fn new(session_id: impl Into<String>, local_envelope: P2pIceEnvelopeV2) -> Self {
        let mut emitted_local_keys = HashSet::new();
        for c in &local_envelope.cands {
            if let Some(legacy) = c.to_legacy_addr_string() {
                emitted_local_keys.insert(legacy);
            }
        }
        Self {
            session_id: session_id.into(),
            local_envelope,
            remote_envelope: None,
            emitted_local_keys,
            seen_remote_keys: HashSet::new(),
            next_trickle_seq: 1,
        }
    }

    pub fn local_envelope(&self) -> &P2pIceEnvelopeV2 {
        &self.local_envelope
    }

    pub fn remote_envelope(&self) -> Option<&P2pIceEnvelopeV2> {
        self.remote_envelope.as_ref()
    }

    ///Ingests the remote peer's initial `P2pIceEnvelopeV2` (decoded from `PunchHoleOffer.ext` or
    /// `PunchHoleReady.ext`), returning any newly discovered valid [`Candidate`]s.
    pub fn accept_remote_envelope(&mut self, env: P2pIceEnvelopeV2) -> Vec<Candidate> {
        let mut fresh = Vec::new();
        for meta in &env.cands {
            if let Some(cand) = Candidate::from_wire_meta(meta)
                && let Some(key) = cand.to_legacy_addr_string()
                && self.seen_remote_keys.insert(key)
            {
                fresh.push(cand);
            }
        }
        self.remote_envelope = Some(env);
        fresh
    }

    /// Ingests an incremental [`TrickleCandidateMsgV1`] batch, returning only unseen valid
    /// [`Candidate`]s and updating cached remote NAT metadata if supplied.
    pub fn accept_remote_trickle(&mut self, msg: &TrickleCandidateMsgV1) -> Vec<Candidate> {
        if let Some(ref nat) = msg.nat {
            let env = self
                .remote_envelope
                .get_or_insert_with(P2pIceEnvelopeV2::default);
            env.epoch = env.epoch.max(msg.epoch);
            env.nat = nat.clone();
            if msg.punch_token.is_some() {
                env.punch_token = msg.punch_token;
            }
        }
        let mut fresh = Vec::new();
        for meta in &msg.cands {
            if let Some(cand) = Candidate::from_wire_meta(meta)
                && let Some(key) = cand.to_legacy_addr_string()
                && self.seen_remote_keys.insert(key)
            {
                if let Some(ref mut env) = self.remote_envelope
                    && env.cands.len() < 32
                {
                    env.cands.push(meta.clone());
                }
                fresh.push(cand);
            }
        }
        fresh
    }

    /// Computes a [`TrickleCandidateMsgV1`] containing ONLY newly discovered local candidates
    /// (e.g. from asynchronous STUN or DDNS completion after `PunchHoleReady`), returning `None`
    /// if all candidates were already advertised or the session trickle budget (`12`) is exhausted.
    pub fn build_local_trickle_delta(
        &mut self,
        epoch: u64,
        punch_token: Option<u64>,
        nat_update: Option<P2pNatSummaryV2>,
        latest_candidates: &[Candidate],
        end_of_candidates: bool,
    ) -> Option<TrickleCandidateMsgV1> {
        if self.next_trickle_seq > MAX_TRICKLE_SEQ_PER_SESSION {
            return None;
        }
        let mut delta_meta: Vec<P2pCandidateMetaV2> = Vec::new();
        for cand in latest_candidates {
            if let Some(key) = cand.to_legacy_addr_string()
                && self.emitted_local_keys.insert(key)
            {
                delta_meta.push(cand.to_wire_meta());
                if delta_meta.len() >= 16 {
                    break;
                }
            }
        }
        if delta_meta.is_empty() && nat_update.is_none() && !end_of_candidates {
            return None;
        }
        let seq = self.next_trickle_seq;
        self.next_trickle_seq = self.next_trickle_seq.saturating_add(1);
        Some(TrickleCandidateMsgV1 {
            session_id: self.session_id.clone(),
            seq,
            epoch,
            punch_token: punch_token.filter(|&t| t != 0),
            birthday_window_unix_ms: None,
            nat: nat_update,
            cands: delta_meta,
            end_of_candidates,
        })
    }

    /// Returns `true` when `local_envelope` and `remote_envelope` prove both endpoints sit on the
    /// exact same physical LAN (matching salted gateway hash `gw_hash32` or overlapping physical
    /// LAN CIDR prefix), overriding any false `DifferentWan` caused by split-tunnel proxy exits!
    pub fn verified_same_physical_lan(&self) -> bool {
        self.remote_envelope
            .as_ref()
            .is_some_and(|rem| self.local_envelope.indicates_same_physical_lan(rem))
    }

    /// Extracts the remote peer's `PeerNatHint` from `remote_envelope` if present.
    pub fn remote_nat_hint(&self) -> Option<crate::udp_fast::PeerNatHint> {
        let rem = self.remote_envelope.as_ref()?;
        let behavior = NatBehaviorKind::from_wire_str(&rem.nat.nat_kind);
        let stride = rem.nat.stride.unwrap_or(0);
        let hairpin = rem
            .nat
            .hairpin
            .as_deref()
            .map(HairpinSupport::from_wire_str)
            .unwrap_or(HairpinSupport::Unknown);
        Some(crate::udp_fast::PeerNatHint {
            behavior,
            stride,
            hairpin,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    use kuku_proto::{P2pCandidateOriginWire, P2pRouteClassWire};

    use super::super::candidate::{build_ice_envelope_v2, gather_local_candidates};
    use super::super::puncher::{build_paced_punch_targets, should_fast_converge_to_relay};
    use super::super::sim::{
        SimHost, SimLinkImpairment, SimNatGateway, SimNatKind, SimNetwork, SimNic, SimRoute,
    };
    use super::super::topology::{InterfaceClass, NetworkSnapshot, TopologyInterface};
    use super::*;
    use crate::udp_stream::{build_hole_punch_probe_with_token, parse_hole_punch_probe_token};

    #[test]
    fn trickle_ice_negotiator_routes_delta_batches_and_resolves_proxy_immune_same_lan() {
        let snap_ctrl = NetworkSnapshot {
            epoch: 3,
            fingerprint: 0x1001,
            interfaces: vec![TopologyInterface {
                nic_id: 4,
                if_index: Some(4),
                name: "en0".into(),
                class: InterfaceClass::PhysicalLan,
                addr: IpAddr::V4(Ipv4Addr::new(192, 168, 50, 12)),
                prefix_len: 23,
                gateway: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 50, 1))),
                is_cellular: false,
                is_point_to_point: false,
                is_default_route: true,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1500),
            }],
            routes: Vec::new(),
            has_forward_proxy_tun: true,
            has_sdwan_overlay: false,
            primary_lan_gw_hash32: Some(0x7788_99AA),
        };
        let snap_host = NetworkSnapshot {
            epoch: 5,
            fingerprint: 0x1002,
            interfaces: vec![TopologyInterface {
                nic_id: 2,
                if_index: Some(2),
                name: "eth0".into(),
                class: InterfaceClass::PhysicalLan,
                addr: IpAddr::V4(Ipv4Addr::new(192, 168, 51, 99)), // Same /23 subnet (50.x vs 51.x)!
                prefix_len: 23,
                gateway: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 50, 1))),
                is_cellular: false,
                is_point_to_point: false,
                is_default_route: true,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1500),
            }],
            routes: Vec::new(),
            has_forward_proxy_tun: false,
            has_sdwan_overlay: false,
            primary_lan_gw_hash32: Some(0x7788_99AA),
        };

        let ctrl_cands =
            gather_local_candidates(&snap_ctrl, 0, 51000, true, true, &[], &[], &[], &[]);
        let host_initial_cands =
            gather_local_candidates(&snap_host, 17582, 17582, true, true, &[], &[], &[], &[]);
        let ctrl_env = build_ice_envelope_v2(
            &snap_ctrl,
            Some(0x1234_5678),
            NatBehaviorKind::Cone,
            0,
            HairpinSupport::Unknown,
            &ctrl_cands,
        );
        let host_env = build_ice_envelope_v2(
            &snap_host,
            Some(0x1234_5678),
            NatBehaviorKind::SymmetricEasyInc,
            2,
            HairpinSupport::Unsupported,
            &host_initial_cands,
        );

        let mut ctrl_ice = IceNegotiator::new("sess-lan-23", ctrl_env);
        let mut host_ice = IceNegotiator::new("sess-lan-23", host_env.clone());

        let initial_remote = ctrl_ice.accept_remote_envelope(host_env);
        assert_eq!(initial_remote.len(), 2);
        // Even if cloud directory had mismatched proxy observed_wan_ip, gw_hash32 & /23 CIDR prove SameLan!
        assert!(ctrl_ice.verified_same_physical_lan());

        // Subscribe controller to signaling trickle for "sess-lan-23", then simulate async STUN arriving on Host!
        let mut sub = subscribe_signaling_trickle("sess-lan-23");
        let host_after_stun = gather_local_candidates(
            &snap_host,
            17582,
            17582,
            true,
            true,
            &[],
            &[],
            &[
                "udp://203.0.113.88:44100".into(),
                "udp://203.0.113.88:44102".into(),
            ],
            &[],
        );
        let delta = host_ice
            .build_local_trickle_delta(5, Some(0x1234_5678), None, &host_after_stun, true)
            .expect("must emit only the 2 newly discovered STUN candidates");
        assert_eq!(delta.cands.len(), 2);
        let payload =
            KrpExtPayload::try_new(serde_json::to_value(&delta).unwrap()).expect("valid payload");
        assert!(deliver_signaling_trickle_extension(
            EXT_SCHEMA_P2P_TRICKLE_V1,
            Some("host-dev"),
            Some("sess-lan-23"),
            &payload,
        ));
        let received = sub.rx.try_recv().expect("received trickle msg");
        let newly_added = ctrl_ice.accept_remote_trickle(&received);
        assert_eq!(newly_added.len(), 2);
        assert_eq!(newly_added[0].origin, P2pCandidateOriginWire::StunSrflx);
        assert_eq!(
            newly_added[1].origin,
            P2pCandidateOriginWire::StridePredicted
        );
    }

    fn parse_sim_stun_observed(payload: &[u8]) -> SocketAddr {
        let s = std::str::from_utf8(payload).expect("utf8 STUN_OBSERVED");
        s.strip_prefix("STUN_OBSERVED=")
            .expect("STUN_OBSERVED prefix")
            .parse()
            .expect("valid SocketAddr")
    }

    #[test]
    fn deterministic_sim_full_nat_matrix_verifies_cone_stride_birthday_hairpin_and_ipv6_spi() {
        let token = 0x99AA_BBCC_DDEE_FF11u64;
        let probe = build_hole_punch_probe_with_token(7, token);

        // Case 1: Port-Restricted Cone × SymmetricEasyStride (+2) -> deterministic punch succeeds!
        {
            let mut net = SimNetwork::new(0x101);
            let stun1: SocketAddr = "198.51.100.1:3478".parse().unwrap();
            let stun2: SocketAddr = "198.51.100.2:3478".parse().unwrap();
            net.add_stun_server(stun1);
            net.add_stun_server(stun2);

            net.add_nat(SimNatGateway::new(
                1,
                "203.0.113.10".parse().unwrap(),
                SimNatKind::PortRestrictedCone,
                false,
            ));
            net.add_nat(SimNatGateway::new(
                2,
                "198.51.100.50".parse().unwrap(),
                SimNatKind::SymmetricEasyStride { stride: 2 },
                false,
            ));

            let mut h_ctrl = SimHost::new("ctrl");
            h_ctrl.nat_id = Some(1);
            h_ctrl.nics.push(SimNic {
                nic_id: 1,
                name: "en0".into(),
                class: P2pRouteClassWire::PhysicalLan,
                addr: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
                prefix_len: 24,
                gateway: Some("192.168.1.1".parse().unwrap()),
                link: SimLinkImpairment::default(),
            });
            h_ctrl.routes.push(SimRoute {
                dst_network: "0.0.0.0".parse().unwrap(),
                prefix_len: 0,
                nic_id: 1,
                metric: 10,
                is_default_hijack_tun: false,
            });

            let mut h_host = SimHost::new("host");
            h_host.nat_id = Some(2);
            h_host.nics.push(SimNic {
                nic_id: 1,
                name: "eth0".into(),
                class: P2pRouteClassWire::PhysicalLan,
                addr: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 20)),
                prefix_len: 24,
                gateway: Some("10.0.0.1".parse().unwrap()),
                link: SimLinkImpairment::default(),
            });
            h_host.routes.push(SimRoute {
                dst_network: "0.0.0.0".parse().unwrap(),
                prefix_len: 0,
                nic_id: 1,
                metric: 10,
                is_default_hijack_tun: false,
            });

            let ctrl_idx = net.add_host(h_ctrl);
            let host_idx = net.add_host(h_host);

            assert!(net.send_udp(ctrl_idx, Some(1), None, 50000, stun1, b"stun".to_vec()));
            assert!(net.send_udp(host_idx, Some(1), None, 17582, stun1, b"stun1".to_vec()));
            assert!(net.send_udp(host_idx, Some(1), None, 17582, stun2, b"stun2".to_vec()));
            let stun_pkts = net.step(20);
            let c_srflx = parse_sim_stun_observed(
                &stun_pkts
                    .iter()
                    .find(|p| p.dst_host == ctrl_idx)
                    .unwrap()
                    .payload,
            );
            let h_srflx2 = parse_sim_stun_observed(
                &stun_pkts
                    .iter()
                    .rfind(|p| p.dst_host == host_idx)
                    .unwrap()
                    .payload,
            );

            // Host punches towards Controller's Cone port `c_srflx` (allocates next stride +2 port).
            assert!(net.send_udp(host_idx, Some(1), None, 17582, c_srflx, probe.to_vec()));
            let _ = net.step(20);

            // Controller expands `h_srflx2` using stride `+2` -> hits Host's exact allocated port!
            let ctrl_targets = build_paced_punch_targets(
                &[h_srflx2],
                NatBehaviorKind::Cone,
                NatBehaviorKind::SymmetricEasyInc,
                2,
            );
            for dst in &ctrl_targets {
                let _ = net.send_udp(ctrl_idx, Some(1), None, 50000, *dst, probe.to_vec());
            }
            let host_rx = net.step(20);
            assert!(
                host_rx.iter().any(|d| {
                    d.dst_host == host_idx
                        && d.src_addr == c_srflx
                        && parse_hole_punch_probe_token(&d.payload) == Some(token)
                }),
                "Controller stride-predicted probe must pierce Host SymmetricEasy(+2) pinhole"
            );
            assert!(net.send_udp(host_idx, Some(1), None, 17582, c_srflx, probe.to_vec()));
            let ctrl_rx = net.step(20);
            assert!(
                ctrl_rx.iter().any(|d| {
                    d.dst_host == ctrl_idx
                        && parse_hole_punch_probe_token(&d.payload) == Some(token)
                }),
                "Bidirectional Cone × SymmetricEasy(+2) path verified"
            );
        }

        // Case 2: Cone × SymmetricHard (Birthday Paradox multi-socket collision) -> succeeds,
        // while SymmetricHard × SymmetricHard fast-converges to Relay!
        {
            assert!(should_fast_converge_to_relay(
                NatBehaviorKind::SymmetricHard,
                NatBehaviorKind::SymmetricHard,
                false
            ));

            let mut net = SimNetwork::new(0x2026);
            let stun1: SocketAddr = "198.51.100.1:3478".parse().unwrap();
            net.add_stun_server(stun1);
            net.add_nat(SimNatGateway::new(
                1,
                "203.0.113.99".parse().unwrap(),
                SimNatKind::SymmetricHard,
                false,
            ));
            net.add_nat(SimNatGateway::new(
                2,
                "198.51.100.77".parse().unwrap(),
                SimNatKind::PortRestrictedCone,
                false,
            ));

            let mut h_ctrl = SimHost::new("ctrl-sym-hard");
            h_ctrl.nat_id = Some(1);
            h_ctrl.nics.push(SimNic {
                nic_id: 1,
                name: "rmnet0".into(),
                class: P2pRouteClassWire::PhysicalLan,
                addr: IpAddr::V4(Ipv4Addr::new(10, 88, 1, 2)),
                prefix_len: 24,
                gateway: Some("10.88.1.1".parse().unwrap()),
                link: SimLinkImpairment {
                    max_inflight_packets: 1024,
                    ..SimLinkImpairment::default()
                },
            });
            h_ctrl.routes.push(SimRoute {
                dst_network: "0.0.0.0".parse().unwrap(),
                prefix_len: 0,
                nic_id: 1,
                metric: 10,
                is_default_hijack_tun: false,
            });

            let mut h_host = SimHost::new("host-cone");
            h_host.nat_id = Some(2);
            h_host.nics.push(SimNic {
                nic_id: 1,
                name: "eth0".into(),
                class: P2pRouteClassWire::PhysicalLan,
                addr: IpAddr::V4(Ipv4Addr::new(192, 168, 2, 20)),
                prefix_len: 24,
                gateway: Some("192.168.2.1".parse().unwrap()),
                link: SimLinkImpairment {
                    max_inflight_packets: 1024,
                    ..SimLinkImpairment::default()
                },
            });
            h_host.routes.push(SimRoute {
                dst_network: "0.0.0.0".parse().unwrap(),
                prefix_len: 0,
                nic_id: 1,
                metric: 10,
                is_default_hijack_tun: false,
            });

            let ctrl_idx = net.add_host(h_ctrl);
            let host_idx = net.add_host(h_host);

            assert!(net.send_udp(host_idx, Some(1), None, 17582, stun1, b"stun".to_vec()));
            let stun_rx = net.step(20);
            let h_wan = parse_sim_stun_observed(&stun_rx[0].payload);

            // Controller opens 320 ephemeral ports toward `h_wan`; Host sprays 320 random ports
            // on `203.0.113.99` (`20000..60000`), colliding via Birthday Paradox!
            for i in 0..320u16 {
                let _ = net.send_udp(ctrl_idx, Some(1), None, 40000 + i, h_wan, probe.to_vec());
            }
            let _ = net.step(20);
            let mut rng_state = 0xCAFE_F00Du64;
            for _ in 0..320 {
                rng_state ^= rng_state << 13;
                rng_state ^= rng_state >> 7;
                rng_state ^= rng_state << 17;
                let guess_port = (20_000 + (rng_state % 40_001)) as u16;
                let dst = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 99)), guess_port);
                let _ = net.send_udp(host_idx, Some(1), None, 17582, dst, probe.to_vec());
            }
            let delivered = net.step(25);
            assert!(
                delivered.iter().any(|d| {
                    d.dst_host == ctrl_idx
                        && d.src_addr == h_wan
                        && parse_hole_punch_probe_token(&d.payload) == Some(token)
                }),
                "Birthday Paradox Role 1 × Role 2 spray must collide and open bidirectional pinhole"
            );
        }

        // Case 3: Same-NAT without Hairpin -> WAN hairpin dropped, direct PhysicalLan succeeds!
        // Case 4: Residential IPv6 SPI stateful firewall -> simultaneous bound punch opens conntrack!
        {
            let mut net = SimNetwork::new(0x66);
            net.add_nat(SimNatGateway::new(
                1,
                "203.0.113.200".parse().unwrap(),
                SimNatKind::PortRestrictedCone,
                false,
            ));
            let c_v6 = IpAddr::V6("240e:3b0:100:1::11".parse::<Ipv6Addr>().unwrap());
            let h_v6 = IpAddr::V6("240e:3b0:200:2::22".parse::<Ipv6Addr>().unwrap());

            let mut ha = SimHost::new("same-lan-a");
            ha.nat_id = Some(1);
            ha.ipv6_spi_firewall = true;
            ha.nics.push(SimNic {
                nic_id: 1,
                name: "wlan0".into(),
                class: P2pRouteClassWire::PhysicalLan,
                addr: IpAddr::V4(Ipv4Addr::new(192, 168, 8, 11)),
                prefix_len: 24,
                gateway: Some("192.168.8.1".parse().unwrap()),
                link: SimLinkImpairment::default(),
            });
            ha.nics.push(SimNic {
                nic_id: 2,
                name: "wlan0-v6".into(),
                class: P2pRouteClassWire::PhysicalWan,
                addr: c_v6,
                prefix_len: 64,
                gateway: None,
                link: SimLinkImpairment::default(),
            });
            ha.routes.push(SimRoute {
                dst_network: "0.0.0.0".parse().unwrap(),
                prefix_len: 0,
                nic_id: 1,
                metric: 10,
                is_default_hijack_tun: false,
            });
            ha.routes.push(SimRoute {
                dst_network: "::".parse().unwrap(),
                prefix_len: 0,
                nic_id: 2,
                metric: 10,
                is_default_hijack_tun: false,
            });

            let mut hb = SimHost::new("same-lan-b");
            hb.nat_id = Some(1);
            hb.ipv6_spi_firewall = true;
            hb.nics.push(SimNic {
                nic_id: 1,
                name: "wlan0".into(),
                class: P2pRouteClassWire::PhysicalLan,
                addr: IpAddr::V4(Ipv4Addr::new(192, 168, 8, 22)),
                prefix_len: 24,
                gateway: Some("192.168.8.1".parse().unwrap()),
                link: SimLinkImpairment::default(),
            });
            hb.nics.push(SimNic {
                nic_id: 2,
                name: "wlan0-v6".into(),
                class: P2pRouteClassWire::PhysicalWan,
                addr: h_v6,
                prefix_len: 64,
                gateway: None,
                link: SimLinkImpairment::default(),
            });
            hb.routes.push(SimRoute {
                dst_network: "0.0.0.0".parse().unwrap(),
                prefix_len: 0,
                nic_id: 1,
                metric: 10,
                is_default_hijack_tun: false,
            });
            hb.routes.push(SimRoute {
                dst_network: "::".parse().unwrap(),
                prefix_len: 0,
                nic_id: 2,
                metric: 10,
                is_default_hijack_tun: false,
            });

            let ia = net.add_host(ha);
            let ib = net.add_host(hb);

            // Direct LAN succeeds when shared NAT has hairpin disabled
            assert!(net.send_udp(
                ia,
                Some(1),
                None,
                50001,
                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 8, 22)), 17582),
                probe.to_vec()
            ));
            assert_eq!(net.step(10).len(), 1);

            // Unsolicited IPv6 inbound is blocked by residential IPv6 SPI firewall...
            assert!(net.send_udp(
                ia,
                Some(2),
                Some(c_v6),
                51001,
                SocketAddr::new(h_v6, 17582),
                probe.to_vec()
            ));
            assert!(net.step(10).is_empty());
            // ...until B punches outbound to A's permanent IPv6 address, opening B's SPI conntrack!
            assert!(net.send_udp(
                ib,
                Some(2),
                Some(h_v6),
                17582,
                SocketAddr::new(c_v6, 51001),
                probe.to_vec()
            ));
            assert_eq!(net.step(10).len(), 1);
            assert!(net.send_udp(
                ia,
                Some(2),
                Some(c_v6),
                51001,
                SocketAddr::new(h_v6, 17582),
                probe.to_vec()
            ));
            assert_eq!(net.step(10).len(), 1);
        }
    }
}
