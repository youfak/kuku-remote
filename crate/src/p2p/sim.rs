//! Pure in-memory deterministic virtual network, multi-NIC router, stateful full-matrix NAT,
//! IPv6 SPI firewall, forward-proxy TUN / SD-WAN overlay, and link-impairment simulator.
//!
//! Enables 100% deterministic, zero-flakiness unit and integration tests across:
//! - Multi-NIC routing (`PhysicalLan` `/24`, `/22`, `/16`; `SdWanOverlay` `/24`, `/32`, `26/8`,
//!   `fd7a:115c::/32`; `ForwardProxyTun` `0.0.0.0/1` + `128.0.0.0/1` + Fake-IP `198.18.0.0/15`;
//!   `LocalVirtualBridge` `172.17.0.0/16`).
//! - Stateful NAT combinations (`OpenInternet`, `FullCone`, `AddressRestrictedCone`,
//!   `PortRestrictedCone`, `SymmetricEasyStride`, `SymmetricHard`, hairpin on/off, same-NAT).
//! - Residential IPv6 stateful packet inspection (SPI) source-address conntrack enforcement.
//! - Asymmetric loss, MTU blackholes, and shallow userspace `tun0` / switch buffers.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};

use kuku_proto::{P2pRouteClassWire, ip_in_same_cidr};

/// Deterministic xorshift64* PRNG so simulated packet loss and port selection are 100% reproducible.
#[derive(Debug, Clone)]
pub struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn next_u16_in(&mut self, low: u16, high_inclusive: u16) -> u16 {
        if low >= high_inclusive {
            return low;
        }
        let span = (high_inclusive - low) as u64 + 1;
        low + (self.next_u64() % span) as u16
    }

    pub fn hit_permille(&mut self, permille: u16) -> bool {
        if permille == 0 {
            return false;
        }
        if permille >= 1000 {
            return true;
        }
        (self.next_u64() % 1000) < u64::from(permille)
    }
}

/// Simulated NAT mapping & filtering behavior (RFC 4787).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimNatKind {
    /// Direct public IP without port translation or inbound filtering.
    OpenInternet,
    /// Endpoint-Independent Mapping + Endpoint-Independent Filtering.
    FullCone,
    /// Endpoint-Independent Mapping + Address-Dependent Filtering.
    AddressRestrictedCone,
    /// Endpoint-Independent Mapping + Address-and-Port-Dependent Filtering.
    PortRestrictedCone,
    /// Endpoint-Dependent Mapping with deterministic port stride (`+1`, `+2`, `-2`, etc.) +
    /// Address-and-Port-Dependent Filtering.
    SymmetricEasyStride { stride: i16 },
    /// Endpoint-Dependent Mapping with pseudo-random port allocation +
    /// Address-and-Port-Dependent Filtering.
    SymmetricHard,
}

/// Link impairment profile attached to a simulated interface or WAN uplink.
#[derive(Debug, Clone, Copy)]
pub struct SimLinkImpairment {
    pub latency_ms: u64,
    pub loss_permille: u16,
    pub mtu_bytes: usize,
    pub max_inflight_packets: usize,
}

impl Default for SimLinkImpairment {
    fn default() -> Self {
        Self {
            latency_ms: 5,
            loss_permille: 0,
            mtu_bytes: 1500,
            max_inflight_packets: 256,
        }
    }
}

/// Simulated virtual network interface on a [`SimHost`].
#[derive(Debug, Clone)]
pub struct SimNic {
    pub nic_id: u32,
    pub name: String,
    pub class: P2pRouteClassWire,
    pub addr: IpAddr,
    pub prefix_len: u8,
    pub gateway: Option<IpAddr>,
    pub link: SimLinkImpairment,
}

/// Simulated OS routing table entry (`dst_prefix/prefix_len -> nic_id`).
#[derive(Debug, Clone)]
pub struct SimRoute {
    pub dst_network: IpAddr,
    pub prefix_len: u8,
    pub nic_id: u32,
    pub metric: u16,
    /// When `true`, explicit physical-NIC socket binding (`setsocknetwork` / per-NIC socket)
    /// can bypass this route (e.g. `ForwardProxyTun` `0.0.0.0/1` + `128.0.0.0/1`).
    pub is_default_hijack_tun: bool,
}

/// Simulated host with multiple NICs, an OS routing table, optional IPv6 SPI firewall, and
/// explicit per-NIC bound sockets vs wildcard OS-routed sockets.
#[derive(Debug, Clone)]
pub struct SimHost {
    pub name: String,
    pub nics: Vec<SimNic>,
    pub routes: Vec<SimRoute>,
    pub nat_id: Option<u32>,
    /// Optional proxy server WAN exit IP used when packets egress via `ForwardProxyTun`.
    pub proxy_tun_exit_wan_ip: Option<IpAddr>,
    /// When enabled, inbound IPv6 UDP packets are accepted ONLY if an outbound packet from the
    /// exact `(local_v6, local_port)` to `(remote_v6, remote_port)` previously traversed the
    /// host's IPv6 SPI firewall.
    pub ipv6_spi_firewall: bool,
    /// Default temporary privacy IPv6 source chosen by RFC 6724 when an unbound `[::]` wildcard
    /// socket sends outbound IPv6 packets.
    pub wildcard_temp_ipv6_src: Option<IpAddr>,
    ipv6_conntrack: HashSet<(SocketAddr, SocketAddr)>,
}

impl SimHost {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            nics: Vec::new(),
            routes: Vec::new(),
            nat_id: None,
            proxy_tun_exit_wan_ip: None,
            ipv6_spi_firewall: false,
            wildcard_temp_ipv6_src: None,
            ipv6_conntrack: HashSet::new(),
        }
    }

    /// SEAM-1: Hot-swaps a simulated host's NICs and OS routing table (e.g. Wi-Fi <-> 5G
    /// roaming or transient IPv4 lease drop) while clearing stale IPv6 SPI conntrack entries.
    pub fn swap_nics(&mut self, nics: Vec<SimNic>, routes: Vec<SimRoute>) {
        self.nics = nics;
        self.routes = routes;
        self.ipv6_conntrack.clear();
    }

    /// Selects the egress NIC and source IP according to longest-prefix-match OS routing,
    /// or forces a specific bound NIC when `bound_nic_id` is provided.
    pub fn select_egress(
        &self,
        dst: IpAddr,
        bound_nic_id: Option<u32>,
        explicit_src_ip: Option<IpAddr>,
    ) -> Option<(&SimNic, IpAddr)> {
        if let Some(nic_id) = bound_nic_id {
            let nic = self.nics.iter().find(|n| n.nic_id == nic_id)?;
            if nic.addr.is_ipv4() != dst.is_ipv4() {
                return None;
            }
            let src = explicit_src_ip.unwrap_or(nic.addr);
            return Some((nic, src));
        }

        // Longest-prefix match, tie-breaking by lowest metric
        let mut best: Option<(&SimRoute, &SimNic)> = None;
        for route in &self.routes {
            if route.dst_network.is_ipv4() != dst.is_ipv4() {
                continue;
            }
            if !ip_in_same_cidr(route.dst_network, dst, route.prefix_len) {
                continue;
            }
            let Some(nic) = self.nics.iter().find(|n| n.nic_id == route.nic_id) else {
                continue;
            };
            let take = match best {
                None => true,
                Some((prev_r, _)) => {
                    route.prefix_len > prev_r.prefix_len
                        || (route.prefix_len == prev_r.prefix_len && route.metric < prev_r.metric)
                }
            };
            if take {
                best = Some((route, nic));
            }
        }

        let (_, nic) = best?;
        let src = if let Some(exp) = explicit_src_ip {
            exp
        } else if dst.is_ipv6()
            && let Some(temp_v6) = self.wildcard_temp_ipv6_src
        {
            temp_v6
        } else {
            nic.addr
        };
        Some((nic, src))
    }
}

#[derive(Debug, Clone)]
struct NatMappingEntry {
    internal_addr: SocketAddr,
    external_port: u16,
    allowed_remote_ips: HashSet<IpAddr>,
    allowed_remote_endpoints: HashSet<SocketAddr>,
    expires_at_ms: u64,
}

/// Stateful NAT gateway supporting all RFC 4787 mapping/filtering combinations and hairpin policy.
#[derive(Debug, Clone)]
pub struct SimNatGateway {
    pub nat_id: u32,
    pub public_ip: IpAddr,
    pub kind: SimNatKind,
    pub hairpin_enabled: bool,
    pub pinhole_ttl_ms: u64,
    next_port: u16,
    /// Keyed by `(internal_addr, dst_key)` where `dst_key` is `None` for EIM (Cone) and
    /// `Some(dst)` for EDM (Symmetric).
    outbound_table: HashMap<(SocketAddr, Option<SocketAddr>), u16>,
    /// Keyed by `external_port`.
    port_bindings: HashMap<u16, NatMappingEntry>,
}

impl SimNatGateway {
    pub fn new(nat_id: u32, public_ip: IpAddr, kind: SimNatKind, hairpin_enabled: bool) -> Self {
        Self {
            nat_id,
            public_ip,
            kind,
            hairpin_enabled,
            pinhole_ttl_ms: 30_000,
            next_port: 40_000,
            outbound_table: HashMap::new(),
            port_bindings: HashMap::new(),
        }
    }

    fn allocate_port(&mut self, internal_port: u16, rng: &mut DeterministicRng) -> u16 {
        match self.kind {
            SimNatKind::OpenInternet => internal_port,
            SimNatKind::FullCone
            | SimNatKind::AddressRestrictedCone
            | SimNatKind::PortRestrictedCone => {
                if !self.port_bindings.contains_key(&internal_port) && internal_port >= 1024 {
                    internal_port
                } else {
                    while self.port_bindings.contains_key(&self.next_port) {
                        self.next_port = self.next_port.wrapping_add(1).max(10_000);
                    }
                    let p = self.next_port;
                    self.next_port = self.next_port.wrapping_add(1).max(10_000);
                    p
                }
            }
            SimNatKind::SymmetricEasyStride { stride } => {
                let mut candidate = self.next_port as i32;
                let step = if stride == 0 { 1 } else { i32::from(stride) };
                for _ in 0..2048 {
                    let wrapped = (candidate - 10_000).rem_euclid(50_000) + 10_000;
                    let p = wrapped as u16;
                    if !self.port_bindings.contains_key(&p) {
                        self.next_port =
                            ((wrapped + step - 10_000).rem_euclid(50_000) + 10_000) as u16;
                        return p;
                    }
                    candidate += step;
                }
                rng.next_u16_in(10_000, 60_000)
            }
            SimNatKind::SymmetricHard => {
                for _ in 0..2048 {
                    let p = rng.next_u16_in(10_240, 64_000);
                    if !self.port_bindings.contains_key(&p) {
                        return p;
                    }
                }
                49_999
            }
        }
    }

    /// Translates an outbound UDP datagram from `internal_src` to `wan_dst`, installing or
    /// refreshing the stateful NAT mapping and pinhole filter.
    pub fn translate_outbound(
        &mut self,
        internal_src: SocketAddr,
        wan_dst: SocketAddr,
        now_ms: u64,
        rng: &mut DeterministicRng,
    ) -> SocketAddr {
        self.evict_expired(now_ms);
        if self.kind == SimNatKind::OpenInternet {
            return internal_src;
        }
        let edm_key = match self.kind {
            SimNatKind::SymmetricEasyStride { .. } | SimNatKind::SymmetricHard => Some(wan_dst),
            SimNatKind::OpenInternet
            | SimNatKind::FullCone
            | SimNatKind::AddressRestrictedCone
            | SimNatKind::PortRestrictedCone => None,
        };
        let ext_port = if let Some(&existing) = self.outbound_table.get(&(internal_src, edm_key))
            && self.port_bindings.contains_key(&existing)
        {
            existing
        } else {
            let p = self.allocate_port(internal_src.port(), rng);
            self.outbound_table.insert((internal_src, edm_key), p);
            self.port_bindings.insert(
                p,
                NatMappingEntry {
                    internal_addr: internal_src,
                    external_port: p,
                    allowed_remote_ips: HashSet::new(),
                    allowed_remote_endpoints: HashSet::new(),
                    expires_at_ms: now_ms + self.pinhole_ttl_ms,
                },
            );
            p
        };

        if let Some(entry) = self.port_bindings.get_mut(&ext_port) {
            entry.allowed_remote_ips.insert(wan_dst.ip());
            entry.allowed_remote_endpoints.insert(wan_dst);
            entry.expires_at_ms = now_ms + self.pinhole_ttl_ms;
            let _ = entry.external_port;
        }
        SocketAddr::new(self.public_ip, ext_port)
    }

    /// Translates an inbound UDP datagram arriving at `external_dst` from `wan_src`, enforcing
    /// cone/symmetric pinhole filtering and hairpin policy.
    pub fn translate_inbound(
        &mut self,
        wan_src: SocketAddr,
        external_dst: SocketAddr,
        from_same_nat: bool,
        now_ms: u64,
    ) -> Option<SocketAddr> {
        self.evict_expired(now_ms);
        if from_same_nat && !self.hairpin_enabled {
            return None;
        }
        if self.kind == SimNatKind::OpenInternet {
            return Some(external_dst);
        }
        if external_dst.ip() != self.public_ip {
            return None;
        }
        let entry = self.port_bindings.get_mut(&external_dst.port())?;
        let permitted = match self.kind {
            SimNatKind::OpenInternet | SimNatKind::FullCone => true,
            SimNatKind::AddressRestrictedCone => entry.allowed_remote_ips.contains(&wan_src.ip()),
            SimNatKind::PortRestrictedCone
            | SimNatKind::SymmetricEasyStride { .. }
            | SimNatKind::SymmetricHard => entry.allowed_remote_endpoints.contains(&wan_src),
        };
        if !permitted {
            return None;
        }
        entry.expires_at_ms = now_ms + self.pinhole_ttl_ms;
        Some(entry.internal_addr)
    }

    fn evict_expired(&mut self, now_ms: u64) {
        let expired_ports: Vec<u16> = self
            .port_bindings
            .iter()
            .filter_map(|(&p, e)| (e.expires_at_ms <= now_ms).then_some(p))
            .collect();
        if expired_ports.is_empty() {
            return;
        }
        for p in &expired_ports {
            self.port_bindings.remove(p);
        }
        self.outbound_table
            .retain(|_, ext_p| !expired_ports.contains(ext_p));
    }
}

/// Delivered UDP datagram event observed at a destination [`SimHost`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimDeliveredDatagram {
    pub dst_host: usize,
    pub dst_nic_id: u32,
    pub src_addr: SocketAddr,
    pub dst_addr: SocketAddr,
    pub delivered_at_ms: u64,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone)]
struct InflightPacket {
    deliver_at_ms: u64,
    seq_tiebreak: u64,
    src_host: usize,
    src_nic_id: u32,
    wire_src: SocketAddr,
    wire_dst: SocketAddr,
    via_proxy_tun: bool,
    payload: Vec<u8>,
}

/// Deterministic virtual network switch / router / NAT fabric.
#[derive(Debug)]
pub struct SimNetwork {
    pub now_ms: u64,
    pub rng: DeterministicRng,
    pub hosts: Vec<SimHost>,
    pub nats: BTreeMap<u32, SimNatGateway>,
    pub stun_servers: HashSet<SocketAddr>,
    inflight: VecDeque<InflightPacket>,
    nic_inflight_counts: HashMap<(usize, u32), usize>,
    next_pkt_seq: u64,
    pub dropped_mtu: usize,
    pub dropped_loss: usize,
    pub dropped_queue_overflow: usize,
    pub dropped_nat_filter: usize,
    pub dropped_ipv6_spi: usize,
    pub dropped_unroutable: usize,
}

impl SimNetwork {
    pub fn new(seed: u64) -> Self {
        Self {
            now_ms: 0,
            rng: DeterministicRng::new(seed),
            hosts: Vec::new(),
            nats: BTreeMap::new(),
            stun_servers: HashSet::new(),
            inflight: VecDeque::new(),
            nic_inflight_counts: HashMap::new(),
            next_pkt_seq: 0,
            dropped_mtu: 0,
            dropped_loss: 0,
            dropped_queue_overflow: 0,
            dropped_nat_filter: 0,
            dropped_ipv6_spi: 0,
            dropped_unroutable: 0,
        }
    }

    pub fn add_host(&mut self, host: SimHost) -> usize {
        let idx = self.hosts.len();
        self.hosts.push(host);
        idx
    }

    pub fn add_nat(&mut self, nat: SimNatGateway) {
        self.nats.insert(nat.nat_id, nat);
    }

    pub fn add_stun_server(&mut self, addr: SocketAddr) {
        self.stun_servers.insert(addr);
    }

    /// Sends a UDP packet from `src_host` using either an explicit per-NIC bound socket
    /// (`bound_nic_id`, `explicit_src_ip`) or an unbound OS-routed socket (`None`).
    pub fn send_udp(
        &mut self,
        src_host: usize,
        bound_nic_id: Option<u32>,
        explicit_src_ip: Option<IpAddr>,
        src_port: u16,
        dst_addr: SocketAddr,
        payload: Vec<u8>,
    ) -> bool {
        let Some((nic_id, nic_class, nic_addr, nic_pfx, link, src_ip)) = self
            .hosts
            .get(src_host)
            .and_then(|h| {
                h.select_egress(dst_addr.ip(), bound_nic_id, explicit_src_ip)
                    .map(|(nic, sip)| {
                        (
                            nic.nic_id,
                            nic.class,
                            nic.addr,
                            nic.prefix_len,
                            nic.link,
                            sip,
                        )
                    })
            })
        else {
            self.dropped_unroutable += 1;
            return false;
        };

        if payload.len() > link.mtu_bytes {
            self.dropped_mtu += 1;
            return false;
        }
        let q_count = self
            .nic_inflight_counts
            .entry((src_host, nic_id))
            .or_insert(0);
        if *q_count >= link.max_inflight_packets {
            self.dropped_queue_overflow += 1;
            return false;
        }
        if self.rng.hit_permille(link.loss_permille) {
            self.dropped_loss += 1;
            return false;
        }

        let local_sock = SocketAddr::new(src_ip, src_port);
        if src_ip.is_ipv6() && self.hosts[src_host].ipv6_spi_firewall {
            self.hosts[src_host]
                .ipv6_conntrack
                .insert((local_sock, dst_addr));
        }

        let via_proxy_tun = nic_class == P2pRouteClassWire::ForwardProxyTun;
        let same_direct_subnet = (nic_class == P2pRouteClassWire::PhysicalLan
            || nic_class == P2pRouteClassWire::SdWanOverlay
            || nic_class == P2pRouteClassWire::LocalVirtualBridge)
            && ip_in_same_cidr(nic_addr, dst_addr.ip(), nic_pfx);

        let wire_src = if via_proxy_tun {
            if let Some(proxy_ip) = self.hosts[src_host].proxy_tun_exit_wan_ip {
                SocketAddr::new(proxy_ip, src_port)
            } else {
                local_sock
            }
        } else if !same_direct_subnet
            && nic_class != P2pRouteClassWire::SdWanOverlay
            && src_ip.is_ipv4()
            && let Some(nat_id) = self.hosts[src_host].nat_id
            && let Some(nat) = self.nats.get_mut(&nat_id)
        {
            nat.translate_outbound(local_sock, dst_addr, self.now_ms, &mut self.rng)
        } else {
            local_sock
        };

        *q_count += 1;
        let seq = self.next_pkt_seq;
        self.next_pkt_seq += 1;
        self.inflight.push_back(InflightPacket {
            deliver_at_ms: self.now_ms + link.latency_ms,
            seq_tiebreak: seq,
            src_host,
            src_nic_id: nic_id,
            wire_src,
            wire_dst: dst_addr,
            via_proxy_tun,
            payload,
        });
        true
    }

    /// Advances simulated time by `delta_ms` using chronological discrete-event stepping and
    /// delivers all datagrams whose arrival time falls within `<= now_ms + delta_ms` (including
    /// multi-hop STUN replies encoded as `"STUN_OBSERVED=<ip:port>"`).
    pub fn step(&mut self, delta_ms: u64) -> Vec<SimDeliveredDatagram> {
        let target_ms = self.now_ms + delta_ms;
        let mut delivered = Vec::new();

        loop {
            let next_idx = self
                .inflight
                .iter()
                .enumerate()
                .filter(|(_, p)| p.deliver_at_ms <= target_ms)
                .min_by_key(|(_, p)| (p.deliver_at_ms, p.seq_tiebreak))
                .map(|(idx, _)| idx);

            let Some(idx) = next_idx else {
                break;
            };
            let pkt = self.inflight.remove(idx).expect("valid inflight index");
            self.now_ms = pkt.deliver_at_ms;

            if let Some(c) = self
                .nic_inflight_counts
                .get_mut(&(pkt.src_host, pkt.src_nic_id))
            {
                *c = c.saturating_sub(1);
            }

            // Built-in simulated STUN server responder
            if self.stun_servers.contains(&pkt.wire_dst) {
                let reply = format!("STUN_OBSERVED={}", pkt.wire_src).into_bytes();
                let seq = self.next_pkt_seq;
                self.next_pkt_seq += 1;
                self.inflight.push_back(InflightPacket {
                    deliver_at_ms: self.now_ms + 2,
                    seq_tiebreak: seq,
                    src_host: usize::MAX,
                    src_nic_id: 0,
                    wire_src: pkt.wire_dst,
                    wire_dst: pkt.wire_src,
                    via_proxy_tun: false,
                    payload: reply,
                });
                continue;
            }

            let src_nat_id = (pkt.src_host < self.hosts.len())
                .then(|| self.hosts[pkt.src_host].nat_id)
                .flatten();

            let mut target_resolved: Option<(usize, u32, SocketAddr)> = None;

            // 1. Direct NIC IP match (LAN / Overlay / global IPv6 / OpenInternet)
            for (h_idx, host) in self.hosts.iter().enumerate() {
                if let Some(nic) = host.nics.iter().find(|n| n.addr == pkt.wire_dst.ip()) {
                    if pkt.via_proxy_tun && nic.class == P2pRouteClassWire::PhysicalLan {
                        continue;
                    }
                    target_resolved = Some((h_idx, nic.nic_id, pkt.wire_dst));
                    break;
                }
                if host.wildcard_temp_ipv6_src == Some(pkt.wire_dst.ip())
                    && let Some(v6_nic) = host.nics.iter().find(|n| n.addr.is_ipv6())
                {
                    target_resolved = Some((h_idx, v6_nic.nic_id, pkt.wire_dst));
                    break;
                }
            }

            // 2. NAT public IP inbound translation
            if target_resolved.is_none() {
                let matching_nat_id = self
                    .nats
                    .iter()
                    .find_map(|(&id, n)| (n.public_ip == pkt.wire_dst.ip()).then_some(id));
                if let Some(nat_id) = matching_nat_id {
                    let from_same_nat = src_nat_id == Some(nat_id) && !pkt.via_proxy_tun;
                    let translated = self.nats.get_mut(&nat_id).and_then(|n| {
                        n.translate_inbound(pkt.wire_src, pkt.wire_dst, from_same_nat, self.now_ms)
                    });
                    match translated {
                        Some(internal_dst) => {
                            for (h_idx, host) in self.hosts.iter().enumerate() {
                                if host.nat_id == Some(nat_id)
                                    && let Some(nic) =
                                        host.nics.iter().find(|n| n.addr == internal_dst.ip())
                                {
                                    target_resolved = Some((h_idx, nic.nic_id, internal_dst));
                                    break;
                                }
                            }
                        }
                        None => {
                            self.dropped_nat_filter += 1;
                            continue;
                        }
                    }
                }
            }

            let Some((dst_host, dst_nic_id, final_dst)) = target_resolved else {
                self.dropped_unroutable += 1;
                continue;
            };

            // Enforce residential IPv6 SPI source-address conntrack if enabled
            if final_dst.is_ipv6()
                && self.hosts[dst_host].ipv6_spi_firewall
                && !self.hosts[dst_host]
                    .ipv6_conntrack
                    .contains(&(final_dst, pkt.wire_src))
            {
                self.dropped_ipv6_spi += 1;
                continue;
            }

            delivered.push(SimDeliveredDatagram {
                dst_host,
                dst_nic_id,
                src_addr: pkt.wire_src,
                dst_addr: final_dst,
                delivered_at_ms: self.now_ms,
                payload: pkt.payload,
            });
        }

        self.now_ms = target_ms;
        delivered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sim_enforces_port_restricted_cone_symmetric_stride_and_no_hairpin() {
        let mut net = SimNetwork::new(2026);
        let stun: SocketAddr = "198.51.100.1:3478".parse().unwrap();
        let stun2: SocketAddr = "198.51.100.2:3478".parse().unwrap();
        net.add_stun_server(stun);
        net.add_stun_server(stun2);

        net.add_nat(SimNatGateway::new(
            1,
            "203.0.113.10".parse().unwrap(),
            SimNatKind::PortRestrictedCone,
            false,
        ));
        net.add_nat(SimNatGateway::new(
            2,
            "203.0.113.20".parse().unwrap(),
            SimNatKind::SymmetricEasyStride { stride: 2 },
            false,
        ));

        let mut h_cone = SimHost::new("cone-host");
        h_cone.nat_id = Some(1);
        h_cone.nics.push(SimNic {
            nic_id: 1,
            name: "en0".into(),
            class: P2pRouteClassWire::PhysicalLan,
            addr: "192.168.1.10".parse().unwrap(),
            prefix_len: 24,
            gateway: Some("192.168.1.1".parse().unwrap()),
            link: SimLinkImpairment::default(),
        });
        h_cone.routes.push(SimRoute {
            dst_network: "0.0.0.0".parse().unwrap(),
            prefix_len: 0,
            nic_id: 1,
            metric: 10,
            is_default_hijack_tun: false,
        });

        let mut h_sym = SimHost::new("sym-ctrl");
        h_sym.nat_id = Some(2);
        h_sym.nics.push(SimNic {
            nic_id: 1,
            name: "wlan0".into(),
            class: P2pRouteClassWire::PhysicalLan,
            addr: "10.0.0.20".parse().unwrap(),
            prefix_len: 24,
            gateway: Some("10.0.0.1".parse().unwrap()),
            link: SimLinkImpairment::default(),
        });
        h_sym.routes.push(SimRoute {
            dst_network: "0.0.0.0".parse().unwrap(),
            prefix_len: 0,
            nic_id: 1,
            metric: 10,
            is_default_hijack_tun: false,
        });

        let cone_idx = net.add_host(h_cone);
        let sym_idx = net.add_host(h_sym);

        // Symmetric host queries two STUN servers -> ports advance by stride +2 (40000, 40002)
        assert!(net.send_udp(sym_idx, Some(1), None, 17582, stun, b"stun1".to_vec()));
        assert!(net.send_udp(sym_idx, Some(1), None, 17582, stun2, b"stun2".to_vec()));
        let stun_rx = net.step(20);
        assert_eq!(stun_rx.len(), 2);
        assert_eq!(
            String::from_utf8_lossy(&stun_rx[0].payload),
            "STUN_OBSERVED=203.0.113.20:40000"
        );
        assert_eq!(
            String::from_utf8_lossy(&stun_rx[1].payload),
            "STUN_OBSERVED=203.0.113.20:40002"
        );

        // Cone host queries STUN -> port 17582 preserved
        assert!(net.send_udp(cone_idx, Some(1), None, 17582, stun, b"stun".to_vec()));
        let cone_stun = net.step(20);
        assert_eq!(
            String::from_utf8_lossy(&cone_stun[0].payload),
            "STUN_OBSERVED=203.0.113.10:17582"
        );

        // Symmetric punches to Cone (203.0.113.10:17582) -> allocates predicted stride port 40004!
        // First packet hits Cone NAT BEFORE Cone punched to 40004 -> dropped by Cone PortRestricted filter!
        let cone_wan: SocketAddr = "203.0.113.10:17582".parse().unwrap();
        let sym_predicted_wan: SocketAddr = "203.0.113.20:40004".parse().unwrap();
        assert!(net.send_udp(sym_idx, Some(1), None, 17582, cone_wan, b"punch-1".to_vec()));
        assert!(net.step(20).is_empty());
        assert_eq!(net.dropped_nat_filter, 1);

        // Cone punches to predicted stride port 203.0.113.20:40004 -> DELIVERED through Symmetric pinhole!
        assert!(net.send_udp(
            cone_idx,
            Some(1),
            None,
            17582,
            sym_predicted_wan,
            b"cone->sym".to_vec()
        ));
        let rx1 = net.step(20);
        assert_eq!(rx1.len(), 1);
        assert_eq!(rx1[0].dst_host, sym_idx);
        assert_eq!(rx1[0].payload, b"cone->sym");

        // Now Symmetric sends again -> DELIVERED through Cone pinhole!
        assert!(net.send_udp(
            sym_idx,
            Some(1),
            None,
            17582,
            cone_wan,
            b"sym->cone".to_vec()
        ));
        let rx2 = net.step(20);
        assert_eq!(rx2.len(), 1);
        assert_eq!(rx2[0].dst_host, cone_idx);
        assert_eq!(rx2[0].payload, b"sym->cone");
    }

    #[test]
    fn sim_reproduces_ipv6_spi_temp_vs_perm_mismatch_and_proxy_tun_vs_sdwan_routing() {
        let mut net = SimNetwork::new(77);
        let perm_a: IpAddr = "240e:100:1::10".parse().unwrap();
        let temp_a: IpAddr = "240e:100:1::9999".parse().unwrap();
        let perm_b: IpAddr = "240e:200:2::20".parse().unwrap();

        let mut ha = SimHost::new("host-a-v6-spi");
        ha.ipv6_spi_firewall = true;
        ha.wildcard_temp_ipv6_src = Some(temp_a);
        ha.nics.push(SimNic {
            nic_id: 1,
            name: "en0".into(),
            class: P2pRouteClassWire::PhysicalWan,
            addr: perm_a,
            prefix_len: 64,
            gateway: None,
            link: SimLinkImpairment::default(),
        });
        ha.routes.push(SimRoute {
            dst_network: "::".parse().unwrap(),
            prefix_len: 0,
            nic_id: 1,
            metric: 10,
            is_default_hijack_tun: false,
        });

        let mut hb = SimHost::new("host-b-v6");
        hb.nics.push(SimNic {
            nic_id: 1,
            name: "en0".into(),
            class: P2pRouteClassWire::PhysicalWan,
            addr: perm_b,
            prefix_len: 64,
            gateway: None,
            link: SimLinkImpairment::default(),
        });
        hb.routes.push(SimRoute {
            dst_network: "::".parse().unwrap(),
            prefix_len: 0,
            nic_id: 1,
            metric: 10,
            is_default_hijack_tun: false,
        });

        let ia = net.add_host(ha);
        let ib = net.add_host(hb);

        // Unbound `[::]` wildcard punch from A uses temporary IPv6 `temp_a`, so B replying to A's
        // advertised permanent IPv6 `perm_a` gets dropped by A's IPv6 SPI firewall (failure C5.4)!
        assert!(net.send_udp(
            ia,
            None,
            None,
            17582,
            SocketAddr::new(perm_b, 17582),
            b"wildcard-punch".to_vec()
        ));
        let _ = net.step(10);
        assert!(net.send_udp(
            ib,
            Some(1),
            Some(perm_b),
            17582,
            SocketAddr::new(perm_a, 17582),
            b"reply-to-perm".to_vec()
        ));
        assert!(net.step(10).is_empty());
        assert_eq!(net.dropped_ipv6_spi, 1);

        // Explicitly bound permanent IPv6 socket (`SocketMux` behavior) opens exact SPI conntrack!
        assert!(net.send_udp(
            ia,
            Some(1),
            Some(perm_a),
            17582,
            SocketAddr::new(perm_b, 17582),
            b"bound-perm-punch".to_vec()
        ));
        let _ = net.step(10);
        assert!(net.send_udp(
            ib,
            Some(1),
            Some(perm_b),
            17582,
            SocketAddr::new(perm_a, 17582),
            b"reply-to-perm-ok".to_vec()
        ));
        let ok = net.step(10);
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].payload, b"reply-to-perm-ok");
    }
}
