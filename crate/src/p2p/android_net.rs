//! Android physical network & VPN route snapshot bridge (`ConnectivityManager` + NDK
//! `android_setsocknetwork`).
//!
//! Android 11–17 `VpnService` routes application traffic via UID `fwmark` policy rules in `netd`,
//! which means unprivileged `IP_UNICAST_IF` alone cannot bypass `tun0`. However, every Android
//! flavor of `KuKu Remote` already holds the normal permission `ACCESS_NETWORK_STATE`, allowing
//! `ConnectivityManager` to observe physical `WIFI` / `ETHERNET` / `CELLULAR` `networkHandle`s as
//! well as `TRANSPORT_VPN` `LinkProperties.routes`, and allowing Rust sockets to bind directly to
//! a physical `networkHandle` via the standard NDK C ABI symbol `android_setsocknetwork(handle, fd)`
//! (public since API 23; project `minSdk = 29`) in `< 5 µs` without per-socket JNI transitions.

use std::net::IpAddr;
use std::sync::{Arc, OnceLock, RwLock};

use kuku_proto::ip_in_same_cidr;
use serde::{Deserialize, Serialize};

/// Transport medium reported by Android `NetworkCapabilities`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AndroidTransportKind {
    Wifi,
    Ethernet,
    Cellular,
    Vpn,
    #[default]
    Other,
}

impl AndroidTransportKind {
    #[inline]
    pub fn is_physical_lan(self) -> bool {
        matches!(self, Self::Wifi | Self::Ethernet)
    }

    #[inline]
    pub fn is_physical_any(self) -> bool {
        matches!(self, Self::Wifi | Self::Ethernet | Self::Cellular)
    }
}

/// CIDR address or route entry reported by Android `LinkProperties`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidCidrEntry {
    pub ip: IpAddr,
    pub prefix_len: u8,
}

/// Per-`Network` snapshot pushed from `KukuNetworkTopologyMonitor.kt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidNetworkEntry {
    /// Handle returned by `Network.getNetworkHandle()` (`net_handle_t` for `android_setsocknetwork`).
    pub net_handle: u64,
    /// `NetworkCapabilities.NET_CAPABILITY_NOT_VPN`.
    #[serde(default)]
    pub is_not_vpn: bool,
    /// `NetworkCapabilities.NET_CAPABILITY_INTERNET`.
    #[serde(default)]
    pub has_internet: bool,
    /// Primary transport classification (`wifi`, `ethernet`, `cellular`, `vpn`, `other`).
    #[serde(default)]
    pub transport: AndroidTransportKind,
    /// OS interface name (`"wlan0"`, `"eth0"`, `"rmnet_data0"`, `"tun0"`, etc.).
    #[serde(default)]
    pub if_name: String,
    /// Assigned unicast addresses with real subnet prefix lengths.
    #[serde(default)]
    pub addrs: Vec<AndroidCidrEntry>,
    /// Routing table entries from `LinkProperties.getRoutes()`.
    #[serde(default)]
    pub routes: Vec<AndroidCidrEntry>,
    /// Default gateway address on this network, if present.
    #[serde(default)]
    pub gateway: Option<IpAddr>,
    /// Link MTU when reported (`LinkProperties.getMtu() > 0`).
    #[serde(default)]
    pub mtu: Option<u16>,
}

impl AndroidNetworkEntry {
    /// Returns `true` when this `Vpn` network hijacks default Internet routing (`0.0.0.0/0`,
    /// `0.0.0.0/1` + `128.0.0.0/1`, or `::/0` / `::/1`), indicating a forward-proxy TUN such as
    /// Clash / v2rayNG / sing-box rather than a pure split-route SD-WAN overlay.
    pub fn is_default_route_hijack_vpn(&self) -> bool {
        if self.is_not_vpn || self.transport != AndroidTransportKind::Vpn {
            return false;
        }
        let has_full_default = self.routes.iter().any(|r| r.prefix_len == 0);
        if has_full_default {
            return true;
        }
        let has_v4_low_half = self.routes.iter().any(|r| {
            r.prefix_len == 1 && matches!(r.ip, IpAddr::V4(v4) if v4.octets()[0] < 128)
        });
        let has_v4_high_half = self.routes.iter().any(|r| {
            r.prefix_len == 1 && matches!(r.ip, IpAddr::V4(v4) if v4.octets()[0] >= 128)
        });
        if has_v4_low_half && has_v4_high_half {
            return true;
        }
        self.addrs.iter().any(|a| match a.ip {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                o[0] == 198 && (o[1] == 18 || o[1] == 19)
            }
            IpAddr::V6(v6) => {
                let s = v6.segments();
                s[0] == 0xfc00 || (s[0] == 0xfdfe && s[1] == 0xdcba)
            }
        })
    }

    /// Returns the longest matching specific (non-default-hijack) route prefix length on this
    /// network for `dst`, or `None` if no specific route matches.
    pub fn longest_specific_route_match(&self, dst: IpAddr) -> Option<u8> {
        let mut best: Option<u8> = None;
        for a in &self.addrs {
            if a.ip.is_ipv4() == dst.is_ipv4()
                && a.prefix_len >= 8
                && ip_in_same_cidr(a.ip, dst, a.prefix_len)
            {
                best = Some(best.map_or(a.prefix_len, |prev| prev.max(a.prefix_len)));
            }
        }
        for r in &self.routes {
            if r.ip.is_ipv4() != dst.is_ipv4() {
                continue;
            }
            // Ignore full default (`0`) and `/1` global split-default hijack routes.
            if r.prefix_len <= 1 {
                continue;
            }
            if ip_in_same_cidr(r.ip, dst, r.prefix_len) {
                best = Some(best.map_or(r.prefix_len, |prev| prev.max(r.prefix_len)));
            }
        }
        best
    }
}

static ANDROID_NETWORKS: OnceLock<RwLock<Arc<Vec<AndroidNetworkEntry>>>> = OnceLock::new();

fn android_networks_store() -> &'static RwLock<Arc<Vec<AndroidNetworkEntry>>> {
    ANDROID_NETWORKS.get_or_init(|| RwLock::new(Arc::new(Vec::new())))
}

/// Returns the latest immutable Android `ConnectivityManager` network table (empty on non-Android
/// platforms unless populated in unit tests).
pub fn current_android_networks() -> Arc<Vec<AndroidNetworkEntry>> {
    android_networks_store()
        .read()
        .map(|g| Arc::clone(&g))
        .unwrap_or_else(|e| Arc::clone(&e.into_inner()))
}

/// Atomically replaces the Android network snapshot and bumps `NetworkEnvManager` epoch when the
/// topology changed.
pub fn update_android_networks(mut entries: Vec<AndroidNetworkEntry>) {
    entries.retain(|e| e.net_handle != 0);
    entries.sort_by_key(|e| e.net_handle);
    let changed = {
        let store = android_networks_store();
        let mut guard = store.write().unwrap_or_else(|e| e.into_inner());
        if **guard == entries {
            false
        } else {
            *guard = Arc::new(entries);
            true
        }
    };
    if changed {
        super::env::NetworkEnvManager::global()
            .notify_os_route_changed("android_connectivity_manager");
    }
}

/// Parses a JSON array of [`AndroidNetworkEntry`] emitted by `KukuNetworkTopologyMonitor.kt` and
/// updates the live Android network table.
pub fn update_android_networks_from_json(raw_json: &str) -> Result<usize, String> {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() {
        update_android_networks(Vec::new());
        return Ok(0);
    }
    let entries: Vec<AndroidNetworkEntry> = serde_json::from_str(trimmed)
        .map_err(|e| format!("invalid Android network topology JSON: {e}"))?;
    let count = entries.len();
    update_android_networks(entries);
    Ok(count)
}

/// Selects the optimal Android `net_handle` for dialing or sending to `dst`:
/// 1. If `dst` matches a specific physical Wi-Fi / Ethernet subnet (`NET_CAPABILITY_NOT_VPN`),
///    returns that physical LAN `net_handle` (bypassing Clash/v2rayNG `tun0` directly onto Wi-Fi!).
/// 2. If `dst` matches a specific non-default route on an active `TRANSPORT_VPN` network
///    (e.g. Tailscale `100.64.0.0/10`, EasyTier `10.144.0.0/16`, Radmin `26.0.0.0/8`, corporate VPN),
///    returns that VPN `net_handle` so SD-WAN overlay traffic is never forced off the VPN!
/// 3. If `prefer_physical_wan_bypass` is `true` (STUN / P2P hole-punching / physical WAN bypass
///    while a forward-proxy TUN is active), returns the highest-priority physical `NET_CAPABILITY_NOT_VPN`
///    `net_handle` (`Ethernet > Wifi > Cellular`).
pub fn select_android_net_handle_for_target_in(
    networks: &[AndroidNetworkEntry],
    dst: IpAddr,
    prefer_physical_wan_bypass: bool,
) -> Option<u64> {
    if networks.is_empty() || dst.is_loopback() || dst.is_unspecified() {
        return None;
    }

    // 1. Direct physical Wi-Fi / Ethernet subnet match
    let mut best_phys_lan: Option<(u8, u8, u64)> = None;
    for net in networks {
        if !net.is_not_vpn || !net.transport.is_physical_lan() {
            continue;
        }
        for a in &net.addrs {
            if a.ip.is_ipv4() == dst.is_ipv4()
                && a.prefix_len >= 8
                && ip_in_same_cidr(a.ip, dst, a.prefix_len)
            {
                let transport_prio = match net.transport {
                    AndroidTransportKind::Ethernet => 0u8,
                    AndroidTransportKind::Wifi => 1u8,
                    _ => 2u8,
                };
                let cand = (a.prefix_len, u8::MAX - transport_prio, net.net_handle);
                if best_phys_lan.is_none_or(|prev| (cand.0, cand.1) > (prev.0, prev.1)) {
                    best_phys_lan = Some(cand);
                }
            }
        }
    }
    if let Some((_, _, handle)) = best_phys_lan {
        return Some(handle);
    }

    // 2. Specific non-default route on an active VPN (Tailscale / EasyTier / WireGuard / Enterprise VPN)
    let mut best_vpn_specific: Option<(u8, u64)> = None;
    for net in networks {
        if net.is_not_vpn || net.transport != AndroidTransportKind::Vpn {
            continue;
        }
        if let Some(pfx) = net.longest_specific_route_match(dst)
            && best_vpn_specific.is_none_or(|(prev_pfx, _)| pfx > prev_pfx)
        {
            best_vpn_specific = Some((pfx, net.net_handle));
        }
    }
    if let Some((_, vpn_handle)) = best_vpn_specific {
        return Some(vpn_handle);
    }

    // 3. Physical WAN bypass (for STUN / direct P2P hole-punching when a default-hijack VPN is active)
    if !prefer_physical_wan_bypass {
        return None;
    }
    // Never bind cellular WWAN for private RFC1918 LAN targets
    let dst_is_private_v4 = matches!(dst, IpAddr::V4(v4) if v4.is_private());
    networks
        .iter()
        .filter(|n| {
            n.is_not_vpn
                && n.transport.is_physical_any()
                && !(dst_is_private_v4 && n.transport == AndroidTransportKind::Cellular)
                && n.addrs.iter().any(|a| a.ip.is_ipv4() == dst.is_ipv4())
        })
        .min_by_key(|n| {
            let internet_rank = if n.has_internet { 0u8 } else { 1u8 };
            let medium_rank = match n.transport {
                AndroidTransportKind::Ethernet => 0u8,
                AndroidTransportKind::Wifi => 1u8,
                AndroidTransportKind::Cellular => 2u8,
                _ => 3u8,
            };
            (internet_rank, medium_rank)
        })
        .map(|n| n.net_handle)
}

/// Convenience wrapper reading [`current_android_networks`].
pub fn select_android_net_handle_for_target(
    dst: IpAddr,
    prefer_physical_wan_bypass: bool,
) -> Option<u64> {
    let nets = current_android_networks();
    select_android_net_handle_for_target_in(&nets, dst, prefer_physical_wan_bypass)
}

/// Finds the Android `net_handle` owning `local_ip` on a `NET_CAPABILITY_NOT_VPN` or VPN interface.
pub fn find_android_net_handle_for_local_ip(local_ip: IpAddr) -> Option<u64> {
    let nets = current_android_networks();
    nets.iter()
        .find(|n| n.addrs.iter().any(|a| a.ip == local_ip))
        .map(|n| n.net_handle)
}

/// Binds a raw socket file descriptor to `net_handle` on Android via NDK `android_setsocknetwork`.
/// Returns `true` when the binding succeeded at the kernel/netd level (`false` on non-Android).
#[cfg(target_os = "android")]
pub fn bind_raw_fd_to_android_net_handle(raw_fd: std::os::fd::RawFd, net_handle: u64) -> bool {
    type AndroidSetSockNetworkFn = unsafe extern "C" fn(u64, libc::c_int) -> libc::c_int;
    static FN_CACHE: OnceLock<Option<AndroidSetSockNetworkFn>> = OnceLock::new();

    if raw_fd < 0 || net_handle == 0 {
        return false;
    }
    let Some(func) = *FN_CACHE.get_or_init(|| unsafe {
        const ANDROID_RTLD_NOLOAD: libc::c_int = 4;
        let mut sym = libc::dlsym(libc::RTLD_DEFAULT, c"android_setsocknetwork".as_ptr());
        if sym.is_null() {
            // `android_setsocknetwork` lives in NDK `libandroid.so` (not `libc.so`). Under
            // Android Bionic linker namespaces, fall back to `dlopen("libandroid.so", ...)`
            // (`RTLD_NOLOAD` first to reuse any loaded image, then `RTLD_NOW`) before `dlsym`.
            let mut handle = libc::dlopen(
                c"libandroid.so".as_ptr(),
                libc::RTLD_NOW | ANDROID_RTLD_NOLOAD,
            );
            if handle.is_null() {
                handle = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
            }
            if !handle.is_null() {
                sym = libc::dlsym(handle, c"android_setsocknetwork".as_ptr());
            }
        }
        if sym.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*mut libc::c_void, AndroidSetSockNetworkFn>(sym))
        }
    }) else {
        return false;
    };
    unsafe { func(net_handle, raw_fd) == 0 }
}

#[cfg(not(target_os = "android"))]
pub fn bind_raw_fd_to_android_net_handle(_raw_fd: i32, _net_handle: u64) -> bool {
    false
}

/// Applies Android `android_setsocknetwork` to `sock_ref` if a matching `net_handle` exists for
/// `local_ip` or `target_ip`. No-op on non-Android platforms.
pub fn bind_sockref_to_android_network(
    sock_ref: &socket2::SockRef<'_>,
    local_ip: Option<IpAddr>,
    target_ip: Option<IpAddr>,
    prefer_physical_wan_bypass: bool,
) -> bool {
    #[cfg(target_os = "android")]
    {
        use std::os::fd::AsRawFd;
        let handle = local_ip
            .and_then(find_android_net_handle_for_local_ip)
            .or_else(|| {
                target_ip.and_then(|dst| {
                    select_android_net_handle_for_target(dst, prefer_physical_wan_bypass)
                })
            });
        if let Some(h) = handle {
            return bind_raw_fd_to_android_net_handle(sock_ref.as_raw_fd(), h);
        }
        false
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (sock_ref, local_ip, target_ip, prefer_physical_wan_bypass);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_net_selector_bypasses_clash_tun_for_lan_and_wan_while_preserving_sdwan_routes() {
        let nets = vec![
            AndroidNetworkEntry {
                net_handle: 1001,
                is_not_vpn: true,
                has_internet: true,
                transport: AndroidTransportKind::Wifi,
                if_name: "wlan0".into(),
                addrs: vec![AndroidCidrEntry {
                    ip: "192.168.31.45".parse().unwrap(),
                    prefix_len: 24,
                }],
                routes: vec![AndroidCidrEntry {
                    ip: "0.0.0.0".parse().unwrap(),
                    prefix_len: 0,
                }],
                gateway: Some("192.168.31.1".parse().unwrap()),
                mtu: Some(1500),
            },
            // Proxy VPN hijacking 0.0.0.0/1 + 128.0.0.0/1 PLUS specific corporate/SD-WAN subnet 10.144.0.0/16
            AndroidNetworkEntry {
                net_handle: 2002,
                is_not_vpn: false,
                has_internet: true,
                transport: AndroidTransportKind::Vpn,
                if_name: "tun0".into(),
                addrs: vec![AndroidCidrEntry {
                    ip: "198.18.0.1".parse().unwrap(),
                    prefix_len: 15,
                }],
                routes: vec![
                    AndroidCidrEntry {
                        ip: "0.0.0.0".parse().unwrap(),
                        prefix_len: 1,
                    },
                    AndroidCidrEntry {
                        ip: "128.0.0.0".parse().unwrap(),
                        prefix_len: 1,
                    },
                    AndroidCidrEntry {
                        ip: "10.144.0.0".parse().unwrap(),
                        prefix_len: 16,
                    },
                ],
                gateway: None,
                mtu: Some(1400),
            },
        ];

        assert!(!nets[0].is_default_route_hijack_vpn());
        assert!(nets[1].is_default_route_hijack_vpn());

        // Same Wi-Fi LAN target MUST bind to physical Wi-Fi handle 1001, bypassing tun0!
        assert_eq!(
            select_android_net_handle_for_target_in(
                &nets,
                "192.168.31.88".parse().unwrap(),
                true
            ),
            Some(1001)
        );
        // Specific SD-WAN / corporate route 10.144.2.5 MUST stay on VPN handle 2002!
        assert_eq!(
            select_android_net_handle_for_target_in(
                &nets,
                "10.144.2.5".parse().unwrap(),
                true
            ),
            Some(2002)
        );
        // Public STUN / P2P hole-punch target MUST bind to physical Wi-Fi handle 1001 (not proxy exit)!
        assert_eq!(
            select_android_net_handle_for_target_in(
                &nets,
                "203.0.113.10".parse().unwrap(),
                true
            ),
            Some(1001)
        );
    }
}
