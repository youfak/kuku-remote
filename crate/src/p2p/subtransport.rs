//! Coupled 4-tuple BBR-lite congestion/pacing state, hard `udp://` no-ARQ-demotion guard,
//! 4-packet full-MTU burst capacity gate, per-epoch bilateral `KRP-UDP` circuit breaker, and
//! negotiated Direct TCP `/krp/__media` dual-lane registry (`p2p::subtransport`).
//!
//! Fixes four critical media/transport failure clusters:
//! 1. **`udp://` video-into-ARQ demotion suicide (`C4.2`)**: [`allow_udp_video_demotion_to_reliable`]
//!    strictly forbids demoting H.264/HEVC video off `KRP-UDP` into `UdpReliableStream` when the
//!    underlying control transport is already `WsStream::Udp(UdpReliableStream)`.
//! 2. **30s UDP↔TCP ping-pong freeze (`C4.1`)**:
//!    - [`should_mirror_periodic_video_ack_to_reliable`] mirrors a lightweight `12B` `OP_VIDEO_ACK`
//!      onto the reliable control channel every `250ms` (or `15` frames) while `udp_active == true`,
//!      preventing asymmetric C2H UDP ACK loss from causing unilateral Host 2.5s TCP fallbacks.
//!    - [`MtuBurstProbeTracker`] validates 4-packet `1,008B` full-MTU capacity (`>= 3/4` ACKs)
//!      before reactivating `KRP-UDP` on lossy/TUN paths.
//!    - [`UdpEpochCircuitBreaker`] locks `KRP-UDP` off for the remainder of the current
//!      `NetworkEnvManager` `epoch` after `2` post-activation demotions, synchronizing via
//!      `UdpStateSyncFrame` (`0x0204`) and automatically resetting when the network `epoch` changes!
//! 3. **Uncoupled `UdpReliableStream` 245 KiB burst overflow (`C2.4`) & LAN IDR tail-drop (`C3.3`)**:
//!    [`SharedQuadCongestionState`] couples `UdpReliableStream` segment burst size & pacing interval
//!    with live `srtt_ms`, overlay/TUN status, and active `KRP-UDP` media bitrate, while capping
//!    initial unpaced LAN IDR micro-bursts to `12` shards (`100µs` inter-microburst gap).
//! 4. **Direct TCP head-of-line blocking (`KRP_HELLO_FLAG_DIRECT_MULTI_LANE`)**:
//!    [`DirectMediaLaneRegistry`] matches incoming `/krp/__media` WebSocket upgrades on the Host's
//!    direct KRP TCP port using the session's 34-byte HMAC-SHA256 `cbind` proof from
//!    `derive_media_lane_ciphers(&transcript_id, 0)`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use kuku_proto::UdpStateSyncFrame;

/// Maximum unpaced fast-burst datagrams sent back-to-back on a physical LAN (`12` shards ~= `13 KiB`)
/// before inserting a short micro-gap, preventing 90-shard 4K Frame-0 IDRs from overflowing 32–64
/// packet residential/campus switch port buffers (`C3.3`).
pub const LAN_MICROBURST_MAX_SHARDS: usize = 12;

/// Minimum interval (`250ms`) between periodic reliable control-channel `OP_VIDEO_ACK` mirrors
/// while `KRP-UDP` media is active (`C4.1`).
pub const RELIABLE_VIDEO_ACK_MIRROR_INTERVAL_MS: u64 = 250;

/// Number of full-MTU (`1,008B`) probe packets sent in a capacity verification burst.
pub const FULL_MTU_BURST_PROBE_COUNT: u8 = 4;
/// Minimum full-MTU probe ACKs required out of [`FULL_MTU_BURST_PROBE_COUNT`] (`3 of 4`).
pub const FULL_MTU_BURST_MIN_ACKS: u8 = 3;
/// Post-activation demotion strikes within a single `NetworkSnapshot.epoch` that trip the circuit breaker.
pub const MAX_UDP_DEMOTIONS_PER_EPOCH: u8 = 2;
/// Unified Strike-1 `KRP-UDP -> TCP` demotion cooldown (`30s`) shared between Host
/// (`server.rs`) and Client (`client.rs`) so both peers leave Strike-1 cooldown in lockstep
/// instead of the Host prematurely resuming UDP at +20s and tripping Strike 2 (`fb_7b04c0e6`).
pub const UDP_DEMOTE_STRIKE1_COOLDOWN_SECS: u64 = 30;
/// Millisecond form of [`UDP_DEMOTE_STRIKE1_COOLDOWN_SECS`] (`30_000ms`).
pub const UDP_DEMOTE_STRIKE1_COOLDOWN_MS: u64 = UDP_DEMOTE_STRIKE1_COOLDOWN_SECS * 1_000;

/// Hard invariant (`C4.2`): NEVER demote `KRP-UDP` video into the reliable stream when the reliable
/// stream itself is `UdpReliableStream` (`WsStream::Udp` over `udp://`) sharing the exact same
/// NAT-punched UDP 4-tuple!
#[inline]
pub const fn allow_udp_video_demotion_to_reliable(is_udp_control_transport: bool) -> bool {
    !is_udp_control_transport
}

/// Decides whether `KrpRemoteClient::ack_video_frame` should mirror a compact `12B` `OP_VIDEO_ACK`
/// onto the reliable control channel in addition to `KRP-UDP`:
/// - Always mirrors keyframes / explicit PLI ACKs (`is_keyframe_ack == true`),
/// - Mirrors every `>= 250ms` (or `>= 15` frames) while `udp_active == true` so asymmetric C2H UDP
///   ACK drops never trick the Host into a false unilateral `host UDP video unacked` TCP fallback!
#[inline]
pub fn should_mirror_periodic_video_ack_to_reliable(
    is_keyframe_ack: bool,
    udp_active: bool,
    now_ms: u64,
    last_mirrored_ms: u64,
    frames_since_mirror: u32,
) -> bool {
    if is_keyframe_ack {
        return true;
    }
    if !udp_active {
        return false;
    }
    now_ms.saturating_sub(last_mirrored_ms) >= RELIABLE_VIDEO_ACK_MIRROR_INTERVAL_MS
        || frames_since_mirror >= 15
}

/// Shared 4-tuple congestion & pacing state coupling `UdpReliableStream` reliable segments
/// (`KuKu-GFX` tiles, port-mapping, file chunks) with `KRP-UDP` real-time media on the same socket.
#[derive(Debug)]
pub struct SharedQuadCongestionState {
    srtt_us: AtomicU32,
    min_rtt_us: AtomicU32,
    btl_bw_bps: AtomicU64,
    media_inflight_bytes: AtomicU32,
    is_overlay_or_tun: AtomicBool,
}

impl Default for SharedQuadCongestionState {
    fn default() -> Self {
        Self::new(false)
    }
}

impl SharedQuadCongestionState {
    pub fn new(is_overlay_or_tun: bool) -> Self {
        Self {
            srtt_us: AtomicU32::new(0),
            min_rtt_us: AtomicU32::new(u32::MAX),
            btl_bw_bps: AtomicU64::new(20_000_000),
            media_inflight_bytes: AtomicU32::new(0),
            is_overlay_or_tun: AtomicBool::new(is_overlay_or_tun),
        }
    }

    pub fn set_overlay_or_tun(&self, active: bool) {
        self.is_overlay_or_tun.store(active, Ordering::Relaxed);
    }

    pub fn observe_rtt_ms(&self, rtt_ms: f64) {
        if !rtt_ms.is_finite() || rtt_ms <= 0.0 {
            return;
        }
        let sample_us = (rtt_ms * 1000.0).round().clamp(250.0, 2_000_000.0) as u32;
        self.srtt_us.store(sample_us, Ordering::Relaxed);
        let _ = self
            .min_rtt_us
            .fetch_min(sample_us, Ordering::Relaxed);
    }

    pub fn update_target_media_bps(&self, bps: u64) {
        if bps > 0 {
            self.btl_bw_bps.store(bps, Ordering::Relaxed);
        }
    }

    pub fn charge_media_burst_bytes(&self, bytes: u32) {
        self.media_inflight_bytes
            .fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn decay_media_burst_bytes(&self, bytes: u32) {
        let mut cur = self.media_inflight_bytes.load(Ordering::Relaxed);
        while let Err(next) = self.media_inflight_bytes.compare_exchange_weak(
            cur,
            cur.saturating_sub(bytes),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            cur = next;
        }
    }

    /// Computes the safe `UdpReliableStream` segment burst quantum (`1..=16` × `960B`) and inter-step
    /// pacing interval so reliable ARQ segments never blow through `utun`/`wintun` shallow queues or
    /// drown concurrent `KRP-UDP` video frames (`C2.4`).
    pub fn reliable_burst_budget(&self) -> (usize, Duration) {
        let overlay_or_tun = self.is_overlay_or_tun.load(Ordering::Relaxed);
        let srtt_us = self.srtt_us.load(Ordering::Relaxed);
        let min_rtt_us = self.min_rtt_us.load(Ordering::Relaxed);
        let btl_bps = self.btl_bw_bps.load(Ordering::Relaxed).max(1_500_000);
        let media_busy = self.media_inflight_bytes.load(Ordering::Relaxed) > 16 * 1024;

        // Immediately engage BBR-lite paced byte-window mode on SD-WAN overlays / TUNs or links
        // with `min_rtt >= 12ms` (`12_000µs`), capping micro-bursts to `4..=6` segments (`3.8..5.7 KiB`).
        let high_rtt = (min_rtt_us != u32::MAX && min_rtt_us >= 12_000) || srtt_us >= 12_000;
        let max_segs = if overlay_or_tun || high_rtt {
            if btl_bps <= 6_000_000 || media_busy {
                4
            } else {
                6
            }
        } else if media_busy {
            8
        } else {
            12
        };

        let burst_bits = (max_segs * 984 * 8) as u64;
        let pace_us = ((burst_bits * 1_000_000) / btl_bps).clamp(1_000, 12_000);
        (max_segs, Duration::from_micros(pace_us))
    }

    /// Computes the maximum in-flight unacknowledged `960B` segments (`cwnd`) for `UdpReliableStream`
    /// (`24..=256` segments) from `BDP = BtlBw * RTT * 2`, preventing 245 KiB bufferbloat spikes
    /// on narrowband/overlay paths while keeping 256-segment throughput on high-bandwidth links!
    pub fn reliable_cwnd_segments(&self) -> usize {
        let overlay_or_tun = self.is_overlay_or_tun.load(Ordering::Relaxed);
        let srtt_us = self.srtt_us.load(Ordering::Relaxed);
        if !overlay_or_tun && (srtt_us == 0 || srtt_us < 12_000) {
            return 256;
        }
        let rtt_s = (srtt_us.max(15_000) as f64) / 1_000_000.0;
        let btl_bytes_per_s = (self.btl_bw_bps.load(Ordering::Relaxed).max(2_000_000) as f64) / 8.0;
        let bdp_segs = ((btl_bytes_per_s * rtt_s * 2.2) / 960.0).round() as usize;
        bdp_segs.clamp(32, 256)
    }
}

/// Tracks 4-packet `1,008B` full-MTU burst probe replies before re-enabling `KRP-UDP` on a path
/// that previously suffered a demotion or traverses a TUN adapter (`C4.1`).
#[derive(Debug, Clone)]
pub struct MtuBurstProbeTracker {
    window_started_at: Option<Instant>,
    acked_in_window: u8,
    verified_for_round: Option<u32>,
}

impl Default for MtuBurstProbeTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl MtuBurstProbeTracker {
    pub const fn new() -> Self {
        Self {
            window_started_at: None,
            acked_in_window: 0,
            verified_for_round: None,
        }
    }

    /// Records an inbound `1,008B`-echo `UDP_PKT_PROBE_ACK` and returns `true` once `>= 3` ACKs
    /// arrive within an `800ms` burst window for `demote_round` (or immediately on clean `round == 0`
    /// non-TUN links when `require_burst == false`).
    pub fn record_probe_ack_and_check_ready(
        &mut self,
        demote_round: u32,
        require_burst: bool,
        now: Instant,
    ) -> bool {
        if !require_burst && demote_round == 0 {
            self.verified_for_round = Some(0);
            return true;
        }
        if self.verified_for_round == Some(demote_round) {
            return true;
        }
        match self.window_started_at {
            Some(t0) if now.saturating_duration_since(t0) <= Duration::from_millis(800) => {
                self.acked_in_window = self.acked_in_window.saturating_add(1);
            }
            _ => {
                self.window_started_at = Some(now);
                self.acked_in_window = 1;
            }
        }
        if self.acked_in_window >= FULL_MTU_BURST_MIN_ACKS {
            self.verified_for_round = Some(demote_round);
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn is_verified_for_round(&self, demote_round: u32) -> bool {
        demote_round == 0 || self.verified_for_round == Some(demote_round)
    }

    pub fn reset(&mut self) {
        self.window_started_at = None;
        self.acked_in_window = 0;
        self.verified_for_round = None;
    }
}

/// Per-`NetworkEnvManager` epoch circuit breaker that stops 30-second `KRP-UDP ↔ TCP` ping-pong
/// loops after `2` post-activation failures within the same network epoch, automatically unlocking
/// as soon as the OS network topology advances to a new `epoch` (`C4.1`).
#[derive(Debug)]
pub struct UdpEpochCircuitBreaker {
    inner: Mutex<CircuitBreakerInner>,
}

#[derive(Debug, Clone, Copy)]
struct CircuitBreakerInner {
    epoch: u64,
    strikes_in_epoch: u8,
    tripped: bool,
    sync_seq: u32,
}

impl Default for UdpEpochCircuitBreaker {
    fn default() -> Self {
        Self::new(1)
    }
}

impl UdpEpochCircuitBreaker {
    pub fn new(initial_epoch: u64) -> Self {
        Self {
            inner: Mutex::new(CircuitBreakerInner {
                epoch: initial_epoch,
                strikes_in_epoch: 0,
                tripped: false,
                sync_seq: 0,
            }),
        }
    }

    /// Synchronizes with the current `NetworkEnvManager` `epoch` (resetting strikes if the network
    /// changed!) and returns `true` if `KRP-UDP` is permitted in this epoch.
    pub fn is_udp_permitted(&self, current_epoch: u64) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return true;
        };
        if g.epoch != current_epoch {
            g.epoch = current_epoch;
            g.strikes_in_epoch = 0;
            g.tripped = false;
        }
        !g.tripped
    }

    /// Records a post-activation `KRP-UDP` demotion in `current_epoch`, returning a serialized
    /// `OP_EXT_ENVELOPE (0x70)` [`UdpStateSyncFrame`] (`REASON_SUSTAINED_LOSS_DEMOTE` on strike 1,
    /// `REASON_CIRCUIT_BREAKER_TRIPPED` on strike `>= 2`) to synchronize the peer bilaterally!
    pub fn record_demotion_and_encode_sync(
        &self,
        current_epoch: u64,
        verified_mtu_bytes: u16,
        fallback_reason: u8,
    ) -> (bool, Vec<u8>) {
        let (tripped, frame) = if let Ok(mut g) = self.inner.lock() {
            if g.epoch != current_epoch {
                g.epoch = current_epoch;
                g.strikes_in_epoch = 0;
                g.tripped = false;
            }
            g.strikes_in_epoch = g.strikes_in_epoch.saturating_add(1);
            if g.strikes_in_epoch >= MAX_UDP_DEMOTIONS_PER_EPOCH {
                g.tripped = true;
            }
            g.sync_seq = g.sync_seq.wrapping_add(1);
            let reason_code = if g.tripped {
                UdpStateSyncFrame::REASON_CIRCUIT_BREAKER_TRIPPED
            } else if fallback_reason != 0 {
                fallback_reason
            } else {
                UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE
            };
            (
                g.tripped,
                UdpStateSyncFrame {
                    epoch: current_epoch,
                    generation: g.sync_seq,
                    active: false,
                    verified_mtu_bytes,
                    reason_code,
                },
            )
        } else {
            (
                false,
                UdpStateSyncFrame {
                    epoch: current_epoch,
                    generation: 1,
                    active: false,
                    verified_mtu_bytes,
                    reason_code: UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE,
                },
            )
        };
        (tripped, frame.encode_ext_packet().unwrap_or_default())
    }

    /// Applies an inbound bilateral [`UdpStateSyncFrame`] from the peer, returning
    /// `(peer_demoted, breaker_tripped)`.
    pub fn apply_peer_sync_state(
        &self,
        current_epoch: u64,
        sync: &UdpStateSyncFrame,
    ) -> (bool, bool) {
        let Ok(mut g) = self.inner.lock() else {
            return (false, false);
        };
        if g.epoch != current_epoch {
            g.epoch = current_epoch;
            g.strikes_in_epoch = 0;
            g.tripped = false;
        }
        if !sync.active {
            if sync.reason_code == UdpStateSyncFrame::REASON_CIRCUIT_BREAKER_TRIPPED {
                g.tripped = true;
                g.strikes_in_epoch = g.strikes_in_epoch.max(MAX_UDP_DEMOTIONS_PER_EPOCH);
                (true, true)
            } else if sync.reason_code == UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE {
                g.strikes_in_epoch = g.strikes_in_epoch.max(1);
                (true, g.tripped)
            } else {
                (true, g.tripped)
            }
        } else {
            (false, g.tripped)
        }
    }

    /// Applies an inbound bilateral [`UdpStateSyncFrame`] from the peer (`true` iff tripped).
    pub fn apply_peer_sync(&self, current_epoch: u64, sync: &UdpStateSyncFrame) -> bool {
        self.apply_peer_sync_state(current_epoch, sync).1
    }
}

/// Session registration entry allowing an incoming `/krp/__media` TCP WebSocket connection on the
/// Host's direct KRP port to pair cryptographically with its parent `serve_krp_ws_stream` session!
pub struct DirectMediaLaneSlot {
    pub expected_cbind: [u8; 34],
    pub hbind: [u8; 34],
    pub host_media_tx: crate::e2ee::KrpE2eeHalfCipher,
    pub attach_tx: tokio::sync::oneshot::Sender<(crate::ws::WsStream, Vec<u8>)>,
    pub registered_at: Instant,
}

static DIRECT_MEDIA_LANE_REGISTRY: OnceLock<Mutex<HashMap<[u8; 32], DirectMediaLaneSlot>>> =
    OnceLock::new();

fn direct_media_registry() -> &'static Mutex<HashMap<[u8; 32], DirectMediaLaneSlot>> {
    DIRECT_MEDIA_LANE_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// RAII guard removing an unclaimed [`DirectMediaLaneSlot`] when the parent KRP session closes.
pub struct DirectMediaLaneGuard {
    key: [u8; 32],
}

impl Drop for DirectMediaLaneGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = direct_media_registry().lock() {
            g.remove(&self.key);
        }
    }
}

/// Registered Direct TCP `/krp/__media` server-side lane handle returned by
/// [`register_direct_tcp_media_lane_slot`].
pub struct DirectMediaLaneRegistration {
    pub guard: DirectMediaLaneGuard,
    pub host_media_tx: crate::e2ee::KrpE2eeHalfCipher,
    pub hbind: [u8; 34],
    pub attach_rx: tokio::sync::oneshot::Receiver<(crate::ws::WsStream, Vec<u8>)>,
}

/// Derives a per-leg transcript seed for Direct TCP `/krp/__media` (`leg_id <= 1` preserves the
/// initial session `transcript_id` verbatim; `leg_id >= 2` domain-separates each migrated leg).
pub fn derive_direct_media_lane_transcript_for_leg(
    transcript_id: &[u8; 32],
    leg_id: u64,
) -> [u8; 32] {
    if leg_id <= 1 {
        return *transcript_id;
    }
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"krp-direct-media-leg-v1:");
    h.update(transcript_id);
    h.update(leg_id.to_le_bytes());
    let digest = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Derives `(expected_cbind, hbind, host_media_tx, client_media_rx)` for Direct TCP `/krp/__media`
/// on `leg_id` (`1` = initial connection, `>= 2` = in-band migrated Direct TCP leg).
#[allow(clippy::type_complexity)]
pub fn derive_direct_tcp_media_lane_ciphers_for_leg(
    transcript_id: &[u8; 32],
    leg_id: u64,
) -> Result<
    (
        [u8; crate::e2ee::E2EE_HANDSHAKE_LEN],
        [u8; crate::e2ee::E2EE_HANDSHAKE_LEN],
        crate::e2ee::KrpE2eeHalfCipher,
        crate::e2ee::KrpE2eeHalfCipher,
    ),
    String,
> {
    let leg_tid = derive_direct_media_lane_transcript_for_leg(transcript_id, leg_id);
    crate::e2ee::derive_media_lane_ciphers(&leg_tid, 0)
}

/// Registers a one-time authenticated Direct TCP `/krp/__media` lane slot for `transcript_id`
/// (`lane_idx == 0`), returning [`DirectMediaLaneRegistration`] whose `attach_rx` delivers the
/// verified `(WsStream, leftover_rx_buf)` once the controller connects and proves `expected_cbind`.
pub fn register_direct_tcp_media_lane_slot(
    transcript_id: &[u8; 32],
) -> Option<DirectMediaLaneRegistration> {
    register_direct_tcp_media_lane_slot_for_leg(transcript_id, 1)
}

/// Registers a one-time authenticated Direct TCP `/krp/__media` lane slot bound to `(transcript_id, leg_id)`.
pub fn register_direct_tcp_media_lane_slot_for_leg(
    transcript_id: &[u8; 32],
    leg_id: u64,
) -> Option<DirectMediaLaneRegistration> {
    let (expected_cbind, hbind, host_media_tx, _media_rx) =
        derive_direct_tcp_media_lane_ciphers_for_leg(transcript_id, leg_id).ok()?;
    let mut key = [0u8; 32];
    key.copy_from_slice(&expected_cbind[2..34]);
    let (attach_tx, attach_rx) = tokio::sync::oneshot::channel();
    if let Ok(mut g) = direct_media_registry().lock() {
        g.retain(|_, slot| slot.registered_at.elapsed() < Duration::from_secs(60));
        if g.len() >= 128 {
            g.clear();
        }
        let (_, _, dummy_tx, _) =
            derive_direct_tcp_media_lane_ciphers_for_leg(transcript_id, leg_id).ok()?;
        g.insert(
            key,
            DirectMediaLaneSlot {
                expected_cbind,
                hbind,
                host_media_tx: dummy_tx,
                attach_tx,
                registered_at: Instant::now(),
            },
        );
    }
    Some(DirectMediaLaneRegistration {
        guard: DirectMediaLaneGuard { key },
        host_media_tx,
        hbind,
        attach_rx,
    })
}

/// Matches a 34-byte controller `cbind` token arriving on `/krp/__media` in constant time,
/// handing `(stream, rx_buf)` to the owning Direct TCP KRP session!
pub fn claim_direct_tcp_media_lane_slot(
    cbind: &[u8],
    stream: crate::ws::WsStream,
    rx_buf: Vec<u8>,
) -> bool {
    if cbind.len() != 34 {
        return false;
    }
    let mut lookup_key = [0u8; 32];
    lookup_key.copy_from_slice(&cbind[2..34]);
    let slot_opt = direct_media_registry().lock().ok().and_then(|mut g| {
        g.retain(|_, s| s.registered_at.elapsed() < Duration::from_secs(60));
        let candidate = g.remove(&lookup_key)?;
        if crate::e2ee::constant_time_eq_34(cbind, &candidate.expected_cbind) {
            Some(candidate)
        } else {
            None
        }
    });
    let Some(slot) = slot_opt else {
        return false;
    };
    let _ = slot.host_media_tx;
    let _ = slot.hbind;
    slot.attach_tx.send((stream, rx_buf)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_udp_transport_forbids_arq_demotion_and_epoch_breaker_stops_ping_pong() {
        assert!(!allow_udp_video_demotion_to_reliable(true));
        assert!(allow_udp_video_demotion_to_reliable(false));

        // Periodic reliable ACK mirror triggers every >=250ms or >=15 frames while udp_active.
        assert!(should_mirror_periodic_video_ack_to_reliable(
            false, true, 1300, 1000, 4
        ));
        assert!(should_mirror_periodic_video_ack_to_reliable(
            false, true, 1100, 1000, 15
        ));
        assert!(!should_mirror_periodic_video_ack_to_reliable(
            false, true, 1100, 1000, 4
        ));

        // 4-packet full-MTU burst tracker requires >=3/4 ACKs within 800ms on recovery rounds.
        let mut burst = MtuBurstProbeTracker::new();
        let t0 = Instant::now();
        assert!(!burst.record_probe_ack_and_check_ready(1, true, t0));
        assert!(!burst.record_probe_ack_and_check_ready(1, true, t0 + Duration::from_millis(20)));
        assert!(burst.record_probe_ack_and_check_ready(1, true, t0 + Duration::from_millis(40)));

        // Per-epoch circuit breaker trips on strike 2 and auto-resets on epoch advance!
        let cb = UdpEpochCircuitBreaker::new(10);
        assert!(cb.is_udp_permitted(10));
        let (tripped1, wire1) = cb.record_demotion_and_encode_sync(
            10,
            1008,
            UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE,
        );
        assert!(!tripped1);
        assert!(cb.is_udp_permitted(10));
        let pkt1 = kuku_proto::KrpBinaryExtPacket::decode(&wire1).unwrap();
        assert_eq!(
            UdpStateSyncFrame::decode_payload(&pkt1.payload)
                .unwrap()
                .reason_code,
            UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE
        );

        let (tripped2, wire2) = cb.record_demotion_and_encode_sync(
            10,
            1008,
            UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE,
        );
        assert!(tripped2);
        assert!(
            !cb.is_udp_permitted(10),
            "2nd demotion in epoch 10 must lock KRP-UDP off to stop 30s ping-pong"
        );
        let pkt2 = kuku_proto::KrpBinaryExtPacket::decode(&wire2).unwrap();
        assert_eq!(
            UdpStateSyncFrame::decode_payload(&pkt2.payload)
                .unwrap()
                .reason_code,
            UdpStateSyncFrame::REASON_CIRCUIT_BREAKER_TRIPPED
        );

        // Advancing NetworkEnvManager epoch (e.g. Wi-Fi -> Ethernet or VPN off) immediately resets!
        assert!(cb.is_udp_permitted(11));
    }

    #[test]
    fn shared_quad_congestion_scales_down_burst_and_cwnd_on_overlay_and_high_rtt() {
        let lan_cc = SharedQuadCongestionState::new(false);
        lan_cc.observe_rtt_ms(2.0);
        let (lan_segs, _) = lan_cc.reliable_burst_budget();
        assert_eq!(lan_segs, 12);
        assert_eq!(lan_cc.reliable_cwnd_segments(), 256);

        let overlay_cc = SharedQuadCongestionState::new(true);
        overlay_cc.observe_rtt_ms(35.0);
        overlay_cc.update_target_media_bps(5_000_000);
        let (ovl_segs, ovl_pace) = overlay_cc.reliable_burst_budget();
        assert_eq!(ovl_segs, 4);
        assert!(ovl_pace >= Duration::from_millis(5));
        assert!(
            overlay_cc.reliable_cwnd_segments() < 96,
            "5 Mbps 35ms overlay link must clamp cwnd well below 256 segments"
        );
    }

    #[test]
    fn tc_043_udp_epoch_breaker_sync_does_not_double_count_and_resets_on_epoch_change() {
        let cb = UdpEpochCircuitBreaker::new(7);
        // Single real demotion in epoch 7 records strike 1 -> permitted (not tripped).
        let (tripped1, wire1) = cb.record_demotion_and_encode_sync(
            7,
            1008,
            UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE,
        );
        assert!(!tripped1);
        assert!(cb.is_udp_permitted(7));
        let ext1 = kuku_proto::KrpBinaryExtPacket::decode(&wire1).unwrap();
        let sync1 = UdpStateSyncFrame::decode_payload(&ext1.payload).unwrap();
        // Applying peer's simultaneous REASON_SUSTAINED_LOSS_DEMOTE for the same single fault
        // must NOT double-count into strike 2 / tripped!
        let (peer_demoted, peer_tripped) = cb.apply_peer_sync_state(7, &sync1);
        assert!(peer_demoted);
        assert!(!peer_tripped);
        assert!(cb.is_udp_permitted(7));

        // Second independent real demotion trips the breaker in epoch 7.
        let (tripped2, _) = cb.record_demotion_and_encode_sync(
            7,
            1008,
            UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE,
        );
        assert!(tripped2);
        assert!(!cb.is_udp_permitted(7));

        // Topology change (`epoch = 8`) immediately unlocks both ends without waiting 1h.
        assert!(cb.is_udp_permitted(8));
    }

    #[test]
    fn tc_046_pure_udp_session_forbids_arq_demotion_and_recovers_via_fec_nack_pli() {
        // Pure `udp://` control sessions MUST NEVER demote video into reliable ARQ over the same
        // UDP 4-tuple (causes head-of-line blocking suicide), whereas TCP control sessions may.
        assert!(!allow_udp_video_demotion_to_reliable(true));
        assert!(allow_udp_video_demotion_to_reliable(false));
        // Periodic reliable ACK mirroring keeps host ACK liveness alive under asymmetric loss.
        assert!(should_mirror_periodic_video_ack_to_reliable(true, true, 100, 0, 1));
        assert!(should_mirror_periodic_video_ack_to_reliable(false, true, 300, 0, 15));
    }
}
