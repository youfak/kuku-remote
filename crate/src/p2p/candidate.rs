//! Typed P2P candidate representation, anti-truncation scarcity ordering, bogus TCP-from-STUN
//! filtering, and [`VerifiedUdpPath`] ownership (`p2p::candidate`).
//!
//! Solves four candidate-generation defects:
//! 1. **Anti-`.take(16)` truncation**: Places verified STUN `srflx` / `stride` UDP endpoints and
//!    router UPnP/PCP `pmap` endpoints at Tier 0 / Tier 1 ahead of dozens of virtual/Docker/Hyper-V
//!    or multi-NIC LAN adapters so legacy `.take(16)` / `.truncate(20)` caps never drop public WAN
//!    hole-punch endpoints.
//! 2. **No bogus bare TCP fabricated from UDP STUN**: Public WAN TCP candidates are only emitted
//!    when backed by an actual UPnP/PCP/manual port mapping (`PortMapped`) or a directly bound
//!    public/global-IPv6 interface (`HostInterface`), eliminating wasted TCP probes against NAT
//!    UDP-only ports.
//! 3. **`ProxyMirage` & `LocalVirtualBridge` exclusion**: Strips Fake-IP (`198.18.0.0/15`,
//!    `fc00::/18`, `fdfe:dcba::/32`), active forward-proxy TUN interfaces, and split-proxy STUN
//!    mirage exits before building dialable candidate lists.
//! 4. **Direct `VerifiedUdpPath` socket ownership**: Carries the exact NAT-punched `Arc<UdpSocket>`,
//!    sibling targets, correlation `punch_token`, and peer NAT stride directly into
//!    `connect_udp_reliable_stream_with_verified_path` without global pool stealing.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, Weak};

use kuku_proto::{
    P2pCandidateMetaV2, P2pCandidateOriginWire, P2pCandidateProtocolWire, P2pIceEnvelopeV2,
    P2pNatSummaryV2, P2pRouteClassWire,
};
use tokio::net::UdpSocket;

use super::topology::{InterfaceClass, NetworkSnapshot, is_fake_proxy_ip};
use crate::preflight::{HairpinSupport, NatBehaviorKind};

/// Strongly-typed P2P endpoint candidate prior to wire serialization or dial scheduling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub addr: SocketAddr,
    pub proto: P2pCandidateProtocolWire,
    pub route_class: P2pRouteClassWire,
    pub origin: P2pCandidateOriginWire,
    pub prefix_len: u8,
    pub priority: u16,
    pub gw_hash32: Option<u32>,
}

impl Candidate {
    /// Converts this typed candidate into its compact wire metadata representation.
    pub fn to_wire_meta(&self) -> P2pCandidateMetaV2 {
        let addr = match self.proto {
            P2pCandidateProtocolWire::Udp => format!("udp://{}", self.addr),
            P2pCandidateProtocolWire::Tcp => self.addr.to_string(),
        };
        P2pCandidateMetaV2 {
            addr,
            proto: self.proto,
            route: self.route_class,
            origin: self.origin,
            prefix_len: self.prefix_len,
            priority: self.priority,
            gw_hash32: self.gw_hash32,
        }
    }

    /// Parses a compact wire candidate back into a strongly-typed [`Candidate`], rejecting
    /// malformed addresses, port `0`, Fake-IPs, and bogus bare TCP endpoints fabricated from UDP
    /// STUN reflexive observations.
    pub fn from_wire_meta(meta: &P2pCandidateMetaV2) -> Option<Self> {
        let legacy = meta.to_legacy_addr_string()?;
        let bare = legacy.strip_prefix("udp://").unwrap_or(legacy.as_str());
        let addr: SocketAddr = bare.parse().ok()?;
        if addr.port() == 0 || addr.ip().is_unspecified() || addr.ip().is_multicast() {
            return None;
        }
        if is_fake_proxy_ip(addr.ip()) || !meta.route.is_dialable_p2p() {
            return None;
        }
        Some(Self {
            addr,
            proto: meta.proto,
            route_class: meta.route,
            origin: meta.origin,
            prefix_len: meta.prefix_len,
            priority: meta.priority,
            gw_hash32: meta.gw_hash32,
        })
    }

    /// Formats this candidate into the legacy endpoint string (`"udp://ip:port"` or `"ip:port"`).
    pub fn to_legacy_addr_string(&self) -> Option<String> {
        self.to_wire_meta().to_legacy_addr_string()
    }
}

/// Verified, pinhole-open UDP transport path ready for immediate `UdpReliableStream` handshake
/// without touching global socket-stash pools.
#[derive(Debug, Clone)]
pub struct VerifiedUdpPath {
    pub local_socket: Arc<UdpSocket>,
    pub remote_addr: SocketAddr,
    pub sibling_addrs: Vec<SocketAddr>,
    pub punch_token: Option<u64>,
    pub peer_nat_stride: Option<i16>,
    pub route_class: P2pRouteClassWire,
}

impl VerifiedUdpPath {
    pub fn new(
        local_socket: Arc<UdpSocket>,
        remote_addr: SocketAddr,
        punch_token: Option<u64>,
        route_class: P2pRouteClassWire,
    ) -> Self {
        Self {
            local_socket,
            remote_addr,
            sibling_addrs: Vec::new(),
            punch_token,
            peer_nat_stride: None,
            route_class,
        }
    }

    pub fn with_siblings_and_stride(
        mut self,
        siblings: Vec<SocketAddr>,
        peer_nat_stride: Option<i16>,
    ) -> Self {
        self.sibling_addrs = siblings;
        self.peer_nat_stride = peer_nat_stride;
        self
    }
}

/// Exclusive RAII lease over a single hole-punched `Arc<UdpSocket>` inside a
/// [`VerifiedUdpPathStore`].
///
/// Guarantees that at most ONE in-flight handshake probe can call `recv_from()` on a given
/// punched `UdpSocket` at any moment, preventing concurrent probes with different `conn_id`s
/// from stealing and dropping each other's `SYN_ACK` packets.
/// - Dropping the lease without calling [`Self::promote_to_stream`] releases the socket back to
///   the store so subsequent sequential probes can reuse it.
/// - Calling [`Self::promote_to_stream`] permanently retires the socket from the store so no
///   future probe can contend with the established `UdpReliableStream` reader task.
#[derive(Debug)]
pub struct ClaimedVerifiedUdpPath {
    state: Arc<Mutex<VerifiedUdpPathsState>>,
    path: Option<VerifiedUdpPath>,
    promoted: bool,
}

impl ClaimedVerifiedUdpPath {
    pub fn path(&self) -> &VerifiedUdpPath {
        self.path
            .as_ref()
            .expect("ClaimedVerifiedUdpPath always holds path until promoted")
    }

    pub fn path_mut(&mut self) -> &mut VerifiedUdpPath {
        self.path
            .as_mut()
            .expect("ClaimedVerifiedUdpPath always holds path until promoted")
    }

    /// Permanently transfers ownership of the leased `UdpSocket` to an established
    /// `UdpReliableStream`, removing all entries referencing that socket from the store.
    pub fn promote_to_stream(mut self) -> VerifiedUdpPath {
        let path = self
            .path
            .take()
            .expect("ClaimedVerifiedUdpPath already promoted");
        self.promoted = true;
        if let Ok(mut g) = self.state.lock() {
            g.prune_dead();
            g.claimed_sockets.retain(|w| {
                w.upgrade()
                    .is_some_and(|a| !Arc::ptr_eq(&a, &path.local_socket))
            });
            if !g.is_socket_consumed(&path.local_socket) {
                g.consumed_sockets.push(Arc::downgrade(&path.local_socket));
            }
            g.entries
                .retain(|e| !Arc::ptr_eq(&e.local_socket, &path.local_socket));
        }
        path
    }
}

impl Drop for ClaimedVerifiedUdpPath {
    fn drop(&mut self) {
        if self.promoted {
            return;
        }
        if let Some(ref path) = self.path
            && let Ok(mut g) = self.state.lock()
        {
            g.claimed_sockets.retain(|w| {
                w.upgrade()
                    .is_some_and(|a| !Arc::ptr_eq(&a, &path.local_socket))
            });
        }
    }
}

#[derive(Default, Debug)]
struct VerifiedUdpPathsState {
    entries: Vec<VerifiedUdpPath>,
    /// Sockets currently exclusively leased by an in-flight handshake probe.
    claimed_sockets: Vec<Weak<UdpSocket>>,
    /// Sockets permanently promoted to an established stream.
    consumed_sockets: Vec<Weak<UdpSocket>>,
}

impl VerifiedUdpPathsState {
    fn prune_dead(&mut self) {
        self.claimed_sockets.retain(|w| w.strong_count() > 0);
        self.consumed_sockets.retain(|w| w.strong_count() > 0);
    }

    fn is_socket_claimed(&self, sock: &Arc<UdpSocket>) -> bool {
        self.claimed_sockets
            .iter()
            .any(|w| w.upgrade().is_some_and(|a| Arc::ptr_eq(&a, sock)))
    }

    fn is_socket_consumed(&self, sock: &Arc<UdpSocket>) -> bool {
        self.consumed_sockets
            .iter()
            .any(|w| w.upgrade().is_some_and(|a| Arc::ptr_eq(&a, sock)))
    }

    fn is_socket_available(&self, sock: &Arc<UdpSocket>) -> bool {
        !self.is_socket_claimed(sock) && !self.is_socket_consumed(sock)
    }

    fn find_best_available_idx(&self, peer: SocketAddr) -> Option<usize> {
        self.entries
            .iter()
            .rposition(|p| p.remote_addr == peer && self.is_socket_available(&p.local_socket))
            .or_else(|| {
                self.entries.iter().rposition(|p| {
                    p.sibling_addrs.contains(&peer) && self.is_socket_available(&p.local_socket)
                })
            })
            .or_else(|| {
                (!peer.ip().is_loopback())
                    .then(|| {
                        self.entries.iter().rposition(|p| {
                            p.remote_addr.ip() == peer.ip()
                                && self.is_socket_available(&p.local_socket)
                        })
                    })
                    .flatten()
            })
    }

    fn build_resolved(&self, base_idx: usize, peer: SocketAddr) -> VerifiedUdpPath {
        let mut resolved = self.entries[base_idx].clone();
        if resolved.remote_addr != peer && !resolved.sibling_addrs.contains(&resolved.remote_addr) {
            resolved.sibling_addrs.push(resolved.remote_addr);
        }
        resolved.remote_addr = peer;
        for (idx, other) in self.entries.iter().enumerate() {
            if idx != base_idx
                && Arc::ptr_eq(&other.local_socket, &resolved.local_socket)
                && other.remote_addr != peer
                && !resolved.sibling_addrs.contains(&other.remote_addr)
            {
                resolved.sibling_addrs.push(other.remote_addr);
            }
        }
        resolved.sibling_addrs.retain(|&sa| sa != peer);
        resolved
    }
}

/// Session-scoped store of hole-punched [`VerifiedUdpPath`] sockets (and optional `HostUdpMux`
/// pinholes) isolated to a single connection attempt, eliminating cross-session global-table
/// socket stealing while enforcing exclusive per-socket handshake leasing via
/// [`Self::try_claim_verified_path_for_peer`] so concurrent probes never compete on `recv_from()`.
type VerifiedMuxPathEntry = (SocketAddr, Arc<crate::udp_fast::HostUdpMux>, Option<u64>);

#[derive(Default)]
pub struct VerifiedUdpPathStore {
    paths: Arc<Mutex<VerifiedUdpPathsState>>,
    mux_paths: Mutex<Vec<VerifiedMuxPathEntry>>,
}

impl VerifiedUdpPathStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_single_path(path: VerifiedUdpPath) -> Self {
        let store = Self::new();
        store.insert_path(path);
        store
    }

    pub fn insert_path(&self, path: VerifiedUdpPath) {
        if let Ok(mut g) = self.paths.lock() {
            g.prune_dead();
            if g.is_socket_consumed(&path.local_socket) {
                return;
            }
            if let Some(existing) = g
                .entries
                .iter_mut()
                .find(|existing| existing.remote_addr == path.remote_addr)
            {
                if Arc::ptr_eq(&existing.local_socket, &path.local_socket) {
                    for sib in path.sibling_addrs {
                        if sib != existing.remote_addr && !existing.sibling_addrs.contains(&sib) {
                            existing.sibling_addrs.push(sib);
                        }
                    }
                    if existing.punch_token.is_none() {
                        existing.punch_token = path.punch_token;
                    }
                    if existing.peer_nat_stride.is_none() {
                        existing.peer_nat_stride = path.peer_nat_stride;
                    }
                }
                // Never silently overwrite an already-verified entry for the same `remote_addr`
                // with a different socket (e.g. `rx_abort_guard` vs `role1_birthday_guard` race).
                return;
            }
            if g.entries.len() >= 64 {
                if let Some(evict_idx) = g
                    .entries
                    .iter()
                    .position(|e| g.is_socket_available(&e.local_socket))
                {
                    g.entries.remove(evict_idx);
                } else {
                    g.entries.remove(0);
                }
            }
            g.entries.push(path);
        }
    }

    pub fn insert_mux_path(
        &self,
        remote_addr: SocketAddr,
        mux: Arc<crate::udp_fast::HostUdpMux>,
        punch_token: Option<u64>,
    ) {
        if let Ok(mut g) = self.mux_paths.lock() {
            g.retain(|(sa, _, _)| *sa != remote_addr);
            if g.len() >= 32 {
                g.remove(0);
            }
            g.push((remote_addr, mux, punch_token));
        }
    }

    pub fn resolve_mux_for_peer(
        &self,
        peer: SocketAddr,
    ) -> Option<(Arc<crate::udp_fast::HostUdpMux>, Option<u64>)> {
        let g = self.mux_paths.lock().ok()?;
        if let Some((_, mux, tok)) = g.iter().rev().find(|(sa, _, _)| *sa == peer) {
            return Some((Arc::clone(mux), *tok));
        }
        if !peer.ip().is_loopback()
            && let Some((_, mux, tok)) = g.iter().rev().find(|(sa, _, _)| sa.ip() == peer.ip())
        {
            return Some((Arc::clone(mux), *tok));
        }
        None
    }

    /// Exclusively leases an available [`VerifiedUdpPath`] matching `peer` (exact match, sibling
    /// match, or non-loopback IP match), aggregating all sibling targets that share the same
    /// underlying punched `Arc<UdpSocket>` so one sole reader probes all of them without
    /// concurrent `recv_from()` packet-stealing.
    pub fn try_claim_verified_path_for_peer(
        &self,
        peer: SocketAddr,
    ) -> Option<ClaimedVerifiedUdpPath> {
        let mut g = self.paths.lock().ok()?;
        g.prune_dead();
        let base_idx = g.find_best_available_idx(peer)?;
        let resolved = g.build_resolved(base_idx, peer);
        g.claimed_sockets.push(Arc::downgrade(&resolved.local_socket));
        Some(ClaimedVerifiedUdpPath {
            state: Arc::clone(&self.paths),
            path: Some(resolved),
            promoted: false,
        })
    }

    /// Non-claiming peek for an available [`VerifiedUdpPath`] matching `peer`. Returns `None` if
    /// all matching sockets are currently leased or promoted to an active stream.
    pub fn resolve_verified_path_for_peer(&self, peer: SocketAddr) -> Option<VerifiedUdpPath> {
        let mut g = self.paths.lock().ok()?;
        g.prune_dead();
        let base_idx = g.find_best_available_idx(peer)?;
        Some(g.build_resolved(base_idx, peer))
    }
}

/// Collects and classifies all dialable local host/controller candidates from `snap`, router
/// port mappings (`mapped_wan_addrs`), manual/DDNS WAN addresses (`manual_wan_addrs`), and
/// verified STUN UDP endpoints (`verified_stun_udp_addrs`), strictly excluding `mirage_addrs`,
/// `ForwardProxyTun`, `LocalVirtualBridge`, Fake-IPs, and unmapped public TCP ports.
#[allow(clippy::too_many_arguments)]
pub fn gather_local_candidates(
    snap: &NetworkSnapshot,
    tcp_port: u16,
    udp_port: u16,
    allow_udp: bool,
    allow_ipv6: bool,
    mapped_wan_addrs: &[String],
    manual_wan_addrs: &[String],
    verified_stun_udp_addrs: &[String],
    mirage_addrs: &[SocketAddr],
) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    let mut v6_per_64: HashMap<u64, usize> = HashMap::new();
    let mirage_ips: Vec<IpAddr> = mirage_addrs.iter().map(|sa| sa.ip()).collect();

    let mut push_dedup = |cand: Candidate| {
        if cand.addr.port() == 0
            || cand.addr.ip().is_unspecified()
            || cand.addr.ip().is_multicast()
            || is_fake_proxy_ip(cand.addr.ip())
            || !cand.route_class.is_dialable_p2p()
        {
            return;
        }
        if mirage_addrs.contains(&cand.addr) || mirage_ips.contains(&cand.addr.ip()) {
            return;
        }
        if cand.addr.is_ipv6() && !allow_ipv6 {
            return;
        }
        if cand.proto == P2pCandidateProtocolWire::Udp && !allow_udp {
            return;
        }
        if out
            .iter()
            .any(|c| c.proto == cand.proto && c.addr == cand.addr)
        {
            return;
        }
        out.push(cand);
    };

    // 1. Tier 0: Verified STUN `srflx` & stride-predicted WAN UDP endpoints.
    for (idx, raw) in verified_stun_udp_addrs.iter().enumerate() {
        let trimmed = raw.trim();
        let body = trimmed.strip_prefix("udp://").unwrap_or(trimmed);
        let Ok(sa) = body.parse::<SocketAddr>() else {
            continue;
        };
        if sa.port() < 1024 {
            continue;
        }
        let origin = if idx == 0 {
            P2pCandidateOriginWire::StunSrflx
        } else {
            P2pCandidateOriginWire::StridePredicted
        };
        let prio = 1000u16.saturating_sub((idx as u16).saturating_mul(10));
        push_dedup(Candidate {
            addr: sa,
            proto: P2pCandidateProtocolWire::Udp,
            route_class: P2pRouteClassWire::PhysicalWan,
            origin,
            prefix_len: if sa.is_ipv6() { 64 } else { 32 },
            priority: prio,
            gw_hash32: None,
        });
    }

    // 2. Tier 1: Router UPnP / PCP / NAT-PMP & manual DDNS port-mapped WAN endpoints (UDP & TCP).
    for (idx, raw) in mapped_wan_addrs
        .iter()
        .chain(manual_wan_addrs.iter())
        .enumerate()
    {
        let trimmed = raw.trim();
        let is_udp = trimmed.starts_with("udp://");
        let body = trimmed
            .strip_prefix("udp://")
            .or_else(|| trimmed.strip_prefix("tcp://"))
            .unwrap_or(trimmed);
        let Ok(sa) = body.parse::<SocketAddr>() else {
            continue;
        };
        if sa.port() < 1024 {
            continue;
        }
        let prio = 900u16.saturating_sub((idx as u16).saturating_mul(5));
        push_dedup(Candidate {
            addr: sa,
            proto: if is_udp {
                P2pCandidateProtocolWire::Udp
            } else {
                P2pCandidateProtocolWire::Tcp
            },
            route_class: P2pRouteClassWire::PhysicalWan,
            origin: P2pCandidateOriginWire::PortMapped,
            prefix_len: if sa.is_ipv6() { 64 } else { 32 },
            priority: prio,
            gw_hash32: None,
        });
    }

    // 3. Tier 2 / 3 / 4: Snapshot-classified local interfaces (Global IPv6, SD-WAN Overlay, Physical LAN).
    for nic in &snap.interfaces {
        if nic.addr.is_loopback() || is_fake_proxy_ip(nic.addr) {
            continue;
        }
        let (route_class, gw_hash32, base_prio): (P2pRouteClassWire, Option<u32>, u16) =
            match nic.class {
                InterfaceClass::ForwardProxyTun | InterfaceClass::LocalVirtualBridge => continue,
                InterfaceClass::SdWanOverlay => (P2pRouteClassWire::SdWanOverlay, None, 720u16),
                InterfaceClass::PhysicalLan => match nic.addr {
                    IpAddr::V4(v4) => {
                        if crate::ws::is_public_unicast_ipv4(v4) {
                            (P2pRouteClassWire::PhysicalWan, None, 820u16)
                        } else {
                            (
                                P2pRouteClassWire::PhysicalLan,
                                snap.primary_lan_gw_hash32,
                                650u16,
                            )
                        }
                    }
                    IpAddr::V6(v6) => {
                        if v6.is_unicast_link_local() || !nic.is_permanent_ipv6 {
                            continue;
                        }
                        if crate::discovery::is_global_unicast_ipv6(v6) {
                            let o = v6.octets();
                            let pfx64 = u64::from_be_bytes([
                                o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7],
                            ]);
                            let count = v6_per_64.entry(pfx64).or_insert(0);
                            if *count >= 2 {
                                continue;
                            }
                            *count += 1;
                            (P2pRouteClassWire::PhysicalWan, None, 800u16)
                        } else if crate::discovery::is_overlay_ula_ipv6(v6) {
                            (P2pRouteClassWire::SdWanOverlay, None, 710u16)
                        } else {
                            continue;
                        }
                    }
                },
            };

        if allow_udp && udp_port >= 1024 {
            push_dedup(Candidate {
                addr: SocketAddr::new(nic.addr, udp_port),
                proto: P2pCandidateProtocolWire::Udp,
                route_class,
                origin: P2pCandidateOriginWire::HostInterface,
                prefix_len: nic.prefix_len,
                priority: base_prio.saturating_add(5),
                gw_hash32,
            });
        }
        if tcp_port >= 1024 {
            push_dedup(Candidate {
                addr: SocketAddr::new(nic.addr, tcp_port),
                proto: P2pCandidateProtocolWire::Tcp,
                route_class,
                origin: P2pCandidateOriginWire::HostInterface,
                prefix_len: nic.prefix_len,
                priority: base_prio,
                gw_hash32,
            });
        }
    }

    out.sort_by(|a, b| {
        let wa = a.to_wire_meta();
        let wb = b.to_wire_meta();
        wa.anti_truncation_tier()
            .cmp(&wb.anti_truncation_tier())
            .then_with(|| b.priority.cmp(&a.priority))
    });
    out
}

/// Builds a budget-clamped (`<= 1,200` bytes) [`P2pIceEnvelopeV2`] from local topology, NAT report,
/// and typed [`Candidate`] list.
pub fn build_ice_envelope_v2(
    snap: &NetworkSnapshot,
    punch_token: Option<u64>,
    nat_behavior: NatBehaviorKind,
    nat_stride: i16,
    hairpin: HairpinSupport,
    candidates: &[Candidate],
) -> P2pIceEnvelopeV2 {
    let has_sdwan_overlay = snap.has_sdwan_overlay
        || snap
            .interfaces
            .iter()
            .any(|n| n.class == InterfaceClass::SdWanOverlay);
    let stride_opt =
        (nat_stride != 0 && nat_stride.unsigned_abs() <= 64).then_some(nat_stride);
    let hairpin_opt = (hairpin != HairpinSupport::Unknown).then(|| hairpin.as_wire_str().to_owned());

    let raw = P2pIceEnvelopeV2 {
        v: 2,
        epoch: snap.epoch,
        punch_token: punch_token.filter(|&t| t != 0),
        lan_gw_hash32: snap.primary_lan_gw_hash32,
        nat: P2pNatSummaryV2 {
            nat_kind: nat_behavior.as_wire_str().to_owned(),
            stride: stride_opt,
            hairpin: hairpin_opt,
            has_proxy_tun: snap.has_forward_proxy_tun,
            has_sdwan_overlay,
        },
        cands: candidates
            .iter()
            .map(|c| {
                let mut meta = c.to_wire_meta();
                if meta.gw_hash32 == snap.primary_lan_gw_hash32 {
                    meta.gw_hash32 = None;
                }
                meta
            })
            .collect(),
    };
    raw.normalized_within_budget()
}

/// Produces a legacy signaling address array (`host_addrs` / `controller_addrs`, capped at
/// `max_items`) where scarce WAN STUN UDP & UPnP candidates from `envelope` and `full_candidates`
/// ALWAYS precede dozens of LAN / virtual interface addresses, merging any extra `fallback_addrs`
/// afterwards while filtering Fake-IPs and `:0` ports.
pub fn prioritize_and_merge_signaling_addrs(
    envelope: &P2pIceEnvelopeV2,
    full_candidates: &[Candidate],
    fallback_addrs: &[String],
    max_items: usize,
) -> Vec<String> {
    if max_items == 0 {
        return Vec::new();
    }
    let mut out = envelope.prioritized_legacy_addrs(max_items);
    for cand in full_candidates {
        if out.len() >= max_items {
            return out;
        }
        if !cand.route_class.is_dialable_p2p() {
            continue;
        }
        if let Some(s) = cand.to_legacy_addr_string()
            && !out.contains(&s)
        {
            out.push(s);
        }
    }
    if out.len() >= max_items {
        return out;
    }

    // Partition fallback strings so `udp://` public WAN endpoints still precede private LAN entries
    // even if `fallback_addrs` was assembled in legacy LAN-first order.
    let mut wan_udp_fallbacks = Vec::new();
    let mut other_fallbacks = Vec::new();
    for raw in fallback_addrs {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.ends_with(":0") {
            continue;
        }
        let is_udp = trimmed.starts_with("udp://");
        let body = trimmed.strip_prefix("udp://").unwrap_or(trimmed);
        if let Ok(sa) = body.parse::<SocketAddr>() {
            if sa.port() == 0 || is_fake_proxy_ip(sa.ip()) {
                continue;
            }
            let is_pub = match sa.ip() {
                IpAddr::V4(v4) => crate::ws::is_public_unicast_ipv4(v4),
                IpAddr::V6(v6) => crate::discovery::is_global_unicast_ipv6(v6),
            };
            if is_udp && is_pub {
                wan_udp_fallbacks.push(trimmed.to_owned());
            } else {
                other_fallbacks.push(trimmed.to_owned());
            }
        }
    }

    for item in wan_udp_fallbacks.into_iter().chain(other_fallbacks) {
        if out.len() >= max_items {
            break;
        }
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// Collects up to 8 dialable local LAN and optional SD-WAN overlay `ip:port` endpoints from the
/// active [`super::env::NetworkEnvManager`] snapshot for `LanDiscoveryBeacon.candidate_addrs` and
/// `Welcome.candidate_addrs` (excluding `ForwardProxyTun`, `LocalVirtualBridge`, loopback, and Fake-IPs).
pub fn collect_local_beacon_candidate_addrs(krp_port: u16, allow_overlay: bool) -> Vec<String> {
    if krp_port == 0 {
        return Vec::new();
    }
    let snap = super::env::NetworkEnvManager::global().current_snapshot();
    let cands = gather_local_candidates(
        &snap,
        krp_port,
        0,
        false,
        true,
        &[],
        &[],
        &[],
        &[],
    );
    let mut out = Vec::with_capacity(8);
    for cand in cands {
        if cand.proto != P2pCandidateProtocolWire::Tcp {
            continue;
        }
        if !allow_overlay && cand.route_class == P2pRouteClassWire::SdWanOverlay {
            continue;
        }
        let s = cand.addr.to_string();
        if !out.contains(&s) {
            out.push(s);
            if out.len() >= 8 {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::topology::{TopologyInterface, TopologyRoute};
    use super::*;

    #[test]
    fn anti_truncation_preserves_stun_and_upnp_ahead_of_24_virtual_and_lan_nics() {
        let mut ifaces = Vec::new();
        // 12 LocalVirtualBridge (Docker/VMware/WSL) + 1 ForwardProxyTun + 12 PhysicalLan NICs
        for i in 0..12u8 {
            ifaces.push(TopologyInterface {
                nic_id: 100 + u32::from(i),
                if_index: Some(100 + u32::from(i)),
                name: format!("br-docker{i}"),
                class: InterfaceClass::LocalVirtualBridge,
                addr: IpAddr::V4(std::net::Ipv4Addr::new(172, 17 + i, 0, 1)),
                prefix_len: 16,
                gateway: None,
                is_cellular: false,
                is_point_to_point: false,
                is_default_route: false,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1500),
            });
            ifaces.push(TopologyInterface {
                nic_id: 10 + u32::from(i),
                if_index: Some(10 + u32::from(i)),
                name: format!("eth{i}"),
                class: InterfaceClass::PhysicalLan,
                addr: IpAddr::V4(std::net::Ipv4Addr::new(192, 168, i, 50)),
                prefix_len: 24,
                gateway: Some(IpAddr::V4(std::net::Ipv4Addr::new(192, 168, i, 1))),
                is_cellular: false,
                is_point_to_point: false,
                is_default_route: i == 0,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1500),
            });
        }
        ifaces.push(TopologyInterface {
            nic_id: 99,
            if_index: Some(99),
            name: "utun9".into(),
            class: InterfaceClass::ForwardProxyTun,
            addr: IpAddr::V4(std::net::Ipv4Addr::new(198, 18, 0, 1)),
            prefix_len: 15,
            gateway: None,
            is_cellular: false,
            is_point_to_point: true,
            is_default_route: true,
            is_permanent_ipv6: false,
            android_net_handle: None,
            mtu: Some(1500),
        });
        ifaces.push(TopologyInterface {
            nic_id: 50,
            if_index: Some(50),
            name: "radmin0".into(),
            class: InterfaceClass::SdWanOverlay,
            addr: IpAddr::V4(std::net::Ipv4Addr::new(26, 44, 55, 66)),
            prefix_len: 8,
            gateway: None,
            is_cellular: false,
            is_point_to_point: false,
            is_default_route: false,
            is_permanent_ipv6: false,
            android_net_handle: None,
            mtu: Some(1400),
        });

        let snap = NetworkSnapshot {
            epoch: 7,
            fingerprint: 0x1122_3344,
            interfaces: ifaces,
            routes: Vec::<TopologyRoute>::new(),
            has_forward_proxy_tun: true,
            has_sdwan_overlay: true,
            primary_lan_gw_hash32: Some(0xABCD_1234),
        };

        let mirage_exit: SocketAddr = "45.76.99.88:51234".parse().unwrap();
        let cands = gather_local_candidates(
            &snap,
            17582,
            17582,
            true,
            true,
            &["203.0.113.77:27582".into()],
            &[],
            &[
                "udp://203.0.113.77:43210".into(),
                "udp://203.0.113.77:43212".into(),
                format!("udp://{mirage_exit}"),
            ],
            &[mirage_exit],
        );

        // Mirage exit, ForwardProxyTun 198.18.x, and all 12 Docker bridges MUST be stripped.
        assert!(
            cands.iter().all(|c| c.addr.ip() != mirage_exit.ip()
                && !is_fake_proxy_ip(c.addr.ip())
                && c.route_class.is_dialable_p2p()),
            "mirage, Fake-IP, and virtual bridges must never enter dialable candidates"
        );
        // No bogus bare TCP candidate on STUN IP:17582 (only mapped port 27582 is allowed as TCP).
        assert!(
            !cands.iter().any(|c| {
                c.proto == P2pCandidateProtocolWire::Tcp
                    && c.addr == "203.0.113.77:17582".parse::<SocketAddr>().unwrap()
            }),
            "must never fabricate unmapped bare TCP candidate from UDP STUN IP"
        );

        let env = build_ice_envelope_v2(
            &snap,
            Some(0xCAFE_1234),
            NatBehaviorKind::SymmetricEasyInc,
            2,
            HairpinSupport::Unsupported,
            &cands,
        );
        let mut bag = kuku_proto::KrpExtBag::new();
        let encoded_len = env.encode_into_ext_bag(&mut bag).expect("fits in <=1200B");
        assert!(encoded_len <= kuku_proto::MAX_P2P_ICE_ENVELOPE_V2_BYTES);

        let top16 = prioritize_and_merge_signaling_addrs(&env, &cands, &[], 16);
        assert_eq!(top16.len(), 16);
        assert_eq!(top16[0], "udp://203.0.113.77:43210");
        assert_eq!(top16[1], "udp://203.0.113.77:43212");
        assert_eq!(top16[2], "203.0.113.77:27582");
        assert!(
            top16.iter().any(|s| s.contains("26.44.55.66:17582")),
            "Radmin 26/8 SD-WAN overlay must survive .take(16) ahead of excess LAN NICs"
        );
    }
}
