//! 自建中继池：只读定向查询与已验证候选的连接。查询本身不触发打洞或传输控制凭据。
use super::*;
use tokio::sync::oneshot;

const MAX_RTT_MS: u64 = 30_000;
const IDLE_HEARTBEAT: Duration = Duration::from_secs(17);

// 不同节点避免同一时刻向边缘发起请求。两次心跳间隔仍短于 40s 目录 TTL。
pub(super) fn phase(host: &str, node: &str) -> Duration {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (host, node).hash(&mut hash);
    Duration::from_millis(hash.finish() % 1500)
}

pub(super) fn interval(delay: Duration, period: Duration) -> tokio::time::Interval {
    let mut iv = tokio::time::interval_at(tokio::time::Instant::now() + delay, period);
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    iv
}

pub(super) fn heartbeat(phase: Duration) -> tokio::time::Interval {
    interval(Duration::from_secs(15) + phase, IDLE_HEARTBEAT)
}

// 旧信令协议的 ACK 没有请求序号。只在恰有一个请求在途时采样；
// 发生重叠后先等旧 ACK 排空，避免将迟到包误算为极短 RTT。
#[derive(Default)]
pub(super) struct AckClock {
    outstanding: u32,
    sent_at: Option<Instant>,
}

impl AckClock {
    pub(super) fn sent(&mut self, now: Instant) {
        self.sent_at = (self.outstanding == 0).then_some(now);
        self.outstanding = self.outstanding.saturating_add(1);
    }

    pub(super) fn ack(&mut self, now: Instant) -> Option<u32> {
        self.outstanding = self.outstanding.saturating_sub(1);
        self.sent_at.take().map(|at| {
            now.saturating_duration_since(at)
                .as_millis()
                .clamp(1, MAX_RTT_MS as u128) as u32
        })
    }
}

type Gate = tokio::sync::Mutex<()>;
type Previous = (std::sync::Weak<Gate>, std::sync::Weak<watch::Sender<bool>>);
type Registrations = std::sync::Mutex<HashMap<(String, String), Previous>>;

// 同设备同节点跨代互斥，不同节点并行。弱引用避免旧任务退出后保活。
pub(super) struct Registration {
    gate: Arc<Gate>,
    stop: Arc<watch::Sender<bool>>,
}

impl Registration {
    pub(super) fn replace(host: &str, node: &str) -> Self {
        static ACTIVE: OnceLock<Registrations> = OnceLock::new();
        let mut active = ACTIVE
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        active.retain(|_, (gate, _)| gate.strong_count() != 0);
        let key = (host.to_owned(), node.to_owned());
        let gate = active
            .get(&key)
            .and_then(|(gate, old)| {
                if let Some(stop) = old.upgrade() {
                    stop.send_replace(true);
                }
                gate.upgrade()
            })
            .unwrap_or_default();
        let stop = Arc::new(watch::channel(false).0);
        active.insert(key, (Arc::downgrade(&gate), Arc::downgrade(&stop)));
        Self { gate, stop }
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    pub(super) async fn run(
        self,
        mut shutdown: watch::Receiver<bool>,
        work: impl std::future::Future<Output = ()>,
    ) {
        let mut retired = self.subscribe();
        let stop = async {
            tokio::select! {
                _ = shutdown.wait_for(|v| *v) => (),
                _ = retired.wait_for(|v| *v) => (),
            }
        };
        tokio::pin!(stop);
        let _guard = tokio::select! {
            biased;
            _ = &mut stop => return,
            guard = self.gate.lock() => guard,
        };
        // 先释放信令连接、HTTP 请求，再交还登记权；已配对槽在独立任务中保留。
        tokio::select! {
            biased;
            _ = &mut stop => self.stop.send_replace(true),
            _ = work => false,
        };
    }
}

type PrivateClients = (reqwest::Client, reqwest::Client);
static CLIENTS: RwLock<Option<PrivateClients>> = RwLock::new(None);
type PinCache = HashMap<String, (String, Instant)>;
static PINS: OnceLock<RwLock<PinCache>> = OnceLock::new();

pub(super) fn clients() -> PrivateClients {
    if let Ok(r) = CLIENTS.read()
        && let Some(pair) = r.as_ref()
    {
        return pair.clone();
    }
    let mut w = CLIENTS.write().unwrap_or_else(|e| e.into_inner());
    w.get_or_insert_with(|| {
        (
            make_http_client_for_origin(false, 4, true),
            make_http_client_for_origin(true, 4, true),
        )
    })
    .clone()
}

pub(super) fn reset() {
    if let Ok(mut w) = CLIENTS.write() {
        *w = None;
    }
    if let Some(cache) = PINS.get()
        && let Ok(mut w) = cache.write()
    {
        w.clear();
    }
}

pub(super) fn elapsed_ms(at: Instant) -> u32 {
    at.elapsed().as_millis().clamp(1, MAX_RTT_MS as u128) as u32
}

fn latest_rtt(tel: &RwLock<SelfHostedStandbyLiveState>) -> Option<u32> {
    tel.read()
        .ok()?
        .rtt_ms
        .filter(|ms| *ms > 0)
        .map(|ms| ms.min(MAX_RTT_MS as u32))
}

pub(super) fn rtt_ext(tel: &RwLock<SelfHostedStandbyLiveState>) -> kuku_proto::KrpExtBag {
    let mut ext = kuku_proto::KrpExtBag::new();
    if let Some(ms) = latest_rtt(tel) {
        let _ = ext.insert_checked("relay_rtt_ms", ms.into());
    }
    ext
}

pub(super) fn heartbeat_json(
    hb: &SelfHostedSignalEnvelope,
    tel: &RwLock<SelfHostedStandbyLiveState>,
) -> serde_json::Result<String> {
    let Some(ms) = latest_rtt(tel) else {
        return serde_json::to_string(hb);
    };
    let mut value = serde_json::to_value(hb)?;
    value["payload"]["relay_rtt_ms"] = ms.into();
    serde_json::to_string(&value)
}

// standby 的完成通知与配对通知分离。切换节点时立即结束空槽，但不打断已建立的会话。
pub(super) async fn run_slot(
    connect: impl std::future::Future<Output = Result<(), String>>,
    mut shutdown: watch::Receiver<bool>,
    paired: oneshot::Receiver<()>,
    notify: oneshot::Sender<()>,
) -> Result<(), String> {
    tokio::pin!(connect);
    tokio::select! {
        biased;
        result = paired => {
            if result.is_ok() {
                let _ = notify.send(());
            }
            connect.await
        }
        _ = async { let _ = shutdown.wait_for(|stop| *stop).await; } => Ok(()),
        result = &mut connect => result,
    }
}

async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    const LIMIT: usize = 256 * 1024;
    if !response.status().is_success() {
        return Err(format!("private relay HTTP {}", response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "private relay read failed")?
    {
        if chunk.len() > LIMIT - bytes.len() {
            return Err("private relay response too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn valid_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

// 使用不带访问密钥的健康检查先确认固定公钥；缓存以服务地址隔离，避免多节点互相覆盖。
pub(super) async fn verify_pin(node: &SelfHostedRelayNode) -> Result<(), String> {
    let Some(pin) = node
        .server_pubkey_hex
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    if !valid_key(pin) {
        return Err("self-hosted relay public key mismatch".into());
    }
    let url = ws_to_http_base(&kuku_proto::normalize_private_node_ws_url(&node.ws_url)?);
    let pins = PINS.get_or_init(Default::default);
    if let Ok(g) = pins.read()
        && let Some((expected, at)) = g.get(&url)
        && expected.eq_ignore_ascii_case(pin)
        && at.elapsed() < Duration::from_secs(60)
    {
        return Ok(());
    }
    for path in ["/healthz", "/v1/rendezvous/whoami"] {
        let response = send_private_node_resilient(|http| {
            http.get(format!("{url}{path}"))
                .timeout(Duration::from_millis(1800))
        })
        .await
        .map_err(|_| "self-hosted relay pubkey check failed")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND && path == "/healthz" {
            continue;
        }
        let value: serde_json::Value = serde_json::from_slice(&read_body(response).await?)
            .map_err(|_| "invalid relay pubkey response")?;
        let Some(pk) = value["node_pubkey_hex"]
            .as_str()
            .or_else(|| value["server_pubkey_hex"].as_str())
            .map(str::trim)
            .filter(|key| !key.is_empty())
        else {
            continue;
        };
        if !pk.eq_ignore_ascii_case(pin) {
            break;
        }
        if let Ok(mut g) = pins.write() {
            if g.len() >= 64 {
                g.clear();
            }
            g.insert(url, (pin.to_owned(), Instant::now()));
        }
        return Ok(());
    }
    Err("self-hosted relay public key mismatch".into())
}

/// 一次定向查询的结果。包含内部访问凭据，禁止序列化及写入日志。
#[derive(Clone)]
pub struct PrivatePoolHit {
    pub device_id: String,
    pub host_public_key_hex: Option<String>,
    pub rtt_ms: u64,
    pub load_percent: Option<u8>,
    pub load_kind: Option<&'static str>,
    pub host_rtt_ms: Option<u64>,
    node: SelfHostedRelayNode,
    peer: Box<SelfHostedPeerSummary>,
}

impl PrivatePoolHit {
    pub fn node(&self) -> &SelfHostedRelayNode {
        &self.node
    }
}

fn parse_hit(
    node: SelfHostedRelayNode,
    target: &str,
    response: SelfHostedPunchResponse,
    rtt_ms: u64,
) -> Result<Option<PrivatePoolHit>, String> {
    if !response.ok {
        return Err("private relay lookup failed".into());
    }
    let code = kuku_proto::normalize_peer_code(target);
    let nine_digits = code.len() == 9 && code.bytes().all(|c| c.is_ascii_digit());
    // 旧节点可能未返回等待槽信息。只有明确的离线答复才允许抑制后续查询。
    let waiting = response
        .ext
        .get("standby_room_waiting")
        .and_then(serde_json::Value::as_bool);
    let Some(mut peer) = response.peer else {
        return if nine_digits && waiting == Some(false) {
            Ok(None)
        } else {
            Err(crate::relay_pool::UNKNOWN_LOOKUP.into())
        };
    };
    let matches = if nine_digits {
        derive_peer_code(&peer.device_id) == code
    } else {
        peer.device_id == target
    };
    if !matches
        || peer.device_id.trim().is_empty()
        || peer.device_id.len() > 128
        || peer.device_id.chars().any(char::is_control)
        || peer.room_id.len() > 128
        || !peer
            .room_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_:.".contains(&c))
    {
        return Err("private relay peer identity mismatch".into());
    }
    if let Some(key) = &mut peer.public_key_hex {
        if !valid_key(key) {
            return Err("invalid host public key".into());
        }
        key.make_ascii_lowercase();
    }
    if !peer.online {
        return if nine_digits && waiting != Some(true) {
            Ok(None)
        } else {
            Err(crate::relay_pool::UNKNOWN_LOOKUP.into())
        };
    }
    let number = |name| response.ext.get(name).and_then(serde_json::Value::as_u64);
    Ok(Some(PrivatePoolHit {
        device_id: peer.device_id.clone(),
        host_public_key_hex: peer.public_key_hex.clone(),
        rtt_ms,
        load_kind: match response
            .ext
            .get("relay_load_kind")
            .and_then(serde_json::Value::as_str)
        {
            Some("signal_slots") => Some("signal_slots"),
            Some("session_slots") => Some("session_slots"),
            _ => None,
        },
        load_percent: number("relay_load_percent")
            .filter(|v| *v <= 100)
            .map(|v| v as u8),
        host_rtt_ms: number("host_rtt_ms")
            .filter(|v| *v > 0)
            .map(|v| v.min(MAX_RTT_MS)),
        node,
        peer: Box::new(peer),
    }))
}

/// 仅查询明确保存的安全节点。空地址、无 punch_token 的请求不会触发远端打洞。
pub async fn probe_private_pool_peer(
    node: &SelfHostedRelayNode,
    target: &str,
) -> Result<Option<PrivatePoolHit>, String> {
    match probe_configured_pool_peer(node, target, false).await {
        Err(error) if error == crate::relay_pool::UNKNOWN_LOOKUP => Ok(None),
        result => result,
    }
}

// 仅显式混合池接受已保存的 WS；绝不将 WSS 地址降级为 WS。
pub(crate) async fn probe_configured_pool_peer(
    node: &SelfHostedRelayNode,
    target: &str,
    allow_ws: bool,
) -> Result<Option<PrivatePoolHit>, String> {
    Box::pin(async {
        let mut node = node.clone();
        node.ws_url = kuku_proto::normalize_private_node_ws_url(&node.ws_url)?;
        let url = reqwest::Url::parse(&node.ws_url).map_err(|_| "invalid private relay URL")?;
        let allowed_plain = url.scheme() == "ws"
            && (allow_ws || (cfg!(test) && node.ws_url.starts_with("ws://127.0.0.1:")));
        if !(url.scheme() == "wss" || allowed_plain)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !is_trusted_local_self_hosted_authority(&node.ws_url)
        {
            return Err("untrusted private relay URL".into());
        }
        let target = target.trim();
        if target.is_empty() || target.len() > 128 || target.chars().any(char::is_control) {
            return Err("invalid peer ID".into());
        }
        let key = kuku_proto::validate_self_hosted_access_key(node.access_token.as_deref())?;
        verify_pin(&node).await?;
        let lookup = format!("{}/v1/self-hosted/punch", ws_to_http_base(&node.ws_url));
        let body = SelfHostedPunchRequest {
            target: target.to_owned(),
            session_id: None,
            controller_device_id: String::new(),
            controller_addrs: Vec::new(),
            ext: kuku_proto::KrpExtBag::new(),
        };
        let proof = crate::session_pop::RelayProof::prepare("POST", &lookup, &key)?;
        let started = Instant::now();
        let response = send_private_node_resilient(|client| {
            crate::session_pop::attach_relay_key(
                client.post(&lookup).timeout(Duration::from_millis(1500)).json(&body),
                &key,
                proof.as_ref(),
            )
        })
        .await
        .map_err(|_| "private relay lookup unavailable")?;
        let caps = response
            .headers()
            .get("x-kuku-relay-caps")
            .and_then(|h| serde_json::from_slice::<serde_json::Value>(h.as_bytes()).ok());
        let data: SelfHostedPunchResponse = serde_json::from_slice(&read_body(response).await?)
            .map_err(|_| "invalid private relay lookup")?;
        if let Some(caps) = caps {
            crate::preflight::record_self_hosted_stun_capabilities(&node.ws_url, &caps);
        }
        parse_hit(node, target, data, elapsed_ms(started) as u64)
    })
    .await
}

/// 复用已认证的查询结果，只向胜出节点发起实际连接，遵循本机与节点的 P2P 策略。
pub async fn connect_private_pool_hit(
    hit: &PrivatePoolHit,
    self_device_id: &str,
    client_name: &str,
    client_platform: &str,
    security_pin: Option<String>,
    route: Option<crate::p2p_config::ConnectionRouteMode>,
    transport: Option<crate::p2p_config::RelayTransportMode>,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    Box::pin(async move {
        let key = kuku_proto::validate_self_hosted_access_key(hit.node.access_token.as_deref())?;
        let scope = private_node_scope_id(Some(&key));
        let peer = self_hosted_peer_to_mesh_summary(&hit.node.ws_url, &scope, *hit.peer.clone());
        smart_connect_local_peer(
            Some(&scope),
            self_device_id,
            client_name,
            client_platform,
            &peer,
            security_pin,
            Some(&hit.node),
            route,
            transport,
        )
        .await
    })
    .await
}

#[cfg(test)]
mod tests;
