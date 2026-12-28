use super::{
    Arc, KrpRemoteClient, RemoteAppState, TransportPathKind, current_os_label,
    is_terminal_or_auth_connect_error,
};
use kuku_remote::p2p_config::{ConnectionRouteMode, RelayTransportMode};
use kuku_remote::relay_pool;
use kuku_remote_backend::ops::{PRIVATE_RELAY_POOL_ID, private_pool_nodes};

pub(super) fn penalize_disconnected(state: &RemoteAppState, host: &str) {
    let addr = state.clients.lock().ok().and_then(|clients| {
        clients
            .get(host)
            .filter(|c| {
                !c.is_connected() && c.active_transport_kind() == TransportPathKind::SelfHostedRelay
            })
            .map(|c| c.active_addr())
    });
    let Some(addr) = addr else { return };
    let nodes = private_pool_nodes(state);
    if nodes.len() > 1
        && let Some(id) =
            kuku_remote::cloud::match_self_hosted_relay_id_by_addr(&nodes, None, &addr)
        && let Some(node) = nodes.iter().find(|n| n.id == id)
    {
        relay_pool::penalize_once(node);
    }
}

pub(super) fn enabled(state: &RemoteAppState, explicit: Option<&str>) -> bool {
    if state.is_lan_only_mode() {
        return false;
    }
    let saved = state
        .ui_preferences
        .read()
        .is_ok_and(|p| p.preferred_self_hosted_relay_id.as_deref() == Some(PRIVATE_RELAY_POOL_ID));
    saved && explicit.is_none_or(|id| id.is_empty() || id == PRIVATE_RELAY_POOL_ID)
}

fn stop_on_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    // 普通的连接拒绝或代理 5xx 不是被控端人工拒绝授权。
    if let Some((_, status)) = lower.split_once("websocket upgrade rejected: http/1.")
        && matches!(
            status.split_whitespace().nth(1),
            Some("500" | "502" | "503" | "504")
        )
    {
        return false;
    }
    if lower.contains("websocket upgrade rejected (connection closed by host before http response)")
    {
        return false;
    }
    is_terminal_or_auth_connect_error(error)
        || [
            "401",
            "403",
            "429",
            "unauthorized",
            "forbidden",
            "auth_failed",
            "key mismatch",
            "key_mismatch",
            "identity_mismatch",
            "certificate",
            "invalid_controller_signature",
            "auth_cooldown",
            "brute_force",
        ]
        .iter()
        .any(|word| lower.contains(word))
}

// 只并行查目录。真正的连接逐个尝试，以免同一 PIN 触发多次认证或多次弹窗。
pub(super) async fn connect(
    state: &RemoteAppState,
    code: &str,
    expected_host: Option<&str>,
    name: &str,
    pin: Option<&str>,
    route: Option<ConnectionRouteMode>,
    transport: Option<RelayTransportMode>,
) -> Result<(Arc<KrpRemoteClient>, TransportPathKind), String> {
    let nodes = private_pool_nodes(state);
    if nodes.is_empty() {
        return Err("PRIVATE_POOL_UNAVAILABLE: 请先保存带密钥的 WSS 自建节点".into());
    }
    let expected = expected_host.map(str::to_owned).or_else(|| {
        state
            .bookmarks
            .read()
            .ok()?
            .iter()
            .find(|b| kuku_proto::derive_peer_code(&b.host_id) == code)
            .map(|b| b.host_id.clone())
    });
    let hits = relay_pool::ranked(nodes, code, expected.as_deref()).await?;
    let mut last = None;
    for hit in hits {
        if state.device_id == hit.device_id {
            return Err("self_connection_forbidden".into());
        }
        kuku_remote_backend::ops::ensure_not_circular_control_target(state, &hit.device_id)?;
        let known = state.bookmarks.read().ok().and_then(|bms| {
            bms.iter()
                .find(|b| b.host_id == hit.device_id)
                .and_then(|b| b.host_identity_pubkey_hex.clone())
        });
        if let (Some(expected), Some(offered)) = (&known, &hit.host_public_key_hex)
            && !expected.eq_ignore_ascii_case(offered)
        {
            return Err("AUTH_HOST_KEY_MISMATCH: 设备公钥与书签不符".into());
        }
        // 等待上一条路径失败期间可能已切换为 LAN-only、移除节点或轮换凭据。
        if !private_pool_nodes(state).iter().any(|n| {
            n.id == hit.node().id
                && n.ws_url == hit.node().ws_url
                && n.access_token == hit.node().access_token
                && n.server_pubkey_hex == hit.node().server_pubkey_hex
                && n.connection_mode == hit.node().connection_mode
        }) {
            return Err("cancelled: 自建节点池配置已更改".into());
        }
        let result = Box::pin(kuku_remote::cloud::connect_private_pool_hit(
            &hit,
            &state.device_id,
            name,
            current_os_label(),
            pin.map(str::to_owned),
            route,
            transport,
        ))
        .await;
        match result {
            Ok((client, kind)) => {
                if client.host_id != hit.device_id
                    || known.as_ref().is_some_and(|key| {
                        client
                            .host_identity_pubkey_hex
                            .as_deref()
                            .is_none_or(|actual| !actual.eq_ignore_ascii_case(key))
                    })
                {
                    client.disconnect();
                    return Err("host_identity_mismatch: 实际连接与目标身份不符".into());
                }
                relay_pool::record_connection(hit.node(), true);
                return Ok((client, kind));
            }
            Err(error) if stop_on_error(&error) => return Err(error),
            Err(error) => {
                relay_pool::record_connection(hit.node(), false);
                last = Some(error);
            }
        }
    }
    Err(last.unwrap_or_else(|| "PRIVATE_POOL_UNAVAILABLE".into()))
}
