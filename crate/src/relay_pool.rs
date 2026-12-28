//! 私有中继池：只向本机显式选入的节点定向查找，不将 PIN 带入探测。
use crate::cloud::{PrivatePoolHit, probe_private_pool_peer};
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
pub use health::{PoolHealth, penalize_once, record_connection, snapshot};
const MAX_NODES: usize = 5;
const PROBE_TIMEOUT: Duration = Duration::from_millis(2200);
const FAST_WINDOW: Duration = Duration::from_millis(120);
const IDENTITY_ERROR: &str = "host_identity_mismatch: 自建节点返回不同的设备身份，已停止连接";

#[derive(Clone)]
struct Observation<T> {
    id: String,
    key: Option<String>,
    rtt: u64,
    host: Option<u64>,
    load: Option<u8>,
    value: T,
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Offline,
    Rejected,
    Identity,
    Skipped,
    Unavailable,
}
type Sample<T> = Result<(u64, Observation<T>), Failure>;
type Flight<T> = OnceCell<Sample<T>>;
type Flights<T> = Mutex<HashMap<(health::Key, health::Key), Weak<Flight<T>>>>;
static FLIGHTS: LazyLock<Flights<PrivatePoolHit>> = LazyLock::new(Default::default);

pub fn reset() {
    FLIGHTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    health::clear();
}

// 仅在途查询合并；结果及其中的节点凭据随最后一个调用者退出而释放，不缓存设备列表。
fn flight<T>(table: &Flights<T>, key: health::Key, target: &str) -> Arc<Flight<T>> {
    let mut entries = table.lock().unwrap_or_else(|e| e.into_inner());
    entries.retain(|_, f| f.strong_count() > 0);
    let k = (key, Sha256::digest(target.as_bytes()).into());
    if let Some(cell) = entries.get(&k).and_then(Weak::upgrade) {
        return cell;
    }
    let cell = Arc::new(OnceCell::new());
    if entries.len() < 128 {
        entries.insert(k, Arc::downgrade(&cell));
    }
    cell
}
async fn sample<T>(
    key: health::Key,
    query: impl Future<Output = Result<Option<Observation<T>>, String>>,
) -> Sample<T> {
    let permit = health::Probe::acquire(key)?;
    match tokio::time::timeout(PROBE_TIMEOUT, query).await {
        Ok(Ok(hit)) => {
            let score = permit.finish(hit.as_ref())?;
            score.zip(hit).ok_or(Failure::Offline)
        }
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

async fn discover<T, F, Fut>(
    flights: &Flights<T>,
    nodes: Vec<SelfHostedRelayNode>,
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
    let mut identity = expected_id.filter(|id| !id.is_empty()).map(str::to_owned);
    let trusted = expected_key.map(str::trim).filter(|s| !s.is_empty());
    if trusted.is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(IDENTITY_ERROR.into());
    }
    let fast = identity.is_some() && trusted.is_some();
    let mut pinned = trusted.map(str::to_ascii_lowercase);
    let mut tasks = JoinSet::new();
    let mut deadline = Instant::now() + PROBE_TIMEOUT + Duration::from_millis(50);
    for (order, node) in nodes.into_iter().take(MAX_NODES).enumerate() {
        let key = health::key(&node);
        let cell = flight(flights, key, target);
        let query = probe(node);
        tasks.spawn(async move {
            let hit = cell.get_or_init(|| sample(key, query)).await.clone();
            (order, hit)
        });
    }
    let mut ranked = Vec::new();
    let mut offline = false;
    let mut rejected = false;
    // 初次连接等待完整的有界探测，校验全部应答；仅可信 ID + 公钥双匹配才提前结束。
    while let Ok(Some(joined)) = tokio::time::timeout_at(deadline, tasks.join_next()).await {
        let Ok((order, result)) = joined else {
            continue;
        };
        let (score, hit) = match result {
            Ok(hit) => hit,
            Err(Failure::Identity) => return Err(IDENTITY_ERROR.into()),
            Err(Failure::Offline) => {
                offline = true;
                continue;
            }
            Err(Failure::Rejected) => {
                rejected = true;
                continue;
            }
            Err(Failure::Skipped | Failure::Unavailable) => continue,
        };
        if hit.id.is_empty() || identity.as_ref().is_some_and(|id| id != &hit.id) {
            return Err(IDENTITY_ERROR.into());
        }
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
        ranked.push((score, order, hit.value));
    }
    // JoinSet 的 Drop 会中断落后的任务。取消的任务归还半开许可，不当作断网故障。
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
    discover(&FLIGHTS, nodes, target, expected_id, expected_key, |node| {
        let code = target.to_owned();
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
mod tests;
