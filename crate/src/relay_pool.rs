//! 私有中继池：只向本机显式选入的节点定向查找，不将 PIN 带入探测。
use crate::cloud::{PrivatePoolHit, probe_configured_pool_peer};
use kuku_proto::SelfHostedRelayNode;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;
use tokio::sync::OnceCell;
use tokio::task::JoinSet;
use tokio::time::Instant;

mod health;
pub use health::{
    PoolHealth, VideoMeter, penalize_once, record_connection, record_throughput, remember_relay,
    snapshot,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RoutePolicy {
    #[default]
    Balanced,
    Latency,
    Quality,
    Economy,
    Stability,
    VpsOnly,
    CloudflareOnly,
}

impl RoutePolicy {
    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "latency" => Self::Latency,
            "quality" => Self::Quality,
            "economy" => Self::Economy,
            "stability" => Self::Stability,
            "vps_only" => Self::VpsOnly,
            "cloudflare_only" => Self::CloudflareOnly,
            _ => Self::Balanced,
        }
    }

    // 调用方已按本地配置过滤；若服务端声明的容量口径明确冲突，再排除该应答。
    // 老节点没有口径时沿用显式配置，不把 WSS 当作 Cloudflare 的判据。
    fn accepts(self, kind: Option<&str>) -> bool {
        !matches!(
            (self, kind),
            (Self::VpsOnly, Some("signal_slots")) | (Self::CloudflareOnly, Some("session_slots"))
        )
    }
}
const MAX_NODES: usize = 5;
const PROBE_TIMEOUT: Duration = Duration::from_millis(2200);
const FAST_WINDOW: Duration = Duration::from_millis(120);
const OFFLINE_TTL: Duration = Duration::from_secs(3);
const MAX_OFFLINE: usize = 128;
pub(crate) const UNKNOWN_LOOKUP: &str = "private relay lookup inconclusive";
const IDENTITY_ERROR: &str = "host_identity_mismatch: 自建节点返回不同的设备身份，已停止连接";

#[derive(Clone)]
struct Observation<T> {
    id: String,
    key: Option<String>,
    rtt: u64,
    host: Option<u64>,
    load: Option<u8>,
    load_kind: Option<&'static str>,
    value: T,
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Offline(Instant),
    Rejected,
    Identity,
    Skipped,
    Unavailable,
}
type Sample<T> = Result<(u64, Observation<T>), Failure>;
type Flight<T> = OnceCell<Sample<T>>;
type QueryKey = (health::Key, health::Key);
type Flights<T> = Mutex<QueryTable<T>>;
static FLIGHTS: LazyLock<Flights<PrivatePoolHit>> = LazyLock::new(Default::default);

struct QueryTable<T> {
    generation: u64,
    active: HashMap<QueryKey, Weak<Flight<T>>>,
    offline: HashMap<QueryKey, Instant>,
}

impl<T> Default for QueryTable<T> {
    fn default() -> Self {
        Self {
            generation: 0,
            active: HashMap::new(),
            offline: HashMap::new(),
        }
    }
}

impl<T> QueryTable<T> {
    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.active.clear();
        self.offline.clear();
    }

    fn prune(&mut self, now: Instant) {
        self.active.retain(|_, f| f.strong_count() != 0);
        self.offline
            .retain(|_, at| now.saturating_duration_since(*at) < OFFLINE_TTL);
    }

    // 仅保留节点与目标的摘要和首次确认时间。缓存命中不续期。
    fn remember(&mut self, key: QueryKey, at: Instant) {
        if self.offline.len() >= MAX_OFFLINE
            && !self.offline.contains_key(&key)
            && let Some((&oldest, _)) = self.offline.iter().min_by_key(|(_, t)| **t)
        {
            self.offline.remove(&oldest);
        }
        self.offline.entry(key).or_insert(at);
    }

    fn flight(&mut self, key: QueryKey) -> Arc<Flight<T>> {
        if let Some(cell) = self.active.get(&key).and_then(Weak::upgrade) {
            return cell;
        }
        let cell = Arc::new(OnceCell::new());
        if self.active.len() < 128 {
            self.active.insert(key, Arc::downgrade(&cell));
        }
        cell
    }
}

pub fn reset() {
    FLIGHTS.lock().unwrap_or_else(|e| e.into_inner()).reset();
    health::clear();
}

async fn sample<T>(
    key: health::Key,
    query: impl Future<Output = Result<Option<Observation<T>>, String>>,
) -> Sample<T> {
    let permit = health::Probe::acquire(key)?;
    match tokio::time::timeout(PROBE_TIMEOUT, query).await {
        Ok(Ok(hit)) => {
            let score = permit.finish(hit.as_ref())?;
            score
                .zip(hit)
                .ok_or_else(|| Failure::Offline(Instant::now()))
        }
        Ok(Err(error)) if error == UNKNOWN_LOOKUP => Err(Failure::Skipped),
        Ok(Err(error))
            if error.contains("peer identity mismatch")
                || error.contains("invalid host public key") =>
        {
            Err(Failure::Identity)
        }
        Ok(Err(error))
            if error.contains("HTTP 401")
                || error.contains("HTTP 403")
                || error.contains("public key mismatch") =>
        {
            permit.fail(true);
            Err(Failure::Rejected)
        }
        _ => {
            permit.fail(false);
            Err(Failure::Unavailable)
        }
    }
}

#[cfg(test)]
async fn discover<T, F, Fut>(
    flights: &Flights<T>,
    mut nodes: Vec<SelfHostedRelayNode>,
    target: &str,
    expected_id: Option<&str>,
    expected_key: Option<&str>,
    probe: F,
) -> Result<Vec<T>, String>
where
    T: Clone + Send + Sync + 'static,
    F: Fn(SelfHostedRelayNode) -> Fut,
    Fut: Future<Output = Result<Option<Observation<T>>, String>> + Send + 'static,
{
    discover_round(
        flights,
        &mut nodes,
        target,
        expected_id,
        expected_key,
        RoutePolicy::Balanced,
        probe,
    )
    .await
}

// 返回候选，同时把 pending 收窄到快速窗口结束时未完成的节点。
// 已回复离线、鉴权拒绝、限流及已熔断的节点都不应再次查询。
async fn discover_round<T, F, Fut>(
    flights: &Flights<T>,
    nodes: &mut Vec<SelfHostedRelayNode>,
    target: &str,
    expected_id: Option<&str>,
    expected_key: Option<&str>,
    policy: RoutePolicy,
    probe: F,
) -> Result<Vec<T>, String>
where
    T: Clone + Send + Sync + 'static,
    F: Fn(SelfHostedRelayNode) -> Fut,
    Fut: Future<Output = Result<Option<Observation<T>>, String>> + Send + 'static,
{
    let mut identity = expected_id.filter(|id| !id.is_empty()).map(str::to_owned);
    let trusted = expected_key.map(str::trim).filter(|s| !s.is_empty());
    if trusted.is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(IDENTITY_ERROR.into());
    }
    let fast = identity.is_some() && trusted.is_some();
    let mut pinned = trusted.map(str::to_ascii_lowercase);
    let mut tasks = JoinSet::new();
    let mut deadline = Instant::now() + PROBE_TIMEOUT + Duration::from_millis(50);
    let mut completed = [false; MAX_NODES];
    let mut offline = false;
    let mut confirmed = Vec::new();
    let target_digest: health::Key = Sha256::digest(target.as_bytes()).into();
    let generation = {
        let mut table = flights.lock().unwrap_or_else(|e| e.into_inner());
        table.prune(Instant::now());
        for (order, node) in nodes.iter().take(MAX_NODES).enumerate() {
            let key = (health::key(node), target_digest);
            if table.offline.contains_key(&key) {
                offline = true;
                completed[order] = true;
                continue;
            }
            let cell = table.flight(key);
            let query = probe(node.clone());
            tasks.spawn(async move {
                let hit = cell.get_or_init(|| sample(key.0, query)).await.clone();
                (order, key, hit)
            });
        }
        table.generation
    };
    let mut ranked = Vec::new();
    let mut rejected = false;
    // 初次连接等待完整的有界探测，校验全部应答；仅可信 ID + 公钥双匹配才提前结束。
    while let Ok(Some(joined)) = tokio::time::timeout_at(deadline, tasks.join_next()).await {
        let Ok((order, key, result)) = joined else {
            continue;
        };
        completed[order] = true;
        let (score, hit) = match result {
            Ok(hit) => hit,
            Err(Failure::Identity) => return Err(IDENTITY_ERROR.into()),
            Err(Failure::Offline(at)) => {
                offline = true;
                confirmed.push((key, at));
                continue;
            }
            Err(Failure::Rejected) => {
                rejected = true;
                continue;
            }
            Err(Failure::Skipped | Failure::Unavailable) => continue,
        };
        if !policy.accepts(hit.load_kind) {
            continue;
        }
        if hit.id.is_empty() || identity.as_ref().is_some_and(|id| id != &hit.id) {
            return Err(IDENTITY_ERROR.into());
        }
        // 在移动身份及公钥之前采集评分，避免重复克隆凭据与设备标识。
        let cost = health::routing_cost(key, policy, &hit, score);
        identity = Some(hit.id);
        if let Some(key) = hit.key {
            if pinned
                .as_ref()
                .is_some_and(|previous| !previous.eq_ignore_ascii_case(&key))
            {
                return Err(IDENTITY_ERROR.into());
            }
            pinned = Some(key);
        } else if trusted.is_some() {
            return Err(IDENTITY_ERROR.into());
        }
        if fast && ranked.is_empty() {
            deadline = deadline.min(Instant::now() + FAST_WINDOW);
        }
        ranked.push((cost, order, hit.value));
    }
    // JoinSet 的 Drop 会中断落后的任务。取消的任务归还半开许可，不当作断网故障。
    {
        let mut table = flights.lock().unwrap_or_else(|e| e.into_inner());
        if table.generation != generation {
            return Err("PRIVATE_POOL_UNAVAILABLE: 网络已切换，请重试".into());
        }
        for (key, at) in confirmed {
            table.remember(key, at);
        }
    }
    if ranked.is_empty() {
        return Err(if rejected {
            "PRIVATE_POOL_UNAUTHORIZED: 请核对节点访问密钥与固定公钥"
        } else if offline {
            "REMOTE_HOST_OFFLINE: 自建中继池未找到在线目标设备"
        } else {
            "PRIVATE_POOL_UNAVAILABLE: 无可用自建节点，请检查网络、节点密钥或稍后重试"
        }
        .into());
    }
    let mut order = 0;
    nodes.retain(|_| {
        let outstanding = order < MAX_NODES && !completed[order];
        order += 1;
        outstanding
    });
    ranked.sort_by_key(|(score, order, _)| (*score, *order));
    Ok(ranked.into_iter().map(|(_, _, v)| v).collect())
}

pub async fn ranked(
    nodes: Vec<SelfHostedRelayNode>,
    target: &str,
    expected_id: Option<&str>,
) -> Result<Vec<PrivatePoolHit>, String> {
    ranked_pinned(nodes, target, expected_id, None).await
}

pub async fn ranked_pinned(
    nodes: Vec<SelfHostedRelayNode>,
    target: &str,
    expected_id: Option<&str>,
    expected_key: Option<&str>,
) -> Result<Vec<PrivatePoolHit>, String> {
    let mut pending = nodes;
    ranked_round(&mut pending, target, expected_id, expected_key, false).await
}

pub async fn ranked_round(
    pending: &mut Vec<SelfHostedRelayNode>,
    target: &str,
    expected_id: Option<&str>,
    expected_key: Option<&str>,
    allow_ws: bool,
) -> Result<Vec<PrivatePoolHit>, String> {
    ranked_round_with_policy(
        pending,
        target,
        expected_id,
        expected_key,
        allow_ws,
        RoutePolicy::Balanced,
    )
    .await
}

pub async fn ranked_round_with_policy(
    pending: &mut Vec<SelfHostedRelayNode>,
    target: &str,
    expected_id: Option<&str>,
    expected_key: Option<&str>,
    allow_ws: bool,
    policy: RoutePolicy,
) -> Result<Vec<PrivatePoolHit>, String> {
    // 在合并在途查询之前筛选，禁止 WSS-only 调用借用混合模式的明文结果。
    if !allow_ws {
        pending.retain(|n| {
            n.ws_url.starts_with("wss://")
                || (cfg!(test) && n.ws_url.starts_with("ws://127.0.0.1:"))
        });
    }
    discover_round(
        &FLIGHTS,
        pending,
        target,
        expected_id,
        expected_key,
        policy,
        |node| {
            let code = target.to_owned();
            async move {
                Ok(probe_configured_pool_peer(&node, &code, allow_ws)
                    .await?
                    .map(|hit| Observation {
                        id: hit.device_id.clone(),
                        key: hit.host_public_key_hex.clone(),
                        rtt: hit.rtt_ms,
                        host: hit.host_rtt_ms,
                        load: hit.load_percent,
                        load_kind: hit.load_kind,
                        value: hit,
                    }))
            }
        },
    )
    .await
}

#[cfg(test)]
mod tests;
