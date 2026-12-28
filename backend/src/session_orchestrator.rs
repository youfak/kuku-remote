//! Unified cross-shell connection & silent-upgrade orchestrator (`backend::session_orchestrator`).
//!
//! Consolidates outbound custom-TCP / corporate-VPN bookmark racing, live `ConnectedHostView`
//! projection, and zero-disconnect in-session path migration (`PathManager`) across `src-tauri`,
//! `src-lite`, and shared `RemoteAppState` consumers.

use std::sync::Arc;
use std::time::Duration;

use kuku_proto::{EntitlementPolicy, MeshNodeSummary, RemoteNodeKind, TransportPathKind};
use kuku_remote::p2p::path_manager::{
    ActiveTransportSnapshot, SilentUpgradeStrategy, collect_bookmark_direct_addrs,
    select_silent_upgrade_strategy,
};
use kuku_remote::{DirectNetwork, KrpRemoteClient, SavedHostBookmark};

use crate::{ConnectedHostView, RemoteAppState};

/// Outcome of attempting an in-session or workload-guarded silent Direct-P2P path upgrade.
#[derive(Debug, Clone)]
pub enum SilentUpgradePrecheck {
    /// Session upgraded its underlying transport leg in-place (`0` `disconnect()`, `0` `RST`).
    UpgradedInPlace(ActiveTransportSnapshot),
    /// Peer is a legacy host without `KRP_HELLO_FLAG_INBAND_PATH_MIGRATION` and disruptive live
    /// tools (`-L` TCP port mapping, `kuku-mux` PTY terminal, or file transfer) are active:
    /// skip legacy client replacement so live workloads are never dropped.
    DeferredForLiveWorkloads,
    /// Proceed with standard `probe_direct_p2p` + pre-warmed client swap (only when no disruptive
    /// workloads are running right before final cutover).
    ProceedWithDirectProbe,
}

/// Projects a live [`ConnectedHostView`] from `client`, honoring its hot-swapped active transport
/// leg whenever `addr_override` / `kind_override` match the initial session defaults.
pub fn build_live_connected_host_view(
    client: &KrpRemoteClient,
    addr_override: Option<String>,
    connected: bool,
    kind_override: Option<TransportPathKind>,
    policy: EntitlementPolicy,
) -> ConnectedHostView {
    let snap = client.active_transport_snapshot();
    let transport_kind = match kind_override {
        Some(k) if snap.leg_id == 1 => k,
        Some(_) | None => snap.transport_kind,
    };
    let addr = match addr_override {
        Some(a) if snap.leg_id == 1 && !a.is_empty() => a,
        _ => snap.addr,
    };
    let direct_network = if transport_kind == TransportPathKind::DirectP2p {
        client.active_direct_network()
    } else {
        None
    };
    let live_rtt = client.live_rtt_ms();
    let rtt_ms = if live_rtt > 0 {
        live_rtt
    } else {
        client.handshake_rtt_ms
    };
    ConnectedHostView {
        host_id: client.host_id.clone(),
        host_name: client.current_host_name(),
        host_platform: client.host_platform.clone(),
        addr,
        connected,
        transport_kind,
        rtt_ms,
        policy,
        targets: client.cached_targets(),
        host_app_version: client.host_app_version(),
        supports_remote_ota: client.supports_remote_ota(),
        is_lan: direct_network.is_some_and(DirectNetwork::is_lan),
        direct_network,
        effective_encryption_mode: snap.effective_encryption_mode,
    }
}

/// Unified bookmark direct-address collector partitioning saved endpoints into
/// `(lan_or_overlay_addrs, custom_wan_addrs)`.
#[inline]
pub fn collect_silent_upgrade_bookmark_addrs(bm: &SavedHostBookmark) -> (Vec<String>, Vec<String>) {
    collect_bookmark_direct_addrs(bm)
}

/// Builds a fallback [`MeshNodeSummary`] for Direct-P2P probing from fresh directory state,
/// caller-cached node metadata, or saved bookmark LAN/Overlay/Custom endpoints.
pub fn resolve_silent_upgrade_probe_node(
    state: &RemoteAppState,
    host_id: &str,
    existing: &KrpRemoteClient,
    effective_uid: Option<&str>,
    requires_pin: bool,
    fresh_node: Option<MeshNodeSummary>,
    fallback_node: Option<MeshNodeSummary>,
) -> MeshNodeSummary {
    fresh_node.or(fallback_node).unwrap_or_else(|| {
        let (fallback_lan_addrs, fallback_wan_addrs) = state
            .bookmarks
            .read()
            .ok()
            .and_then(|bms| {
                bms.iter()
                    .find(|b| b.host_id == host_id)
                    .map(collect_bookmark_direct_addrs)
            })
            .unwrap_or_default();
        MeshNodeSummary {
            device_id: host_id.to_owned(),
            user_id: effective_uid.unwrap_or_default().to_owned(),
            display_name: existing.current_host_name(),
            os_platform: existing.host_platform.clone(),
            node_kind: RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: existing.host_identity_pubkey_hex.clone(),
            online: true,
            krp_port: kuku_proto::DEFAULT_KRP_PORT,
            lan_addrs: fallback_lan_addrs,
            wan_addrs: fallback_wan_addrs,
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin,
            targets: existing.cached_targets(),
            last_seen_ms: 0,
            ext: kuku_proto::KrpExtBag::new(),
        }
    })
}

/// Attempts zero-disconnect in-band path migration (`PathManager`) first when negotiated, or
/// enforces `has_disruptive_live_workloads()` gating before falling back to legacy client swap.
pub async fn try_inband_or_prepare_silent_upgrade(
    existing: &Arc<KrpRemoteClient>,
    hint_endpoint: Option<&str>,
) -> SilentUpgradePrecheck {
    match select_silent_upgrade_strategy(existing) {
        SilentUpgradeStrategy::InbandSeamless => {
            if let Ok(snap) = existing
                .migrate_to_endpoint_inband(hint_endpoint, TransportPathKind::DirectP2p, true)
                .await
            {
                return SilentUpgradePrecheck::UpgradedInPlace(snap);
            }
            if existing.has_disruptive_live_workloads() {
                SilentUpgradePrecheck::DeferredForLiveWorkloads
            } else {
                SilentUpgradePrecheck::ProceedWithDirectProbe
            }
        }
        SilentUpgradeStrategy::DeferActiveWorkloads => {
            SilentUpgradePrecheck::DeferredForLiveWorkloads
        }
        SilentUpgradeStrategy::LegacyClientSwap => SilentUpgradePrecheck::ProceedWithDirectProbe,
    }
}

/// Races all direct LAN, SD-WAN Overlay, and custom corporate-VPN TCP endpoints saved on a
/// bookmark, returning the first authenticated client matching `expected_host_id`.
#[allow(clippy::too_many_arguments)]
pub async fn race_bookmark_direct_endpoints(
    bm: &SavedHostBookmark,
    expected_host_id: &str,
    self_device_id: &str,
    client_name: &str,
    pin: Option<&str>,
    account_token: Option<&str>,
    account_uid: Option<&str>,
    account_lease: Option<&kuku_proto::DeviceMeshLease>,
    per_target_timeout_secs: u64,
) -> Result<Option<Arc<KrpRemoteClient>>, String> {
    let (lan_or_overlay, custom_wan) = collect_bookmark_direct_addrs(bm);
    let mut candidates = lan_or_overlay;
    for ep in custom_wan {
        if !candidates.iter().any(|c| c.eq_ignore_ascii_case(&ep)) {
            candidates.push(ep);
        }
    }
    if candidates.is_empty() {
        return Ok(None);
    }
    let mut set = tokio::task::JoinSet::new();
    for ep in candidates.into_iter().take(8) {
        let hid_c = expected_host_id.to_owned();
        let self_id_c = self_device_id.to_owned();
        let cname_c = client_name.to_owned();
        let pin_c = pin.map(str::to_owned);
        let tok_c = account_token.map(str::to_owned);
        let uid_c = account_uid.map(str::to_owned);
        let lease_c = account_lease.cloned();
        set.spawn(async move {
            tokio::time::timeout(
                Duration::from_secs(per_target_timeout_secs.max(1)),
                KrpRemoteClient::connect_probe_with_handoff(
                    &ep,
                    (!hid_c.is_empty()).then_some(hid_c.as_str()),
                    &self_id_c,
                    &cname_c,
                    pin_c.as_deref(),
                    tok_c.as_deref(),
                    uid_c.as_deref(),
                    lease_c.as_ref(),
                    false,
                    None,
                    per_target_timeout_secs.max(1),
                ),
            )
            .await
        });
    }
    let mut last_err: Option<String> = None;
    while let Some(res) = set.join_next().await {
        match res {
            Ok(Ok(Ok(cli))) => {
                if expected_host_id.is_empty() || cli.host_id == expected_host_id {
                    if let Some(ref pinned_pk) = bm.host_identity_pubkey_hex
                        && let Err(err) = cli.verify_pinned_host_identity(pinned_pk)
                    {
                        cli.disconnect();
                        return Err(err);
                    }
                    set.abort_all();
                    return Ok(Some(cli));
                }
                cli.disconnect();
            }
            Ok(Ok(Err(e))) => last_err = Some(e.to_string()),
            Ok(Err(_)) => last_err = Some("direct bookmark endpoint probe timed out".into()),
            Err(join_err) => last_err = Some(join_err.to_string()),
        }
    }
    if let Some(err) = last_err {
        Err(err)
    } else {
        Ok(None)
    }
}
