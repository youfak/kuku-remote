//! Isolated `(SocketId, NicId, AddressFamily, Epoch)`-keyed RFC 5389 STUN (IPv4 + IPv6),
//! split-region majority-vote NAT behavior classifier, and `ProxyMirage` detector (`p2p::stun_nat`).
//!
//! Fixes three critical STUN/NAT diagnosis defects (`preflight.rs` & `cloud.rs`):
//! 1. **Per-(Socket, NIC, AF) cache isolation**: Global `STUN_CACHE` without a port/NIC key
//!    previously returned an ephemeral controller punch port as the Host's `:17582` mapping (or vice versa).
//! 2. **`:0` `OpenInternet` dead-code fix**: `detect_local_lan_ips(0)` returns `"ip:0"` strings that
//!    previously failed `.parse::<IpAddr>()`, causing public/DMZ hosts (`mapped == local_ip:local_port`)
//!    to NEVER classify as `NatBehaviorKind::OpenInternet`.
//! 3. **Split-tunnel dual-exit majority vote & `ProxyMirage` tagging**: When domestic STUN servers
//!    return real ISP WAN IP `A` while an overseas STUN server routed through a split-proxy returns
//!    proxy exit IP `B`, `classify_stun_observations_majority` elects `A` (preserving `Cone` or
//!    `SymmetricEasyInc/Dec`) and isolates `B` into `mirage_addrs` so `B` never causes a false
//!    `SymmetricHard` diagnosis and never poisons `SameLan` detection.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use crate::preflight::{HairpinSupport, NatBehaviorKind, classify_nat_behavior_indexed};

const KEYED_STUN_POSITIVE_TTL: Duration = Duration::from_secs(45);
const KEYED_STUN_NEGATIVE_TTL: Duration = Duration::from_secs(5);
const MAX_KEYED_STUN_ENTRIES: usize = 128;

/// Composite cache key preventing STUN/NAT result bleed across distinct sockets, NICs, IPv4/IPv6,
/// or `NetworkEnvManager` epochs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StunSocketCacheKey {
    pub socket_id: u64,
    pub nic_id: u32,
    pub is_ipv6: bool,
    pub epoch: u64,
}

/// Regional routing group of a STUN server used to break ties under split-tunnel proxies
/// (domestic direct ISP egress vs overseas proxy egress).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StunServerGroup {
    /// Self-hosted / domestic official relay or domestic public STUN (`qq.com`, `miwifi.com`, `bilibili.com`).
    DomesticDirect,
    /// Overseas / global anycast STUN (`cloudflare.com`, `google.com`).
    GlobalAnycast,
}

impl StunServerGroup {
    /// Infers the regional routing group from a STUN server hostname or literal.
    pub fn from_host_hint(host: &str) -> Self {
        let lower = host.trim().to_ascii_lowercase();
        let trimmed_v6 = lower
            .strip_prefix('[')
            .map(|rest| rest.split(']').next().unwrap_or(rest))
            .unwrap_or(lower.as_str());
        if lower.contains("cloudflare")
            || lower.contains("google")
            || lower.contains("twilio")
            || lower.contains("nextcloud")
            || lower.contains("mozilla")
            || lower.starts_with("162.159.")
            || lower.starts_with("104.16.")
            || lower.starts_with("104.17.")
            || lower.starts_with("104.18.")
            || lower.starts_with("74.125.")
            || lower.starts_with("142.250.")
            || lower.starts_with("142.251.")
            || lower.starts_with("172.253.")
            || lower.starts_with("172.217.")
            || lower.starts_with("173.194.")
            || lower.starts_with("64.233.")
            || lower.starts_with("108.177.")
            || lower.starts_with("209.85.")
            || lower.starts_with("216.58.")
            || trimmed_v6.starts_with("2606:4700:")
            || trimmed_v6.starts_with("2001:4860:")
        {
            Self::GlobalAnycast
        } else {
            Self::DomesticDirect
        }
    }
}

/// Single send-ordered STUN response sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StunSample {
    pub send_idx: usize,
    pub group: StunServerGroup,
    pub mapped_addr: SocketAddr,
    pub via_tun_socket: bool,
}

/// Rich NAT classification outcome separating genuine physical WAN mappings from `ProxyMirage` exits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyedNatReport {
    pub behavior: NatBehaviorKind,
    pub stride: i16,
    pub primary_public_ip: Option<IpAddr>,
    pub verified_mapped_addrs: Vec<SocketAddr>,
    pub mirage_addrs: Vec<SocketAddr>,
    pub hairpin: HairpinSupport,
}

impl Default for KeyedNatReport {
    fn default() -> Self {
        Self {
            behavior: NatBehaviorKind::Unknown,
            stride: 0,
            primary_public_ip: None,
            verified_mapped_addrs: Vec::new(),
            mirage_addrs: Vec::new(),
            hairpin: HairpinSupport::Unknown,
        }
    }
}

static KEYED_NAT_CACHE: OnceLock<RwLock<HashMap<StunSocketCacheKey, (KeyedNatReport, Instant)>>> =
    OnceLock::new();

fn keyed_cache() -> &'static RwLock<HashMap<StunSocketCacheKey, (KeyedNatReport, Instant)>> {
    KEYED_NAT_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Looks up a fresh cached [`KeyedNatReport`] for `key`.
pub fn get_cached_keyed_nat_report(key: StunSocketCacheKey) -> Option<KeyedNatReport> {
    let guard = keyed_cache().read().ok()?;
    let (rep, ts) = guard.get(&key)?;
    let ttl = if rep.verified_mapped_addrs.is_empty() {
        KEYED_STUN_NEGATIVE_TTL
    } else {
        KEYED_STUN_POSITIVE_TTL
    };
    (ts.elapsed() < ttl).then(|| rep.clone())
}

/// Inserts or updates a [`KeyedNatReport`] for `key`, pruning expired entries.
pub fn put_cached_keyed_nat_report(key: StunSocketCacheKey, report: KeyedNatReport) {
    let Ok(mut guard) = keyed_cache().write() else {
        return;
    };
    if guard.len() >= MAX_KEYED_STUN_ENTRIES {
        guard.retain(|_, (_, ts)| ts.elapsed() < KEYED_STUN_POSITIVE_TTL);
        if guard.len() >= MAX_KEYED_STUN_ENTRIES
            && let Some(first_key) = guard.keys().next().copied()
        {
            guard.remove(&first_key);
        }
    }
    guard.insert(key, (report, Instant::now()));
}

/// Clears all keyed STUN/NAT cache entries (called on explicit network reset).
pub fn clear_keyed_nat_cache() {
    if let Some(lock) = KEYED_NAT_CACHE.get()
        && let Ok(mut g) = lock.write()
    {
        g.clear();
    }
}

/// Returns true iff `addr` is a publicly routable unicast IPv4 OR global unicast IPv6 STUN server,
/// strictly rejecting Fake-IP (`198.18.0.0/15`, `fc00::`, `fdfe:dcba::`), RFC1918, CGNAT, and link-local.
pub fn is_valid_public_stun_server_v4_or_v6(addr: SocketAddr) -> bool {
    if addr.port() == 0 || super::topology::is_fake_proxy_ip(addr.ip()) {
        return false;
    }
    match addr.ip() {
        IpAddr::V4(v4) => crate::ws::is_public_unicast_ipv4(v4),
        IpAddr::V6(v6) => crate::discovery::is_global_unicast_ipv6(v6),
    }
}

/// Collects all local interface `IpAddr`s (stripping `:0` port suffixes from `detect_local_lan_ips(0)`
/// and merging `NetworkEnvManager` + `detect_global_direct_ipv6_raw`) so `OpenInternet` detection
/// works reliably for both public IPv4 DMZ hosts and global IPv6 hosts.
pub fn collect_all_local_interface_ips() -> Vec<IpAddr> {
    let mut out = Vec::new();
    let snap = super::env::NetworkEnvManager::global().current_snapshot();
    for nic in &snap.interfaces {
        if !out.contains(&nic.addr) {
            out.push(nic.addr);
        }
    }
    for raw in crate::discovery::detect_local_lan_ips(0) {
        if let Some(ip) = parse_ip_allowing_port_suffix(&raw)
            && !out.contains(&ip)
        {
            out.push(ip);
        }
    }
    for v6 in crate::discovery::detect_global_direct_ipv6_raw() {
        let ip = IpAddr::V6(v6);
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

/// Parses either a bare `IpAddr` (`"203.0.113.5"`, `"240e::1"`) OR a `SocketAddr` with port `:0`
/// (`"203.0.113.5:0"`, `"[240e::1]:0"`).
pub fn parse_ip_allowing_port_suffix(raw: &str) -> Option<IpAddr> {
    let trimmed = raw
        .trim()
        .strip_prefix("udp://")
        .or_else(|| raw.trim().strip_prefix("tcp://"))
        .unwrap_or(raw.trim());
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Some(ip);
    }
    if let Ok(sa) = trimmed.parse::<SocketAddr>() {
        return Some(sa.ip());
    }
    None
}

/// Classifies send-ordered STUN observations using split-region majority voting and `ProxyMirage`
/// isolation:
/// - Any sample known to have traversed a `ForwardProxyTun` (`via_tun_socket == true`) or whose IP
///   conflicts with a known `physical_wan_ip_hint` is immediately isolated into `mirage_addrs`.
/// - When split-tunnel routing returns two distinct public IPs (e.g. 2 domestic STUN servers report
///   ISP IP `A`, while 1 overseas STUN server routed via router Clash reports proxy exit `B`; or 1
///   `DomesticDirect` reports `A` while 1 `GlobalAnycast` reports `B` when a proxy TUN is active),
///   elects the majority / `DomesticDirect` IP `A` and classifies NAT behavior (`OpenInternet`,
///   `Cone`, `SymmetricEasyInc`, `SymmetricEasyDec`, `SymmetricHard`) strictly on `A`'s samples!
pub fn classify_stun_observations_majority(
    samples: &[StunSample],
    local_port: u16,
    local_ips: &[IpAddr],
    physical_wan_ip_hint: Option<IpAddr>,
    has_forward_proxy_tun: bool,
) -> KeyedNatReport {
    let mut clean: Vec<StunSample> = Vec::with_capacity(samples.len());
    let mut mirage_addrs: Vec<SocketAddr> = Vec::new();

    for &s in samples {
        if s.mapped_addr.ip().is_unspecified()
            || s.mapped_addr.port() == 0
            || super::topology::is_fake_proxy_ip(s.mapped_addr.ip())
        {
            continue;
        }
        let mismatched_phys_hint =
            physical_wan_ip_hint.is_some_and(|phys_ip| s.mapped_addr.ip() != phys_ip);
        if s.via_tun_socket || (has_forward_proxy_tun && mismatched_phys_hint) {
            if !mirage_addrs.contains(&s.mapped_addr) {
                mirage_addrs.push(s.mapped_addr);
            }
            continue;
        }
        clean.push(s);
    }

    if clean.is_empty() {
        return KeyedNatReport {
            mirage_addrs,
            ..Default::default()
        };
    }

    // Group clean observations by external IP to detect split-tunnel dual-exit divergence.
    let mut ip_stats: HashMap<IpAddr, (usize, usize, usize)> = HashMap::new(); // (total_count, domestic_count, first_idx)
    for s in &clean {
        let entry = ip_stats
            .entry(s.mapped_addr.ip())
            .or_insert((0, 0, s.send_idx));
        entry.0 += 1;
        if s.group == StunServerGroup::DomesticDirect {
            entry.1 += 1;
        }
        entry.2 = entry.2.min(s.send_idx);
    }

    if ip_stats.len() == 1 {
        let primary_ip = clean[0].mapped_addr.ip();
        let mut indexed: Vec<(usize, SocketAddr)> =
            clean.iter().map(|s| (s.send_idx, s.mapped_addr)).collect();
        indexed.sort_by_key(|(idx, _)| *idx);
        let (behavior, stride) = classify_nat_behavior_indexed(&indexed, local_port, local_ips);
        let mut verified = Vec::with_capacity(indexed.len());
        for (_, sa) in indexed {
            if !verified.contains(&sa) {
                verified.push(sa);
            }
        }
        return KeyedNatReport {
            behavior,
            stride,
            primary_public_ip: Some(primary_ip),
            verified_mapped_addrs: verified,
            mirage_addrs,
            hairpin: crate::preflight::cached_hairpin_support_for_ip(primary_ip),
        };
    }

    // Multiple distinct external IPs observed on the same socket:
    // Check if there is a clear majority IP (`count >= 2` beating minority `count == 1`), OR a
    // `DomesticDirect` vs `GlobalAnycast` 1v1 split when `has_forward_proxy_tun` / split-proxy is suspected.
    let mut ranked_ips: Vec<(IpAddr, usize, usize, usize)> = ip_stats
        .into_iter()
        .map(|(ip, (cnt, dom, first_i))| (ip, cnt, dom, first_i))
        .collect();
    ranked_ips.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.3.cmp(&b.3))
    });

    let winner = ranked_ips[0];
    let runner_up = ranked_ips[1];
    let has_clear_primary = (winner.1 >= 2 && winner.1 > runner_up.1)
        || (has_forward_proxy_tun && winner.2 > runner_up.2)
        || (winner.2 >= 1 && runner_up.2 == 0 && ranked_ips.len() == 2);

    if has_clear_primary {
        let primary_ip = winner.0;
        let mut indexed: Vec<(usize, SocketAddr)> = Vec::new();
        for s in &clean {
            if s.mapped_addr.ip() == primary_ip {
                indexed.push((s.send_idx, s.mapped_addr));
            } else if !mirage_addrs.contains(&s.mapped_addr) {
                mirage_addrs.push(s.mapped_addr);
            }
        }
        indexed.sort_by_key(|(idx, _)| *idx);
        let (behavior, stride) = classify_nat_behavior_indexed(&indexed, local_port, local_ips);
        let mut verified = Vec::with_capacity(indexed.len());
        for (_, sa) in indexed {
            if !verified.contains(&sa) {
                verified.push(sa);
            }
        }
        return KeyedNatReport {
            behavior,
            stride,
            primary_public_ip: Some(primary_ip),
            verified_mapped_addrs: verified,
            mirage_addrs,
            hairpin: crate::preflight::cached_hairpin_support_for_ip(primary_ip),
        };
    }

    // Genuine multi-IP carrier-grade SymmetricHard NAT (e.g. dual cellular CGNAT pool where even
    // domestic STUN servers allocate distinct public IPs).
    let mut verified = Vec::with_capacity(clean.len());
    for s in &clean {
        if !verified.contains(&s.mapped_addr) {
            verified.push(s.mapped_addr);
        }
    }
    KeyedNatReport {
        behavior: NatBehaviorKind::SymmetricHard,
        stride: 0,
        primary_public_ip: Some(winner.0),
        verified_mapped_addrs: verified,
        mirage_addrs,
        hairpin: HairpinSupport::Unsupported,
    }
}

/// Checks whether a remote or cloud-observed WAN address is a `ProxyMirage` given our physical
/// STUN public IP (preventing proxy-exit `observed_wan_ip` from poisoning `SameLan` detection!).
pub fn is_observed_wan_ip_proxy_mirage(
    observed_ip: IpAddr,
    verified_physical_stun_ip: Option<IpAddr>,
    has_forward_proxy_tun: bool,
) -> bool {
    if super::topology::is_fake_proxy_ip(observed_ip) {
        return true;
    }
    if let Some(phys_ip) = verified_physical_stun_ip
        && has_forward_proxy_tun
        && observed_ip.is_ipv4() == phys_ip.is_ipv4()
        && observed_ip != phys_ip
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyed_stun_cache_isolates_distinct_sockets_nics_and_epochs() {
        clear_keyed_nat_cache();
        let k_host = StunSocketCacheKey {
            socket_id: 1,
            nic_id: 4,
            is_ipv6: false,
            epoch: 10,
        };
        let k_ephem = StunSocketCacheKey {
            socket_id: 2,
            nic_id: 4,
            is_ipv6: false,
            epoch: 10,
        };
        let k_next_epoch = StunSocketCacheKey {
            socket_id: 1,
            nic_id: 4,
            is_ipv6: false,
            epoch: 11,
        };

        let rep = KeyedNatReport {
            behavior: NatBehaviorKind::Cone,
            verified_mapped_addrs: vec!["203.0.113.10:17582".parse().unwrap()],
            ..Default::default()
        };
        put_cached_keyed_nat_report(k_host, rep.clone());

        assert_eq!(get_cached_keyed_nat_report(k_host), Some(rep));
        assert_eq!(get_cached_keyed_nat_report(k_ephem), None);
        assert_eq!(get_cached_keyed_nat_report(k_next_epoch), None);
    }

    #[test]
    fn open_internet_parses_port_zero_suffixed_local_ips_and_split_proxy_elects_majority_cone() {
        // 1. `:0` suffixed local IP string from `detect_local_lan_ips(0)` parses cleanly -> OpenInternet!
        let parsed_ip =
            parse_ip_allowing_port_suffix("203.0.113.55:0").expect("parse :0 suffixed IP");
        let parsed_v6 =
            parse_ip_allowing_port_suffix("[240e:3b0:1::88]:0").expect("parse :0 suffixed IPv6");
        assert_eq!(parsed_ip, "203.0.113.55".parse::<IpAddr>().unwrap());
        assert_eq!(parsed_v6, "240e:3b0:1::88".parse::<IpAddr>().unwrap());

        let open_samples = [StunSample {
            send_idx: 0,
            group: StunServerGroup::DomesticDirect,
            mapped_addr: "203.0.113.55:17582".parse().unwrap(),
            via_tun_socket: false,
        }];
        let open_rep = classify_stun_observations_majority(
            &open_samples,
            17582,
            &[parsed_ip],
            None,
            false,
        );
        assert_eq!(open_rep.behavior, NatBehaviorKind::OpenInternet);

        // 2. Split-proxy dual-exit scenario:
        //    2 domestic STUN servers return real ISP Cone `203.0.113.10:41000`, while 1 overseas
        //    STUN server (`cloudflare`) returns proxy exit `198.51.100.250:59123`.
        //    Must classify as `Cone` (NOT `SymmetricHard`!) and isolate `198.51.100.250:59123` as `ProxyMirage`!
        let split_samples = [
            StunSample {
                send_idx: 0,
                group: StunServerGroup::DomesticDirect,
                mapped_addr: "203.0.113.10:41000".parse().unwrap(),
                via_tun_socket: false,
            },
            StunSample {
                send_idx: 1,
                group: StunServerGroup::GlobalAnycast,
                mapped_addr: "198.51.100.250:59123".parse().unwrap(),
                via_tun_socket: false,
            },
            StunSample {
                send_idx: 2,
                group: StunServerGroup::DomesticDirect,
                mapped_addr: "203.0.113.10:41000".parse().unwrap(),
                via_tun_socket: false,
            },
        ];
        let split_rep = classify_stun_observations_majority(
            &split_samples,
            17582,
            &["192.168.1.10".parse().unwrap()],
            None,
            true,
        );
        assert_eq!(split_rep.behavior, NatBehaviorKind::Cone);
        assert_eq!(
            split_rep.verified_mapped_addrs,
            vec!["203.0.113.10:41000".parse::<SocketAddr>().unwrap()]
        );
        assert_eq!(
            split_rep.mirage_addrs,
            vec!["198.51.100.250:59123".parse::<SocketAddr>().unwrap()]
        );
        assert!(is_observed_wan_ip_proxy_mirage(
            "198.51.100.250".parse().unwrap(),
            split_rep.primary_public_ip,
            true
        ));
    }

    #[test]
    fn stun_server_group_identifies_google_and_cloudflare_domains_and_ip_blocks() {
        assert_eq!(
            StunServerGroup::from_host_hint("stun.l.google.com:19302"),
            StunServerGroup::GlobalAnycast
        );
        assert_eq!(
            StunServerGroup::from_host_hint("142.250.204.127:19302"),
            StunServerGroup::GlobalAnycast
        );
        assert_eq!(
            StunServerGroup::from_host_hint("172.253.118.127"),
            StunServerGroup::GlobalAnycast
        );
        assert_eq!(
            StunServerGroup::from_host_hint("[2606:4700:4700::1111]:3478"),
            StunServerGroup::GlobalAnycast
        );
        assert_eq!(
            StunServerGroup::from_host_hint("2001:4860:4864:5:8000::1"),
            StunServerGroup::GlobalAnycast
        );
        assert_eq!(
            StunServerGroup::from_host_hint("stun.miwifi.com:3478"),
            StunServerGroup::DomesticDirect
        );
        assert_eq!(
            StunServerGroup::from_host_hint("stun.qq.com:3478"),
            StunServerGroup::DomesticDirect
        );
    }
}
