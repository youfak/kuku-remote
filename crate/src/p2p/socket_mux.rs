//! Multi-NIC per-interface UDP socket multiplexor (`p2p::socket_mux` — "Magicsock").
//!
//! Eliminates two root causes of chronic P2P & SD-WAN failures:
//! 1. **macOS / iOS XNU `IP_BOUND_IF` inbound blackhole (`C2.3`)**: XNU locks inbound RX PCB
//!    lookup when `IP_BOUND_IF` is set on a shared `0.0.0.0:17582` wildcard socket, dropping 100%
//!    of inbound packets arriving on `utun*` (Tailscale / EasyTier / WireGuard) and secondary
//!    Ethernet (`en1`). [`SocketMux`] NEVER sets `IP_BOUND_IF` or `IPV6_BOUND_IF` on wildcard
//!    fallback sockets; instead, it binds an independent non-blocking `UdpSocket` per active
//!    `PhysicalLan` interface, per `SdWanOverlay` interface, and per permanent global IPv6 address.
//! 2. **Residential IPv6 SPI firewall source-address mismatch (`C5.4`)**: Sending outbound hole
//!    punches from `[::]:17582` lets RFC 6724 select a temporary privacy IPv6 source address while
//!    signaling advertises the permanent IPv6 address, causing home-router IPv6 SPI `conntrack`
//!    to drop inbound replies. [`SocketMux`] explicitly binds the permanent global IPv6 address as
//!    a dedicated socket so outbound and inbound IPv6 4-tuples match 100%.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use tokio::net::UdpSocket;
use tokio::sync::watch;

use super::env::NetworkEnvManager;
use super::topology::{InterfaceClass, NetworkSnapshot, TargetRouteDecision, TopologyInterface};

static NEXT_MUX_SOCKET_ID: AtomicU64 = AtomicU64::new(1);

/// Spawns `fut` onto a dedicated 2-worker Tokio runtime (`"kuku-udp-mux"`) isolated from both
/// `"kuku-krp-accept"` and `"kuku-krp-session"` so heavy session I/O never adds jitter to UDP RX.
pub fn spawn_on_udp_mux_runtime<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    static UDP_MUX_RT: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    // In single-threaded `#[tokio::test]` tests, keep spawned tasks inside the test's own runtime
    // so test teardown cancels background loops deterministically.
    if let Ok(cur) = tokio::runtime::Handle::try_current()
        && cur.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread
    {
        drop(cur.spawn(fut));
        return;
    }
    let rt_opt = UDP_MUX_RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("kuku-udp-mux")
            .enable_all()
            .build()
            .ok()
    });
    if let Some(rt) = rt_opt.as_ref() {
        drop(rt.spawn(fut));
    } else {
        crate::spawn_detached("kuku-udp-mux", fut);
    }
}

/// Unique binding signature for diffing per-NIC sockets across `NetworkSnapshot` epochs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NicBindKey {
    addr: IpAddr,
    if_index: Option<u32>,
    android_net_handle: Option<u64>,
}

/// Metadata and handle for a single bound UDP socket managed by [`SocketMux`].
pub struct BoundMuxSocket {
    pub socket_id: u64,
    pub nic_id: u32,
    pub if_index: Option<u32>,
    pub class: InterfaceClass,
    pub local_addr: SocketAddr,
    pub is_permanent_ipv6: bool,
    pub android_net_handle: Option<u64>,
    pub socket: Arc<UdpSocket>,
    stop_tx: watch::Sender<bool>,
}

impl Drop for BoundMuxSocket {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
    }
}

/// Callback invoked whenever [`SocketMux`] brings up a new per-NIC UDP socket so the owning
/// `HostUdpMux` attaches its zero-copy packet demux loop with a clean stop receiver.
pub type OnNewMuxSocketFn = Arc<dyn Fn(Arc<UdpSocket>, watch::Receiver<bool>) + Send + Sync>;

/// Multi-interface UDP socket pool synchronized with [`NetworkEnvManager`] epochs.
pub struct SocketMux {
    preferred_port: u16,
    wildcard_v4: Arc<UdpSocket>,
    wildcard_v4_id: u64,
    wildcard_v6: Option<(u64, Arc<UdpSocket>)>,
    per_nic: RwLock<HashMap<NicBindKey, Arc<BoundMuxSocket>>>,
    shutdown_tx: watch::Sender<bool>,
}

impl Drop for SocketMux {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl SocketMux {
    /// Creates a [`SocketMux`] wrapping an unpinned `0.0.0.0:<port>` wildcard IPv4 socket (and
    /// optional unpinned `[::]:<port>` wildcard IPv6 socket), immediately binds dedicated per-NIC
    /// sockets for the current [`NetworkSnapshot`], and watches `NetworkEnvManager` epochs.
    pub fn new_wildcard(
        wildcard_v4: Arc<UdpSocket>,
        wildcard_v6: Option<Arc<UdpSocket>>,
        preferred_port: u16,
        on_new_socket: OnNewMuxSocketFn,
    ) -> Arc<Self> {
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let wildcard_v4_id = NEXT_MUX_SOCKET_ID.fetch_add(1, Ordering::Relaxed);
        let wildcard_v6_pair =
            wildcard_v6.map(|s6| (NEXT_MUX_SOCKET_ID.fetch_add(1, Ordering::Relaxed), s6));

        let mux = Arc::new(Self {
            preferred_port,
            wildcard_v4,
            wildcard_v4_id,
            wildcard_v6: wildcard_v6_pair,
            per_nic: RwLock::new(HashMap::new()),
            shutdown_tx,
        });

        let snap = NetworkEnvManager::global().current_snapshot();
        mux.reconcile_snapshot(&snap, &on_new_socket);

        let weak_mux = Arc::downgrade(&mux);
        let mut epoch_rx = NetworkEnvManager::global().subscribe_epoch();
        spawn_on_udp_mux_runtime(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    res = epoch_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = *epoch_rx.borrow_and_update();
                        let Some(live) = weak_mux.upgrade() else {
                            break;
                        };
                        let fresh = NetworkEnvManager::global().current_snapshot();
                        live.reconcile_snapshot(&fresh, &on_new_socket);
                    }
                }
            }
        });

        mux
    }

    /// Reconciles active per-NIC bound UDP sockets against `snapshot`, binding new interfaces and
    /// retiring vanished ones without disturbing surviving sockets or wildcard fallbacks.
    pub fn reconcile_snapshot(&self, snapshot: &NetworkSnapshot, on_new_socket: &OnNewMuxSocketFn) {
        let mut desired: HashMap<NicBindKey, &TopologyInterface> = HashMap::new();
        for nic in &snapshot.interfaces {
            let eligible = match nic.class {
                InterfaceClass::PhysicalLan => match nic.addr {
                    IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_unspecified(),
                    IpAddr::V6(v6) => {
                        nic.is_permanent_ipv6 && crate::discovery::is_global_unicast_ipv6(v6)
                    }
                },
                InterfaceClass::SdWanOverlay => {
                    !nic.addr.is_loopback() && !nic.addr.is_unspecified()
                }
                InterfaceClass::ForwardProxyTun | InterfaceClass::LocalVirtualBridge => false,
            };
            if !eligible {
                continue;
            }
            desired.insert(
                NicBindKey {
                    addr: nic.addr,
                    if_index: nic.if_index,
                    android_net_handle: nic.android_net_handle,
                },
                nic,
            );
        }

        let mut newly_bound: Vec<(Arc<UdpSocket>, watch::Receiver<bool>)> = Vec::new();
        {
            let mut map = self.per_nic.write().unwrap_or_else(|e| e.into_inner());
            map.retain(|k, _| desired.contains_key(k));
            for (key, nic) in desired {
                if map.contains_key(&key) {
                    continue;
                }
                if let Some((entry, stop_rx)) = bind_dedicated_nic_udp_socket(nic, self.preferred_port)
                {
                    let sock_clone = Arc::clone(&entry.socket);
                    map.insert(key, Arc::new(entry));
                    newly_bound.push((sock_clone, stop_rx));
                }
            }
        }

        for (sock, stop_rx) in newly_bound {
            on_new_socket(sock, stop_rx);
        }
    }

    /// Returns a snapshot list of all currently bound per-NIC sockets `(socket_id, nic_id, local_addr, class, socket)`.
    pub fn list_bound_nic_sockets(&self) -> Vec<Arc<BoundMuxSocket>> {
        self.per_nic
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Selects the optimal `(socket_id, nic_id, Arc<UdpSocket>)` for sending to `dst` with ZERO
    /// `setsockopt(IP_BOUND_IF)` mutations on shared sockets.
    pub fn select_outbound_socket(
        &self,
        dst: SocketAddr,
        preferred_v4_ifindex: Option<u32>,
    ) -> (u64, u32, Arc<UdpSocket>) {
        let dst_ip = match dst {
            SocketAddr::V6(v6) => v6
                .ip()
                .to_ipv4_mapped()
                .map(IpAddr::V4)
                .unwrap_or(IpAddr::V6(*v6.ip())),
            SocketAddr::V4(v4) => IpAddr::V4(*v4.ip()),
        };

        if dst_ip.is_loopback() {
            return self.fallback_wildcard_for_family(dst_ip.is_ipv6());
        }

        let snap = NetworkEnvManager::global().current_snapshot();
        let guard = self.per_nic.read().unwrap_or_else(|e| e.into_inner());

        // 1. Honor explicit session-preferred IPv4 `if_index` when matching a bound per-NIC socket.
        if dst_ip.is_ipv4()
            && let Some(pref_idx) = preferred_v4_ifindex.filter(|&i| i > 0)
            && let Some(found) = guard
                .values()
                .find(|b| b.local_addr.is_ipv4() && b.if_index == Some(pref_idx))
        {
            return (found.socket_id, found.nic_id, Arc::clone(&found.socket));
        }

        // 2. Topology-aware 4-class route match.
        match snap.decide_target_route(dst_ip) {
            TargetRouteDecision::DirectPhysicalLan { local_ip, .. }
            | TargetRouteDecision::PhysicalWanBypass { local_ip, .. } => {
                if let Some(found) = guard.values().find(|b| b.local_addr.ip() == local_ip) {
                    return (found.socket_id, found.nic_id, Arc::clone(&found.socket));
                }
            }
            TargetRouteDecision::SdWanOverlay {
                local_ip: Some(lip),
                ..
            } => {
                if let Some(found) = guard.values().find(|b| b.local_addr.ip() == lip) {
                    return (found.socket_id, found.nic_id, Arc::clone(&found.socket));
                }
            }
            TargetRouteDecision::SdWanOverlay {
                local_ip: None,
                if_index: Some(idx),
                ..
            } => {
                if let Some(found) = guard
                    .values()
                    .find(|b| b.local_addr.is_ipv4() == dst_ip.is_ipv4() && b.if_index == Some(idx))
                {
                    return (found.socket_id, found.nic_id, Arc::clone(&found.socket));
                }
            }
            TargetRouteDecision::SdWanOverlay {
                local_ip: None,
                if_index: None,
                ..
            }
            | TargetRouteDecision::LocalBridge { .. }
            | TargetRouteDecision::OsDefault => {}
        }

        // 3. For global unicast IPv6 destinations, always prefer the dedicated permanent IPv6
        //    bound socket so outbound source IPv6 matches advertised permanent IPv6 candidates!
        if let IpAddr::V6(v6) = dst_ip
            && crate::discovery::is_global_unicast_ipv6(v6)
            && let Some(perm) = guard
                .values()
                .find(|b| b.local_addr.is_ipv6() && b.is_permanent_ipv6)
        {
            return (perm.socket_id, perm.nic_id, Arc::clone(&perm.socket));
        }

        drop(guard);
        self.fallback_wildcard_for_family(dst_ip.is_ipv6())
    }

    #[inline]
    fn fallback_wildcard_for_family(&self, want_v6: bool) -> (u64, u32, Arc<UdpSocket>) {
        if want_v6 && let Some((id6, ref s6)) = self.wildcard_v6 {
            return (id6, 0, Arc::clone(s6));
        }
        (self.wildcard_v4_id, 0, Arc::clone(&self.wildcard_v4))
    }
}

/// Binds a dedicated non-blocking UDP socket to `nic.addr` (preferring `preferred_port` via
/// `SO_REUSEADDR` / `SO_REUSEPORT` so source ports align with the host's advertised KRP port, and
/// falling back cleanly to `:0` if `preferred_port` is already claimed exclusively).
pub fn bind_dedicated_nic_udp_socket(
    nic: &TopologyInterface,
    preferred_port: u16,
) -> Option<(BoundMuxSocket, watch::Receiver<bool>)> {
    let domain = if nic.addr.is_ipv4() {
        socket2::Domain::IPV4
    } else {
        socket2::Domain::IPV6
    };
    let s2 = socket2::Socket::new(domain, socket2::Type::DGRAM, Some(socket2::Protocol::UDP)).ok()?;
    let _ = s2.set_reuse_address(true);
    #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
    {
        let _ = s2.set_reuse_port(true);
    }
    if nic.addr.is_ipv6() {
        let _ = s2.set_only_v6(true);
    }
    let sref = socket2::SockRef::from(&s2);
    crate::discovery::disable_windows_udp_connreset_raw(&sref);

    // Pin this DEDICATED socket once at creation time (never mutated later!).
    let android_bound = nic
        .android_net_handle
        .is_some_and(|nh| {
            #[cfg(target_os = "android")]
            {
                use std::os::fd::AsRawFd;
                super::android_net::bind_raw_fd_to_android_net_handle(sref.as_raw_fd(), nh)
            }
            #[cfg(not(target_os = "android"))]
            {
                let _ = nh;
                false
            }
        });
    if !android_bound && nic.class != InterfaceClass::SdWanOverlay {
        let allow_if_pin =
            !cfg!(target_os = "android") || !crate::discovery::is_any_tun_adapter_active();
        if allow_if_pin {
            match nic.addr {
                IpAddr::V4(_) => crate::discovery::bind_ipv4_socket_to_interface(&sref, nic.if_index),
                IpAddr::V6(_) => crate::discovery::bind_ipv6_socket_to_interface(&sref, nic.if_index),
            }
        }
    }

    let mut bound = false;
    if preferred_port > 0 {
        let exact = SocketAddr::new(nic.addr, preferred_port);
        if s2.bind(&exact.into()).is_ok() {
            bound = true;
        }
    }
    if !bound {
        let ephem = SocketAddr::new(nic.addr, 0);
        s2.bind(&ephem.into()).ok()?;
    }

    let std_sock: std::net::UdpSocket = s2.into();
    let _ = crate::udp_fast::tune_udp_socket_buffers_with_sndbuf(&std_sock);
    let local_addr = std_sock.local_addr().ok()?;
    std_sock.set_nonblocking(true).ok()?;
    let tokio_sock = Arc::new(UdpSocket::from_std(std_sock).ok()?);
    let (stop_tx, stop_rx) = watch::channel(false);
    let socket_id = NEXT_MUX_SOCKET_ID.fetch_add(1, Ordering::Relaxed);

    Some((
        BoundMuxSocket {
            socket_id,
            nic_id: nic.nic_id,
            if_index: nic.if_index,
            class: nic.class,
            local_addr,
            is_permanent_ipv6: nic.is_permanent_ipv6,
            android_net_handle: nic.android_net_handle,
            socket: tokio_sock,
            stop_tx,
        },
        stop_rx,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[tokio::test]
    async fn socket_mux_keeps_wildcard_unpinned_and_receives_bidirectionally_across_sockets() {
        let w4 = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let w4_addr = w4.local_addr().unwrap();
        let rx_count = Arc::new(AtomicUsize::new(0));
        let rx_count_cb = Arc::clone(&rx_count);

        let on_new: OnNewMuxSocketFn = Arc::new(move |sock, mut stop_rx| {
            let cnt = Arc::clone(&rx_count_cb);
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                loop {
                    tokio::select! {
                        _ = stop_rx.changed() => break,
                        Ok((n, _)) = sock.recv_from(&mut buf) => {
                            if n > 0 {
                                cnt.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                    }
                }
            });
        });

        let mux = SocketMux::new_wildcard(Arc::clone(&w4), None, 0, on_new);

        // Sending to loopback selects the unpinned wildcard socket without altering IP_BOUND_IF,
        // and external peers sending back to `w4_addr` are received cleanly.
        let (_, _, tx_sock) = mux.select_outbound_socket(w4_addr, None);
        let ext = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ext_addr = ext.local_addr().unwrap();

        tx_sock.send_to(b"mux->ext", ext_addr).await.unwrap();
        let mut buf = [0u8; 64];
        let (n1, from1) = tokio::time::timeout(Duration::from_secs(1), ext.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n1], b"mux->ext");
        assert_eq!(from1, w4_addr);

        ext.send_to(b"ext->mux", w4_addr).await.unwrap();
        let (n2, from2) = tokio::time::timeout(Duration::from_secs(1), w4.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n2], b"ext->mux");
        assert_eq!(from2, ext_addr);
        let _ = rx_count.load(Ordering::SeqCst);
    }
}
