//! Four-class route-table-driven network interface topology classifier (`p2p::topology`).
//!
//! Replaces binary `is_any_tun_adapter_active() -> bool` heuristics and hardcoded `/24` subnet
//! assumptions with an explicit 4-class model backed by OS interface masks and routing tables:
//! 1. [`InterfaceClass::PhysicalLan`]: Ethernet, Wi-Fi, USB-LAN, and Cellular interfaces with real
//!    `prefix_len` (`/16`, `/20`, `/22`, `/24`, `/64`) and same-subnet gateway matching.
//! 2. [`InterfaceClass::SdWanOverlay`]: Tailscale (`100.64/10`, `fd7a:115c::/32`), EasyTier,
//!    ZeroTier, WireGuard, Radmin (`26.0.0.0/8`), NetBird, and split-route corporate VPNs
//!    (Sangfor aTrust / EasyConnect). Targets matching specific overlay subnets or routes ALWAYS
//!    route via the virtual interface and NEVER get bypassed onto physical Wi-Fi.
//! 3. [`InterfaceClass::ForwardProxyTun`]: Default-route-hijacking (`0.0.0.0/0` or
//!    `0.0.0.0/1` + `128.0.0.0/1`) or Fake-IP (`198.18.0.0/15`, `fdfe:dcba::/32`, `172.19.0.0/16`
//!    virtual TUN) proxy adapters (Clash / Mihomo / sing-box / Surge / Shadowrocket / v2rayNG).
//! 4. [`InterfaceClass::LocalVirtualBridge`]: WSL2, Docker (`docker0` / `br-*`), Podman, VMware
//!    (`vmnet*`), VirtualBox (`vboxnet*`), and Hyper-V local bridges.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;

use kuku_proto::{P2pRouteClassWire, ip_in_same_cidr};

/// Four-way classification of a local network interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InterfaceClass {
    PhysicalLan,
    SdWanOverlay,
    ForwardProxyTun,
    LocalVirtualBridge,
}

impl InterfaceClass {
    #[inline]
    pub fn to_wire_route_class(self) -> P2pRouteClassWire {
        match self {
            Self::PhysicalLan => P2pRouteClassWire::PhysicalLan,
            Self::SdWanOverlay => P2pRouteClassWire::SdWanOverlay,
            Self::ForwardProxyTun => P2pRouteClassWire::ForwardProxyTun,
            Self::LocalVirtualBridge => P2pRouteClassWire::LocalVirtualBridge,
        }
    }
}

/// Normalized local interface address & subnet record inside a [`NetworkSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyInterface {
    pub nic_id: u32,
    pub if_index: Option<u32>,
    pub name: String,
    pub class: InterfaceClass,
    pub addr: IpAddr,
    pub prefix_len: u8,
    pub gateway: Option<IpAddr>,
    pub is_cellular: bool,
    pub is_point_to_point: bool,
    pub is_default_route: bool,
    pub is_permanent_ipv6: bool,
    pub android_net_handle: Option<u64>,
    pub mtu: Option<u16>,
}

/// Normalized OS routing table entry inside a [`NetworkSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyRoute {
    pub dst_network: IpAddr,
    pub prefix_len: u8,
    pub if_index: Option<u32>,
    pub if_name: String,
    pub gateway: Option<IpAddr>,
    pub metric: u32,
    pub is_default_hijack: bool,
}

/// Deterministic egress route decision for an outbound target `IpAddr`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetRouteDecision {
    /// Target sits directly on a local physical LAN subnet (`prefix_len` exact match).
    DirectPhysicalLan {
        local_ip: IpAddr,
        if_index: Option<u32>,
        prefix_len: u8,
        android_net_handle: Option<u64>,
    },
    /// Target belongs to an SD-WAN / corporate VPN overlay route (`100.64/10`, `26/8`, `/32`
    /// EasyTier/WireGuard, `fd7a:115c::/32`, or a specific OS route pointing to an overlay NIC).
    /// Must NEVER be bypassed onto physical Wi-Fi/Ethernet.
    SdWanOverlay {
        local_ip: Option<IpAddr>,
        if_index: Option<u32>,
        android_net_handle: Option<u64>,
    },
    /// Target sits on a local container/VM virtual bridge (`docker0`, `vmnet*`, `vboxnet*`).
    LocalBridge {
        local_ip: IpAddr,
        if_index: Option<u32>,
    },
    /// A [`InterfaceClass::ForwardProxyTun`] is hijacking the default route and the target is a
    /// non-overlay WAN or L3-routed campus address that should bind directly to physical egress.
    PhysicalWanBypass {
        local_ip: IpAddr,
        if_index: Option<u32>,
        android_net_handle: Option<u64>,
    },
    /// Standard OS routing table decision (no default-hijack proxy TUN active, or Fake-IP target).
    OsDefault,
}

impl TargetRouteDecision {
    /// Returns `true` when this target belongs to an SD-WAN / corporate VPN overlay and must NOT
    /// be pinned to a physical Wi-Fi/Ethernet interface.
    #[inline]
    pub fn is_sdwan_overlay(&self) -> bool {
        matches!(self, Self::SdWanOverlay { .. })
    }
}

/// Immutable, single-epoch network topology snapshot shared across all P2P subsystems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkSnapshot {
    pub epoch: u64,
    pub fingerprint: u64,
    pub interfaces: Vec<TopologyInterface>,
    pub routes: Vec<TopologyRoute>,
    pub has_forward_proxy_tun: bool,
    pub has_sdwan_overlay: bool,
    pub primary_lan_gw_hash32: Option<u32>,
}

impl Default for NetworkSnapshot {
    fn default() -> Self {
        Self {
            epoch: 1,
            fingerprint: 0,
            interfaces: Vec::new(),
            routes: Vec::new(),
            has_forward_proxy_tun: false,
            has_sdwan_overlay: false,
            primary_lan_gw_hash32: None,
        }
    }
}

impl NetworkSnapshot {
    /// Decides how outbound TCP/UDP sockets to `target_ip` should be bound/routed.
    pub fn decide_target_route(&self, target_ip: IpAddr) -> TargetRouteDecision {
        let target_ip = target_ip.to_canonical();
        if target_ip.is_loopback() || target_ip.is_unspecified() || is_fake_proxy_ip(target_ip) {
            return TargetRouteDecision::OsDefault;
        }

        // 1. Exact physical LAN subnet match across ALL active physical NICs (preserving /16, /20, /22, dual /24).
        let mut best_phys_lan: Option<(&TopologyInterface, u8)> = None;
        for nic in &self.interfaces {
            if nic.class != InterfaceClass::PhysicalLan || nic.is_cellular {
                continue;
            }
            if nic.addr.is_ipv4() != target_ip.is_ipv4() {
                continue;
            }
            let min_pfx = if target_ip.is_ipv4() { 8 } else { 48 };
            if nic.prefix_len >= min_pfx && ip_in_same_cidr(nic.addr, target_ip, nic.prefix_len) {
                let take = match best_phys_lan {
                    None => true,
                    Some((prev, prev_pfx)) => {
                        nic.prefix_len > prev_pfx
                            || (nic.prefix_len == prev_pfx
                                && nic.is_default_route
                                && !prev.is_default_route)
                    }
                };
                if take {
                    best_phys_lan = Some((nic, nic.prefix_len));
                }
            }
        }
        if let Some((nic, pfx)) = best_phys_lan {
            return TargetRouteDecision::DirectPhysicalLan {
                local_ip: nic.addr,
                if_index: nic.if_index,
                prefix_len: pfx,
                android_net_handle: nic.android_net_handle,
            };
        }

        // 2. Local container / VM bridge subnet match (`docker0`, `vmnet*`, `vboxnet*`).
        for nic in &self.interfaces {
            if nic.class == InterfaceClass::LocalVirtualBridge
                && nic.addr.is_ipv4() == target_ip.is_ipv4()
                && nic.prefix_len >= 8
                && ip_in_same_cidr(nic.addr, target_ip, nic.prefix_len)
            {
                return TargetRouteDecision::LocalBridge {
                    local_ip: nic.addr,
                    if_index: nic.if_index,
                };
            }
        }

        // 3. Specific OS route pointing to an `SdWanOverlay` interface (covers EasyTier / WireGuard `/32`
        //    interfaces with `/16`, `/24`, or `/32` peer routes across third-octet boundaries!).
        let mut best_overlay_route: Option<(&TopologyRoute, Option<&TopologyInterface>)> = None;
        for route in &self.routes {
            if route.is_default_hijack
                || route.prefix_len <= 1
                || route.dst_network.is_ipv4() != target_ip.is_ipv4()
                || !ip_in_same_cidr(route.dst_network, target_ip, route.prefix_len)
            {
                continue;
            }
            let matched_nic = self.interfaces.iter().find(|n| {
                n.addr.is_ipv4() == target_ip.is_ipv4()
                    && ((route.if_index.is_some() && n.if_index == route.if_index)
                        || (!route.if_name.is_empty() && n.name == route.if_name))
            });
            let is_overlay_route = matched_nic
                .is_some_and(|n| n.class == InterfaceClass::SdWanOverlay)
                || is_explicit_sdwan_iface_name(&route.if_name);
            if is_overlay_route
                && best_overlay_route
                    .as_ref()
                    .is_none_or(|(prev_r, _)| route.prefix_len > prev_r.prefix_len)
            {
                best_overlay_route = Some((route, matched_nic));
            }
        }
        if let Some((route, matched_nic)) = best_overlay_route {
            return TargetRouteDecision::SdWanOverlay {
                local_ip: matched_nic.map(|n| n.addr),
                if_index: matched_nic.and_then(|n| n.if_index).or(route.if_index),
                android_net_handle: matched_nic.and_then(|n| n.android_net_handle),
            };
        }

        // 4. Direct `SdWanOverlay` interface subnet match OR well-known overlay IP pools
        //    (Tailscale `100.64.0.0/10`, `fd7a:115c::/32`, Radmin VPN `26.0.0.0/8`).
        for nic in &self.interfaces {
            if nic.class != InterfaceClass::SdWanOverlay
                || nic.addr.is_ipv4() != target_ip.is_ipv4()
            {
                continue;
            }
            let eff_pfx = effective_overlay_match_prefix(nic.addr, nic.prefix_len, nic.is_point_to_point);
            if eff_pfx >= 8 && ip_in_same_cidr(nic.addr, target_ip, eff_pfx) {
                return TargetRouteDecision::SdWanOverlay {
                    local_ip: Some(nic.addr),
                    if_index: nic.if_index,
                    android_net_handle: nic.android_net_handle,
                };
            }
        }
        if is_well_known_overlay_ip(target_ip) {
            let matching_fam_overlay = self.interfaces.iter().find(|n| {
                n.class == InterfaceClass::SdWanOverlay && n.addr.is_ipv4() == target_ip.is_ipv4()
            });
            return TargetRouteDecision::SdWanOverlay {
                local_ip: matching_fam_overlay.map(|n| n.addr),
                if_index: matching_fam_overlay.and_then(|n| n.if_index),
                android_net_handle: matching_fam_overlay.and_then(|n| n.android_net_handle),
            };
        }

        // 5. Physical WAN / L3-campus bypass ONLY when a `ForwardProxyTun` is hijacking default routing!
        if self.has_forward_proxy_tun {
            let target_is_private_v4 = matches!(target_ip, IpAddr::V4(v4) if v4.is_private());
            // Do not bypass into physical NIC if target is a proxy TUN's own internal address
            let is_local_proxy_tun_ip = self.interfaces.iter().any(|n| {
                n.class == InterfaceClass::ForwardProxyTun
                    && n.addr.is_ipv4() == target_ip.is_ipv4()
                    && ip_in_same_cidr(n.addr, target_ip, n.prefix_len.max(16))
            });
            if !is_local_proxy_tun_ip
                && let Some(phys) = self.primary_physical_egress_for(target_ip, !target_is_private_v4)
            {
                return TargetRouteDecision::PhysicalWanBypass {
                    local_ip: phys.addr,
                    if_index: phys.if_index,
                    android_net_handle: phys.android_net_handle,
                };
            }
        }

        TargetRouteDecision::OsDefault
    }

    /// Selects the primary physical egress interface matching `target`'s address family.
    /// When `allow_cellular` is `false` (for RFC1918 private LAN/campus targets), cellular WWAN
    /// interfaces are strictly excluded.
    pub fn primary_physical_egress_for(
        &self,
        target: IpAddr,
        allow_cellular: bool,
    ) -> Option<&TopologyInterface> {
        self.interfaces
            .iter()
            .filter(|n| {
                n.class == InterfaceClass::PhysicalLan
                    && n.addr.is_ipv4() == target.is_ipv4()
                    && (allow_cellular || !n.is_cellular)
                    && match n.addr {
                        IpAddr::V4(v4) => !v4.is_link_local(),
                        IpAddr::V6(v6) => crate::discovery::is_global_unicast_ipv6(v6),
                    }
            })
            .min_by_key(|n| {
                let def_rank = if n.is_default_route { 0u8 } else { 1u8 };
                let cell_rank = if n.is_cellular { 1u8 } else { 0u8 };
                let perm_v6_rank = if n.addr.is_ipv6() && !n.is_permanent_ipv6 {
                    1u8
                } else {
                    0u8
                };
                (cell_rank, def_rank, perm_v6_rank, n.nic_id)
            })
    }

    /// Finds the exact physical IPv4 interface residing on the same subnet as `gateway_v4` so
    /// dual-NIC UPnP / PCP / NAT-PMP requests never advertise the wrong NIC's `<NewInternalClient>`.
    pub fn matching_physical_v4_for_gateway(&self, gateway_v4: Ipv4Addr) -> Option<Ipv4Addr> {
        let gw_ip = IpAddr::V4(gateway_v4);
        self.interfaces
            .iter()
            .filter(|n| {
                n.class == InterfaceClass::PhysicalLan
                    && !n.is_cellular
                    && n.addr.is_ipv4()
                    && n.prefix_len >= 8
                    && ip_in_same_cidr(n.addr, gw_ip, n.prefix_len)
            })
            .max_by_key(|n| (n.prefix_len, n.is_default_route))
            .and_then(|n| match n.addr {
                IpAddr::V4(v4) => Some(v4),
                IpAddr::V6(_) => None,
            })
    }
}

/// Returns `true` if `ip` belongs to a Fake-IP transparent proxy pool (`198.18.0.0/15`,
/// `fc00::/16` Clash Fake-IPv6, or `fdfe:dcba::/32` sing-box Fake-IPv6).
#[inline]
pub fn is_fake_proxy_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 198 && (o[1] == 18 || o[1] == 19)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            (s[0] == 0xfc00 && s[1] == 0) || (s[0] == 0xfdfe && s[1] == 0xdcba)
        }
    }
}

/// Returns `true` if `ip` sits inside well-known SD-WAN overlay IP space (`100.64.0.0/10`
/// Tailscale/CGNAT mesh, `26.0.0.0/8` Radmin VPN, or `fd7a:115c::/32` Tailscale IPv6 ULA).
#[inline]
pub fn is_well_known_overlay_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            (o[0] == 100 && (64..=127).contains(&o[1])) || o[0] == 26
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c
        }
    }
}

/// Returns `true` if `name` explicitly identifies a local VM / container bridge (`docker0`,
/// `br-*`, `veth*`, `virbr*`, `vmnet*`, `vboxnet*`, `wsl*`, `vethernet*`, `awdl*`, `llw*`).
pub fn is_local_virtual_bridge_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    [
        "docker",
        "podman",
        "veth",
        "br-",
        "virbr",
        "lxdbr",
        "lxcbr",
        "incusbr",
        "cni",
        "flannel",
        "cali",
        "cilium",
        "vmnet",
        "vmenet",
        "vboxnet",
        "vbox",
        "vmware",
        "vethernet",
        "hyper-v",
        "wsl",
        "awdl",
        "llw",
        "anpi",
        "npcap",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

/// Returns `true` if `name` explicitly identifies an SD-WAN overlay or corporate split-tunnel VPN.
pub fn is_explicit_sdwan_iface_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    [
        "tailscale",
        "easytier",
        "et_",
        "et-",
        "zerotier",
        "zt",
        "wireguard",
        "wg",
        "radmin",
        "hamachi",
        "netbird",
        "wt0",
        "nebula",
        "sangfor",
        "trusttun",
        "atrust",
    ]
    .iter()
    .any(|k| lower.starts_with(k) || lower.contains(k))
}

/// Returns `true` if `name` explicitly identifies a forward-proxy TUN adapter.
pub fn is_explicit_forward_proxy_tun_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    [
        "clash",
        "mihomo",
        "sing-tun",
        "singtun",
        "singbox",
        "sing-box",
        "nekobox",
        "nekoray",
        "hiddify",
        "karing",
        "surfboard",
        "sstap",
        "netch",
        "tun2socks",
        "flclash",
        "verge",
        "v2ray",
        "xray",
        "hysteria",
        "shadowsocks",
        "outline",
        "surge",
        "shadowrocket",
        "quantumult",
        "loon",
        "stash",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

/// Classifies an interface given its OS metadata and whether the OS routing table routes default
/// global traffic (`0.0.0.0/0` or `0.0.0.0/1` + `128.0.0.0/1`) through it.
pub fn classify_interface_entry(
    name: &str,
    addr: IpAddr,
    _prefix_len: u8,
    is_point_to_point: bool,
    is_virtual_hint: bool,
    owns_default_hijack_route: bool,
    has_specific_non_default_route: bool,
) -> InterfaceClass {
    if is_fake_proxy_ip(addr) || is_explicit_forward_proxy_tun_name(name) {
        return InterfaceClass::ForwardProxyTun;
    }
    if is_local_virtual_bridge_name(name) {
        return InterfaceClass::LocalVirtualBridge;
    }
    if is_explicit_sdwan_iface_name(name) || is_well_known_overlay_ip(addr) {
        // Note: if an explicit VPN adapter hijacks the entire default route (`0.0.0.0/1` + `128.0.0.0/1`)
        // without well-known overlay IPs, treat default-hijack TUNs as `ForwardProxyTun` unless the
        // address itself is an SD-WAN overlay pool (`100.64/10`, `26/8`, `fd7a:115c::/32`).
        if owns_default_hijack_route && !is_well_known_overlay_ip(addr) {
            return InterfaceClass::ForwardProxyTun;
        }
        return InterfaceClass::SdWanOverlay;
    }

    let lower = name.trim().to_ascii_lowercase();
    let generic_tun_name = lower.starts_with("utun")
        || lower.starts_with("tun")
        || lower.starts_with("tap")
        || lower.starts_with("ipsec")
        || lower.starts_with("ppp")
        || lower.contains("wintun");

    if generic_tun_name || is_point_to_point || is_virtual_hint {
        // Clash/Mihomo/sing-box default virtual IPv4 pool `172.19.0.0/16`
        if let IpAddr::V4(v4) = addr
            && v4.octets()[0] == 172
            && v4.octets()[1] == 19
        {
            return InterfaceClass::ForwardProxyTun;
        }
        if owns_default_hijack_route {
            return InterfaceClass::ForwardProxyTun;
        }
        if has_specific_non_default_route || generic_tun_name || is_point_to_point {
            return InterfaceClass::SdWanOverlay;
        }
    }

    InterfaceClass::PhysicalLan
}

fn effective_overlay_match_prefix(addr: IpAddr, prefix_len: u8, is_p2p: bool) -> u8 {
    match addr {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            if o[0] == 100 && (64..=127).contains(&o[1]) && (prefix_len == 0 || prefix_len == 32) {
                10
            } else if o[0] == 26 && (prefix_len == 0 || prefix_len == 32) {
                8
            } else if is_p2p && v4.is_private() && prefix_len == 32 {
                // Point-to-point `/32` private overlay (EasyTier / WireGuard) without explicit route dump
                // falls back to `/24` same-segment match when no wider route entry was found in step 3.
                24
            } else if prefix_len == 0 {
                24
            } else {
                prefix_len.min(32)
            }
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            if s[0] == 0xfd7a && s[1] == 0x115c && (prefix_len == 0 || prefix_len == 128) {
                48
            } else if prefix_len == 0 {
                64
            } else {
                prefix_len.min(128)
            }
        }
    }
}

/// Computes a process-consistent, non-Zero salted 32-bit FNV-1a hash over a physical LAN gateway IP
/// and its subnet prefix so two peers on the same Wi-Fi/router recognize `SameLan` without leaking
/// raw RFC1918 gateway IPs into signaling metadata.
pub fn compute_lan_gateway_hash32(gateway: IpAddr, subnet_ip: IpAddr, prefix_len: u8) -> u32 {
    static DOMAIN_SALT: &[u8] = b"kuku-p2p-lan-gw-v2:";
    let _ = OnceLock::<()>::new();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in DOMAIN_SALT {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    match gateway.to_canonical() {
        IpAddr::V4(v4) => {
            for &b in &v4.octets() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        IpAddr::V6(v6) => {
            for &b in &v6.octets() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    match subnet_ip.to_canonical() {
        IpAddr::V4(v4) => {
            let pfx = prefix_len.min(32);
            let mask = if pfx == 0 { 0 } else { u32::MAX << (32 - pfx) };
            let net = u32::from(v4) & mask;
            for &b in &net.to_be_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        IpAddr::V6(v6) => {
            let pfx = prefix_len.min(128);
            let mask = if pfx == 0 {
                0
            } else {
                u128::MAX << (128 - pfx)
            };
            let net = u128::from(v6) & mask;
            for &b in &net.to_be_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    let folded = ((h >> 32) as u32) ^ (h as u32);
    if folded == 0 { 0x4B55_4B55 } else { folded }
}

/// Computes a deterministic 64-bit fingerprint over sorted interfaces & routes so `epoch` advances
/// whenever any NIC, subnet prefix, TUN hijack state, or SD-WAN route changes.
pub fn compute_topology_fingerprint(
    interfaces: &[TopologyInterface],
    routes: &[TopologyRoute],
    has_forward_proxy_tun: bool,
    has_sdwan_overlay: bool,
) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix_bytes = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix_bytes(&[u8::from(has_forward_proxy_tun), u8::from(has_sdwan_overlay)]);
    for nic in interfaces {
        mix_bytes(nic.name.as_bytes());
        mix_bytes(&[nic.class as u8, nic.prefix_len, u8::from(nic.is_default_route)]);
        mix_bytes(nic.addr.to_string().as_bytes());
        if let Some(nh) = nic.android_net_handle {
            mix_bytes(&nh.to_le_bytes());
        }
    }
    for r in routes {
        mix_bytes(r.if_name.as_bytes());
        mix_bytes(r.dst_network.to_string().as_bytes());
        mix_bytes(&[r.prefix_len, u8::from(r.is_default_hijack)]);
    }
    h
}

/// Collects a fresh [`NetworkSnapshot`] from the host operating system (merging `ConnectivityManager`
/// state on Android, `PF_ROUTE` + `getifaddrs` on macOS/iOS, `/proc/net/route` + `getifaddrs` on
/// Linux, and `GetAdaptersAddresses` + `GetIpForwardTable2` on Windows).
pub fn collect_os_network_snapshot(epoch: u64) -> NetworkSnapshot {
    let mut routes = collect_os_routes();
    let mut interfaces = Vec::new();

    // Merge Android ConnectivityManager routes & network handles first when available.
    let android_nets = super::android_net::current_android_networks();
    for anet in android_nets.iter() {
        let is_hijack_vpn = anet.is_default_route_hijack_vpn();
        for r in &anet.routes {
            routes.push(TopologyRoute {
                dst_network: r.ip,
                prefix_len: r.prefix_len,
                if_index: None,
                if_name: anet.if_name.clone(),
                gateway: anet.gateway,
                metric: if anet.is_not_vpn { 10 } else { 5 },
                is_default_hijack: is_hijack_vpn && r.prefix_len <= 1,
            });
        }
        let class = if anet.is_not_vpn {
            InterfaceClass::PhysicalLan
        } else if is_hijack_vpn {
            InterfaceClass::ForwardProxyTun
        } else {
            InterfaceClass::SdWanOverlay
        };
        for (idx, cidr) in anet.addrs.iter().enumerate() {
            if cidr.ip.is_loopback() || cidr.ip.is_unspecified() {
                continue;
            }
            let nic_id = ((anet.net_handle as u32) & 0x7FFF_FF00) | ((idx as u32) & 0xFF);
            interfaces.push(TopologyInterface {
                nic_id: nic_id.max(1),
                if_index: None,
                name: anet.if_name.clone(),
                class,
                addr: cidr.ip,
                prefix_len: cidr.prefix_len,
                gateway: anet.gateway,
                is_cellular: anet.transport == super::android_net::AndroidTransportKind::Cellular,
                is_point_to_point: !anet.is_not_vpn,
                is_default_route: anet.has_internet && anet.is_not_vpn,
                is_permanent_ipv6: cidr.ip.is_ipv6(),
                android_net_handle: Some(anet.net_handle),
                mtu: anet.mtu,
            });
        }
    }

    collect_platform_interfaces(&routes, &mut interfaces);

    // Deduplicate (name, addr) entries preferring ones carrying an `android_net_handle` or `if_index`.
    let mut deduped: Vec<TopologyInterface> = Vec::with_capacity(interfaces.len());
    for nic in interfaces {
        if let Some(existing) = deduped
            .iter_mut()
            .find(|e| e.addr == nic.addr && (e.name == nic.name || e.name.is_empty() || nic.name.is_empty()))
        {
            if existing.if_index.is_none() {
                existing.if_index = nic.if_index;
            }
            if existing.android_net_handle.is_none() {
                existing.android_net_handle = nic.android_net_handle;
            }
            if existing.gateway.is_none() {
                existing.gateway = nic.gateway;
            }
            continue;
        }
        deduped.push(nic);
    }
    deduped.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.addr.to_string().cmp(&b.addr.to_string()))
    });

    let ios_cfnet_proxy_fallback = {
        #[cfg(target_os = "ios")]
        {
            crate::discovery::is_any_tun_adapter_active()
                && !deduped
                    .iter()
                    .any(|n| n.class == InterfaceClass::SdWanOverlay)
        }
        #[cfg(not(target_os = "ios"))]
        {
            false
        }
    };
    let has_forward_proxy_tun = deduped
        .iter()
        .any(|n| n.class == InterfaceClass::ForwardProxyTun)
        || routes.iter().any(|r| r.is_default_hijack)
        || ios_cfnet_proxy_fallback;

    let has_sdwan_overlay = deduped
        .iter()
        .any(|n| n.class == InterfaceClass::SdWanOverlay)
        || routes
            .iter()
            .any(|r| !r.is_default_hijack && r.prefix_len > 1 && is_explicit_sdwan_iface_name(&r.if_name));

    let primary_lan_gw_hash32 = deduped
        .iter()
        .filter(|n| {
            n.class == InterfaceClass::PhysicalLan
                && !n.is_cellular
                && n.addr.is_ipv4()
                && n.gateway.is_some()
        })
        .min_by_key(|n| (!n.is_default_route, n.nic_id))
        .and_then(|n| {
            n.gateway
                .map(|gw| compute_lan_gateway_hash32(gw, n.addr, n.prefix_len))
        });

    let fingerprint = compute_topology_fingerprint(
        &deduped,
        &routes,
        has_forward_proxy_tun,
        has_sdwan_overlay,
    );

    NetworkSnapshot {
        epoch,
        fingerprint,
        interfaces: deduped,
        routes,
        has_forward_proxy_tun,
        has_sdwan_overlay,
        primary_lan_gw_hash32,
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
pub(crate) fn parse_darwin_pf_route_dump<F>(buf: &[u8], resolve_ifname: F) -> Vec<TopologyRoute>
where
    F: Fn(u32) -> String,
{
    const RTF_UP_DARWIN: i32 = 0x1;
    const RTF_REJECT_DARWIN: i32 = 0x8;
    const RTF_BLACKHOLE_DARWIN: i32 = 0x1000;
    const RTF_WASCLONED_DARWIN: i32 = 0x20000;
    const RTF_IFSCOPE_DARWIN: i32 = 0x100_0000;
    const RTF_CONDEMNED_DARWIN: i32 = 0x200_0000;
    const RTF_DEAD_DARWIN: i32 = 0x2000_0000;
    const RTA_DST_DARWIN: i32 = 0x1;
    const RTA_GATEWAY_DARWIN: i32 = 0x2;
    const RTA_NETMASK_DARWIN: i32 = 0x4;
    const RT_MSGHDR_LEN: usize = 92;
    const AF_INET_U8: u8 = 2;
    const AF_INET6_U8: u8 = 30;

    let mut out = Vec::new();
    let mut v4_half_routes_by_if: std::collections::HashMap<String, (bool, bool)> =
        std::collections::HashMap::new();

    let mut off = 0usize;
    while off + RT_MSGHDR_LEN <= buf.len() {
        let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
        if msglen < RT_MSGHDR_LEN || off + msglen > buf.len() {
            break;
        }
        let rtm_index = u16::from_ne_bytes([buf[off + 4], buf[off + 5]]) as u32;
        let rtm_flags = i32::from_ne_bytes([
            buf[off + 8],
            buf[off + 9],
            buf[off + 10],
            buf[off + 11],
        ]);
        let rtm_addrs = i32::from_ne_bytes([
            buf[off + 12],
            buf[off + 13],
            buf[off + 14],
            buf[off + 15],
        ]);
        let bad_flags = RTF_REJECT_DARWIN
            | RTF_BLACKHOLE_DARWIN
            | RTF_WASCLONED_DARWIN
            | RTF_CONDEMNED_DARWIN
            | RTF_DEAD_DARWIN;

        if (rtm_flags & RTF_UP_DARWIN) != 0
            && (rtm_flags & bad_flags) == 0
            && (rtm_addrs & RTA_DST_DARWIN) != 0
        {
            let mut sa_off = off + RT_MSGHDR_LEN;
            let msg_end = off + msglen;
            let mut dst_ip: Option<IpAddr> = None;
            let mut gw_ip: Option<IpAddr> = None;
            let mut prefix_len: Option<u8> = None;
            let is_host = (rtm_flags & 0x4) != 0;

            for bit_idx in 0..8 {
                let flag = 1i32 << bit_idx;
                if (rtm_addrs & flag) == 0 {
                    continue;
                }
                if sa_off >= msg_end {
                    dst_ip = None;
                    break;
                }
                let sa_len = buf[sa_off] as usize;
                if sa_off + sa_len > msg_end {
                    dst_ip = None;
                    break;
                }
                let sa_fam = if sa_len >= 2 { buf[sa_off + 1] } else { 0 };
                match flag {
                    RTA_DST_DARWIN => {
                        if sa_fam == AF_INET_U8 && sa_len >= 8 {
                            dst_ip = Some(IpAddr::V4(Ipv4Addr::new(
                                buf[sa_off + 4],
                                buf[sa_off + 5],
                                buf[sa_off + 6],
                                buf[sa_off + 7],
                            )));
                        } else if sa_fam == AF_INET6_U8 && sa_len >= 24 {
                            let mut oct = [0u8; 16];
                            oct.copy_from_slice(&buf[sa_off + 8..sa_off + 24]);
                            let v6 = Ipv6Addr::from(oct);
                            if (v6.segments()[0] & 0xffc0) != 0xfe80 && !v6.is_multicast() {
                                dst_ip = Some(IpAddr::V6(v6));
                            }
                        }
                    }
                    RTA_GATEWAY_DARWIN => {
                        if sa_fam == AF_INET_U8 && sa_len >= 8 {
                            let gw = Ipv4Addr::new(
                                buf[sa_off + 4],
                                buf[sa_off + 5],
                                buf[sa_off + 6],
                                buf[sa_off + 7],
                            );
                            if !gw.is_unspecified() {
                                gw_ip = Some(IpAddr::V4(gw));
                            }
                        } else if sa_fam == AF_INET6_U8 && sa_len >= 24 {
                            let mut oct = [0u8; 16];
                            oct.copy_from_slice(&buf[sa_off + 8..sa_off + 24]);
                            let gw6 = Ipv6Addr::from(oct);
                            if !gw6.is_unspecified() {
                                gw_ip = Some(IpAddr::V6(gw6));
                            }
                        }
                    }
                    RTA_NETMASK_DARWIN => {
                        if let Some(d) = dst_ip {
                            if d.is_ipv4() {
                                if sa_len <= 4 {
                                    prefix_len = Some(0);
                                } else {
                                    let mut mask_bytes = [0u8; 4];
                                    let copy_n = (sa_len - 4).min(4);
                                    mask_bytes[..copy_n]
                                        .copy_from_slice(&buf[sa_off + 4..sa_off + 4 + copy_n]);
                                    prefix_len = Some(u32::from_be_bytes(mask_bytes).leading_ones() as u8);
                                }
                            } else if sa_len <= 8 {
                                prefix_len = Some(0);
                            } else {
                                let mut mask_bytes = [0u8; 16];
                                let copy_n = (sa_len - 8).min(16);
                                mask_bytes[..copy_n]
                                    .copy_from_slice(&buf[sa_off + 8..sa_off + 8 + copy_n]);
                                prefix_len = Some(u128::from_be_bytes(mask_bytes).leading_ones() as u8);
                            }
                        }
                    }
                    _ => {}
                }
                let step = if sa_len == 0 { 4 } else { (sa_len + 3) & !3 };
                sa_off = (sa_off + step).min(msg_end);
            }

            if let Some(dst) = dst_ip {
                let pfx = prefix_len.unwrap_or(if is_host {
                    if dst.is_ipv4() { 32 } else { 128 }
                } else {
                    0
                });
                let if_index = (rtm_index > 0).then_some(rtm_index);
                let if_name = if_index.map(&resolve_ifname).unwrap_or_default();
                let is_ifscoped = (rtm_flags & RTF_IFSCOPE_DARWIN) != 0;
                let lower = if_name.to_ascii_lowercase();
                let is_tun_like = lower.starts_with("utun")
                    || lower.starts_with("tun")
                    || lower.starts_with("ipsec")
                    || lower.starts_with("ppp")
                    || is_explicit_forward_proxy_tun_name(&lower);

                if is_tun_like
                    && !is_ifscoped
                    && pfx == 1
                    && let IpAddr::V4(v4) = dst
                {
                    let entry = v4_half_routes_by_if
                        .entry(if_name.clone())
                        .or_insert((false, false));
                    if v4.octets()[0] == 0 {
                        entry.0 = true;
                    } else if v4.octets()[0] == 128 {
                        entry.1 = true;
                    }
                }

                let is_default_hijack = is_tun_like && !is_ifscoped && pfx == 0;
                out.push(TopologyRoute {
                    dst_network: dst,
                    prefix_len: pfx,
                    if_index,
                    if_name,
                    gateway: gw_ip,
                    metric: if is_ifscoped { 100 } else { 10 },
                    is_default_hijack,
                });
            }
        }
        off += msglen;
    }

    for r in &mut out {
        if r.prefix_len == 1
            && let Some(&(lo, hi)) = v4_half_routes_by_if.get(&r.if_name)
            && lo
            && hi
        {
            r.is_default_hijack = true;
        }
    }
    out
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
pub(crate) fn parse_linux_proc_net_route_all(content: &str) -> Vec<TopologyRoute> {
    let mut out = Vec::new();
    let mut half_map: std::collections::HashMap<String, (bool, bool)> =
        std::collections::HashMap::new();

    for line in content.lines().skip(1) {
        let mut cols = line.split_whitespace();
        let (
            Some(iface),
            Some(dest_hex),
            Some(gw_hex),
            Some(flags_hex),
            Some(_ref),
            Some(_use),
            Some(metric_str),
            Some(mask_hex),
        ) = (
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
        )
        else {
            continue;
        };
        let Ok(flags) = u32::from_str_radix(flags_hex, 16) else {
            continue;
        };
        if (flags & 0x1) == 0 {
            continue;
        }
        let Ok(dst_ne) = u32::from_str_radix(dest_hex, 16) else {
            continue;
        };
        let Ok(mask_ne) = u32::from_str_radix(mask_hex, 16) else {
            continue;
        };
        let dst_v4 = Ipv4Addr::from(dst_ne.to_ne_bytes());
        let mask_v4 = Ipv4Addr::from(mask_ne.to_ne_bytes());
        let pfx = u32::from_be_bytes(mask_v4.octets()).leading_ones() as u8;
        let gw = u32::from_str_radix(gw_hex, 16)
            .ok()
            .map(|raw| Ipv4Addr::from(raw.to_ne_bytes()))
            .filter(|ip| !ip.is_unspecified())
            .map(IpAddr::V4);
        let metric = metric_str.parse::<u32>().unwrap_or(100);
        let lower = iface.to_ascii_lowercase();
        let is_tun_like = lower.starts_with("tun")
            || lower.starts_with("utun")
            || lower.starts_with("ppp")
            || is_explicit_forward_proxy_tun_name(&lower);
        if is_tun_like && pfx == 1 {
            let entry = half_map.entry(iface.to_owned()).or_insert((false, false));
            if dst_v4.octets()[0] == 0 {
                entry.0 = true;
            } else if dst_v4.octets()[0] == 128 {
                entry.1 = true;
            }
        }
        out.push(TopologyRoute {
            dst_network: IpAddr::V4(dst_v4),
            prefix_len: pfx,
            if_index: None,
            if_name: iface.to_owned(),
            gateway: gw,
            metric,
            is_default_hijack: is_tun_like && pfx == 0,
        });
    }
    for r in &mut out {
        if r.prefix_len == 1
            && let Some(&(lo, hi)) = half_map.get(&r.if_name)
            && lo
            && hi
        {
            r.is_default_hijack = true;
        }
    }
    out
}

fn collect_os_routes() -> Vec<TopologyRoute> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::ffi::CStr;
        const CTL_NET_DARWIN: libc::c_int = 4;
        const NET_RT_DUMP_DARWIN: libc::c_int = 1;
        let mut mib = [CTL_NET_DARWIN, libc::PF_ROUTE, 0, 0, NET_RT_DUMP_DARWIN, 0];
        let mut needed: libc::size_t = 0;
        unsafe {
            if libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                std::ptr::null_mut(),
                &mut needed,
                std::ptr::null_mut(),
                0,
            ) == 0
                && needed > 0
                && needed <= 1024 * 1024
            {
                let alloc_len = needed.saturating_add(4096);
                let mut buf = vec![0u8; alloc_len];
                let mut actual = alloc_len;
                if libc::sysctl(
                    mib.as_mut_ptr(),
                    mib.len() as libc::c_uint,
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    &mut actual,
                    std::ptr::null_mut(),
                    0,
                ) == 0
                {
                    let valid = actual.min(buf.len());
                    return parse_darwin_pf_route_dump(&buf[..valid], |idx| {
                        let mut name_buf = [0 as libc::c_char; libc::IFNAMSIZ];
                        let ptr = libc::if_indextoname(idx, name_buf.as_mut_ptr());
                        if ptr.is_null() {
                            String::new()
                        } else {
                            CStr::from_ptr(ptr).to_string_lossy().into_owned()
                        }
                    });
                }
            }
        }
        Vec::new()
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let Ok(txt) = std::fs::read_to_string("/proc/net/route") else {
            return Vec::new();
        };
        let mut routes = parse_linux_proc_net_route_all(&txt);
        for r in &mut routes {
            if let Ok(c_name) = std::ffi::CString::new(r.if_name.as_str()) {
                let idx = unsafe { libc::if_nametoindex(c_name.as_ptr()) };
                if idx > 0 {
                    r.if_index = Some(idx);
                }
            }
        }
        routes
    }
    #[cfg(target_os = "windows")]
    {
        collect_windows_ip_forward_routes()
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "linux",
        target_os = "android",
        target_os = "windows"
    )))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "windows")]
fn collect_windows_ip_forward_routes() -> Vec<TopologyRoute> {
    use windows::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIpForwardTable2, MIB_IPFORWARD_TABLE2,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC};

    let mut out = Vec::new();
    let mut table_ptr: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    unsafe {
        if GetIpForwardTable2(AF_UNSPEC, &mut table_ptr).is_ok() && !table_ptr.is_null() {
            let table = &*table_ptr;
            let count = (table.NumEntries as usize).min(2048);
            let rows = std::slice::from_raw_parts(table.Table.as_ptr(), count);
            for row in rows {
                let pfx = row.DestinationPrefix.PrefixLength;
                let fam = row.DestinationPrefix.Prefix.si_family;
                let dst_ip = if fam == AF_INET {
                    Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(
                        row.DestinationPrefix.Prefix.Ipv4.sin_addr.S_un.S_addr,
                    ))))
                } else if fam == AF_INET6 {
                    Some(IpAddr::V6(Ipv6Addr::from(
                        row.DestinationPrefix.Prefix.Ipv6.sin6_addr.u.Byte,
                    )))
                } else {
                    None
                };
                let gw_ip = if row.NextHop.si_family == AF_INET {
                    let g = Ipv4Addr::from(u32::from_be(row.NextHop.Ipv4.sin_addr.S_un.S_addr));
                    (!g.is_unspecified()).then_some(IpAddr::V4(g))
                } else if row.NextHop.si_family == AF_INET6 {
                    let g = Ipv6Addr::from(row.NextHop.Ipv6.sin6_addr.u.Byte);
                    (!g.is_unspecified()).then_some(IpAddr::V6(g))
                } else {
                    None
                };
                if let Some(dst) = dst_ip {
                    out.push(TopologyRoute {
                        dst_network: dst,
                        prefix_len: pfx,
                        if_index: (row.InterfaceIndex > 0).then_some(row.InterfaceIndex),
                        if_name: String::new(),
                        gateway: gw_ip,
                        metric: row.Metric,
                        is_default_hijack: false,
                    });
                }
            }
            FreeMibTable(table_ptr.cast());
        }
    }
    out
}

fn collect_platform_interfaces(routes: &[TopologyRoute], out: &mut Vec<TopologyInterface>) {
    #[cfg(unix)]
    {
        use std::ffi::CStr;
        let permanent_v6s = crate::discovery::detect_global_direct_ipv6_raw();
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        unsafe {
            if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
                let mut cur = ifap;
                let mut seq_id = 100u32;
                while !cur.is_null() {
                    let ifa = &*cur;
                    let flags = ifa.ifa_flags as i32;
                    let is_up = (flags & libc::IFF_UP) != 0;
                    let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                    let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
                    if is_up && !is_loopback && !ifa.ifa_addr.is_null() {
                        let name = if ifa.ifa_name.is_null() {
                            String::new()
                        } else {
                            CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
                        };
                        let if_index = if !ifa.ifa_name.is_null() {
                            let idx = libc::if_nametoindex(ifa.ifa_name);
                            (idx > 0).then_some(idx)
                        } else {
                            None
                        };
                        let fam = (*ifa.ifa_addr).sa_family as i32;
                        if fam == libc::AF_INET {
                            let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                            let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                            if !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast() {
                                let pfx = if !ifa.ifa_netmask.is_null()
                                    && (*ifa.ifa_netmask).sa_family as i32 == libc::AF_INET
                                {
                                    let msin = &*(ifa.ifa_netmask as *const libc::sockaddr_in);
                                    msin.sin_addr.s_addr.to_be().leading_ones() as u8
                                } else {
                                    24
                                };
                                let ip_addr = IpAddr::V4(ip);
                                let owns_hijack = routes.iter().any(|r| {
                                    r.is_default_hijack
                                        && ((if_index.is_some() && r.if_index == if_index)
                                            || r.if_name == name)
                                });
                                let has_specific_route = routes.iter().any(|r| {
                                    !r.is_default_hijack
                                        && r.prefix_len > 1
                                        && ((if_index.is_some() && r.if_index == if_index)
                                            || r.if_name == name)
                                });
                                let class = classify_interface_entry(
                                    &name,
                                    ip_addr,
                                    pfx,
                                    is_p2p,
                                    false,
                                    owns_hijack,
                                    has_specific_route,
                                );
                                let matched_default_gw = routes
                                    .iter()
                                    .filter(|r| {
                                        r.prefix_len == 0
                                            && !r.is_default_hijack
                                            && r.dst_network.is_ipv4()
                                            && ((if_index.is_some() && r.if_index == if_index)
                                                || r.if_name == name)
                                    })
                                    .min_by_key(|r| r.metric);
                                let gw = matched_default_gw.and_then(|r| r.gateway).or_else(|| {
                                    routes.iter().find_map(|r| {
                                        let g = r.gateway?;
                                        (g.is_ipv4()
                                            && pfx >= 8
                                            && ip_in_same_cidr(ip_addr, g, pfx))
                                        .then_some(g)
                                    })
                                });
                                let nic_id = if_index.unwrap_or_else(|| {
                                    seq_id += 1;
                                    seq_id
                                });
                                out.push(TopologyInterface {
                                    nic_id,
                                    if_index,
                                    name: name.clone(),
                                    class,
                                    addr: ip_addr,
                                    prefix_len: pfx,
                                    gateway: gw,
                                    is_cellular: crate::discovery::is_mobile_cellular_unix_iface_name(&name),
                                    is_point_to_point: is_p2p,
                                    is_default_route: matched_default_gw.is_some(),
                                    is_permanent_ipv6: false,
                                    android_net_handle: super::android_net::find_android_net_handle_for_local_ip(ip_addr),
                                    mtu: None,
                                });
                            }
                        } else if fam == libc::AF_INET6 {
                            let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                            let v6 = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                            if sin6.sin6_scope_id == 0
                                && (crate::discovery::is_usable_direct_ipv6(v6)
                                    || is_fake_proxy_ip(IpAddr::V6(v6)))
                            {
                                let pfx = if !ifa.ifa_netmask.is_null()
                                    && (*ifa.ifa_netmask).sa_family as i32 == libc::AF_INET6
                                {
                                    let msin6 = &*(ifa.ifa_netmask as *const libc::sockaddr_in6);
                                    u128::from_be_bytes(msin6.sin6_addr.s6_addr).leading_ones()
                                        as u8
                                } else {
                                    64
                                };
                                let ip_addr = IpAddr::V6(v6);
                                let owns_hijack = routes.iter().any(|r| {
                                    r.is_default_hijack
                                        && ((if_index.is_some() && r.if_index == if_index)
                                            || r.if_name == name)
                                });
                                let has_specific_route = routes.iter().any(|r| {
                                    !r.is_default_hijack
                                        && r.prefix_len > 1
                                        && ((if_index.is_some() && r.if_index == if_index)
                                            || r.if_name == name)
                                });
                                let class = classify_interface_entry(
                                    &name,
                                    ip_addr,
                                    pfx,
                                    is_p2p,
                                    false,
                                    owns_hijack,
                                    has_specific_route,
                                );
                                let is_perm = permanent_v6s.first().copied() == Some(v6)
                                    || (permanent_v6s.contains(&v6)
                                        && !out.iter().any(|e| {
                                            e.name == name && e.addr.is_ipv6() && e.is_permanent_ipv6
                                        }));
                                let nic_id = if_index.unwrap_or_else(|| {
                                    seq_id += 1;
                                    seq_id
                                });
                                out.push(TopologyInterface {
                                    nic_id,
                                    if_index,
                                    name,
                                    class,
                                    addr: ip_addr,
                                    prefix_len: pfx,
                                    gateway: None,
                                    is_cellular: false,
                                    is_point_to_point: is_p2p,
                                    is_default_route: is_perm,
                                    is_permanent_ipv6: is_perm,
                                    android_net_handle: super::android_net::find_android_net_handle_for_local_ip(ip_addr),
                                    mtu: None,
                                });
                            }
                        }
                    }
                    cur = ifa.ifa_next;
                }
                libc::freeifaddrs(ifap);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        collect_windows_topology_interfaces(routes, out);
    }
}

#[cfg(target_os = "windows")]
fn collect_windows_topology_interfaces(
    routes: &[TopologyRoute],
    out: &mut Vec<TopologyInterface>,
) {
    use windows::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_IEEE80211, IF_TYPE_IEEE8023AD_LAG,
        IF_TYPE_WWANPP, IF_TYPE_WWANPP2, IP_ADAPTER_ADDRESSES_LH, MIB_IF_TYPE_ETHERNET,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, IpDadStatePreferred, SOCKADDR_IN, SOCKADDR_IN6,
    };

    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;
    let mut buf_len: u32 = 32 * 1024;
    let mut aligned: Vec<u64> = vec![0u64; (buf_len as usize).div_ceil(8)];
    unsafe {
        let mut rc = GetAdaptersAddresses(
            AF_UNSPEC.0 as u32,
            flags,
            None,
            Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
            &mut buf_len,
        );
        if rc == ERROR_BUFFER_OVERFLOW.0 && buf_len > 0 && buf_len <= 4 * 1024 * 1024 {
            aligned.resize((buf_len as usize).div_ceil(8), 0);
            rc = GetAdaptersAddresses(
                AF_UNSPEC.0 as u32,
                flags,
                None,
                Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut buf_len,
            );
        }
        if rc != 0 {
            return;
        }
        let pwstr = |p: windows::core::PWSTR| -> String {
            if p.is_null() {
                return String::new();
            }
            let mut len = 0usize;
            while *p.0.add(len) != 0 && len < 512 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len))
                .trim()
                .to_owned()
        };

        let mut cur: *const IP_ADAPTER_ADDRESSES_LH =
            aligned.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let mut guard_n = 0usize;
        while !cur.is_null() && guard_n < 128 {
            guard_n += 1;
            let ad = &*cur;
            if ad.OperStatus == IfOperStatusUp {
                let desc = pwstr(ad.Description);
                let friendly = pwstr(ad.FriendlyName);
                let combined_name = format!("{friendly} {desc}");
                let is_hw = matches!(
                    ad.IfType,
                    MIB_IF_TYPE_ETHERNET | IF_TYPE_IEEE80211 | IF_TYPE_IEEE8023AD_LAG
                );
                let is_wwan = matches!(ad.IfType, IF_TYPE_WWANPP | IF_TYPE_WWANPP2);
                let if_index = ad.Anonymous1.Anonymous.IfIndex;
                let if_idx_opt = (if_index > 0).then_some(if_index);

                let mut first_gw_v4: Option<IpAddr> = None;
                let mut gw_cur = ad.FirstGatewayAddress.cast_const();
                let mut gw_guard = 0usize;
                while !gw_cur.is_null() && gw_guard < 16 {
                    gw_guard += 1;
                    let g = &*gw_cur;
                    if !g.Address.lpSockaddr.is_null()
                        && (*g.Address.lpSockaddr).sa_family == AF_INET
                    {
                        let sin = &*(g.Address.lpSockaddr as *const SOCKADDR_IN);
                        let g4 = Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                        if !g4.is_unspecified() {
                            first_gw_v4 = Some(IpAddr::V4(g4));
                            break;
                        }
                    }
                    gw_cur = g.Next.cast_const();
                }

                let owns_default_hijack = !is_hw
                    && !is_wwan
                    && routes.iter().any(|r| {
                        r.if_index == if_idx_opt && r.prefix_len <= 1 && r.dst_network.is_ipv4()
                    });
                let has_specific_route = routes
                    .iter()
                    .any(|r| r.if_index == if_idx_opt && r.prefix_len > 1);

                let mut uni = ad.FirstUnicastAddress.cast_const();
                let mut uni_guard = 0usize;
                while !uni.is_null() && uni_guard < 64 {
                    uni_guard += 1;
                    let u = &*uni;
                    if !u.Address.lpSockaddr.is_null() && u.DadState == IpDadStatePreferred {
                        let fam = (*u.Address.lpSockaddr).sa_family;
                        if fam == AF_INET {
                            let sin = &*(u.Address.lpSockaddr as *const SOCKADDR_IN);
                            let ip4 = Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                            if !ip4.is_unspecified() && !ip4.is_loopback() {
                                let ip_addr = IpAddr::V4(ip4);
                                let pfx = u.OnLinkPrefixLength.min(32);
                                let class = classify_interface_entry(
                                    &combined_name,
                                    ip_addr,
                                    pfx,
                                    !is_hw && pfx == 32,
                                    !is_hw && !is_wwan,
                                    owns_default_hijack,
                                    has_specific_route,
                                );
                                out.push(TopologyInterface {
                                    nic_id: if_index.max(1),
                                    if_index: if_idx_opt,
                                    name: friendly.clone(),
                                    class,
                                    addr: ip_addr,
                                    prefix_len: pfx,
                                    gateway: first_gw_v4,
                                    is_cellular: is_wwan,
                                    is_point_to_point: !is_hw && pfx == 32,
                                    is_default_route: first_gw_v4.is_some() && is_hw,
                                    is_permanent_ipv6: false,
                                    android_net_handle: None,
                                    mtu: (ad.Mtu > 0 && ad.Mtu <= 65535).then_some(ad.Mtu as u16),
                                });
                            }
                        } else if fam == AF_INET6 {
                            let sin6 = &*(u.Address.lpSockaddr as *const SOCKADDR_IN6);
                            let v6 = Ipv6Addr::from(sin6.sin6_addr.u.Byte);
                            if sin6.Anonymous.sin6_scope_id == 0
                                && (crate::discovery::is_usable_direct_ipv6(v6)
                                    || is_fake_proxy_ip(IpAddr::V6(v6)))
                            {
                                let ip_addr = IpAddr::V6(v6);
                                let pfx = u.OnLinkPrefixLength.min(128);
                                let class = classify_interface_entry(
                                    &combined_name,
                                    ip_addr,
                                    pfx,
                                    false,
                                    !is_hw && !is_wwan,
                                    owns_default_hijack,
                                    has_specific_route,
                                );
                                out.push(TopologyInterface {
                                    nic_id: if_index.max(1),
                                    if_index: if_idx_opt,
                                    name: friendly.clone(),
                                    class,
                                    addr: ip_addr,
                                    prefix_len: pfx,
                                    gateway: None,
                                    is_cellular: is_wwan,
                                    is_point_to_point: false,
                                    is_default_route: is_hw,
                                    is_permanent_ipv6: true,
                                    android_net_handle: None,
                                    mtu: (ad.Mtu > 0 && ad.Mtu <= 65535).then_some(ad.Mtu as u16),
                                });
                            }
                        }
                    }
                    uni = u.Next.cast_const();
                }
            }
            cur = ad.Next.cast_const();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_class_routing_handles_dual_nic_campus_22_radmin_26_easytier_32_and_clash_tun() {
        let interfaces = vec![
            // Primary Wi-Fi (/22 campus subnet)
            TopologyInterface {
                nic_id: 4,
                if_index: Some(4),
                name: "en0".into(),
                class: InterfaceClass::PhysicalLan,
                addr: "10.20.4.15".parse().unwrap(),
                prefix_len: 22,
                gateway: Some("10.20.4.1".parse().unwrap()),
                is_cellular: false,
                is_point_to_point: false,
                is_default_route: true,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1500),
            },
            // Secondary wired Ethernet (192.168.50.0/24)
            TopologyInterface {
                nic_id: 8,
                if_index: Some(8),
                name: "en1".into(),
                class: InterfaceClass::PhysicalLan,
                addr: "192.168.50.10".parse().unwrap(),
                prefix_len: 24,
                gateway: Some("192.168.50.1".parse().unwrap()),
                is_cellular: false,
                is_point_to_point: false,
                is_default_route: false,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1500),
            },
            // EasyTier `/32` point-to-point overlay interface
            TopologyInterface {
                nic_id: 21,
                if_index: Some(21),
                name: "utun5".into(),
                class: InterfaceClass::SdWanOverlay,
                addr: "10.144.1.2".parse().unwrap(),
                prefix_len: 32,
                gateway: None,
                is_cellular: false,
                is_point_to_point: true,
                is_default_route: false,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1380),
            },
            // Radmin VPN `26.0.0.0/8` virtual adapter
            TopologyInterface {
                nic_id: 22,
                if_index: Some(22),
                name: "radmin0".into(),
                class: InterfaceClass::SdWanOverlay,
                addr: "26.74.1.2".parse().unwrap(),
                prefix_len: 8,
                gateway: None,
                is_cellular: false,
                is_point_to_point: false,
                is_default_route: false,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1400),
            },
            // Clash / Shadowrocket default-hijack ForwardProxyTun
            TopologyInterface {
                nic_id: 30,
                if_index: Some(30),
                name: "utun9".into(),
                class: InterfaceClass::ForwardProxyTun,
                addr: "198.18.0.1".parse().unwrap(),
                prefix_len: 15,
                gateway: None,
                is_cellular: false,
                is_point_to_point: true,
                is_default_route: false,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1500),
            },
            // Docker local virtual bridge
            TopologyInterface {
                nic_id: 40,
                if_index: Some(40),
                name: "docker0".into(),
                class: InterfaceClass::LocalVirtualBridge,
                addr: "172.17.0.1".parse().unwrap(),
                prefix_len: 16,
                gateway: None,
                is_cellular: false,
                is_point_to_point: false,
                is_default_route: false,
                is_permanent_ipv6: false,
                android_net_handle: None,
                mtu: Some(1500),
            },
        ];

        let routes = vec![
            // EasyTier OS route covering 10.144.0.0/16 -> utun5 (if_index 21)
            TopologyRoute {
                dst_network: "10.144.0.0".parse().unwrap(),
                prefix_len: 16,
                if_index: Some(21),
                if_name: "utun5".into(),
                gateway: None,
                metric: 10,
                is_default_hijack: false,
            },
            // Clash /1 split-default hijack
            TopologyRoute {
                dst_network: "0.0.0.0".parse().unwrap(),
                prefix_len: 1,
                if_index: Some(30),
                if_name: "utun9".into(),
                gateway: None,
                metric: 5,
                is_default_hijack: true,
            },
        ];

        let snap = NetworkSnapshot {
            epoch: 1,
            fingerprint: 1,
            interfaces,
            routes,
            has_forward_proxy_tun: true,
            has_sdwan_overlay: true,
            primary_lan_gw_hash32: Some(0x1234_5678),
        };

        // 1. Campus /22 peer across 3rd octet (10.20.7.200) -> DirectPhysicalLan on en0!
        assert_eq!(
            snap.decide_target_route("10.20.7.200".parse().unwrap()),
            TargetRouteDecision::DirectPhysicalLan {
                local_ip: "10.20.4.15".parse().unwrap(),
                if_index: Some(4),
                prefix_len: 22,
                android_net_handle: None,
            }
        );

        // 2. Secondary NIC peer (192.168.50.88) -> DirectPhysicalLan on en1 (NOT collapsed to en0)!
        assert_eq!(
            snap.decide_target_route("192.168.50.88".parse().unwrap()),
            TargetRouteDecision::DirectPhysicalLan {
                local_ip: "192.168.50.10".parse().unwrap(),
                if_index: Some(8),
                prefix_len: 24,
                android_net_handle: None,
            }
        );
        // Dual-NIC UPnP gateway matching picks exact NIC IP!
        assert_eq!(
            snap.matching_physical_v4_for_gateway("192.168.50.1".parse().unwrap()),
            Some("192.168.50.10".parse().unwrap())
        );

        // 3. EasyTier `/32` peer across 3rd octet (`10.144.2.5`) -> SdWanOverlay on utun5 (NEVER physical en0)!
        assert_eq!(
            snap.decide_target_route("10.144.2.5".parse().unwrap()),
            TargetRouteDecision::SdWanOverlay {
                local_ip: Some("10.144.1.2".parse().unwrap()),
                if_index: Some(21),
                android_net_handle: None,
            }
        );

        // 4. Radmin VPN `26.74.99.8` -> SdWanOverlay on radmin0 (NEVER treated as public WAN physical bypass)!
        assert_eq!(
            snap.decide_target_route("26.74.99.8".parse().unwrap()),
            TargetRouteDecision::SdWanOverlay {
                local_ip: Some("26.74.1.2".parse().unwrap()),
                if_index: Some(22),
                android_net_handle: None,
            }
        );

        // 5. Public WAN IP while Clash ForwardProxyTun is active -> PhysicalWanBypass on en0!
        assert_eq!(
            snap.decide_target_route("203.0.113.50".parse().unwrap()),
            TargetRouteDecision::PhysicalWanBypass {
                local_ip: "10.20.4.15".parse().unwrap(),
                if_index: Some(4),
                android_net_handle: None,
            }
        );

        // 6. When ONLY Tailscale/EasyTier is active (no Clash ForwardProxyTun), public WAN uses OsDefault!
        let mut sdwan_only = snap.clone();
        sdwan_only.has_forward_proxy_tun = false;
        assert_eq!(
            sdwan_only.decide_target_route("203.0.113.50".parse().unwrap()),
            TargetRouteDecision::OsDefault
        );

        // 7. Verify discovery.rs public functions delegate cleanly to NetworkEnvManager:
        //    - Radmin 26.0.0.0/8 NEVER triggers TUN physical bypass (fixing C2.2)
        //    - EasyTier `/32` across 3rd octet resolves virtual NIC bind (fixing C2.2)
        //    - Secondary NIC `en1` (`192.168.50.0/24`) resolves exact physical NIC bind (fixing C3.2)
        let _mock = crate::p2p::env::NetworkEnvManager::global().install_test_snapshot(snap);
        assert!(
            !crate::discovery::should_bypass_tun_for_v4(Ipv4Addr::new(26, 74, 99, 8)),
            "Radmin 26/8 must NEVER bypass TUN onto physical Wi-Fi"
        );
        assert!(
            !crate::discovery::should_bypass_tun_for_v4(Ipv4Addr::new(10, 144, 2, 5)),
            "EasyTier /32 overlay route must NEVER bypass onto physical Wi-Fi"
        );
        assert_eq!(
            crate::discovery::find_local_virtual_nic_bind_v4(Ipv4Addr::new(10, 144, 2, 5)),
            Some((Ipv4Addr::new(10, 144, 1, 2), Some(21)))
        );
        assert_eq!(
            crate::discovery::find_local_virtual_nic_bind_v4(Ipv4Addr::new(26, 74, 99, 8)),
            Some((Ipv4Addr::new(26, 74, 1, 2), Some(22)))
        );
        assert_eq!(
            crate::discovery::find_local_physical_lan_bind_v4(Ipv4Addr::new(192, 168, 50, 88)),
            Some((Ipv4Addr::new(192, 168, 50, 10), Some(8)))
        );
        assert_eq!(
            crate::discovery::find_local_physical_lan_bind_v4(Ipv4Addr::new(10, 20, 7, 200)),
            Some((Ipv4Addr::new(10, 20, 4, 15), Some(4)))
        );
    }

    #[test]
    fn linux_and_darwin_route_parsers_distinguish_split_default_hijack_from_sdwan_routes() {
        let proc_route = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
tun0\t00000000\t00000000\t0001\t0\t0\t5\t00000080\t0\t0\t0\n\
tun0\t00000080\t00000000\t0001\t0\t0\t5\t00000080\t0\t0\t0\n\
easytier0\t0000900A\t00000000\t0001\t0\t0\t10\t0000FFFF\t0\t0\t0\n\
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n";
        let parsed = parse_linux_proc_net_route_all(proc_route);
        assert_eq!(parsed.len(), 4);
        assert!(
            parsed
                .iter()
                .filter(|r| r.if_name == "tun0")
                .all(|r| r.is_default_hijack),
            "tun0 0.0.0.0/1 + 128.0.0.0/1 pair must be flagged as default hijack"
        );
        let et = parsed
            .iter()
            .find(|r| r.if_name == "easytier0")
            .expect("easytier0 route");
        assert!(!et.is_default_hijack);
        assert_eq!(et.prefix_len, 16);

        let empty_darwin = parse_darwin_pf_route_dump(&[], |_| String::new());
        assert!(empty_darwin.is_empty());
    }
}
