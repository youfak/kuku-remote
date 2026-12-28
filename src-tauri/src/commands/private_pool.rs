use super::{
    Arc, KrpRemoteClient, RemoteAppState, TransportPathKind, current_os_label,
    is_terminal_or_auth_connect_error,
};
use kuku_remote::p2p_config::{ConnectionRouteMode, RelayTransportMode};
use kuku_remote::relay_pool;
use kuku_remote_backend::ops::{PRIVATE_RELAY_POOL_ID, private_pool_nodes};

pub(super) fn penalize_disconnected(state: &RemoteAppState, host: &str) {
    let Some(id) = state
        .pool_journal
        .lock()
        .ok()
        .and_then(|mut j| j.disconnected(host))
    else {
        return;
    };
    let nodes = private_pool_nodes(state);
    if nodes.len() > 1
        && let Some(node) = nodes.iter().find(|n| n.id == id)
    {
        relay_pool::penalize_once(node);
    }
}

pub(super) fn allow_direct(state: &RemoteAppState, route: Option<ConnectionRouteMode>) -> bool {
    route != Some(ConnectionRouteMode::ForceRelay)
        && kuku_remote::p2p_config::active_connection_route_mode()
            != ConnectionRouteMode::ForceRelay
        && !kuku_remote::active_network_profile().force_relay_only
        && !private_pool_nodes(state).iter().any(|n| {
            n.connection_mode
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("relay_only"))
        })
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

pub(super) fn stop_on_error(error: &str) -> bool {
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
            "http 401",
            "http 403",
            "http 429",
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

/// 已有设备地址时先复用原生 LAN 探测；网络不可达才换路径，不重试认证。
pub(super) async fn connect_mesh(
    state: &RemoteAppState,
    code: &str,
    mesh: &kuku_proto::MeshNodeSummary,
    name: &str,
    pin: Option<&str>,
    route: Option<ConnectionRouteMode>,
    transport: Option<RelayTransportMode>,
) -> Result<(Arc<KrpRemoteClient>, TransportPathKind), String> {
    let id = &mesh.device_id;
    if !mesh.lan_addrs.is_empty() && allow_direct(state, route) {
        let mut local = mesh.clone();
        local
            .lan_addrs
            .retain(|addr| kuku_remote::is_endpoint_on_local_lan(addr, false));
        local.wan_addrs.clear();
        if !local.lan_addrs.is_empty() {
            match Box::pin(kuku_remote::cloud::probe_lan_only_direct_mesh_node(
                Some(&local.user_id),
                &state.device_id,
                name,
                current_os_label(),
                &local,
                pin.map(str::to_owned),
            ))
            .await
            {
                Ok(client) => {
                    let expected = state
                        .lookup_authorized_session_lease(id)
                        .and_then(|l| l.host_identity_pubkey_hex)
                        .or_else(|| {
                            state
                                .bookmarks
                                .read()
                                .ok()?
                                .iter()
                                .find(|b| b.host_id == *id)?
                                .host_identity_pubkey_hex
                                .clone()
                        })
                        .or_else(|| local.public_key_hex.clone());
                    if client.host_id != *id
                        || expected
                            .as_ref()
                            .filter(|k| !k.is_empty())
                            .is_some_and(|key| {
                                client
                                    .host_identity_pubkey_hex
                                    .as_deref()
                                    .is_none_or(|actual| !actual.eq_ignore_ascii_case(key))
                            })
                    {
                        client.disconnect();
                        return Err("host_identity_mismatch: 局域网设备身份不符".into());
                    }
                    if let Ok(mut log) = state.pool_journal.lock() {
                        log.upgraded(id);
                    }
                    return Ok((client, TransportPathKind::DirectP2p));
                }
                Err(err) if stop_on_error(&err) => return Err(err),
                Err(_) => {}
            }
        }
    }
    Box::pin(connect(state, code, Some(id), name, pin, route, transport)).await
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
    // 只信任本地书签或已授权的会话公钥，不能从目录应答中建立快速路径信任。
    let known = expected.as_deref().and_then(|id| {
        state
            .bookmarks
            .read()
            .ok()
            .and_then(|bms| {
                bms.iter()
                    .find(|b| b.host_id == id)
                    .and_then(|b| b.host_identity_pubkey_hex.clone())
            })
            .or_else(|| {
                state
                    .lookup_authorized_session_lease(id)
                    .and_then(|l| l.host_identity_pubkey_hex)
            })
            .filter(|s| !s.trim().is_empty())
    });
    let mut pending = nodes;
    let mut last = None;
    // 快速窗口内的候选都连接失败时，未完成探测的节点仍有一次补选机会。
    for round in 0..2 {
        let hits = match relay_pool::ranked_pinned(
            pending.clone(),
            code,
            expected.as_deref(),
            known.as_deref(),
        )
        .await
        {
            Ok(hits) => hits,
            Err(error) if round == 1 && !stop_on_error(&error) => break,
            Err(error) => return Err(error),
        };
        for hit in hits {
            pending.retain(|n| n.id != hit.node().id);
            if state.device_id == hit.device_id {
                return Err("self_connection_forbidden".into());
            }
            kuku_remote_backend::ops::ensure_not_circular_control_target(state, &hit.device_id)?;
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
                    if let Ok(mut journal) = state.pool_journal.lock() {
                        journal.connected(
                            &client.host_id,
                            &hit.node().id,
                            kind == TransportPathKind::DirectP2p,
                        );
                    }
                    return Ok((client, kind));
                }
                Err(error) if stop_on_error(&error) => return Err(error),
                Err(error) => {
                    relay_pool::record_connection(hit.node(), false);
                    if let Ok(mut journal) = state.pool_journal.lock() {
                        journal.failed(&hit.node().id);
                    }
                    last = Some(error);
                }
            }
        }
        if known.is_none() || pending.is_empty() {
            break;
        }
    }
    Err(last.unwrap_or_else(|| "PRIVATE_POOL_UNAVAILABLE".into()))
}
