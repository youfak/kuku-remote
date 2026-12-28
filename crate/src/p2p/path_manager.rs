//! Continuous in-session path management & zero-disconnect make-before-break leg migration
//! (`p2p::path_manager`).
//!
//! Decouples the persistent authenticated KRP session (`KrpRemoteClient` + Host `SessionState`)
//! from its underlying transport leg (`WsStream` + per-leg `KrpE2eeHalfCipher` + `KRP-UDP`):
//! 1. **In-band E2EE candidate exchange (`"krp.p2p.ice.v2"`)**: Exchanges fresh LAN, SD-WAN
//!    overlay, UPnP, and STUN UDP candidates inside `0x7F` Full AEAD without relying on short
//!    signaling windows — working identically for same-account and cross-account guest sessions.
//! 2. **4-packet Full-MTU (`1,008B`) capacity & HMAC challenge**: Verifies mutual `transcript_id`
//!    ownership (`[0x7E, 0x21]` / `[0x7E, 0x22]`) and bidirectional full-MTU reachability
//!    (`PathChallengeFrame` `0x0201` -> `PathResponseFrame` `0x0202`, `rx_burst_mask >= 3/4`)
//!    before committing cutover.
//! 3. **Causal `PathCommitFrame` (`0x0203`) drain barrier**: Flushes `PathCommitFrame` as the final
//!    frame on `Leg_old` before switching writers/readers to `Leg_new`, guaranteeing `0` dropped
//!    bytes, `0` reordered bytes, `0` TCP port-mapping `RST`, `0` PTY detach, and `0` mic mute.
//! 4. **Hardware-grade Relay Full-AEAD lock**: Any migration targeting or arriving over a Relay or
//!    proxied socket unconditionally calls `lock_relay_full_only()` before sending or accepting
//!    the first byte.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use kuku_proto::{
    DirectCipherMode, EXT_ID_PATH_CHALLENGE_V1, EXT_ID_PATH_COMMIT_V1, EXT_ID_PATH_RESPONSE_V1,
    KrpBinaryExtPacket, OP_EXT_ENVELOPE, P2pIceEnvelopeV2, PathChallengeFrame, PathCommitFrame,
    PathResponseFrame, TransportPathKind,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, oneshot, watch};

use crate::client::{DirectNetwork, KrpRemoteClient};
use crate::e2ee::{
    E2EE_HANDSHAKE_LEN, E2EE_INNER_BINARY, KrpE2eeHalfCipher, constant_time_eq_34,
    derive_migration_leg_ciphers, is_client_migration_bind_frame,
};
use crate::server::is_lan_only_allowed_ip_with_policy;
use crate::udp_fast::HostUdpSessionHandle;
use crate::vault::{SavedHostBookmark, SavedHostEndpointScope, normalize_direct_endpoint_candidate};
use crate::ws::{WsFrame, WsStream, try_pop_ws_frame_stateful, write_ws_frame};

/// Maximum number of armed pending host migration slots retained globally.
const MAX_PENDING_MIGRATION_SLOTS: usize = 128;

/// Computes the fallback drain deadline while waiting for the causal `PathCommitFrame` barrier
/// at the tail of an outgoing leg (`Leg_old`).
///
/// Healthy migrations complete immediately upon receiving `PathCommitFrame` or EOF on `Leg_old`
/// (`0ms` artificial wait); this fallback floor (`2,200ms..=6,000ms`, scaling with `6 * prev_rtt_ms`)
/// prevents premature force-cutover from truncating in-flight `OP_TUNNEL_DATA` / `OP_TERM_DATA`
/// frames when migrating off a `300–500ms` high-latency relay onto a `<5ms` direct link.
#[inline]
pub fn compute_old_leg_commit_drain_timeout(prev_rtt_ms: u32) -> Duration {
    Duration::from_millis(u64::from(prev_rtt_ms).saturating_mul(6).clamp(2_200, 6_000))
}

/// TTL of an armed host migration slot awaiting candidate leg connection + `PATH_COMMIT`.
const PENDING_MIGRATION_SLOT_TTL: Duration = Duration::from_secs(8);

/// Minimum number of `1,008`-byte `PathChallengeFrame` probes (out of 4) that must arrive intact.
pub const MIN_MIGRATION_MTU_BURST_ACKS: u32 = 3;

/// Live snapshot of a KRP session's active underlying transport leg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTransportSnapshot {
    pub leg_id: u64,
    pub addr: String,
    pub peer_addr: Option<SocketAddr>,
    pub local_ip: Option<IpAddr>,
    pub via_relay: bool,
    pub via_proxy: bool,
    pub is_lan_endpoint: bool,
    pub transport_kind: TransportPathKind,
    pub direct_network: Option<DirectNetwork>,
    pub effective_encryption_mode: DirectCipherMode,
}

/// Thread-safe hot-swappable transport metadata handle with `< 1ms` `watch` change notifications.
pub struct ActiveTransportHandle {
    inner: RwLock<ActiveTransportSnapshot>,
    rev_tx: watch::Sender<u64>,
}

impl ActiveTransportHandle {
    pub fn new(initial: ActiveTransportSnapshot) -> Self {
        let (rev_tx, _) = watch::channel(1u64);
        Self {
            inner: RwLock::new(initial),
            rev_tx,
        }
    }

    pub fn snapshot(&self) -> ActiveTransportSnapshot {
        self.inner
            .read()
            .map(|g| g.clone())
            .unwrap_or(ActiveTransportSnapshot {
                leg_id: 1,
                addr: String::new(),
                peer_addr: None,
                local_ip: None,
                via_relay: true,
                via_proxy: false,
                is_lan_endpoint: false,
                transport_kind: TransportPathKind::OfficialRelay,
                direct_network: None,
                effective_encryption_mode: DirectCipherMode::Full,
            })
    }

    pub fn update(&self, next: ActiveTransportSnapshot) {
        if let Ok(mut g) = self.inner.write() {
            *g = next;
        }
        let next_rev = self.rev_tx.borrow().wrapping_add(1);
        let _ = self.rev_tx.send(next_rev);
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.rev_tx.subscribe()
    }
}

/// In-band `"krp.p2p.ice.v2"` RPC request payload sent inside `0x7F` Full AEAD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InbandMigrationOfferV2 {
    pub leg_id: u64,
    pub epoch: u64,
    pub target_kind: TransportPathKind,
    #[serde(default)]
    pub requested_direct_cipher: DirectCipherMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ice: Option<P2pIceEnvelopeV2>,
}

/// In-band `"krp.p2p.ice.v2"` RPC response payload returned by the Host inside `0x7F` Full AEAD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InbandMigrationReadyV2 {
    pub leg_id: u64,
    pub epoch: u64,
    pub selected_direct_cipher: DirectCipherMode,
    pub krp_tcp_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp_key_hex: Option<String>,
    #[serde(default)]
    pub ice: P2pIceEnvelopeV2,
    #[serde(default)]
    pub host_addrs: Vec<String>,
}

/// Verified host-side transport leg ready to be atomically spliced underneath `serve_krp_ws_stream`.
pub struct VerifiedHostMigrationLeg {
    pub leg_id: u64,
    pub epoch: u64,
    pub commit: PathCommitFrame,
    pub reader: ReadHalf<WsStream>,
    pub writer: WriteHalf<WsStream>,
    pub rx_buf: Vec<u8>,
    pub rx_frag: Option<(u8, Vec<u8>)>,
    pub host_tx: KrpE2eeHalfCipher,
    pub host_rx: KrpE2eeHalfCipher,
    pub peer_ip: Option<IpAddr>,
    pub is_lan: bool,
    pub is_relay_or_proxied: bool,
    pub mask_outbound: bool,
    pub is_tcp_control: bool,
    pub selected_direct_cipher: DirectCipherMode,
    pub udp_handle: Option<Arc<HostUdpSessionHandle>>,
    pub udp_inbound_rx: Option<mpsc::UnboundedReceiver<Vec<u8>>>,
}

/// Armed host migration slot awaiting an inbound `/krp/__migrate` (or outbound Relay) leg bind.
pub struct PendingHostMigrationRegistration {
    pub cbind: [u8; E2EE_HANDSHAKE_LEN],
    pub hbind: [u8; E2EE_HANDSHAKE_LEN],
    pub transcript_id: [u8; 32],
    pub leg_id: u64,
    pub epoch: u64,
    pub host_tx: KrpE2eeHalfCipher,
    pub host_rx: KrpE2eeHalfCipher,
    pub selected_direct_cipher: DirectCipherMode,
    pub lan_only_mode: bool,
    pub allow_overlay: bool,
    pub udp_handle: Option<Arc<HostUdpSessionHandle>>,
    pub udp_inbound_rx: Option<mpsc::UnboundedReceiver<Vec<u8>>>,
    pub deliver_tx: oneshot::Sender<VerifiedHostMigrationLeg>,
}

struct PendingSlotEntry {
    created_at: Instant,
    reg: PendingHostMigrationRegistration,
}

fn pending_host_migration_slots() -> &'static Mutex<Vec<PendingSlotEntry>> {
    static SLOTS: OnceLock<Mutex<Vec<PendingSlotEntry>>> = OnceLock::new();
    SLOTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Arms a host migration slot for up to [`PENDING_MIGRATION_SLOT_TTL`] (`8s`).
pub fn register_pending_host_migration_slot(reg: PendingHostMigrationRegistration) {
    let Ok(mut guard) = pending_host_migration_slots().lock() else {
        return;
    };
    let now = Instant::now();
    guard.retain(|entry| {
        now.saturating_duration_since(entry.created_at) < PENDING_MIGRATION_SLOT_TTL
            && !entry.reg.deliver_tx.is_closed()
    });
    if guard.len() >= MAX_PENDING_MIGRATION_SLOTS {
        guard.remove(0);
    }
    guard.push(PendingSlotEntry {
        created_at: now,
        reg,
    });
}

fn claim_pending_host_migration_slot(cbind: &[u8]) -> Option<PendingHostMigrationRegistration> {
    if !is_client_migration_bind_frame(cbind) {
        return None;
    }
    let Ok(mut guard) = pending_host_migration_slots().lock() else {
        return None;
    };
    let now = Instant::now();
    guard.retain(|entry| {
        now.saturating_duration_since(entry.created_at) < PENDING_MIGRATION_SLOT_TTL
            && !entry.reg.deliver_tx.is_closed()
    });
    let idx = guard
        .iter()
        .position(|entry| constant_time_eq_34(cbind, &entry.reg.cbind))?;
    Some(guard.swap_remove(idx).reg)
}

/// Accepts an inbound `/krp/__migrate` stream (over Direct TCP or `WsStream::Udp`), reading its
/// initial 34-byte `[0x7E, 0x21, cbind]` token and driving full-MTU challenge + commit handoff.
pub async fn accept_host_migration_leg_stream(
    mut stream: WsStream,
    mut rx_buf: Vec<u8>,
    has_proxy_headers: bool,
    mask_outbound: bool,
    is_lan: bool,
    peer_ip: Option<IpAddr>,
) -> std::io::Result<()> {
    let mut rx_frag: Option<(u8, Vec<u8>)> = None;
    let mut chunk = [0u8; 1024];
    let cbind_opt = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            while let Ok(Some(f)) = try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag) {
                match f {
                    WsFrame::Binary(b) => return Some(b),
                    WsFrame::Close(_) => return None,
                    _ => {}
                }
            }
            let Ok(n) = stream.read(&mut chunk).await else {
                return None;
            };
            if n == 0 {
                return None;
            }
            rx_buf.extend_from_slice(&chunk[..n]);
            if rx_buf.len() > 8192 {
                return None;
            }
        }
    })
    .await
    .ok()
    .flatten();
    let Some(cbind) = cbind_opt else {
        return Ok(());
    };
    let (reader, writer) = tokio::io::split(stream);
    accept_host_migration_prebound_halves(
        &cbind,
        reader,
        writer,
        rx_buf,
        rx_frag,
        has_proxy_headers,
        mask_outbound,
        is_lan,
        peer_ip,
    )
    .await
}

/// Drives host-side verification and `PATH_COMMIT` handoff once `[0x7E, 0x21, cbind]` has been read
/// (supporting Direct TCP `/krp/__migrate`, Direct `WsStream::Udp` `/krp/__migrate`, AND outbound
/// Relay WebSockets paired before `Hello`).
#[allow(clippy::too_many_arguments)]
pub async fn accept_host_migration_prebound_halves(
    cbind: &[u8],
    mut reader: ReadHalf<WsStream>,
    mut writer: WriteHalf<WsStream>,
    mut rx_buf: Vec<u8>,
    mut rx_frag: Option<(u8, Vec<u8>)>,
    has_proxy_headers: bool,
    mask_outbound: bool,
    is_lan: bool,
    peer_ip: Option<IpAddr>,
) -> std::io::Result<()> {
    let Some(mut reg) = claim_pending_host_migration_slot(cbind) else {
        let _ = write_ws_frame(&mut writer, 0x8, &[], mask_outbound).await;
        return Ok(());
    };
    let is_loopback = peer_ip.is_some_and(|ip| ip.to_canonical().is_loopback());
    let is_relay_or_proxied = mask_outbound
        || peer_ip.is_none()
        || has_proxy_headers
        || (!cfg!(test) && is_loopback);
    if reg.lan_only_mode
        && (is_relay_or_proxied
            || !peer_ip.is_some_and(|ip| {
                is_lan_only_allowed_ip_with_policy(ip, reg.allow_overlay)
            }))
    {
        let _ = write_ws_frame(&mut writer, 0x8, &[], mask_outbound).await;
        return Ok(());
    }
    let is_true_relay_or_http_proxy = mask_outbound || peer_ip.is_none() || has_proxy_headers;
    // Hardware-grade Relay / Proxy Full-AEAD lock: never allow Weak/Clear frames on any Relay or
    // proxied socket regardless of what mode was requested in the offer.
    let effective_cipher = if is_relay_or_proxied {
        reg.host_tx.lock_relay_full_only();
        reg.host_rx.lock_relay_full_only();
        if is_true_relay_or_http_proxy {
            reg.udp_handle = None;
            reg.udp_inbound_rx = None;
        } else if let Some(ref uhandle) = reg.udp_handle {
            uhandle.force_full_encryption_mode();
        }
        DirectCipherMode::Full
    } else {
        reg.selected_direct_cipher
    };

    if write_ws_frame(&mut writer, 0x2, &reg.hbind, mask_outbound)
        .await
        .is_err()
    {
        return Ok(());
    }

    let mut rx_burst_mask = 0u8;
    let mut chunk = [0u8; 4096];
    let mut sealed_scratch = Vec::with_capacity(256);
    let committed_opt = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            while let Ok(Some(raw_f)) = try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag) {
                match raw_f {
                    WsFrame::Close(_) => return None,
                    WsFrame::Ping(p) => {
                        if write_ws_frame(&mut writer, 0xA, &p, mask_outbound)
                            .await
                            .is_err()
                        {
                            return None;
                        }
                    }
                    WsFrame::Binary(mut sealed) => {
                        let Ok((inner_op, plain)) = reg.host_rx.open_full_in_place(&mut sealed)
                        else {
                            return None;
                        };
                        if inner_op != E2EE_INNER_BINARY || plain.first() != Some(&OP_EXT_ENVELOPE)
                        {
                            return None;
                        }
                        let Ok(ext_pkt) = KrpBinaryExtPacket::decode(plain) else {
                            return None;
                        };
                        match ext_pkt.ext_id {
                            EXT_ID_PATH_CHALLENGE_V1 => {
                                let Ok(ch) = PathChallengeFrame::decode_payload(&ext_pkt.payload)
                                else {
                                    return None;
                                };
                                if ch.leg_id != reg.leg_id
                                    || !ch.verify(&reg.transcript_id)
                                    || ch.probe_idx >= 8
                                {
                                    return None;
                                }
                                rx_burst_mask |= 1u8 << ch.probe_idx;
                                let resp = PathResponseFrame::signed(
                                    &reg.transcript_id,
                                    reg.leg_id,
                                    ch.epoch,
                                    ch.nonce,
                                    ch.probe_idx,
                                    rx_burst_mask,
                                );
                                let Ok(resp_plain) = resp.encode_ext_packet() else {
                                    return None;
                                };
                                if reg
                                    .host_tx
                                    .seal_into(E2EE_INNER_BINARY, &resp_plain, &mut sealed_scratch)
                                    .is_err()
                                {
                                    return None;
                                }
                                if write_ws_frame(
                                    &mut writer,
                                    0x2,
                                    &sealed_scratch,
                                    mask_outbound,
                                )
                                .await
                                .is_err()
                                {
                                    return None;
                                }
                            }
                            EXT_ID_PATH_COMMIT_V1 => {
                                let Ok(commit) = PathCommitFrame::decode_payload(&ext_pkt.payload)
                                else {
                                    return None;
                                };
                                if commit.new_leg_id != reg.leg_id
                                    || !commit.verify(&reg.transcript_id)
                                    || rx_burst_mask.count_ones() < MIN_MIGRATION_MTU_BURST_ACKS
                                {
                                    return None;
                                }
                                return Some(commit);
                            }
                            _ => return None,
                        }
                    }
                    _ => {}
                }
            }
            let Ok(n) = reader.read(&mut chunk).await else {
                return None;
            };
            if n == 0 {
                return None;
            }
            rx_buf.extend_from_slice(&chunk[..n]);
            if rx_buf.len() > 65_536 {
                return None;
            }
        }
    })
    .await
    .ok()
    .flatten();

    let Some(commit) = committed_opt else {
        let _ = write_ws_frame(&mut writer, 0x8, &[], mask_outbound).await;
        return Ok(());
    };

    // Determine whether this new leg uses TCP/TLS (where reliable UDP demotion is allowed) or
    // `WsStream::Udp` (where demoting `KRP-UDP` video into `UdpReliableStream` is forbidden, and
    // `uhandle` must be pre-confirmed on the exact `udp://` peer 4-tuple for Frame-0 KRP-UDP!).
    let unsplit_probe = reader.unsplit(writer);
    let udp_stream_peer_addr = match &unsplit_probe {
        WsStream::Udp(u) => Some(u.current_peer_addr()),
        _ => None,
    };
    let is_tcp_control = udp_stream_peer_addr.is_none();
    if let (Some(confirmed_sa), Some(uhandle)) = (udp_stream_peer_addr, reg.udp_handle.as_ref()) {
        uhandle.preconfirm_peer(confirmed_sa);
    }
    let (reader, writer) = tokio::io::split(unsplit_probe);

    let _ = reg.deliver_tx.send(VerifiedHostMigrationLeg {
        leg_id: reg.leg_id,
        epoch: reg.epoch,
        commit,
        reader,
        writer,
        rx_buf,
        rx_frag,
        host_tx: reg.host_tx,
        host_rx: reg.host_rx,
        peer_ip,
        is_lan,
        is_relay_or_proxied,
        mask_outbound,
        is_tcp_control,
        selected_direct_cipher: effective_cipher,
        udp_handle: reg.udp_handle,
        udp_inbound_rx: reg.udp_inbound_rx,
    });
    Ok(())
}

/// Client-side validated candidate leg ready for causal `PathCommitFrame` cutover.
pub struct ValidatedClientMigrationLeg {
    pub leg_id: u64,
    pub epoch: u64,
    pub endpoint: String,
    pub peer_addr: Option<SocketAddr>,
    pub local_ip: Option<IpAddr>,
    pub via_relay: bool,
    pub via_proxy: bool,
    pub is_lan_endpoint: bool,
    pub transport_kind: TransportPathKind,
    pub effective_encryption_mode: DirectCipherMode,
    pub measured_rtt_ms: u32,
    pub rx_burst_mask: u8,
    pub reader: ReadHalf<WsStream>,
    pub writer: WriteHalf<WsStream>,
    pub rx_buf: Vec<u8>,
    pub rx_frag: Option<(u8, Vec<u8>)>,
    pub client_tx: KrpE2eeHalfCipher,
    pub client_rx: KrpE2eeHalfCipher,
    pub shared_udp_transport: Option<std::sync::Arc<crate::udp_stream::SharedClientUdpTransport>>,
}

/// Dials a candidate leg (`ip:port`, `udp://ip:port`, or `ws(s)://relay/...`), performs mutual
/// `[0x7E, 0x21]` / `[0x7E, 0x22]` transcript binding, and validates `1,008`-byte full-MTU capacity
/// via a 4-packet `PathChallengeFrame` burst.
#[allow(clippy::too_many_arguments)]
pub async fn dial_and_validate_client_migration_leg(
    endpoint: &str,
    via_relay: bool,
    transport_kind: TransportPathKind,
    transcript_id: &[u8; 32],
    leg_id: u64,
    epoch: u64,
    negotiated_direct_cipher: DirectCipherMode,
    timeout: Duration,
) -> Result<ValidatedClientMigrationLeg, String> {
    dial_and_validate_client_migration_leg_with_udp_store(
        endpoint,
        via_relay,
        transport_kind,
        transcript_id,
        leg_id,
        epoch,
        negotiated_direct_cipher,
        timeout,
        None,
    )
    .await
}

/// Dials a candidate leg with an optional session-isolated [`super::candidate::VerifiedUdpPathStore`]
/// so `udp://` in-band migrations reuse the exact NAT-punched [`super::candidate::VerifiedUdpPath`]!
#[allow(clippy::too_many_arguments)]
pub async fn dial_and_validate_client_migration_leg_with_udp_store(
    endpoint: &str,
    via_relay: bool,
    transport_kind: TransportPathKind,
    transcript_id: &[u8; 32],
    leg_id: u64,
    epoch: u64,
    negotiated_direct_cipher: DirectCipherMode,
    timeout: Duration,
    verified_udp_store: Option<std::sync::Arc<super::candidate::VerifiedUdpPathStore>>,
) -> Result<ValidatedClientMigrationLeg, String> {
    let ws_path = if via_relay { "/krp" } else { "/krp/__migrate" };
    let started = Instant::now();
    let connect_fut = crate::ws::client_ws_connect_with_route(endpoint, ws_path, false);
    let ((stream, mut rx_buf, _relay_caps), via_proxy) = match verified_udp_store {
        Some(store) => {
            tokio::time::timeout(
                timeout,
                crate::udp_stream::with_verified_udp_path_store(store, connect_fut),
            )
            .await
        }
        None => tokio::time::timeout(timeout, connect_fut).await,
    }
    .map_err(|_| format!("migration dial timeout to {endpoint}"))?
    .map_err(|e| format!("migration dial failed to {endpoint}: {e}"))?;
    let peer_addr = stream.peer_addr();
    let local_ip = stream
        .local_addr()
        .map(|sa| sa.ip().to_canonical())
        .filter(|ip| !ip.is_unspecified());
    let shared_udp_transport = stream.shared_client_udp();
    let is_loopback = peer_addr.is_some_and(|sa| sa.ip().to_canonical().is_loopback());
    let is_relay_or_proxied = via_relay || via_proxy || (!cfg!(test) && is_loopback);
    let effective_cipher = if is_relay_or_proxied {
        DirectCipherMode::Full
    } else {
        negotiated_direct_cipher
    };
    let (cbind, expected_hbind, mut client_tx, mut client_rx, _, _) =
        derive_migration_leg_ciphers(transcript_id, leg_id, is_relay_or_proxied, effective_cipher)?;

    let (mut reader, mut writer) = tokio::io::split(stream);
    write_ws_frame(&mut writer, 0x2, &cbind, true)
        .await
        .map_err(|e| format!("migration cbind write failed: {e}"))?;

    let mut rx_frag: Option<(u8, Vec<u8>)> = None;
    let mut chunk = [0u8; 4096];
    let hbind_ok = tokio::time::timeout(Duration::from_millis(1500), async {
        loop {
            while let Ok(Some(f)) = try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag) {
                match f {
                    WsFrame::Binary(b) => return constant_time_eq_34(&b, &expected_hbind),
                    WsFrame::Ping(p) => {
                        if write_ws_frame(&mut writer, 0xA, &p, true).await.is_err() {
                            return false;
                        }
                    }
                    WsFrame::Close(_) => return false,
                    _ => {}
                }
            }
            let Ok(n) = reader.read(&mut chunk).await else {
                return false;
            };
            if n == 0 {
                return false;
            }
            rx_buf.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .unwrap_or(false);
    if !hbind_ok {
        let _ = write_ws_frame(&mut writer, 0x8, &[], true).await;
        return Err("migration host bind verification failed".into());
    }

    // Send 4-packet full-MTU (1,008B) `PathChallengeFrame` burst to validate MTU & measure real RTT.
    let mut nonce = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut nonce);
    let challenge_t0 = Instant::now();
    let mut sealed_scratch = Vec::with_capacity(1100);
    for idx in 0..4u8 {
        let ch = PathChallengeFrame::signed_full_mtu(transcript_id, leg_id, epoch, nonce, idx);
        let plain = ch.encode_ext_packet()?;
        client_tx.seal_into(E2EE_INNER_BINARY, &plain, &mut sealed_scratch)?;
        write_ws_frame(&mut writer, 0x2, &sealed_scratch, true)
            .await
            .map_err(|e| format!("migration challenge #{idx} write failed: {e}"))?;
    }

    let mut best_mask = 0u8;
    let mut first_rtt_ms: Option<u32> = None;
    let burst_ok = tokio::time::timeout(Duration::from_millis(1200), async {
        loop {
            while let Ok(Some(f)) = try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag) {
                match f {
                    WsFrame::Close(_) => return false,
                    WsFrame::Ping(p) => {
                        if write_ws_frame(&mut writer, 0xA, &p, true).await.is_err() {
                            return false;
                        }
                    }
                    WsFrame::Binary(mut sealed) => {
                        let Ok((inner_op, plain)) = client_rx.open_full_in_place(&mut sealed)
                        else {
                            return false;
                        };
                        if inner_op != E2EE_INNER_BINARY || plain.first() != Some(&OP_EXT_ENVELOPE)
                        {
                            return false;
                        }
                        let Ok(ext_pkt) = KrpBinaryExtPacket::decode(plain) else {
                            return false;
                        };
                        if ext_pkt.ext_id != EXT_ID_PATH_RESPONSE_V1 {
                            return false;
                        }
                        let Ok(resp) = PathResponseFrame::decode_payload(&ext_pkt.payload) else {
                            return false;
                        };
                        if resp.leg_id != leg_id
                            || resp.echoed_nonce != nonce
                            || !resp.verify(transcript_id)
                        {
                            return false;
                        }
                        if first_rtt_ms.is_none() {
                            first_rtt_ms =
                                Some((challenge_t0.elapsed().as_millis() as u32).max(1));
                        }
                        best_mask |= resp.rx_burst_mask;
                        if best_mask.count_ones() >= MIN_MIGRATION_MTU_BURST_ACKS {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
            let Ok(n) = reader.read(&mut chunk).await else {
                return false;
            };
            if n == 0 {
                return false;
            }
            rx_buf.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .unwrap_or(false);

    if !burst_ok {
        let _ = write_ws_frame(&mut writer, 0x8, &[], true).await;
        return Err(format!(
            "migration MTU challenge burst insufficient (mask=0b{best_mask:04b})"
        ));
    }

    let is_lan_endpoint = !via_relay && crate::discovery::is_endpoint_on_local_lan(endpoint, false);
    let measured_rtt_ms =
        first_rtt_ms.unwrap_or_else(|| (started.elapsed().as_millis() as u32).max(1));
    Ok(ValidatedClientMigrationLeg {
        leg_id,
        epoch,
        endpoint: endpoint.to_owned(),
        peer_addr,
        local_ip,
        via_relay,
        via_proxy,
        is_lan_endpoint,
        transport_kind,
        effective_encryption_mode: effective_cipher,
        measured_rtt_ms,
        rx_burst_mask: best_mask,
        reader,
        writer,
        rx_buf,
        rx_frag,
        client_tx,
        client_rx,
        shared_udp_transport,
    })
}

/// Strategy selected when silently upgrading an active Relay/WAN session to a better path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilentUpgradeStrategy {
    /// Both endpoints negotiated `KRP_HELLO_FLAG_INBAND_PATH_MIGRATION`: hot-swap transport leg
    /// underneath the running session with `0` disconnects even during active port forwards,
    /// PTY shells, mic uplink, or file transfers.
    InbandSeamless,
    /// Peer is a legacy host without `KRP_HELLO_FLAG_INBAND_PATH_MIGRATION` and no disruptive
    /// live workloads are active: safe to pre-warm a replacement client and `clone_stream_state_from`.
    LegacyClientSwap,
    /// Peer is a legacy host AND active port-mapping streams, PTY terminals, or file transfers
    /// are currently in flight: defer legacy client replacement so live tools never suffer `RST`.
    DeferActiveWorkloads,
}

/// Determines the safe silent-upgrade strategy for `existing`.
pub fn select_silent_upgrade_strategy(existing: &KrpRemoteClient) -> SilentUpgradeStrategy {
    if existing.supports_inband_path_migration() {
        SilentUpgradeStrategy::InbandSeamless
    } else if existing.has_disruptive_live_workloads() {
        SilentUpgradeStrategy::DeferActiveWorkloads
    } else {
        SilentUpgradeStrategy::LegacyClientSwap
    }
}

/// Unified cross-shell (`src-tauri`, `src-lite`, `src-ohos`, `cli`) bookmark direct-address
/// collector partitioning saved endpoints into `(lan_or_overlay_addrs, custom_wan_addrs)` while
/// stripping relay URLs, `peer:` aliases, and ephemeral public `udp://` STUN ports.
pub fn collect_bookmark_direct_addrs(bm: &SavedHostBookmark) -> (Vec<String>, Vec<String>) {
    let mut lan_addrs = Vec::new();
    let mut wan_addrs = Vec::new();
    let mut push_norm = |norm: String, scope: SavedHostEndpointScope| {
        let bucket = match scope {
            SavedHostEndpointScope::LocalLan | SavedHostEndpointScope::OverlayMesh => {
                &mut lan_addrs
            }
            SavedHostEndpointScope::Custom => &mut wan_addrs,
        };
        if !bucket.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&norm)) {
            bucket.push(norm);
        }
    };
    if let Some(norm) = normalize_direct_endpoint_candidate(&bm.addr) {
        let scope = crate::vault::classify_endpoint_scope(&norm);
        push_norm(norm, scope);
    }
    for ep in &bm.endpoints {
        let Some(norm) = normalize_direct_endpoint_candidate(&ep.addr) else {
            continue;
        };
        push_norm(norm, ep.scope);
    }
    (lan_addrs, wan_addrs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::e2ee::is_relay_allowed_krp_ws_frame;
    use crate::vault::SavedHostEndpoint;

    #[test]
    fn migration_leg_ciphers_enforce_relay_full_lock_and_distinct_per_leg_subkeys() {
        let tid = [0x5Au8; 32];
        assert!(
            derive_migration_leg_ciphers(&[0u8; 32], 2, false, DirectCipherMode::Full).is_err(),
            "all-zero transcript_id must be rejected"
        );
        assert!(
            derive_migration_leg_ciphers(&tid, 0, false, DirectCipherMode::Full).is_err(),
            "leg_id 0 must be rejected"
        );

        let (cb2, hb2, mut c_tx2, mut c_rx2, mut h_tx2, mut h_rx2) =
            derive_migration_leg_ciphers(&tid, 2, true, DirectCipherMode::None)
                .expect("relay leg 2 derivation");
        assert!(is_client_migration_bind_frame(&cb2));
        assert!(is_relay_allowed_krp_ws_frame(&cb2));
        assert!(is_relay_allowed_krp_ws_frame(&hb2));
        assert!(c_tx2.is_relay_locked());
        assert!(c_rx2.is_relay_locked());
        assert!(h_tx2.is_relay_locked());
        assert!(h_rx2.is_relay_locked());
        assert_eq!(c_tx2.direct_cipher_mode(), DirectCipherMode::Full);
        assert!(
            h_tx2.set_direct_cipher_mode(DirectCipherMode::Weak).is_err(),
            "relay-locked migration cipher must refuse downgrade"
        );

        let (cb3, _, c_tx3, _, _, mut h_rx3) =
            derive_migration_leg_ciphers(&tid, 3, false, DirectCipherMode::Weak)
                .expect("direct leg 3 derivation");
        assert_ne!(cb2, cb3, "distinct leg_ids must derive disjoint bind tokens");
        assert_eq!(c_tx3.direct_cipher_mode(), DirectCipherMode::Weak);

        let sealed = c_tx2
            .seal(E2EE_INNER_BINARY, b"hello-leg-2")
            .expect("seal leg 2");
        assert!(
            h_rx3.open_full_in_place(&mut sealed.clone()).is_err(),
            "cross-leg key isolation must reject frames sealed under another leg_id"
        );
        let mut buf = sealed;
        let (op, plain) = h_rx2.open_full_in_place(&mut buf).expect("open leg 2");
        assert_eq!(op, E2EE_INNER_BINARY);
        assert_eq!(plain, b"hello-leg-2");
        let _ = &mut c_rx2;
    }

    #[test]
    fn collect_bookmark_direct_addrs_partitions_lan_overlay_and_custom_while_filtering_relays() {
        let bm = SavedHostBookmark {
            host_id: "host-1".into(),
            host_name: "Workstation".into(),
            addr: "wss://relay.kukuvm.com/v1/relay/abc".into(),
            endpoints: vec![
                SavedHostEndpoint {
                    addr: "192.168.50.10:17582".into(),
                    scope: SavedHostEndpointScope::LocalLan,
                    last_ok_ms: 1,
                },
                SavedHostEndpoint {
                    addr: "26.10.20.30:17582".into(),
                    scope: SavedHostEndpointScope::OverlayMesh,
                    last_ok_ms: 2,
                },
                SavedHostEndpoint {
                    addr: "corp-vpn.internal:17582".into(),
                    scope: SavedHostEndpointScope::Custom,
                    last_ok_ms: 3,
                },
                SavedHostEndpoint {
                    addr: "udp://203.0.113.9:44123".into(),
                    scope: SavedHostEndpointScope::Custom,
                    last_ok_ms: 4,
                },
            ],
            security_pin: None,
            host_identity_pubkey_hex: None,
            peer_code: None,
            ..Default::default()
        };
        let (lan_or_overlay, custom_wan) = collect_bookmark_direct_addrs(&bm);
        assert_eq!(
            lan_or_overlay,
            vec!["192.168.50.10:17582", "26.10.20.30:17582"]
        );
        assert_eq!(custom_wan, vec!["corp-vpn.internal:17582"]);
    }
}
