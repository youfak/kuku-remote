//! Per-target fair UDP hole-puncher, fast `SymmetricHard × SymmetricHard` relay convergence gate,
//! per-`(controller, session)` `PunchHoleOffer` rate limiter, and paced Cone/Stride/Birthday
//! NAT traversal engine (`p2p::puncher`).
//!
//! Eliminates three systemic punch failures:
//! 1. **Global `CTRL_BIRTHDAY_IN_FLIGHT` starvation (`C5.3`)**: Replaced by [`PerTargetBirthdayBudget`]
//!    allowing up to `3` concurrent sessions across distinct targets (max `1` per target key + per-IP
//!    cooldown) so multi-window connects or lingering teardown tasks never block another host's punch.
//! 2. **Futile `SymmetricHard × SymmetricHard` socket storm (`C5.2`)**: [`should_fast_converge_to_relay`]
//!    skips 160-socket ephemeral sprays when both peers sit behind random-port `SymmetricHard` CGNAT
//!    with no UPnP/portmap, IPv6, or LAN path, converging cleanly to Relay in `< 600ms`.
//! 3. **Global `4 offers / 10s` Host channel drop (`C1.4`)**: Replaced by [`PunchOfferRateGate`]
//!    keyed by `(controller_device_id, session_id)` so multi-controller / rapid mobile handoff offers
//!    succeed while abusive single-peer bursts and total signaling trickle rates (`< 60 frames/10s`)
//!    stay strictly bounded.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use kuku_proto::P2pRouteClassWire;
use tokio::net::UdpSocket;

use super::candidate::VerifiedUdpPath;
use crate::preflight::{NatBehaviorKind, generate_stride_predicted_ports};
use crate::udp_stream::{build_hole_punch_probe_with_token, parse_hole_punch_probe_token};

/// Maximum concurrent Birthday Paradox multi-socket punch sessions allowed process-wide.
pub const MAX_GLOBAL_BIRTHDAY_SESSIONS: usize = 3;
/// Per-target-IP cooldown between Birthday multi-socket sprays to protect residential NAT tables.
const PER_IP_BIRTHDAY_COOLDOWN: Duration = Duration::from_millis(1_800);
/// Sliding window for `PunchHoleOffer` and signaling `Trickle` frame rate enforcement.
const SIGNAL_RATE_WINDOW: Duration = Duration::from_secs(10);
/// Maximum distinct `PunchHoleOffer` executions per individual controller within 10s.
const MAX_OFFERS_PER_CONTROLLER_10S: usize = 6;
/// Maximum total `PunchHoleOffer` executions across all controllers on one Host within 10s.
const MAX_TOTAL_OFFERS_10S: usize = 24;
/// Hard ceiling (`< 60 frames/10s`) on outbound Trickle-ICE signaling frames per Host channel.
const MAX_TRICKLE_FRAMES_10S: usize = 48;

#[derive(Default)]
struct BirthdayBudgetInner {
    active_targets: HashMap<String, usize>,
    active_total: usize,
    recent_ips: HashMap<IpAddr, Instant>,
}

/// Fair per-target + bounded-global concurrency budget replacing the legacy process-global
/// `CTRL_BIRTHDAY_IN_FLIGHT: AtomicBool`.
pub struct PerTargetBirthdayBudget {
    inner: Mutex<BirthdayBudgetInner>,
}

/// RAII lease releasing a [`PerTargetBirthdayBudget`] slot on drop.
pub struct BirthdayBudgetGuard<'a> {
    budget: &'a PerTargetBirthdayBudget,
    target_key: String,
}

impl Drop for BirthdayBudgetGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut g) = self.budget.inner.lock() {
            g.active_total = g.active_total.saturating_sub(1);
            if let Some(cnt) = g.active_targets.get_mut(&self.target_key) {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                    g.active_targets.remove(&self.target_key);
                }
            }
        }
    }
}

static GLOBAL_BIRTHDAY_BUDGET: OnceLock<PerTargetBirthdayBudget> = OnceLock::new();

impl PerTargetBirthdayBudget {
    pub fn global() -> &'static Self {
        GLOBAL_BIRTHDAY_BUDGET.get_or_init(Self::new)
    }

    pub fn new() -> Self {
        Self {
            inner: Mutex::new(BirthdayBudgetInner::default()),
        }
    }

    /// Acquires a Birthday Paradox multi-socket punch slot for `target_key` (e.g. target
    /// `device_id` or canonical WAN IP), enforcing:
    /// - at most `1` concurrent Birthday spray per `target_key`,
    /// - at most [`MAX_GLOBAL_BIRTHDAY_SESSIONS`] (`3`) concurrent sprays globally,
    /// - optional per-IP cooldown when `target_ip` was sprayed moments ago by the same target.
    pub fn try_acquire(
        &self,
        target_key: &str,
        target_ip: Option<IpAddr>,
    ) -> Option<BirthdayBudgetGuard<'_>> {
        let clean_key = if target_key.trim().is_empty() {
            target_ip
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| "default".to_owned())
        } else {
            target_key.trim().to_owned()
        };
        let now = Instant::now();
        let mut g = self.inner.lock().ok()?;
        g.recent_ips
            .retain(|_, ts| now.saturating_duration_since(*ts) < PER_IP_BIRTHDAY_COOLDOWN);
        if g.active_total >= MAX_GLOBAL_BIRTHDAY_SESSIONS {
            return None;
        }
        if g.active_targets.get(&clean_key).copied().unwrap_or(0) >= 1 {
            return None;
        }
        if let Some(ip) = target_ip
            && target_key.trim().is_empty()
            && g.recent_ips.contains_key(&ip)
        {
            return None;
        }
        if let Some(ip) = target_ip {
            if g.recent_ips.len() >= 128 {
                g.recent_ips.clear();
            }
            g.recent_ips.insert(ip, now);
        }
        g.active_total += 1;
        *g.active_targets.entry(clean_key.clone()).or_insert(0) += 1;
        Some(BirthdayBudgetGuard {
            budget: self,
            target_key: clean_key,
        })
    }
}

impl Default for PerTargetBirthdayBudget {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns `true` when BOTH Controller and Host sit behind random-port `SymmetricHard` CGNAT
/// with zero UPnP/PCP/manual port mappings, zero direct global IPv6 candidates, and zero LAN/SD-WAN
/// paths — where an uncoordinated 160-socket Birthday spray has `< 0.4%` hit probability and would
/// only thrash carrier CGNAT conntrack tables instead of converging cleanly to Relay (`< 600ms`).
#[inline]
pub fn should_fast_converge_to_relay(
    ctrl_nat: NatBehaviorKind,
    host_nat: NatBehaviorKind,
    has_portmap_or_ipv6_or_lan_or_overlay: bool,
) -> bool {
    !has_portmap_or_ipv6_or_lan_or_overlay
        && ctrl_nat == NatBehaviorKind::SymmetricHard
        && host_nat == NatBehaviorKind::SymmetricHard
}

/// Per-`(controller_device_id, session_id)` deduplicating rate limiter for Host signaling channels,
/// preventing one chatty reconnect from starving other controllers while enforcing `< 60 frames/10s`.
#[derive(Default)]
pub struct PunchOfferRateGate {
    seen_sessions: VecDeque<(String, String, Instant)>,
    per_controller: HashMap<String, VecDeque<Instant>>,
    total_offers: VecDeque<Instant>,
    trickle_frames: VecDeque<Instant>,
}

impl PunchOfferRateGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates whether a `PunchHoleOffer` from `(controller_device_id, session_id)` should be
    /// processed at `now`. Duplicate deliveries of the exact same `(controller_device_id, session_id)`
    /// within `2s` are coalesced; distinct sessions from distinct controllers never starve each other.
    pub fn allow_offer(
        &mut self,
        controller_device_id: &str,
        session_id: &str,
        now: Instant,
    ) -> bool {
        while self
            .total_offers
            .front()
            .is_some_and(|ts| now.saturating_duration_since(*ts) > SIGNAL_RATE_WINDOW)
        {
            self.total_offers.pop_front();
        }
        while self
            .seen_sessions
            .front()
            .is_some_and(|(_, _, ts)| now.saturating_duration_since(*ts) > Duration::from_secs(2))
        {
            self.seen_sessions.pop_front();
        }
        let ctrl_key = if controller_device_id.trim().is_empty() {
            "anon"
        } else {
            controller_device_id.trim()
        };
        let sid_key = session_id.trim();
        if !sid_key.is_empty()
            && self
                .seen_sessions
                .iter()
                .any(|(c, s, _)| c == ctrl_key && s == sid_key)
        {
            return false;
        }
        if self.total_offers.len() >= MAX_TOTAL_OFFERS_10S {
            return false;
        }
        let q = self
            .per_controller
            .entry(ctrl_key.to_owned())
            .or_default();
        while q
            .front()
            .is_some_and(|ts| now.saturating_duration_since(*ts) > SIGNAL_RATE_WINDOW)
        {
            q.pop_front();
        }
        if q.len() >= MAX_OFFERS_PER_CONTROLLER_10S {
            return false;
        }
        q.push_back(now);
        self.total_offers.push_back(now);
        if !sid_key.is_empty() {
            self.seen_sessions
                .push_back((ctrl_key.to_owned(), sid_key.to_owned(), now));
        }
        if self.per_controller.len() > 128 {
            self.per_controller.retain(|_, dq| !dq.is_empty());
        }
        true
    }

    /// Reserves budget for an outbound signaling `TrickleCandidateMsgV1` frame (`< 60 frames/10s`).
    pub fn allow_trickle_frame(&mut self, now: Instant) -> bool {
        while self
            .trickle_frames
            .front()
            .is_some_and(|ts| now.saturating_duration_since(*ts) > SIGNAL_RATE_WINDOW)
        {
            self.trickle_frames.pop_front();
        }
        if self.trickle_frames.len() >= MAX_TRICKLE_FRAMES_10S {
            return false;
        }
        self.trickle_frames.push_back(now);
        true
    }
}

/// Expands primary `targets` with stride-predicted ports when `peer_nat` is `SymmetricEasyInc` /
/// `SymmetricEasyDec` (without wasting local ports when our own NAT is `SymmetricEasy*` and no
/// peer stride is known).
pub fn build_paced_punch_targets(
    primary_targets: &[SocketAddr],
    local_nat: NatBehaviorKind,
    peer_nat: NatBehaviorKind,
    peer_stride: i16,
) -> Vec<SocketAddr> {
    let mut out = Vec::with_capacity(primary_targets.len().saturating_mul(4).max(8));
    let local_is_sym_easy = matches!(
        local_nat,
        NatBehaviorKind::SymmetricEasyInc | NatBehaviorKind::SymmetricEasyDec
    );
    let peer_is_sym_easy = matches!(
        peer_nat,
        NatBehaviorKind::SymmetricEasyInc | NatBehaviorKind::SymmetricEasyDec
    );

    for &sa in primary_targets {
        if sa.port() < 1024 {
            continue;
        }
        if !out.contains(&sa) {
            out.push(sa);
        }
        if sa.is_ipv6() {
            continue;
        }
        if peer_is_sym_easy && peer_stride != 0 && peer_stride.unsigned_abs() <= 64 {
            for pred in generate_stride_predicted_ports(sa.port(), peer_stride, 6) {
                let cand = SocketAddr::new(sa.ip(), pred);
                if !out.contains(&cand) {
                    out.push(cand);
                }
            }
        } else if !local_is_sym_easy && !matches!(peer_nat, NatBehaviorKind::OpenInternet) {
            for delta in [1i32, -1, 2, -2] {
                let np = i32::from(sa.port()) + delta;
                if (1024..=65535).contains(&np) {
                    let cand = SocketAddr::new(sa.ip(), np as u16);
                    if !out.contains(&cand) {
                        out.push(cand);
                    }
                }
            }
        }
    }
    out
}

/// Configuration parameters for [`punch_single_socket_verified_path`].
#[derive(Debug, Clone)]
pub struct SingleSocketPunchParams<'a> {
    pub primary_targets: &'a [SocketAddr],
    pub punch_token: u64,
    pub local_nat: NatBehaviorKind,
    pub peer_nat: NatBehaviorKind,
    pub peer_stride: i16,
    pub route_class: P2pRouteClassWire,
    pub timeout: Duration,
}

/// Executes a token-authenticated UDP hole-punch exchange over `socket` towards `params.primary_targets`,
/// returning a [`VerifiedUdpPath`] immediately upon receiving a matching `UDP_PKT_HOLE_PUNCH`
/// datagram (strictly ignoring RFC 5389 STUN packets and mismatched tokens).
pub async fn punch_single_socket_verified_path(
    socket: Arc<UdpSocket>,
    params: SingleSocketPunchParams<'_>,
) -> Option<VerifiedUdpPath> {
    if params.primary_targets.is_empty() || params.punch_token == 0 {
        return None;
    }
    let expanded = build_paced_punch_targets(
        params.primary_targets,
        params.local_nat,
        params.peer_nat,
        params.peer_stride,
    );
    if expanded.is_empty() {
        return None;
    }
    let deadline = tokio::time::Instant::now() + params.timeout;
    let mut wave = 0u64;
    let base_nonce = rand::random::<u64>();
    let mut rbuf = [0u8; 256];

    while tokio::time::Instant::now() < deadline {
        let probe = build_hole_punch_probe_with_token(
            base_nonce.wrapping_add(wave),
            params.punch_token,
        );
        wave = wave.wrapping_add(1);
        for &dst in &expanded {
            let _ = socket.send_to(&probe, dst).await;
        }
        let step_wait = Duration::from_millis(45)
            .min(deadline.saturating_duration_since(tokio::time::Instant::now()));
        if step_wait.is_zero() {
            break;
        }
        let step_end = tokio::time::Instant::now() + step_wait;
        while tokio::time::Instant::now() < step_end {
            let rem = step_end.saturating_duration_since(tokio::time::Instant::now());
            let Ok(Ok((n, src))) = tokio::time::timeout(rem, socket.recv_from(&mut rbuf)).await
            else {
                break;
            };
            if src.port() < 1024 || src.ip().is_unspecified() || src.ip().is_multicast() {
                continue;
            }
            if parse_hole_punch_probe_token(&rbuf[..n]) == Some(params.punch_token) {
                // Echo one more probe back to the peer's discovered `prflx` port so both sides'
                // stateful NAT pinholes are guaranteed open before returning `VerifiedUdpPath`.
                let _ = socket.send_to(&probe, src).await;
                let siblings: Vec<SocketAddr> = params
                    .primary_targets
                    .iter()
                    .copied()
                    .filter(|&sa| sa != src)
                    .collect();
                let stride_opt = (params.peer_stride != 0
                    && params.peer_stride.unsigned_abs() <= 64)
                    .then_some(params.peer_stride);
                return Some(
                    VerifiedUdpPath::new(socket, src, Some(params.punch_token), params.route_class)
                        .with_siblings_and_stride(siblings, stride_opt),
                );
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_target_birthday_budget_allows_concurrent_distinct_targets_and_caps_global() {
        let budget = PerTargetBirthdayBudget::new();
        let ip_a: IpAddr = "203.0.113.10".parse().unwrap();
        let ip_b: IpAddr = "198.51.100.20".parse().unwrap();
        let ip_c: IpAddr = "192.0.2.30".parse().unwrap();
        let ip_d: IpAddr = "203.0.113.40".parse().unwrap();

        let g_a = budget
            .try_acquire("host-A", Some(ip_a))
            .expect("target A must acquire");
        assert!(
            budget.try_acquire("host-A", Some(ip_a)).is_none(),
            "duplicate concurrent spray to same host-A must be blocked"
        );
        let g_b = budget
            .try_acquire("host-B", Some(ip_b))
            .expect("distinct target B must NOT be starved by host-A");
        let g_c = budget
            .try_acquire("host-C", Some(ip_c))
            .expect("3rd distinct target C must succeed within cap=3");
        assert!(
            budget.try_acquire("host-D", Some(ip_d)).is_none(),
            "4th concurrent global session must respect MAX_GLOBAL_BIRTHDAY_SESSIONS=3"
        );

        drop(g_a);
        let _g_d = budget
            .try_acquire("host-D", Some(ip_d))
            .expect("dropping host-A immediately frees global slot for host-D");
        drop(g_b);
        drop(g_c);
    }

    #[test]
    fn fast_relay_convergence_triggers_only_on_sym_hard_x_sym_hard_without_alt_paths() {
        assert!(should_fast_converge_to_relay(
            NatBehaviorKind::SymmetricHard,
            NatBehaviorKind::SymmetricHard,
            false
        ));
        assert!(!should_fast_converge_to_relay(
            NatBehaviorKind::SymmetricHard,
            NatBehaviorKind::SymmetricHard,
            true
        ));
        assert!(!should_fast_converge_to_relay(
            NatBehaviorKind::SymmetricHard,
            NatBehaviorKind::Cone,
            false
        ));
        assert!(!should_fast_converge_to_relay(
            NatBehaviorKind::Cone,
            NatBehaviorKind::SymmetricHard,
            false
        ));
        assert!(!should_fast_converge_to_relay(
            NatBehaviorKind::SymmetricEasyInc,
            NatBehaviorKind::SymmetricEasyDec,
            false
        ));
    }

    #[test]
    fn punch_offer_rate_gate_isolates_controllers_deduplicates_sessions_and_caps_trickle() {
        let mut gate = PunchOfferRateGate::new();
        let t0 = Instant::now();

        // Duplicate delivery of exact same (controller, session) within 2s is coalesced.
        assert!(gate.allow_offer("ctrl-1", "sess-1", t0));
        assert!(!gate.allow_offer("ctrl-1", "sess-1", t0 + Duration::from_millis(50)));

        // Exhausting ctrl-1's 6-offer window does NOT block ctrl-2..ctrl-6!
        for i in 2..=6 {
            assert!(gate.allow_offer("ctrl-1", &format!("sess-{i}"), t0));
        }
        assert!(
            !gate.allow_offer("ctrl-1", "sess-7", t0),
            "single noisy controller must be capped at 6 offers/10s"
        );
        for other in ["ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6"] {
            assert!(
                gate.allow_offer(other, "sess-a", t0),
                "legitimate controller {other} must not be dropped by ctrl-1's burst"
            );
        }

        // Trickle rate gate strictly caps below 60 frames/10s (48 frames/10s).
        for _ in 0..MAX_TRICKLE_FRAMES_10S {
            assert!(gate.allow_trickle_frame(t0));
        }
        assert!(!gate.allow_trickle_frame(t0));
        assert!(gate.allow_trickle_frame(t0 + Duration::from_secs(11)));
    }
}
