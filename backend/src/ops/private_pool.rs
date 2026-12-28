use super::{RemoteAppState, SelfHostedRelayNode, normalize_self_hosted_relay_node};
use kuku_remote::SelfHostedStandbyLiveState;
use std::sync::{Arc, RwLock};

pub const PRIVATE_RELAY_POOL_ID: &str = "__pool__";
const LIMIT: usize = 5;

pub(super) fn selected(state: &RemoteAppState) -> bool {
    state.ui_preferences.read().is_ok_and(|prefs| {
        prefs.preferred_self_hosted_relay_id.as_deref() == Some(PRIVATE_RELAY_POOL_ID)
    })
}

/// 只允许用户主动选择的本机节点池，不从设备发现响应或旧待命配置补齐。
pub fn private_pool_nodes(state: &RemoteAppState) -> Vec<SelfHostedRelayNode> {
    if !selected(state) || state.is_lan_only_mode() {
        return Vec::new();
    }
    configured(state)
}

pub(super) fn configured(state: &RemoteAppState) -> Vec<SelfHostedRelayNode> {
    state
        .self_hosted_relays
        .read()
        .map(|nodes| candidates(&nodes))
        .unwrap_or_default()
}

pub(super) fn candidates(saved: &[SelfHostedRelayNode]) -> Vec<SelfHostedRelayNode> {
    let mut endpoints = Vec::with_capacity(LIMIT);
    let mut result = Vec::with_capacity(LIMIT);
    for entry in saved {
        if entry.id.trim().is_empty() || entry.id.starts_with("__") {
            continue;
        }
        let Ok(node) = normalize_self_hosted_relay_node(entry.clone()) else {
            continue;
        };
        if node.access_token.is_none()
            || !node.ws_url.starts_with("wss://")
            || node.ws_url.contains(['@', '\\', '?', '#'])
            || node.ws_url.chars().any(char::is_whitespace)
        {
            continue;
        }
        let Ok(url) = reqwest::Url::parse(&node.ws_url) else {
            continue;
        };
        if url.host_str().is_none()
            || url.port() == Some(0)
            || kuku_proto::normalize_private_node_ws_url(url.as_str()).is_err()
            || endpoints.contains(&url)
            || result
                .iter()
                .any(|other: &SelfHostedRelayNode| other.id == node.id)
        {
            continue;
        }
        endpoints.push(url);
        result.push(node);
        if result.len() == LIMIT {
            break;
        }
    }
    result
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PrivatePoolStatus {
    pub id: String,
    pub health: kuku_remote::relay_pool::PoolHealth,
    pub connection_state: &'static str,
    pub rtt_ms: Option<u32>,
}

type Live = Arc<RwLock<SelfHostedStandbyLiveState>>;

pub(super) fn status(
    nodes: Vec<SelfHostedRelayNode>,
    workers: &[(String, Live)],
    paused: Option<&'static str>,
) -> (
    Option<SelfHostedRelayNode>,
    SelfHostedStandbyLiveState,
    Vec<PrivatePoolStatus>,
) {
    let mut statuses = Vec::with_capacity(nodes.len());
    let mut best = None;
    let mut best_rank = (u8::MAX, u32::MAX);
    for node in nodes {
        let live = workers
            .iter()
            .find(|(id, _)| id == &node.id)
            .and_then(|(_, tel)| tel.read().ok().map(|t| t.clone()))
            .filter(|_| paused.is_none())
            .unwrap_or_default();
        let (rank, connection_state) = if live.signal_online || live.announce_ok {
            (0, "online")
        } else if live.last_error.is_none() {
            (1, "connecting")
        } else {
            (2, "degraded")
        };
        statuses.push(PrivatePoolStatus {
            id: node.id.clone(),
            health: kuku_remote::relay_pool::snapshot(&node),
            connection_state: paused.unwrap_or(connection_state),
            rtt_ms: live.rtt_ms,
        });
        // 择优只影响展示，不能把节点 A 的公钥和节点 B 的遥测拼接。
        let rank = (rank, live.rtt_ms.unwrap_or(u32::MAX));
        if rank < best_rank {
            best_rank = rank;
            best = Some((node, live));
        }
    }
    let (node, live) = best
        .map(|(node, live)| (Some(node), live))
        .unwrap_or_default();
    (node, live, statuses)
}

// 单一关停入口同时兼容已有的服务停止、退出登录、OTA 与防护切换路径。
#[cfg(any(
    test,
    all(
        feature = "role-agent",
        any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "android"
        )
    )
))]
pub(super) fn group_shutdown(
    mut workers: Vec<tokio::sync::watch::Sender<bool>>,
) -> Option<tokio::sync::watch::Sender<bool>> {
    match workers.len() {
        0 => None,
        1 => workers.pop(),
        _ => {
            let (tx, mut rx) = tokio::sync::watch::channel(false);
            crate::spawn_bg(async move {
                let _ = rx.changed().await;
                for worker in workers {
                    let _ = worker.send(true);
                }
            });
            Some(tx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(id: &str, ws_url: &str) -> SelfHostedRelayNode {
        SelfHostedRelayNode {
            id: id.into(),
            name: id.into(),
            ws_url: ws_url.into(),
            access_token: Some("test-only-private-relay".into()),
            server_pubkey_hex: None,
            connection_mode: None,
            link_mode: None,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn private_pool_filters_before_limiting_and_fails_closed() {
        let mut bad_key = node("bad-key", "wss://bad-key.example");
        bad_key.access_token = None;
        let mut bad_pin = node("bad-pin", "wss://bad-pin.example");
        bad_pin.server_pubkey_hex = Some("bad".into());
        let mut list = vec![
            node("plain", "ws://plain.example"),
            bad_key,
            bad_pin,
            node("userinfo", "wss://a@relay.example"),
            node("bad", "wss://relay.example?token=test"),
            node("reserved", "wss://169.254.169.254"),
        ];
        assert!(
            super::super::resolve_preferred_self_hosted_relay_from_parts(
                &list,
                Some(list[0].clone()),
                Some(PRIVATE_RELAY_POOL_ID),
                None
            )
            .is_none()
        );
        list.push(node("first", "wss://one.example:443/"));
        list.push(node("dup", "wss://ONE.example"));
        list.push(node("first", "wss://different.example"));
        list.extend((2..=7).map(|i| node(&i.to_string(), &format!("wss://r{i}.example"))));
        let pool = candidates(&list);
        assert_eq!(
            pool.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            ["first", "2", "3", "4", "5"]
        );
        assert!(
            super::super::resolve_preferred_self_hosted_relay_from_parts(
                &list,
                None,
                Some(kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID),
                None
            )
            .is_none()
        );
        assert_eq!(
            super::super::resolve_preferred_self_hosted_relay_from_parts(
                &list,
                None,
                Some(PRIVATE_RELAY_POOL_ID),
                Some("6")
            )
            .unwrap()
            .id,
            "6"
        );
    }

    #[test]
    fn private_pool_status_ignores_failed_nodes_and_keeps_telemetry_separate() {
        let workers =
            [("a", false, 1), ("b", true, 80), ("c", true, 23)].map(|(id, online, rtt)| {
                (
                    id.to_owned(),
                    Arc::new(RwLock::new(SelfHostedStandbyLiveState {
                        signal_online: online,
                        rtt_ms: Some(rtt),
                        server_version: Some(id.to_owned()),
                        ..Default::default()
                    })),
                )
            });
        let nodes = vec![
            node("a", "wss://a.example"),
            node("b", "wss://b.example"),
            node("c", "wss://c.example"),
        ];
        let (best, live, list) = status(nodes.clone(), &workers, None);
        assert_eq!(best.unwrap().id, "c");
        assert_eq!(live.server_version.as_deref(), Some("c"));
        assert_eq!(list.len(), 3);
        let (_, live, paused) = status(nodes, &workers, Some("paused_lan_only"));
        assert_eq!(live.rtt_ms, None);
        assert!(
            paused
                .iter()
                .all(|n| n.connection_state == "paused_lan_only")
        );
    }

    #[tokio::test]
    async fn private_pool_shutdown_reaches_every_worker() {
        let (txs, rxs): (Vec<_>, Vec<_>) = (0..LIMIT)
            .map(|_| tokio::sync::watch::channel(false))
            .unzip();
        let shutdown = group_shutdown(txs).unwrap();
        shutdown.send(true).unwrap();
        for mut rx in rxs {
            tokio::time::timeout(std::time::Duration::from_secs(2), rx.changed())
                .await
                .unwrap()
                .unwrap();
            assert!(*rx.borrow());
        }
    }
}
