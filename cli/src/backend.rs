//! Dual-Backend Execution Engine for Official `kuku` CLI & `kuku mcp stdio`:
//!
//! 1. **Live GUI Proxy Mode (`180ms` `/healthz` probe)**:
//!    Reads `<data_dir>/.mcp_port` (default `17581`) + `<data_dir>/.mcp_token` (`0600`) and
//!    dispatches JSON-RPC 2.0 `tools/call` over `http://127.0.0.1:<port>/mcp` — sharing live P2P
//!    WebSocket sessions, 24h `AuthorizedSessionLease`s, and persistent background port tunnels!
//! 2. **Headless In-Process Fallback (`HeadlessCliMcpHost`)**:
//!    When the GUI is not running, boots a zero-GUI `McpAdapterEngine` backed directly by
//!    `<data_dir>` (`account.json`, `cloud_session.json`, `controller_ed25519.key`,
//!    `pinned_hosts.json`, `load_saved_host_bookmarks`, `load_self_hosted_relays`) — strictly
//!    **NEVER** calling `spawn_cloud_mesh_agent` with `krp_port: 0`!

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use kuku_proto::MeshNodeSummary;
#[cfg(feature = "cloud")]
use kuku_remote::{
    CloudClient, init_cloud_authority_cache_dir, load_cloud_session, set_active_cloud_lease,
    smart_connect_mesh_node, now_epoch_ms,
};
use kuku_remote::{
    DEFAULT_REMOTE_MCP_PORT, KrpRemoteClient, MAX_MCP_CONCURRENT_SESSIONS, MAX_MCP_JSON_DEPTH,
    MAX_MCP_REQUEST_BYTES, MCP_PROTOCOL_VERSION, McpAdapterEngine, McpBackendHost,
    McpStructuredError, SavedHostBookmark, atomic_write_string, build_mcp_tool_definitions,
    check_json_depth, connect_self_hosted_room, init_global_controller_identity,
    init_global_pinned_hosts, init_network_profile_cache, list_private_node_peers,
    load_saved_host_bookmarks, load_self_hosted_relays, load_standby_self_hosted,
    rustls_http_client_config, smart_connect_local_peer, zeroize_string,
};
#[cfg(feature = "cloud")]
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(feature = "cloud")]
#[derive(Debug, Clone, Default, Deserialize)]
struct StoredAccountMeta {
    #[serde(default)]
    trust_mode: String,
    #[serde(default)]
    cloud_url: Option<String>,
    #[serde(default)]
    lease: Option<kuku_proto::DeviceMeshLease>,
}

fn current_cli_os_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else if cfg!(target_os = "android") {
        "android"
    } else {
        "unknown"
    }
}

fn load_or_init_cli_device_id(data_dir: &Path) -> String {
    let f = data_dir.join("device-id.txt");
    if let Ok(s) = fs::read_to_string(&f) {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_owned();
        }
    }
    let fresh = format!("kcremote-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let _ = fs::write(&f, &fresh);
    fresh
}

fn resolve_cli_client_name(data_dir: &Path) -> String {
    if let Ok(raw) = fs::read_to_string(data_dir.join("device-name.txt")) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return format!("{trimmed} (CLI)");
        }
    }
    if let Ok(hn) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        let trimmed = hn.trim();
        if !trimmed.is_empty() {
            return format!("{trimmed} (CLI)");
        }
    }
    format!("KuKu CLI ({})", current_cli_os_label())
}

pub fn read_or_create_mcp_token(data_dir: &Path) -> String {
    let token_path = data_dir.join(".mcp_token");
    if let Ok(existing) = fs::read_to_string(&token_path) {
        let trimmed = existing.trim();
        if trimmed.len() >= 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return trimmed.to_owned();
        }
    }
    let fresh = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let _ = atomic_write_string(&token_path, &fresh);
    fresh
}

pub fn read_mcp_port(data_dir: &Path) -> u16 {
    fs::read_to_string(data_dir.join(".mcp_port"))
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_REMOTE_MCP_PORT)
}

pub fn build_local_http_client() -> Option<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(180))
        .timeout(Duration::from_secs(310));
    if let Ok(tls) = rustls_http_client_config() {
        builder = builder.tls_backend_preconfigured(tls);
    }
    builder.build().ok()
}

pub async fn probe_live_gui_mcp(data_dir: &Path, client: &reqwest::Client) -> Option<(u16, String)> {
    let port = read_mcp_port(data_dir);
    let token = read_or_create_mcp_token(data_dir);
    let health_url = format!("http://127.0.0.1:{port}/healthz");
    let ok = client
        .get(&health_url)
        .header("Host", format!("127.0.0.1:{port}"))
        .timeout(Duration::from_millis(180))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success());
    if ok {
        Some((port, token))
    } else {
        None
    }
}

fn load_headless_cloud_credentials(data_dir: &Path) -> (Option<String>, Option<String>, Option<String>) {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = data_dir;
        (None, None, None)
    }
    #[cfg(feature = "cloud")]
    {
        init_cloud_authority_cache_dir(data_dir);
        let acc: StoredAccountMeta = fs::read_to_string(data_dir.join("account.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if acc.trust_mode == "temporary" {
            return (None, None, None);
        }
        if let Some(persisted) = load_cloud_session(data_dir)
            && persisted.lease.is_valid_at(now_epoch_ms())
        {
            set_active_cloud_lease(Some(persisted.lease.clone()));
            return (
                Some(persisted.cloud_base_url),
                Some(persisted.access_token),
                Some(persisted.lease.user_id),
            );
        }
        if let Some(lease) = acc.lease.filter(|l| l.is_valid_at(now_epoch_ms())) {
            let uid = lease.user_id.clone();
            set_active_cloud_lease(Some(lease));
            return (acc.cloud_url, None, Some(uid));
        }
        (acc.cloud_url, None, None)
    }
}

fn mesh_cache_is_fresh(cache_path: &Path, max_age_secs: u64) -> bool {
    fs::metadata(cache_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
        .is_some_and(|age| age <= Duration::from_secs(max_age_secs))
}

/// Pure headless `McpBackendHost` backed by `<data_dir>`. Never registers a duplicate Cloud Mesh
/// node (`krp_port: 0`).
pub struct HeadlessCliMcpHost {
    data_dir: PathBuf,
    device_id: String,
    clients: Mutex<HashMap<String, Arc<KrpRemoteClient>>>,
}

impl HeadlessCliMcpHost {
    pub fn new(data_dir: PathBuf) -> Arc<Self> {
        let _ = fs::create_dir_all(&data_dir);
        init_network_profile_cache(&data_dir);
        let _ = init_global_controller_identity(&data_dir);
        init_global_pinned_hosts(&data_dir);
        let _ = load_headless_cloud_credentials(&data_dir);
        let device_id = load_or_init_cli_device_id(&data_dir);
        Arc::new(Self {
            data_dir,
            device_id,
            clients: Mutex::new(HashMap::new()),
        })
    }

    fn insert_client_bounded(
        &self,
        cli: Arc<KrpRemoteClient>,
    ) -> Result<Arc<KrpRemoteClient>, McpStructuredError> {
        let mut map = self.clients.lock().map_err(|_| {
            cli.disconnect();
            McpStructuredError::new("INTERNAL_ERROR", "CLI session table poisoned", false, false)
        })?;
        map.retain(|_, c| c.is_connected());
        if map.len() >= MAX_MCP_CONCURRENT_SESSIONS && !map.contains_key(&cli.host_id) {
            drop(map);
            cli.disconnect();
            return Err(McpStructuredError::new(
                "SESSION_LIMIT",
                "SESSION_LIMIT: maximum 8 concurrent remote host sessions reached",
                false,
                false,
            ));
        }
        if let Some(prev) = map.insert(cli.host_id.clone(), Arc::clone(&cli)) {
            prev.disconnect();
        }
        Ok(cli)
    }
}

impl McpBackendHost for HeadlessCliMcpHost {
    fn data_dir(&self) -> PathBuf {
        self.data_dir.clone()
    }

    fn refresh_known_devices(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let cache_path = self.data_dir.join("mesh_peers_cache.json");
            if mesh_cache_is_fresh(&cache_path, 30) {
                return;
            }
            let (cloud_url_opt, token_opt, _) = load_headless_cloud_credentials(&self.data_dir);
            let mut merged: Vec<MeshNodeSummary> = Vec::new();
            let mut seen = HashSet::new();
            #[cfg(feature = "cloud")]
            if let (Some(url), Some(tok)) = (cloud_url_opt, token_opt) {
                let cloud = CloudClient::new(&url);
                if let Ok(Ok(nodes)) =
                    tokio::time::timeout(Duration::from_secs(3), cloud.list_nodes(&tok)).await
                {
                    for n in nodes {
                        if n.device_id != self.device_id && seen.insert(n.device_id.clone()) {
                            merged.push(n);
                        }
                    }
                }
            }
            #[cfg(not(feature = "cloud"))]
            let _ = (cloud_url_opt, token_opt);
            if let Some(sh) = load_standby_self_hosted(&self.data_dir)
                && let Ok(Ok(peers)) = tokio::time::timeout(
                    Duration::from_secs(2),
                    list_private_node_peers(&sh.ws_url, sh.access_token.as_deref()),
                )
                .await
            {
                for n in peers {
                    if n.device_id != self.device_id && seen.insert(n.device_id.clone()) {
                        merged.push(n);
                    }
                }
            }
            if !merged.is_empty()
                && let Ok(raw) = serde_json::to_string_pretty(&merged)
            {
                let _ = atomic_write_string(&cache_path, &raw);
            }
        })
    }

    fn list_known_devices(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        if let Ok(map) = self.clients.lock() {
            for cli in map.values() {
                if cli.is_connected() && seen.insert(cli.host_id.clone()) {
                    out.push(json!({
                        "host_id": cli.host_id,
                        "host_name": cli.host_name,
                        "platform": cli.host_platform,
                        "addr": cli.active_addr(),
                        "online": true,
                        "connected": true,
                        "transport_kind": cli.active_transport_kind(),
                        "rtt_ms": cli.live_rtt_ms().max(cli.handshake_rtt_ms),
                        "targets": cli.cached_targets(),
                    }));
                }
            }
        }

        let bookmarks: Vec<SavedHostBookmark> = load_saved_host_bookmarks(&self.data_dir);
        for bm in &bookmarks {
            if seen.insert(bm.host_id.clone()) {
                out.push(json!({
                    "host_id": bm.host_id,
                    "host_name": bm.host_name,
                    "addr": bm.addr,
                    "connected": false,
                    "source": "saved_bookmark",
                    "has_saved_credential": bm.security_pin.is_some(),
                    "has_pinned_host_key": bm.host_identity_pubkey_hex.is_some(),
                }));
            }
        }

        let mesh_cache_path = self.data_dir.join("mesh_peers_cache.json");
        if let Ok(raw) = fs::read_to_string(&mesh_cache_path)
            && let Ok(peers) = serde_json::from_str::<Vec<Value>>(&raw)
        {
            for peer in peers {
                let Some(hid) = peer
                    .get("device_id")
                    .or_else(|| peer.get("host_id"))
                    .and_then(|v| v.as_str())
                else {
                    continue;
                };
                if hid != self.device_id && seen.insert(hid.to_owned()) {
                    out.push(json!({
                        "host_id": hid,
                        "host_name": peer.get("display_name").or_else(|| peer.get("host_name")).and_then(|v| v.as_str()).unwrap_or(hid),
                        "platform": peer.get("os_platform").or_else(|| peer.get("platform")).and_then(|v| v.as_str()).unwrap_or("unknown"),
                        "online": peer.get("online").and_then(|v| v.as_bool()).unwrap_or(false),
                        "connected": false,
                        "source": "cloud_mesh_cache",
                        "lan_addrs": peer.get("lan_addrs").cloned().unwrap_or_else(|| json!([])),
                        "requires_pin": peer.get("requires_pin").and_then(|v| v.as_bool()).unwrap_or(false),
                        "targets": peer.get("targets").cloned().unwrap_or_else(|| json!([])),
                    }));
                }
            }
        }

        out
    }

    fn get_connected_client(&self, host_id: &str) -> Option<Arc<KrpRemoteClient>> {
        self.clients
            .lock()
            .ok()
            .and_then(|m| m.get(host_id).cloned())
            .filter(|c| c.is_connected())
    }

    fn list_connected_clients(&self) -> Vec<Arc<KrpRemoteClient>> {
        self.clients
            .lock()
            .ok()
            .map(|m| m.values().filter(|c| c.is_connected()).cloned().collect())
            .unwrap_or_default()
    }

    fn open_trusted_ui_panel(&self, _panel: &str, _host_id: Option<&str>) -> Result<String, String> {
        Err(
            "KuKu Remote GUI is not currently running; launch KuKu Remote to complete interactive PIN pairing"
                .to_owned(),
        )
    }

    fn connect_authorized_device(
        &self,
        host_id_or_addr: &str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Arc<KrpRemoteClient>, McpStructuredError>>
                + Send
                + '_,
        >,
    > {
        let target_ref = host_id_or_addr.trim().to_owned();
        Box::pin(async move {
            if let Some(existing) = self.get_connected_client(&target_ref) {
                return Ok(existing);
            }

            let bookmarks = load_saved_host_bookmarks(&self.data_dir);
            let bm_opt = bookmarks
                .iter()
                .find(|b| b.host_id == target_ref || b.addr == target_ref)
                .cloned();
            if let Some(ref bm) = bm_opt
                && let Some(existing) = self.get_connected_client(&bm.host_id)
            {
                return Ok(existing);
            }
            if let Ok(mut map) = self.clients.lock() {
                map.retain(|_, c| c.is_connected());
                if map.len() >= MAX_MCP_CONCURRENT_SESSIONS && !map.contains_key(&target_ref) {
                    return Err(McpStructuredError::new(
                        "SESSION_LIMIT",
                        "SESSION_LIMIT: maximum 8 concurrent remote host sessions reached",
                        false,
                        false,
                    ));
                }
            }
            let (cloud_url_opt, token_opt, uid_opt) = load_headless_cloud_credentials(&self.data_dir);
            let client_name = resolve_cli_client_name(&self.data_dir);
            let os_label = current_cli_os_label();

            let sh_list = load_self_hosted_relays(&self.data_dir);
            let standby_cfg = load_standby_self_hosted(&self.data_dir);
            let standby_sh = standby_cfg.as_ref().map(|cfg| kuku_proto::SelfHostedRelayNode {
                id: "private-cloud".to_owned(),
                name: "Private Cloud".to_owned(),
                ws_url: cfg.ws_url.clone(),
                access_token: cfg.access_token.clone(),
                server_pubkey_hex: None,
                connection_mode: None,
                link_mode: None,
                updated_at_ms: 0,
            });
            let pref_relay_id: Option<String> =
                std::fs::read_to_string(self.data_dir.join("ui_preferences.json"))
                    .ok()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    .and_then(|v| {
                        v.get("preferred_self_hosted_relay_id")
                            .and_then(serde_json::Value::as_str)
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty())
                    });
            let chosen_sh = if pref_relay_id.as_deref()
                == Some(kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID)
            {
                None
            } else {
                pref_relay_id
                    .as_deref()
                    .and_then(|pid| {
                        if pid == "private-cloud" {
                            standby_sh.clone()
                        } else {
                            sh_list.iter().find(|n| n.id == pid).cloned()
                        }
                    })
                    .or_else(|| {
                        sh_list
                            .iter()
                            .find(|n| {
                                n.access_token
                                    .as_deref()
                                    .is_some_and(|t| !t.trim().is_empty())
                            })
                            .cloned()
                    })
                    .or_else(|| sh_list.first().cloned())
                    .or(standby_sh)
            };

            // 1. Saved bookmark direct dial (probes LAN, OverlayMesh, and Custom corporate-VPN
            //    endpoints via unified `collect_bookmark_direct_addrs`; falls through to mesh on miss)
            let mut last_direct_err: Option<String> = None;
            if let Some(ref bm) = bm_opt {
                let (mut direct_eps, custom_eps) =
                    kuku_remote::p2p::path_manager::collect_bookmark_direct_addrs(bm);
                for ep in custom_eps {
                    if !direct_eps.iter().any(|c| c.eq_ignore_ascii_case(&ep)) {
                        direct_eps.push(ep);
                    }
                }
                let mut pin_copy = bm.security_pin.clone();
                for ep in direct_eps {
                    let res = KrpRemoteClient::connect_with_account(
                        &ep,
                        &client_name,
                        os_label,
                        pin_copy.clone(),
                        token_opt.clone(),
                        uid_opt.clone(),
                    )
                    .await;
                    match res {
                        Ok(cli) => {
                            if let Some(ref mut p) = pin_copy {
                                zeroize_string(p);
                            }
                            if let Some(ref pinned_pk) = bm.host_identity_pubkey_hex
                                && let Err(err) = cli.verify_pinned_host_identity(pinned_pk)
                            {
                                cli.disconnect();
                                return Err(McpStructuredError::new(
                                    "HOST_IDENTITY_MISMATCH",
                                    err,
                                    false,
                                    false,
                                ));
                            }
                            return self.insert_client_bounded(cli);
                        }
                        Err(e) => {
                            last_direct_err = Some(e);
                        }
                    }
                }
                if let Some(ref mut p) = pin_copy {
                    zeroize_string(p);
                }
            }

            // 2. Cloud Mesh node (NEVER reject `node.requires_pin` upfront — allow 24h tickets,
            //    enrolled Ed25519 controller keys, same-account trust, and bookmark PINs!)
            #[cfg(feature = "cloud")]
            if let (Some(url), Some(tok)) = (cloud_url_opt.clone(), token_opt.clone()) {
                let cloud_cli = CloudClient::new(&url);
                let mut matched_node: Option<MeshNodeSummary> = None;
                if let Ok(nodes) = cloud_cli.list_nodes(&tok).await {
                    if let Ok(raw) = serde_json::to_string_pretty(&nodes) {
                        let _ = atomic_write_string(&self.data_dir.join("mesh_peers_cache.json"), &raw);
                    }
                    let clean_digits: String =
                        target_ref.chars().filter(|c| c.is_ascii_digit()).collect();
                    matched_node = nodes.into_iter().find(|n| {
                        n.device_id == target_ref
                            || (!clean_digits.is_empty()
                                && clean_digits.len() == 9
                                && kuku_proto::derive_peer_code(&n.device_id) == clean_digits)
                    });
                }
                if let Some(node) = matched_node {
                    let mut saved_pin = bookmarks
                        .iter()
                        .find(|b| b.host_id == node.device_id)
                        .and_then(|b| b.security_pin.clone());
                    let pinned_pk = bookmarks
                        .iter()
                        .find(|b| b.host_id == node.device_id)
                        .and_then(|b| b.host_identity_pubkey_hex.clone());
                    let connect_res = smart_connect_mesh_node(
                        Some(&cloud_cli),
                        Some(&tok),
                        uid_opt.as_deref(),
                        &self.device_id,
                        &client_name,
                        os_label,
                        &node,
                        saved_pin.clone(),
                        chosen_sh.as_ref(),
                        None,
                    )
                    .await;
                    if let Some(ref mut p) = saved_pin {
                        zeroize_string(p);
                    }
                    let (cli, _) =
                        connect_res.map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                    if let Some(ref pk) = pinned_pk
                        && let Err(err) = cli.verify_pinned_host_identity(pk)
                    {
                        cli.disconnect();
                        return Err(McpStructuredError::new(
                            "HOST_IDENTITY_MISMATCH",
                            err,
                            false,
                            false,
                        ));
                    }
                    return self.insert_client_bounded(cli);
                }
            }
            #[cfg(not(feature = "cloud"))]
            let _ = (&cloud_url_opt, &token_opt, &uid_opt);

            // 3. Private Cloud Self-Hosted standby directory / room
            if let Some(ref cfg) = standby_cfg {
                let scope_uid = kuku_proto::private_node_scope_id(cfg.access_token.as_deref());
                let clean_digits: String =
                    target_ref.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(peers) =
                    list_private_node_peers(&cfg.ws_url, cfg.access_token.as_deref()).await
                    && let Some(node) = peers.into_iter().find(|n| {
                        n.device_id == target_ref
                            || (!clean_digits.is_empty()
                                && kuku_proto::derive_peer_code(&n.device_id) == clean_digits)
                    })
                {
                    let mut saved_pin = bookmarks
                        .iter()
                        .find(|b| b.host_id == node.device_id)
                        .and_then(|b| b.security_pin.clone());
                    let connect_res = smart_connect_local_peer(
                        Some(&scope_uid),
                        &self.device_id,
                        &client_name,
                        os_label,
                        &node,
                        saved_pin.clone(),
                        chosen_sh.as_ref(),
                        None,
                        None,
                    )
                    .await;
                    if let Some(ref mut p) = saved_pin {
                        zeroize_string(p);
                    }
                    let (cli, _) =
                        connect_res.map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                    return self.insert_client_bounded(cli);
                }
                if clean_digits.len() == 9 {
                    let cli = connect_self_hosted_room(
                        &cfg.ws_url,
                        &clean_digits,
                        cfg.access_token.as_deref(),
                        &client_name,
                        os_label,
                        None,
                    )
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                    return self.insert_client_bounded(cli);
                }
            }

            // 4. Direct IP:Port dial (e.g. `kuku remote connect 192.168.1.20:17590`)
            if target_ref.contains(':') || target_ref.parse::<std::net::IpAddr>().is_ok() {
                let dial_addr = if target_ref.contains(':') {
                    target_ref.clone()
                } else {
                    format!("{target_ref}:{}", kuku_proto::DEFAULT_KRP_PORT)
                };
                let cli = KrpRemoteClient::connect_with_account(
                    &dial_addr,
                    &client_name,
                    os_label,
                    None,
                    token_opt,
                    uid_opt,
                )
                .await
                .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                return self.insert_client_bounded(cli);
            }

            if let Some(err) = last_direct_err {
                return Err(McpStructuredError::from_backend_err(&err, false));
            }

            Err(McpStructuredError::new(
                "CREDENTIAL_REQUIRED",
                format!(
                    "device '{target_ref}' is not paired or requires PIN authentication in KuKu Remote GUI"
                ),
                false,
                false,
            ))
        })
    }

    fn disconnect_device(&self, host_id: &str) -> Result<(), String> {
        if let Ok(mut map) = self.clients.lock()
            && let Some(prev) = map.remove(host_id)
        {
            prev.disconnect();
        }
        Ok(())
    }
}

pub struct CliMcpDispatcher {
    pub data_dir: PathBuf,
    http_client: Option<reqwest::Client>,
    gui_target: Option<(u16, String)>,
    session_id: Mutex<Option<String>>,
    headless_engine: Mutex<Option<Arc<McpAdapterEngine>>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl CliMcpDispatcher {
    pub async fn connect_auto(data_dir: PathBuf) -> Self {
        let http_client = build_local_http_client();
        let gui_target = if let Some(ref hc) = http_client {
            probe_live_gui_mcp(&data_dir, hc).await
        } else {
            None
        };
        Self {
            data_dir,
            http_client,
            gui_target,
            session_id: Mutex::new(None),
            headless_engine: Mutex::new(None),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    pub fn is_using_live_gui(&self) -> bool {
        self.gui_target.is_some()
    }

    fn ensure_headless_engine(&self) -> Arc<McpAdapterEngine> {
        let mut guard = self
            .headless_engine
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(ref eng) = *guard {
            return Arc::clone(eng);
        }
        let host = HeadlessCliMcpHost::new(self.data_dir.clone());
        let eng = McpAdapterEngine::new(host);
        *guard = Some(Arc::clone(&eng));
        eng
    }

    /// Dispatches a `tools/call` and returns the raw MCP tool `result` object
    /// (`{ isError, content, structuredContent }`).
    pub async fn call_tool(&self, tool_name: &str, arguments: Value) -> Result<Value, String> {
        let req_id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let rpc_req = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": arguments,
            }
        });

        if let (Some(hc), Some((port, token))) = (&self.http_client, &self.gui_target) {
            let url = format!("http://127.0.0.1:{port}/mcp");
            let mut req = hc
                .post(&url)
                .header("Host", format!("127.0.0.1:{port}"))
                .bearer_auth(token)
                .header("Content-Type", "application/json");
            if let Ok(g) = self.session_id.lock()
                && let Some(ref sid) = *g
            {
                req = req.header("Mcp-Session-Id", sid);
            }
            match req.json(&rpc_req).send().await {
                Ok(resp) => {
                    if let Some(sid_hdr) = resp
                        .headers()
                        .get("mcp-session-id")
                        .and_then(|v| v.to_str().ok())
                        && let Ok(mut g) = self.session_id.lock()
                    {
                        *g = Some(sid_hdr.to_owned());
                    }
                    let status = resp.status();
                    if status.is_success() {
                        let val: Value = resp
                            .json()
                            .await
                            .map_err(|e| format!("invalid JSON from GUI MCP server: {e}"))?;
                        if let Some(err) = val.get("error") {
                            return Err(err.to_string());
                        }
                        return Ok(val.get("result").cloned().unwrap_or(Value::Null));
                    }
                    if status.as_u16() == 503 {
                        return Err(
                            "MCP_GATEWAY_DISABLED: MCP gateway is disabled in KuKu Remote settings"
                                .to_owned(),
                        );
                    }
                    if matches!(status.as_u16(), 401 | 403) {
                        return Err(format!(
                            "AUTH_FAILED: GUI MCP gateway rejected bearer token or request headers (HTTP {})",
                            status.as_u16()
                        ));
                    }
                    return Err(format!(
                        "GUI MCP gateway returned HTTP {}",
                        status.as_u16()
                    ));
                }
                Err(send_err) => {
                    if !send_err.is_connect() {
                        return Err(format!("GUI MCP request failed: {send_err}"));
                    }
                    // TCP connect failed (GUI closed since probe) -> fall through to policy check + headless.
                }
            }
        }

        if !kuku_remote::vault::load_mcp_local_policy(&self.data_dir).gateway_enabled {
            return Err(
                "MCP_GATEWAY_DISABLED: local MCP gateway is disabled in KuKu Remote settings"
                    .to_owned(),
            );
        }

        let eng = self.ensure_headless_engine();
        let resp = eng
            .handle_jsonrpc_value(rpc_req)
            .await
            .ok_or_else(|| "empty JSON-RPC response".to_owned())?;
        if let Some(err) = resp.get("error") {
            return Err(err.to_string());
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }
}

/// Runs `kuku mcp status [--json]`.
pub async fn run_mcp_status_command(data_dir: &Path, as_json: bool) -> i32 {
    let hc_opt = build_local_http_client();
    let live = if let Some(ref hc) = hc_opt {
        probe_live_gui_mcp(data_dir, hc).await
    } else {
        None
    };
    let configured_port = read_mcp_port(data_dir);
    let payload = json!({
        "ok": true,
        "gui_mcp_running": live.is_some(),
        "port": live.as_ref().map(|(p, _)| *p).unwrap_or(configured_port),
        "http_url": format!("http://127.0.0.1:{}/mcp", live.as_ref().map(|(p, _)| *p).unwrap_or(configured_port)),
        "protocol_version": MCP_PROTOCOL_VERSION,
        "tool_count": build_mcp_tool_definitions().len(),
        "data_dir": data_dir.to_string_lossy(),
        "backend_mode": if live.is_some() { "gui_http_proxy" } else { "headless_in_process" },
    });
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
    } else {
        println!(
            "KuKu Remote MCP Gateway ({})",
            kuku_proto::app_display_version()
        );
        println!(
            "  Mode:       {}",
            if live.is_some() {
                "Live GUI HTTP Proxy (shared P2P sessions & 24h leases)"
            } else {
                "Headless In-Process Fallback (GUI not running)"
            }
        );
        println!("  Endpoint:   {}", payload["http_url"].as_str().unwrap_or(""));
        println!("  Protocol:   {}", MCP_PROTOCOL_VERSION);
        println!("  Tools:      {}", build_mcp_tool_definitions().len());
        println!("  Data Dir:   {}", data_dir.display());
    }
    0
}

/// Runs `kuku mcp config [--http | --stdio]`.
pub fn run_mcp_config_command(data_dir: &Path, prefer_http: bool) -> i32 {
    let cfg = if prefer_http {
        let port = read_mcp_port(data_dir);
        let token = read_or_create_mcp_token(data_dir);
        json!({
            "mcpServers": {
                "kuku-remote": {
                    "url": format!("http://127.0.0.1:{port}/mcp"),
                    "headers": {
                        "Authorization": format!("Bearer {token}")
                    }
                }
            }
        })
    } else {
        let exe = std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "kuku".to_owned());
        json!({
            "mcpServers": {
                "kuku-remote": {
                    "command": exe,
                    "args": ["mcp", "stdio"]
                }
            }
        })
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&cfg).unwrap_or_default()
    );
    0
}

/// Fail-closed JSON-RPC 2.0 MCP Stdio bridge with dynamic GUI `.mcp_port` + `.mcp_token`
/// re-discovery (`<= 512 KiB` per line).
pub async fn run_dynamic_mcp_stdio_loop(data_dir: PathBuf) -> ! {
    let http_client = build_local_http_client();
    let mut active_gui: Option<(u16, String)> = None;
    let mut active_session_id: Option<String> = None;
    let mut last_probe_at: Option<Instant> = None;
    let mut fallback_engine: Option<Arc<McpAdapterEngine>> = None;

    if let Some(ref hc) = http_client {
        active_gui = probe_live_gui_mcp(&data_dir, hc).await;
        last_probe_at = Some(Instant::now());
    }

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut line = String::new();

    loop {
        line.clear();
        let Ok(n) = (&mut reader)
            .take(MAX_MCP_REQUEST_BYTES as u64 + 2)
            .read_line(&mut line)
        else {
            break;
        };
        if n == 0 {
            break;
        }
        let ended_with_newline = line.ends_with('\n');
        if !ended_with_newline && n > MAX_MCP_REQUEST_BYTES {
            loop {
                match reader.fill_buf() {
                    Ok(buf) if !buf.is_empty() => {
                        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                            reader.consume(pos + 1);
                            break;
                        }
                        let len = buf.len();
                        reader.consume(len);
                    }
                    _ => break,
                }
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() > MAX_MCP_REQUEST_BYTES
            || (!ended_with_newline && n > MAX_MCP_REQUEST_BYTES)
        {
            let err_resp = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32600,
                    "message": format!("MESSAGE_TOO_LARGE: exceeds {} KiB", MAX_MCP_REQUEST_BYTES / 1024)
                }
            });
            let _ = writeln!(stdout, "{err_resp}");
            let _ = stdout.flush();
            continue;
        }

        if check_json_depth(trimmed.as_bytes(), MAX_MCP_JSON_DEPTH).is_err() {
            let err_resp = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32600,
                    "message": format!("INVALID_ARGUMENT: JSON nesting depth exceeds {MAX_MCP_JSON_DEPTH}")
                }
            });
            let _ = writeln!(stdout, "{err_resp}");
            let _ = stdout.flush();
            continue;
        }

        let Ok(parsed_val) = serde_json::from_str::<Value>(trimmed) else {
            eprintln!("kuku mcp stdio: fatal JSON parse error on stdin; failing closed (SESSION_LOST)");
            std::process::exit(1);
        };
        let is_notification = parsed_val.get("id").is_none();
        let req_id_for_err = parsed_val.get("id").cloned().unwrap_or(Value::Null);

        let write_fail_closed_err = |out: &mut std::io::Stdout, code: &str, msg: &str| {
            if !is_notification {
                let structured = McpStructuredError::new(code, msg, false, false);
                let rpc_err = json!({
                    "jsonrpc": "2.0",
                    "id": req_id_for_err.clone(),
                    "error": {
                        "code": -32000,
                        "message": format!("{}: {}", structured.code, structured.message),
                        "data": structured,
                    }
                });
                let _ = writeln!(out, "{rpc_err}");
                let _ = out.flush();
            }
        };

        // Dynamic GUI `.mcp_port` + `.mcp_token` re-discovery if GUI started up after stdio bridge!
        if active_gui.is_none()
            && let Some(ref hc) = http_client
            && last_probe_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            active_gui = probe_live_gui_mcp(&data_dir, hc).await;
            last_probe_at = Some(Instant::now());
        }

        let mut handled_via_http = false;
        if let (Some(hc), Some((port, token))) = (&http_client, active_gui.clone()) {
            let url = format!("http://127.0.0.1:{port}/mcp");
            let mut req = hc
                .post(&url)
                .header("Host", format!("127.0.0.1:{port}"))
                .bearer_auth(&token)
                .header("Content-Type", "application/json")
                .body(trimmed.as_bytes().to_vec());
            if let Some(ref sid) = active_session_id {
                req = req.header("Mcp-Session-Id", sid);
            }
            match req.send().await {
                Ok(resp) => {
                    if let Some(sid_hdr) = resp
                        .headers()
                        .get("mcp-session-id")
                        .and_then(|v| v.to_str().ok())
                    {
                        active_session_id = Some(sid_hdr.to_owned());
                    }
                    let status = resp.status();
                    if status.as_u16() == 202 {
                        handled_via_http = true;
                    } else if status.is_success() {
                        if let Ok(txt) = resp.text().await {
                            let clean = txt.trim();
                            if !clean.is_empty() {
                                let _ = writeln!(stdout, "{clean}");
                                let _ = stdout.flush();
                            }
                        }
                        handled_via_http = true;
                    } else if status.as_u16() == 503 {
                        write_fail_closed_err(
                            &mut stdout,
                            "MCP_GATEWAY_DISABLED",
                            "MCP gateway is disabled in KuKu Remote settings",
                        );
                        handled_via_http = true;
                    } else if matches!(status.as_u16(), 401 | 403) {
                        write_fail_closed_err(
                            &mut stdout,
                            "AUTH_FAILED",
                            "GUI MCP gateway rejected bearer token or request headers",
                        );
                        handled_via_http = true;
                    } else {
                        write_fail_closed_err(
                            &mut stdout,
                            "EXECUTION_FAILED",
                            &format!("GUI MCP gateway returned HTTP {}", status.as_u16()),
                        );
                        handled_via_http = true;
                    }
                }
                Err(send_err) => {
                    if send_err.is_connect() {
                        // GUI closed or restarted on a new port -> re-probe immediately once!
                        active_gui = probe_live_gui_mcp(&data_dir, hc).await;
                        last_probe_at = Some(Instant::now());
                        if let Some((new_port, new_tok)) = active_gui.clone() {
                            match hc
                                .post(format!("http://127.0.0.1:{new_port}/mcp"))
                                .header("Host", format!("127.0.0.1:{new_port}"))
                                .bearer_auth(&new_tok)
                                .header("Content-Type", "application/json")
                                .body(trimmed.as_bytes().to_vec())
                                .send()
                                .await
                            {
                                Ok(resp) => {
                                    let status = resp.status();
                                    if status.as_u16() == 202 {
                                        handled_via_http = true;
                                    } else if status.is_success() {
                                        if let Ok(txt) = resp.text().await {
                                            let clean = txt.trim();
                                            if !clean.is_empty() {
                                                let _ = writeln!(stdout, "{clean}");
                                                let _ = stdout.flush();
                                            }
                                        }
                                        handled_via_http = true;
                                    } else if status.as_u16() == 503 {
                                        write_fail_closed_err(
                                            &mut stdout,
                                            "MCP_GATEWAY_DISABLED",
                                            "MCP gateway is disabled in KuKu Remote settings",
                                        );
                                        handled_via_http = true;
                                    } else if matches!(status.as_u16(), 401 | 403) {
                                        write_fail_closed_err(
                                            &mut stdout,
                                            "AUTH_FAILED",
                                            "GUI MCP gateway rejected bearer token or request headers",
                                        );
                                        handled_via_http = true;
                                    } else {
                                        write_fail_closed_err(
                                            &mut stdout,
                                            "EXECUTION_FAILED",
                                            &format!(
                                                "GUI MCP gateway returned HTTP {}",
                                                status.as_u16()
                                            ),
                                        );
                                        handled_via_http = true;
                                    }
                                }
                                Err(retry_err) if !retry_err.is_connect() => {
                                    write_fail_closed_err(
                                        &mut stdout,
                                        "EXECUTION_FAILED",
                                        &format!("GUI MCP request failed: {retry_err}"),
                                    );
                                    handled_via_http = true;
                                }
                                Err(_) => {
                                    active_gui = None;
                                }
                            }
                        }
                    } else {
                        write_fail_closed_err(
                            &mut stdout,
                            "EXECUTION_FAILED",
                            &format!("GUI MCP request failed: {send_err}"),
                        );
                        handled_via_http = true;
                    }
                }
            }
        }
        if handled_via_http {
            continue;
        }

        if !kuku_remote::vault::load_mcp_local_policy(&data_dir).gateway_enabled {
            write_fail_closed_err(
                &mut stdout,
                "MCP_GATEWAY_DISABLED",
                "local MCP gateway is disabled in KuKu Remote settings",
            );
            continue;
        }

        let eng = fallback_engine
            .get_or_insert_with(|| McpAdapterEngine::new(HeadlessCliMcpHost::new(data_dir.clone())));
        match eng.handle_raw_jsonrpc_bytes(trimmed.as_bytes()).await {
            Ok(Some(resp)) => {
                if let Ok(out) = serde_json::to_string(&resp) {
                    let _ = writeln!(stdout, "{out}");
                    let _ = stdout.flush();
                }
            }
            Ok(None) => {}
            Err(err) if err.code == "SESSION_LOST" => {
                std::process::exit(1);
            }
            Err(err) => {
                let rpc_err = json!({
                    "jsonrpc": "2.0",
                    "id": req_id_for_err,
                    "error": {
                        "code": -32600,
                        "message": format!("{}: {}", err.code, err.message),
                        "data": err,
                    }
                });
                let _ = writeln!(stdout, "{rpc_err}");
                let _ = stdout.flush();
            }
        }
    }

    std::process::exit(0);
}

/// Runs `kuku remote diag-export [--host <host>] [--out <path>] [--no-crash-reports] [--json]`.
pub async fn run_diag_export_command(
    host_id: Option<String>,
    out: Option<String>,
    no_crash_reports: bool,
    as_json: bool,
) -> i32 {
    let data_dir = kuku_remote::resolve_remote_data_dir();
    let state = super::state::CliState::load(&data_dir);
    let eff_host = host_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or(state.default_host_id);

    let disp = CliMcpDispatcher::connect_auto(data_dir).await;
    let mut args = json!({
        "include_crash_reports": !no_crash_reports,
    });
    if let Some(ref hid) = eff_host {
        args["host_id"] = json!(hid);
    }
    if let Some(ref out_path) = out {
        args["output_path"] = json!(out_path);
    }

    let res = match disp.call_tool("kuku_export_diag_logs", args.clone()).await {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let res = if res.get("isError").and_then(|v| v.as_bool()) == Some(true)
        && res
            .pointer("/structuredContent/error/code")
            .and_then(|v| v.as_str())
            == Some("MODE_VIEW_ONLY")
    {
        let mut mode_args = json!({ "mode": "background" });
        if let Some(ref hid) = eff_host {
            mode_args["host_id"] = json!(hid);
        }
        let _ = disp.call_tool("kuku_set_mode", mode_args).await;
        match disp.call_tool("kuku_export_diag_logs", args).await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("error: {e}");
                return 1;
            }
        }
    } else {
        res
    };

    if res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
        let code = res
            .pointer("/structuredContent/error/code")
            .and_then(|v| v.as_str())
            .unwrap_or("EXECUTION_FAILED");
        let msg = res
            .pointer("/structuredContent/error/message")
            .and_then(|v| v.as_str())
            .unwrap_or("failed to export remote diagnostic logs");
        eprintln!("error [{code}]: {msg}");
        return 1;
    }

    let sc = res.get("structuredContent").cloned().unwrap_or(Value::Null);
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&sc).unwrap_or_default()
        );
    } else {
        println!(
            "Exported diagnostic logs -> {} ({} bytes, {} entries, {} lines, {} warn/error, host {} {}/{})",
            sc.get("zip_path").and_then(|v| v.as_str()).unwrap_or(""),
            sc.get("size_bytes").and_then(|v| v.as_u64()).unwrap_or(0),
            sc.get("entries_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            sc.get("total_lines").and_then(|v| v.as_u64()).unwrap_or(0),
            sc.get("warn_error_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            sc.get("host_version")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown"),
            sc.get("host_os").and_then(|v| v.as_str()).unwrap_or("unknown"),
            sc.get("host_arch")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown"),
        );
    }
    0
}
