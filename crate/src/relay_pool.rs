//! 私有中继池：只向本机显式选入的节点定向查找，不将 PIN 带入探测。
use crate::cloud::{PrivatePoolHit, probe_private_pool_peer};
use kuku_proto::SelfHostedRelayNode;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

const MAX_NODES: usize = 5;
const PROBE_TIMEOUT: Duration = Duration::from_millis(2200);
const HISTORY_TTL: Duration = Duration::from_secs(180);
const IDENTITY_ERROR: &str = "host_identity_mismatch: 自建节点返回不同的设备身份，已停止连接";

#[derive(Default, Clone, Copy)]
struct Health {
    rtt: Option<u64>,
    jitter: u64,
    failures: u32,
    failed: Option<Instant>,
}

impl Health {
    fn observe(&mut self, rtt: u64) {
        let previous = self.rtt.unwrap_or(rtt);
        self.jitter = (self.jitter * 3 + rtt.abs_diff(previous)) / 4;
        self.rtt = Some((previous * 3 + rtt) / 4);
    }

    fn score(self, rtt: u64, host: Option<u64>, load: Option<u8>) -> u64 {
        // 两段延迟、近期抖动、容量占用和失败惩罚。旧服务端缺失数据按中性值，
        // 不把未上报负载或 RTT 的节点当作空载、零延迟节点。
        let local = (rtt + self.rtt.unwrap_or(rtt)) / 2;
        let load = u64::from(load.unwrap_or(50).min(100));
        local
            + host.unwrap_or(80).min(60_000)
            + self.jitter
            + load * load / 50
            + u64::from(self.failures) * 400
    }

    fn cooling(self, now: Instant) -> bool {
        self.failed.is_some_and(|at| {
            now.saturating_duration_since(at) < Duration::from_secs(2 << self.failures.min(4))
        })
    }
}

// 只保留节点 ID 与更新版本，不存访问令牌、目标设备名或连接 PIN。
type History = HashMap<(String, i64), (Instant, Health)>;
static HISTORY: LazyLock<Mutex<History>> = LazyLock::new(Default::default);

fn history(node: &SelfHostedRelayNode, update: impl FnOnce(&mut Health)) -> Health {
    let mut map = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    map.retain(|_, (at, _)| now.saturating_duration_since(*at) < HISTORY_TTL);
    if map.len() >= 64 {
        map.clear();
    }
    let (at, stats) = map
        .entry((node.id.clone(), node.updated_at_ms as i64))
        .or_insert((now, Health::default()));
    update(stats);
    *at = now;
    *stats
}

pub fn record_connection(node: &SelfHostedRelayNode, success: bool) {
    history(node, |h| {
        if success {
            h.failures = 0;
            h.failed = None;
        } else {
            h.failures = (h.failures + 1).min(5);
            h.failed = Some(Instant::now());
        }
    });
}

// 同一次断线可触发多个重连回调，不能反复延长隔离窗口。
pub fn penalize_once(node: &SelfHostedRelayNode) {
    history(node, |h| {
        if h.failed.is_none() {
            h.failures = 1;
            h.failed = Some(Instant::now());
        }
    });
}

struct Observation<T> {
    id: String,
    key: Option<String>,
    rtt: u64,
    host: Option<u64>,
    load: Option<u8>,
    value: T,
}

async fn discover<T, F, Fut>(
    nodes: Vec<SelfHostedRelayNode>,
    expected_id: Option<&str>,
    probe: F,
) -> Result<Vec<T>, String>
where
    T: Send + 'static,
    F: Fn(SelfHostedRelayNode) -> Fut,
    Fut: Future<Output = Result<Option<Observation<T>>, String>> + Send + 'static,
{
    let mut tasks = JoinSet::new();
    let now = Instant::now();
    for (order, node) in nodes.into_iter().take(MAX_NODES).enumerate() {
        if history(&node, |_| {}).cooling(now) {
            continue;
        }
        let query = probe(node.clone());
        tasks.spawn(async move {
            (
                order,
                node,
                tokio::time::timeout(PROBE_TIMEOUT, query).await,
            )
        });
    }
    let mut identity = expected_id.map(str::to_owned);
    let mut pinned = None;
    let mut ranked = Vec::new();
    let mut offline = false;
    let mut rejected = false;
    // 取消外层连接时 JoinSet 会一并取消未完成查询，不留下后台扫描。
    while let Some(joined) = tasks.join_next().await {
        let Ok((order, node, result)) = joined else {
            continue;
        };
        let hit = match result {
            Ok(Ok(Some(hit))) => hit,
            Ok(Ok(None)) => {
                offline = true;
                continue;
            }
            Ok(Err(error))
                if error.contains("peer identity mismatch")
                    || error.contains("invalid host public key") =>
            {
                return Err(IDENTITY_ERROR.into());
            }
            Ok(Err(error))
                if error.contains("HTTP 401")
                    || error.contains("HTTP 403")
                    || error.contains("public key mismatch") =>
            {
                // 各节点独立鉴权。隔离失效节点，不在其上重试凭据。
                rejected = true;
                record_connection(&node, false);
                continue;
            }
            _ => {
                record_connection(&node, false);
                continue;
            }
        };
        if hit.id.is_empty() || identity.as_ref().is_some_and(|id| id != &hit.id) {
            return Err(IDENTITY_ERROR.into());
        }
        identity = Some(hit.id);
        if let Some(key) = hit.key {
            if pinned.as_ref().is_some_and(|previous| previous != &key) {
                return Err(IDENTITY_ERROR.into());
            }
            pinned = Some(key);
        }
        let rtt = hit.rtt.clamp(1, 60_000);
        let score = history(&node, |h| h.observe(rtt)).score(rtt, hit.host, hit.load);
        ranked.push((score, order, hit.value));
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
    ranked.sort_by_key(|(score, order, _)| (*score, *order));
    Ok(ranked.into_iter().map(|(_, _, hit)| hit).collect())
}

pub async fn ranked(
    nodes: Vec<SelfHostedRelayNode>,
    target: &str,
    expected_id: Option<&str>,
) -> Result<Vec<PrivatePoolHit>, String> {
    let code = target.to_owned();
    discover(nodes, expected_id, |node| {
        let code = code.clone();
        async move {
            Ok(probe_private_pool_peer(&node, &code)
                .await?
                .map(|hit| Observation {
                    id: hit.device_id.clone(),
                    key: hit.host_public_key_hex.clone(),
                    rtt: hit.rtt_ms,
                    host: hit.host_rtt_ms,
                    load: hit.load_percent,
                    value: hit,
                }))
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(id: &str) -> SelfHostedRelayNode {
        SelfHostedRelayNode {
            id: id.into(),
            name: id.into(),
            ws_url: format!("wss://{id}.invalid"),
            access_token: None,
            server_pubkey_hex: None,
            connection_mode: None,
            link_mode: None,
            updated_at_ms: 1,
        }
    }
    fn hit(n: &SelfHostedRelayNode) -> Observation<String> {
        Observation {
            id: "device".into(),
            key: None,
            rtt: 20,
            host: Some(20),
            load: Some(0),
            value: n.id.clone(),
        }
    }

    #[tokio::test]
    async fn probe_five_concurrently_and_rank_both_legs() {
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(5));
        let nodes = ["crowded", "lag", "off", "near", "bad", "sixth"]
            .map(node)
            .to_vec();
        let ranked = discover(nodes, Some("device"), |n| {
            let barrier = barrier.clone();
            async move {
                barrier.wait().await;
                let mut h = hit(&n);
                match n.id.as_str() {
                    "crowded" => h.load = Some(100),
                    "lag" => h.host = Some(120),
                    "off" => return Ok(None),
                    "near" => h.rtt = 45,
                    "bad" => return Err("offline".into()),
                    _ => unreachable!(),
                }
                Ok(Some(h))
            }
        })
        .await
        .unwrap();
        assert_eq!(ranked, ["near", "lag", "crowded"]);
    }

    #[tokio::test]
    async fn fail_closed_on_conflicting_peer_identity() {
        for conflict in ["key", "id"] {
            let result = discover(vec![node("one"), node("two")], None, |n| async move {
                let mut h = hit(&n);
                if conflict == "key" {
                    h.key = Some(n.id);
                } else {
                    h.id = n.id;
                }
                Ok(Some(h))
            })
            .await;
            assert_eq!(result.unwrap_err(), IDENTITY_ERROR);
        }
    }

    #[tokio::test]
    async fn failed_node_cools_down_but_does_not_block_backup() {
        let a = node("down");
        let b = node("backup");
        record_connection(&a, false);
        let choices = discover(vec![a.clone(), b], None, |n| async move {
            assert_eq!(n.id, "backup");
            Ok(Some(hit(&n)))
        })
        .await
        .unwrap();
        assert_eq!(choices, ["backup"]);
        record_connection(&a, true);
        assert!(!history(&a, |_| {}).cooling(Instant::now()));
    }
}
