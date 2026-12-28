use super::{RemoteAppState, SelfHostedRelayNode, normalize_self_hosted_relay_node};
use kuku_remote::SelfHostedStandbyLiveState;
use std::sync::{Arc, RwLock};
mod settings;
pub use settings::LocalPoolSettings;

pub const PRIVATE_RELAY_POOL_ID: &str = "__pool__";
pub const MIXED_RELAY_POOL_ID: &str = "__pool_mixed__";

pub fn is_private_pool_id(id: &str) -> bool {
    matches!(id, PRIVATE_RELAY_POOL_ID | MIXED_RELAY_POOL_ID)
}
const LIMIT: usize = 5;

pub(super) fn selected(state: &RemoteAppState) -> bool {
    state.ui_preferences.read().is_ok_and(|prefs| {
        prefs
            .preferred_self_hosted_relay_id
            .as_deref()
            .is_some_and(is_private_pool_id)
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
    // 不能因保存了明文地址或显式连接参数就放行，必须由本机选择混合策略。
    let Ok(preferences) = state.ui_preferences.read() else {
        return Vec::new();
    };
    let mixed = match preferences.preferred_self_hosted_relay_id.as_deref() {
        Some(MIXED_RELAY_POOL_ID) => true,
        Some(PRIVATE_RELAY_POOL_ID) => false,
        _ => return Vec::new(),
    };
    drop(preferences);
    let list = super::list_self_hosted_relays(state);
    state
        .pool_settings
        .lock()
        .map(|settings| settings.select(&list, mixed))
        .unwrap_or_default()
}

pub(super) fn candidates(saved: &[SelfHostedRelayNode]) -> Vec<SelfHostedRelayNode> {
    candidates_with_policy(saved, None)
}

fn candidates_with_policy(
    saved: &[SelfHostedRelayNode],
    policy: Option<(&LocalPoolSettings, bool)>,
) -> Vec<SelfHostedRelayNode> {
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
            || policy.is_some_and(|(p, _)| !p.accepts_kind(&node))
            || !(node.ws_url.starts_with("wss://")
                || policy.is_some_and(|(p, mixed)| mixed && p.contains(&node)))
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
        // 只有固定了相同的非空服务器公钥才视为同一身份；同 IP 不同端口可独立部署。
        if let Some(pin) = node.server_pubkey_hex.as_deref().filter(|s| !s.is_empty())
            && let Some(index) = result.iter().position(|other| {
                other
                    .server_pubkey_hex
                    .as_deref()
                    .is_some_and(|key| key.eq_ignore_ascii_case(pin))
            })
        {
            if url.scheme() == "wss" && endpoints[index].scheme() == "ws" {
                endpoints[index] = url;
                result[index] = node;
            }
            continue;
        }
        if result.len() < LIMIT {
            endpoints.push(url);
            result.push(node);
        }
    }
    result
}

fn update(
    state: &RemoteAppState,
    change: impl FnOnce(&mut LocalPoolSettings, &[SelfHostedRelayNode]) -> Result<(), String>,
) -> Result<(), String> {
    {
        let nodes = state
            .self_hosted_relays
            .read()
            .map_err(|_| "节点列表不可用")?;
        let mut settings = state.pool_settings.lock().map_err(|_| "节点池策略不可用")?;
        let mut next = settings.clone();
        next.retain(&nodes);
        change(&mut next, &nodes)?;
        next.save(&state.data_dir)?;
        *settings = next;
    }
    if selected(state) {
        super::reconfigure_private_cloud_standby(state);
    }
    Ok(())
}

fn saved<'a>(
    nodes: &'a [SelfHostedRelayNode],
    id: &str,
    url: &str,
) -> Result<&'a SelfHostedRelayNode, String> {
    nodes
        .iter()
        .find(|n| n.id == id && n.ws_url == url)
        .ok_or_else(|| "节点已变更，请刷新后重试".into())
}

pub fn set_pool_ws_approval(
    state: &RemoteAppState,
    id: &str,
    url: &str,
    approved: bool,
) -> Result<(), String> {
    update(state, |s, nodes| {
        let n = saved(nodes, id, url)?;
        if !n.ws_url.starts_with("ws://") {
            return Err("只允许授权已保存的 WS 节点".into());
        }
        if approved {
            let _ = kuku_proto::validate_self_hosted_access_key(n.access_token.as_deref())?;
        }
        s.set(n, approved);
        Ok(())
    })
}

pub fn set_pool_node_kind(
    state: &RemoteAppState,
    id: &str,
    url: &str,
    kind: &str,
) -> Result<(), String> {
    update(state, |s, nodes| s.set_kind(saved(nodes, id, url)?, kind))
}

pub fn set_pool_route_policy(state: &RemoteAppState, policy: &str) -> Result<(), String> {
    update(state, |s, _| s.set_policy(policy))
}

pub(super) fn settings_snapshot(
    state: &RemoteAppState,
) -> (
    Vec<String>,
    String,
    std::collections::BTreeMap<String, String>,
) {
    let nodes = super::list_self_hosted_relays(state);
    let Ok(s) = state.pool_settings.lock() else {
        return Default::default();
    };
    let approved = nodes
        .iter()
        .filter(|n| s.contains(n))
        .map(|n| n.id.clone())
        .collect();
    let kinds = nodes
        .iter()
        .map(|n| (n.id.clone(), s.kind(n).to_owned()))
        .collect();
    (approved, s.policy().to_string(), kinds)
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
    fn hybrid_policy_is_per_device_filters_before_limit_and_excludes_unclassified() {
        let mut settings = LocalPoolSettings::default();
        let list = [
            node("a", "wss://a.example"),
            node("b", "wss://b.example"),
            node("c", "ws://c.example"),
        ];
        settings.set_kind(&list[0], "vps").unwrap();
        settings.set_kind(&list[1], "cloudflare").unwrap();
        settings.set_policy("cloudflare_only").unwrap();
        assert_eq!(settings.select(&list, true)[0].id, "b");
        assert_eq!(settings.select(&list, true).len(), 1);
        settings.set_policy("vps_only").unwrap();
        assert_eq!(settings.select(&list, true).len(), 1);
        settings.set_kind(&list[2], "vps").unwrap();
        assert_eq!(settings.select(&list, true).len(), 1);
        settings.set(&list[2], true);
        assert_eq!(settings.select(&list, true).len(), 2);
        assert_eq!(settings.select(&list, false).len(), 1);
        assert_eq!(LocalPoolSettings::default().select(&list, true).len(), 2);
        assert!(settings.set_policy("bogus").is_err());
    }

    #[test]
    fn mixed_pool_is_opt_in_and_does_not_rewrite_endpoints() {
        let mut unkeyed = node("missing", "ws://missing.example:17690");
        unkeyed.access_token = None;
        let list = vec![
            node("secure", "wss://secure.example"),
            node("a", "ws://a.example:17690"),
            node("dup", "ws://a.example:17690"),
            unkeyed,
            node("b", "ws://b.example:17690"),
            node("c", "ws://c.example:17690"),
            node("d", "ws://d.example:17690"),
            node("extra", "ws://e.example:17690"),
        ];
        assert_eq!(candidates(&list).len(), 1);
        let grants = LocalPoolSettings::default();
        assert_eq!(grants.select(&list, true).len(), 1);
        let mut grants = grants;
        for n in &list[1..] {
            grants.set(n, true);
        }
        let mixed = grants.select(&list, true);
        assert_eq!(
            mixed.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            ["secure", "a", "b", "c", "d"]
        );
        assert!(mixed[0].ws_url.starts_with("wss://"));
        assert!(mixed[1].ws_url.starts_with("ws://"));
        assert!(!is_private_pool_id("__official__"));
    }

    #[test]
    fn private_pool_rejects_stale_or_revoked_ws_grants() {
        let a = node("a", "ws://a.example:17690");
        let mut grants = LocalPoolSettings::default();
        grants.set(&a, true);
        assert!(grants.contains(&a));
        for changed in [
            node("a", "ws://other.example:17690"),
            node("b", "ws://a.example:17690"),
            SelfHostedRelayNode {
                updated_at_ms: 1,
                ..a.clone()
            },
            SelfHostedRelayNode {
                access_token: Some("replacement-test-token".into()),
                ..a.clone()
            },
        ] {
            assert!(!grants.contains(&changed));
        }
        assert!(candidates(std::slice::from_ref(&a)).is_empty());
        grants.set(&a, false);
        assert!(!grants.contains(&a));
    }

    #[test]
    fn private_pool_prefers_tls_for_duplicate_pins_without_merging_distinct_ports() {
        let mut a = node("plain", "ws://a.example:17690");
        let mut b = node("secure", "wss://tls.example");
        a.server_pubkey_hex = Some("ab".repeat(32));
        b.server_pubkey_hex = Some("AB".repeat(32));
        let mut grants = LocalPoolSettings::default();
        grants.set(&a, true);
        let nodes = [a, node("other", "wss://tls.example:17691"), b];
        let selected = grants.select(&nodes, true);
        assert_eq!(
            selected.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            ["secure", "other"]
        );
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
