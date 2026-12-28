use super::{Observation, RoutePolicy, SelfHostedRelayNode};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const COOLDOWNS: [u64; 5] = [5, 15, 30, 60, 180];
const DECAY: u64 = 120;
const HISTORY_TTL: Duration = Duration::from_secs(600);

#[derive(serde::Serialize, Debug, Clone)]
pub struct PoolHealth {
    pub state: String,
    pub rtt_ms: Option<u64>,
    pub host_rtt_ms: Option<u64>,
    pub jitter_ms: u64,
    pub load_percent: Option<u8>,
    pub load_kind: Option<&'static str>,
    pub failures: u32,
    pub retry_ms: u64,
    pub score: Option<u64>,
    pub video_kbps: Option<u64>,
}

pub(super) type Key = [u8; 32];

// 同一个节点 ID 重配置后不复用旧测量或凭据。表中不保留 URL、令牌或 PIN。
pub(super) fn key(node: &SelfHostedRelayNode) -> Key {
    let mut hash = Sha256::new();
    hash.update(node.updated_at_ms.to_le_bytes());
    for s in [
        &node.id[..],
        &node.ws_url[..],
        node.access_token.as_deref().unwrap_or(""),
        node.server_pubkey_hex.as_deref().unwrap_or(""),
        node.connection_mode.as_deref().unwrap_or(""),
        node.link_mode.as_deref().unwrap_or(""),
    ] {
        hash.update(s.len().to_le_bytes());
        hash.update(s.as_bytes());
    }
    hash.finalize().into()
}

#[derive(Default, Clone, Copy)]
struct Health {
    last_event: Option<Instant>,
    version: u64,
    throughput: Option<Throughput>,
    rtt: Option<u64>,
    host: Option<u64>,
    load: Option<u8>,
    load_kind: Option<&'static str>,
    jitter: u64,
    failures: u32,
    failed: Option<Instant>,
    retry: Option<Instant>,
    half_open: bool,
    rejected: bool,
}

/// 只使用正在传输的视频实测值；不主动下载测速文件，不把短暂峰值当作可用带宽。
#[derive(Clone, Copy)]
struct Throughput {
    last: Instant,
    kbps: u64,
    windows: u8,
}

impl Throughput {
    fn update(previous: Option<Self>, now: Instant, kbps: u64) -> Self {
        let Some(prev) = previous
            .filter(|sample| now.saturating_duration_since(sample.last) <= Duration::from_secs(60))
        else {
            return Self {
                last: now,
                kbps,
                windows: 1,
            };
        };
        Self {
            last: now,
            kbps: (prev.kbps * 3 + kbps.min(prev.kbps.saturating_mul(2))) / 4,
            windows: prev.windows.saturating_add(1),
        }
    }

    fn sustained(self, now: Instant) -> Option<u64> {
        (self.windows >= 2 && now.saturating_duration_since(self.last) <= Duration::from_secs(180))
            .then_some(self.kbps)
    }
}

impl Health {
    fn elapsed(&self, now: Instant) -> u64 {
        self.failed
            .map_or(u64::MAX, |at| now.saturating_duration_since(at).as_secs())
    }
    fn failures(&self, now: Instant) -> u32 {
        if self.retry.is_some() {
            self.failures
        } else {
            self.failures
                .saturating_sub((self.elapsed(now) / DECAY).min(5) as u32)
        }
    }
    fn fail(&mut self, now: Instant, rejected: bool) {
        // 多个在途连接报告同一次断线，只消耗一个失败级别。
        if self.retry.is_some_and(|until| until > now) {
            return;
        }
        self.failures = (self.failures(now) + 1).min(5);
        self.failed = Some(now);
        self.last_event = Some(now);
        self.retry = Some(now + Duration::from_secs(COOLDOWNS[self.failures as usize - 1]));
        self.half_open = false;
        self.rejected = rejected;
        self.version += 1;
    }
    fn success(&mut self, now: Instant) {
        // 已联通的节点上，另一目标的正常连接不能取消当前目录查询。
        if self.retry.is_some() {
            self.version += 1;
        }
        self.failures = 0;
        self.failed = None;
        self.last_event = Some(now);
        self.retry = None;
        self.rejected = false;
        self.half_open = false;
    }
    fn score(&self, now: Instant, rtt: u64) -> u64 {
        let local = (rtt + self.rtt.unwrap_or(rtt)) / 2;
        // 信令槽位数不等于转发容量。只在接近上限时增加压力惩罚。
        // 旧节点或无容量上限的 VPS 沿用中性估值，不推断为空载。
        let load = match (self.load_kind, self.load) {
            (Some("session_slots"), Some(p)) => u64::from(p),
            (Some("signal_slots"), Some(p)) => 50 + u64::from(p.saturating_sub(80)) * 2,
            _ => 50,
        };
        // 冷却结束后惩罚随时间衰减；读取状态和成功查目录均不续期。
        let penalty =
            u64::from(self.failures(now)) * 400 * DECAY / (DECAY + self.elapsed(now).min(600));
        local + self.host.unwrap_or(80) + self.jitter + load * load / 50 + penalty
    }
    fn observe<T>(&mut self, now: Instant, hit: &Observation<T>) -> u64 {
        let rtt = hit.rtt.clamp(1, 60_000);
        let prev = self.rtt.unwrap_or(rtt);
        self.jitter = (self.jitter * 3 + rtt.abs_diff(prev)) / 4;
        self.rtt = Some((prev * 3 + rtt) / 4);
        self.host = hit.host.filter(|v| (1..=60_000).contains(v));
        self.load = hit.load.filter(|v| *v <= 100);
        self.load_kind = hit.load_kind;
        self.last_event = Some(now);
        self.score(now, rtt)
    }
    fn status(&self, now: Instant) -> PoolHealth {
        let retry_ms = self.retry.map_or(0, |until| {
            until.saturating_duration_since(now).as_millis() as u64
        });
        let failures = self.failures(now);
        let state = if retry_ms > 0 {
            "open"
        } else if self.retry.is_some() {
            "half_open"
        } else if failures > 0 {
            "degraded"
        } else if self.last_event.is_some() {
            "healthy"
        } else {
            "unknown"
        };
        PoolHealth {
            state: state.into(),
            rtt_ms: self.rtt,
            host_rtt_ms: self.host,
            jitter_ms: self.jitter,
            load_percent: self.load,
            load_kind: self.load_kind,
            failures,
            retry_ms,
            score: self.rtt.map(|rtt| self.score(now, rtt)),
            video_kbps: self.throughput.and_then(|t| t.sustained(now)),
        }
    }
    fn expired(&self, now: Instant) -> bool {
        self.last_event
            .is_some_and(|at| now.saturating_duration_since(at) >= HISTORY_TTL)
    }
}

#[derive(Default)]
struct Registry {
    entries: HashMap<Key, Health>,
    last_relays: HashMap<Key, (Key, Instant)>,
    next: u64,
}
impl Registry {
    fn get(&mut self, k: Key, now: Instant) -> &mut Health {
        self.entries.retain(|_, h| !h.expired(now));
        if self.entries.len() >= 64
            && !self.entries.contains_key(&k)
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, h)| h.last_event)
                .map(|(k, _)| *k)
        {
            self.entries.remove(&oldest);
        }
        self.entries.entry(k).or_insert_with(|| {
            self.next += 1;
            Health {
                version: self.next << 32,
                ..Default::default()
            }
        })
    }
}
static HISTORY: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);
fn history() -> std::sync::MutexGuard<'static, Registry> {
    HISTORY.lock().unwrap_or_else(|e| e.into_inner())
}
pub(super) fn clear() {
    let mut db = history();
    db.entries.clear();
    db.last_relays.clear();
}

pub fn remember_relay(node: &SelfHostedRelayNode, target: &str) {
    if target.is_empty() {
        return;
    }
    let now = Instant::now();
    let target = Sha256::digest(target.as_bytes()).into();
    let mut db = history();
    db.last_relays
        .retain(|_, (_, at)| now.saturating_duration_since(*at) < HISTORY_TTL);
    if db.last_relays.len() >= 128
        && !db.last_relays.contains_key(&target)
        && let Some((&oldest, _)) = db.last_relays.iter().min_by_key(|(_, (_, at))| *at)
    {
        db.last_relays.remove(&oldest);
    }
    db.last_relays.insert(target, (key(node), now));
}

pub fn record_throughput(node: &SelfHostedRelayNode, bytes: u64, duration: Duration) {
    VideoMeter::new(node).record(bytes, duration);
}

/// 采样任务仅需要不可逆的本地节点摘要，避免在任务中长期持有明文凭据。
pub struct VideoMeter(Key);

impl VideoMeter {
    pub fn new(node: &SelfHostedRelayNode) -> Self {
        Self(key(node))
    }

    pub fn record(&self, bytes: u64, duration: Duration) {
        if bytes == 0 || !(2_000..=30_000).contains(&duration.as_millis()) {
            return;
        }
        let now = Instant::now();
        let kbps = (u128::from(bytes) * 8 / duration.as_millis()).min(1_000_000) as u64;
        let mut db = history();
        let h = db.get(self.0, now);
        h.throughput = Some(Throughput::update(h.throughput, now, kbps));
        h.last_event = Some(now);
    }
}

/// 以毫秒为量纲，策略偏好只调整当前候选，不覆盖身份校验或已熔断的节点。
pub(super) fn routing_cost<T>(
    (node, target): super::QueryKey,
    policy: RoutePolicy,
    hit: &Observation<T>,
    base: u64,
) -> u64 {
    if matches!(
        policy,
        RoutePolicy::Balanced | RoutePolicy::VpsOnly | RoutePolicy::CloudflareOnly
    ) {
        return base;
    }
    let now = Instant::now();
    let db = history();
    let Some(h) = db.entries.get(&node) else {
        return base;
    };
    let previous = h.failures(now) == 0
        && db
            .last_relays
            .get(&target)
            .is_some_and(|(k, at)| *k == node && now.saturating_duration_since(*at) < HISTORY_TTL);
    match policy {
        RoutePolicy::Latency => {
            base + (hit.rtt.min(60_000) + hit.host.unwrap_or(80).min(30_000)) * 3
        }
        RoutePolicy::Stability => base + h.jitter * 3 + if previous { 0 } else { 150 },
        RoutePolicy::Quality => {
            // 吞吐奖励最多 120ms，不能令劣质链路凭瞬时峰值跨过故障惩罚。
            let credit = h.throughput.and_then(|t| t.sustained(now)).unwrap_or(0) / 100;
            base + h.jitter + 120 - credit.min(120)
        }
        // 省流量模式下直连优先由连接方执行；对于必须中继的场景优先复用稳定路径。
        RoutePolicy::Economy => base + h.jitter + if previous { 0 } else { 50 },
        _ => base,
    }
}

pub fn snapshot(node: &SelfHostedRelayNode) -> PoolHealth {
    let now = Instant::now();
    history()
        .entries
        .get(&key(node))
        .filter(|h| !h.expired(now))
        .copied()
        .unwrap_or_default()
        .status(now)
}
pub fn record_connection(node: &SelfHostedRelayNode, success: bool) {
    let now = Instant::now();
    let mut db = history();
    let h = db.get(key(node), now);
    if success {
        h.success(now)
    } else {
        h.fail(now, false)
    }
}
pub fn penalize_once(node: &SelfHostedRelayNode) {
    let now = Instant::now();
    let mut db = history();
    let h = db.get(key(node), now);
    if h.failures(now) == 0 {
        h.fail(now, false);
    }
}

// 冷却结束先发一条试探；丢弃、超时、取消时释放独占权，旧请求不能重开新一代熔断器。
pub(super) struct Probe {
    key: Key,
    version: u64,
    exclusive: bool,
}
impl Probe {
    pub(super) fn acquire(key: Key) -> Result<Self, super::Failure> {
        Self::begin(key, Instant::now())
    }
    fn begin(key: Key, now: Instant) -> Result<Self, super::Failure> {
        let mut db = history();
        let h = db.get(key, now);
        if h.half_open || h.retry.is_some_and(|until| until > now) {
            return Err(if h.rejected {
                super::Failure::Rejected
            } else {
                super::Failure::Skipped
            });
        }
        h.half_open = h.retry.is_some();
        Ok(Self {
            key,
            version: h.version,
            exclusive: h.half_open,
        })
    }
    pub(super) fn fail(&self, rejected: bool) {
        if let Some(h) = history().entries.get_mut(&self.key)
            && h.version == self.version
        {
            h.fail(Instant::now(), rejected);
        }
    }
    pub(super) fn finish<T>(
        &self,
        hit: Option<&Observation<T>>,
    ) -> Result<Option<u64>, super::Failure> {
        let mut db = history();
        let h = db
            .entries
            .get_mut(&self.key)
            .filter(|h| h.version == self.version)
            .ok_or(super::Failure::Skipped)?;
        h.retry = None;
        h.half_open = false;
        h.rejected = false;
        Ok(hit.map(|sample| h.observe(Instant::now(), sample)))
    }
}
impl Drop for Probe {
    fn drop(&mut self) {
        if self.exclusive
            && let Some(h) = history().entries.get_mut(&self.key)
            && h.version == self.version
        {
            h.half_open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaker_backoff_half_open_cancellation_and_recovery() {
        let k = [91; 32];
        let mut now = Instant::now();
        for secs in COOLDOWNS {
            history().get(k, now).fail(now, false);
            assert_eq!(history().get(k, now).status(now).retry_ms, secs * 1000);
            assert!(Probe::begin(k, now).is_err());
            now += Duration::from_secs(secs);
            let one = Probe::begin(k, now).unwrap();
            assert!(Probe::begin(k, now).is_err());
            drop(one);
            let next = Probe::begin(k, now).unwrap();
            drop(next);
        }
        let mut db = history();
        let h = db.get(k, now);
        h.success(now);
        assert_eq!(h.status(now).state, "healthy");
        assert_eq!(h.failures(now), 0);
    }

    #[test]
    fn repeated_reads_do_not_renew_failure_penalty() {
        let now = Instant::now();
        let mut h = Health::default();
        h.fail(now, false);
        h.retry = None;
        let initial = h.score(now, 30);
        assert!(initial > h.score(now + Duration::from_secs(30), 30));
        assert_eq!(h.status(now + Duration::from_secs(121)).failures, 0);
        assert!(h.expired(now + HISTORY_TTL));
    }
}
