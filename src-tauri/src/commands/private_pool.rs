use super::{
    Arc, KrpRemoteClient, RemoteAppState, TransportPathKind, current_os_label,
    is_terminal_or_auth_connect_error,
};
use kuku_remote::p2p_config::{ConnectionRouteMode, RelayTransportMode};
use kuku_remote::relay_pool;
use kuku_remote_backend::ops::{MIXED_RELAY_POOL_ID, is_private_pool_id, private_pool_nodes};

// 仅刷新仍在使用本机节点池的会话，不向中继发布普通 LAN、官方节点的目标。
// 使用原有连接的弱引用；不持锁等待网络，也不为后台测速新建远控会话。
pub(super) fn refresh_on_network_change(state: &RemoteAppState) {
    if !enabled(state, None) {
        return;
    }
    let live: Vec<_> = match state.clients.lock() {
        Ok(map) => map
            .values()
            .filter(|client| {
                client.is_connected()
                    && client.active_transport_kind() == TransportPathKind::SelfHostedRelay
            })
            .map(|client| (client.host_id.clone(), Arc::downgrade(client)))
            .collect(),
        Err(_) => return,
    };
    let nodes = private_pool_nodes(state);
    if nodes.is_empty() {
        return;
    }
    let allow_ws = state
        .ui_preferences
        .read()
        .is_ok_and(|p| p.preferred_self_hosted_relay_id.as_deref() == Some(MIXED_RELAY_POOL_ID));
    let Ok(policy) = state
        .pool_settings
        .lock()
        .map(|s| relay_pool::RoutePolicy::parse(s.policy()))
    else {
        return;
    };
    for (host, weak) in live {
        if !state
            .pool_journal
            .lock()
            .is_ok_and(|j| j.active(&host).is_some())
        {
            continue;
        }
        let mut candidates = nodes.clone();
        kuku_remote_backend::spawn_bg(async move {
            let Some(client) = weak.upgrade() else { return };
            if !client.is_connected() {
                return;
            }
            let key = client.host_identity_pubkey_hex.clone();
            drop(client);
            let code = kuku_proto::derive_peer_code(&host);
            let _ = relay_pool::ranked_round_with_policy(
                &mut candidates,
                &code,
                Some(&host),
                key.as_deref(),
                allow_ws,
                policy,
            )
            .await;
        });
    }
}

fn measure_video(node: &kuku_proto::SelfHostedRelayNode, client: &Arc<KrpRemoteClient>) {
    let meter = relay_pool::VideoMeter::new(node);
    let mut previous = client.pool_video_bytes();
    let weak = Arc::downgrade(client);
    let mut at = std::time::Instant::now();
    // 只读本地计数器，不占用中继带宽，也不让监控任务延长会话寿命。
    kuku_remote_backend::spawn_bg(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let Some(live) = weak.upgrade() else { break };
            if !live.is_connected()
                || live.active_transport_kind() != TransportPathKind::SelfHostedRelay
            {
                break;
            }
            let received = live.pool_video_bytes();
            meter.record(received.saturating_sub(previous), at.elapsed());
            previous = received;
            at = std::time::Instant::now();
        }
    });
}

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
    state.ui_preferences.read().is_ok_and(|p| {
        p.preferred_self_hosted_relay_id
            .as_deref()
            .is_some_and(|saved| {
                is_private_pool_id(saved) && explicit.is_none_or(|id| id.is_empty() || id == saved)
            })
    })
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

fn same_entry(a: &kuku_proto::SelfHostedRelayNode, b: &kuku_proto::SelfHostedRelayNode) -> bool {
    a.id == b.id
        && a.ws_url == b.ws_url
        && a.access_token == b.access_token
        && a.server_pubkey_hex == b.server_pubkey_hex
        && a.connection_mode == b.connection_mode
        && a.link_mode == b.link_mode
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
        return Err("PRIVATE_POOL_UNAVAILABLE: 请检查当前节点池的协议与访问密钥".into());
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
        let allow_ws = state.ui_preferences.read().is_ok_and(|p| {
            p.preferred_self_hosted_relay_id.as_deref() == Some(MIXED_RELAY_POOL_ID)
        });
        // 查询前重新核对本机已保存的地址与凭据，尤其是第二轮补选。
        let current = private_pool_nodes(state);
        pending.retain(|node| current.iter().any(|saved| same_entry(saved, node)));
        if pending.is_empty() {
            return Err("cancelled: 自建节点池配置已更改".into());
        }
        let policy = state
            .pool_settings
            .lock()
            .map(|s| relay_pool::RoutePolicy::parse(s.policy()))
            .map_err(|_| "节点池策略不可用")?;
        let hits = match relay_pool::ranked_round_with_policy(
            &mut pending,
            code,
            expected.as_deref(),
            known.as_deref(),
            allow_ws,
            policy,
        )
        .await
        {
            Ok(hits) => hits,
            Err(error) if round == 1 && !stop_on_error(&error) => break,
            Err(error) => return Err(error),
        };
        for hit in hits {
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
            if !private_pool_nodes(state)
                .iter()
                .any(|n| same_entry(n, hit.node()))
            {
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
                    if !private_pool_nodes(state)
                        .iter()
                        .any(|n| same_entry(n, hit.node()))
                    {
                        client.disconnect();
                        return Err("cancelled: 自建节点池配置已更改".into());
                    }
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
                    // P2P 成功只能证明直连可用，不能清除中继数据通道的失败记录。
                    if kind == TransportPathKind::SelfHostedRelay {
                        relay_pool::record_connection(hit.node(), true);
                        relay_pool::remember_relay(hit.node(), code);
                        measure_video(hit.node(), &client);
                    }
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
