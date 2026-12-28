//! Loopback HTTP (`127.0.0.1:17581`) & `--mcp` Stdio Gateway for `KuKu Remote` (`docs/11` §§8–13).
//!
//! Security & Isolation Guarantees:
//! - Loopback-only (`127.0.0.1`) Streamable HTTP `POST /mcp` (`<= 512 KiB`, supporting both
//!   `Content-Length` and `Transfer-Encoding: chunked` + `Mcp-Session-Id`) guarded by a `0600`
//!   `.mcp_token` Bearer secret, `Host` loopback check, and `Origin` CSWSH / DNS-rebinding defense.
//! - Fail-closed `--mcp` Stdio JSON-RPC 2.0 loop (`<= 512 KiB` per line, dynamic `.mcp_port` +
//!   `.mcp_token` re-discovery, immediate process exit on any malformed JSON line so partial or
//!   corrupted streams never execute unintended actions).
//! - App-only `ui_set_human_pause` Tauri command allowing the human user to immediately freeze AI
//!   actions (`PAUSED_BY_HUMAN`) and invalidate active `SnapshotToken` epochs.

use std::collections::HashSet;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use kuku_proto::MeshNodeSummary;
#[cfg(feature = "cloud")]
use kuku_remote::{CloudClient, smart_connect_mesh_node};
use kuku_remote::{
    DEFAULT_REMOTE_MCP_PORT, KrpRemoteClient, MAX_MCP_CONCURRENT_SESSIONS, MAX_MCP_JSON_DEPTH,
    MAX_MCP_REQUEST_BYTES, MCP_PROTOCOL_VERSION, McpAdapterEngine, McpBackendHost, McpSessionTriad,
    McpStructuredError, build_mcp_tool_definitions, check_json_depth, is_mobile_mesh_target,
    smart_connect_local_peer, smart_connect_self_hosted_peer_with_mode, with_connect_attempt_id,
    zeroize_string,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(not(mobile))]
use tauri::Emitter;
use tauri::{AppHandle, Manager, State};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::{RemoteAppState, current_os_label};

#[cfg(not(mobile))]
#[path = "../../cli/src/cli_core.rs"]
pub(crate) mod embedded_cli;

#[cfg(not(mobile))]
pub fn run_embedded_cli_from_env() -> i32 {
    embedded_cli::run_from_env()
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteMcpGatewayStatus {
    pub running: bool,
    pub port: u16,
    pub http_url: String,
    pub protocol_version: String,
    pub tool_count: usize,
    pub allow_agent_operate: bool,
    pub stdio_config_json: String,
    pub http_config_json: String,
}

pub fn resolve_or_create_mcp_token(data_dir: &Path) -> String {
    let token_path = data_dir.join(".mcp_token");
    if let Ok(existing) = std::fs::read_to_string(&token_path) {
        let trimmed = existing.trim();
        if trimmed.len() >= 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return trimmed.to_owned();
        }
    }
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    if !kuku_remote::portable::is_portable_mode() && !kuku_remote::portable::is_read_only_portable() {
        let _ = kuku_remote::vault::atomic_write_string(&token_path, &token);
    }
    token
}

static EPHEMERAL_FD_PINS: std::sync::OnceLock<std::sync::Mutex< std::collections::HashMap<String, String> >> =
    std::sync::OnceLock::new();
static MCP_GATEWAY_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);
static MCP_GATEWAY_POLICY_LOADED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn sync_mcp_gateway_enabled_from_disk(data_dir: &Path) -> bool {
    let enabled = kuku_remote::vault::load_mcp_local_policy(data_dir).gateway_enabled;
    MCP_GATEWAY_ENABLED.store(enabled, std::sync::atomic::Ordering::SeqCst);
    MCP_GATEWAY_POLICY_LOADED.store(true, std::sync::atomic::Ordering::SeqCst);
    enabled
}

fn take_ephemeral_fd_pin(host_id_or_addr: &str) -> Option<String> {
    EPHEMERAL_FD_PINS
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .ok()
        .and_then(|mut m| m.remove(host_id_or_addr))
}

#[cfg(unix)]
fn consume_ephemeral_cred_fd_once() {
    use std::os::unix::io::FromRawFd;
    let Ok(mut fd_str) = std::env::var("KUKU_MCP_CRED_FD") else {
        return;
    };
    // SAFETY: Executed once at `--mcp` startup before Tokio worker threads spawn.
    unsafe {
        std::env::remove_var("KUKU_MCP_CRED_FD");
    }
    let parsed_fd = fd_str.trim().parse::<i32>().ok();
    kuku_remote::zeroize_string(&mut fd_str);
    let Some(fd) = parsed_fd.filter(|&f| f >= 3) else {
        return;
    };
    let mut raw = Vec::with_capacity(512);
    // SAFETY: `KUKU_MCP_CRED_FD` (>= 3) is explicitly passed by the parent adapter as a one-shot
    // credential pipe (`docs/11` §4.1 & §9.2) and closed immediately on drop here.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let _ = (&mut file).take(4096).read_to_end(&mut raw);
    drop(file);
    if let Ok(val) = serde_json::from_slice::<Value>(&raw)
        && let Some(map) = EPHEMERAL_FD_PINS
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
            .lock()
            .ok()
            .as_mut()
        && let (Some(h), Some(p)) = (
            val.get("host_id").and_then(|v| v.as_str()),
            val.get("pin").and_then(|v| v.as_str()),
        )
    {
        map.insert(h.trim().to_owned(), p.trim().to_owned());
    }
    kuku_remote::zeroize_bytes(&mut raw);
}

#[cfg(not(unix))]
fn consume_ephemeral_cred_fd_once() {
    let mut raw = Vec::with_capacity(512);
    if let Ok(mut pipe_path) = std::env::var("KUKU_MCP_CRED_PIPE") {
        // SAFETY: Called once at MCP adapter startup before worker threads read env vars.
        unsafe {
            std::env::remove_var("KUKU_MCP_CRED_PIPE");
        }
        let trimmed = pipe_path.trim();
        if !trimmed.is_empty()
            && let Ok(mut file) = std::fs::File::open(trimmed)
        {
            let _ = (&mut file).take(4096).read_to_end(&mut raw);
        }
        kuku_remote::zeroize_string(&mut pipe_path);
    }
    if !raw.is_empty()
        && let Ok(val) = serde_json::from_slice::<Value>(&raw)
        && let Some(map) = EPHEMERAL_FD_PINS
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
            .lock()
            .ok()
            .as_mut()
        && let (Some(h), Some(p)) = (
            val.get("host_id").and_then(|v| v.as_str()),
            val.get("pin").and_then(|v| v.as_str()),
        )
    {
        map.insert(h.trim().to_owned(), p.trim().to_owned());
    }
    kuku_remote::zeroize_bytes(&mut raw);
}

#[inline(never)]
fn verify_mcp_token_constant_time(given: &str, expected: &str) -> bool {
    let given_hash = Sha256::digest(given.as_bytes());
    let expected_hash = Sha256::digest(expected.as_bytes());
    let diff = given_hash
        .iter()
        .zip(expected_hash.iter())
        .fold(0u8, |acc, (&a, &b)| std::hint::black_box(acc | (a ^ b)));
    std::hint::black_box(diff) == 0
}

fn should_evict_lease_on_connect_error(err: &McpStructuredError) -> bool {
    if matches!(
        err.code.as_str(),
        "AUTH_FAILED" | "CREDENTIAL_REQUIRED" | "HOST_IDENTITY_MISMATCH" | "AUTH_HOST_KEY_MISMATCH"
    ) {
        return true;
    }
    let lower = err.message.to_ascii_lowercase();
    lower.contains("auth_failed")
        || lower.contains("credential_required")
        || lower.contains("auth_host_key_mismatch")
        || lower.contains("host_identity_mismatch")
        || lower.contains("kicked")
}

enum McpRuntimeContext {
    Gui(AppHandle),
    Headless(Arc<RemoteAppState>),
}

impl McpRuntimeContext {
    fn app_state(&self) -> &RemoteAppState {
        match self {
            McpRuntimeContext::Gui(app) => app.state::<RemoteAppState>().inner(),
            McpRuntimeContext::Headless(st) => st,
        }
    }
}

struct TauriMcpBackendHost {
    ctx: McpRuntimeContext,
}

impl McpBackendHost for TauriMcpBackendHost {
    fn data_dir(&self) -> PathBuf {
        self.ctx.app_state().data_dir.clone()
    }

    fn refresh_known_devices(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let st = self.ctx.app_state();
            let cache_path = st.data_dir.join("mesh_peers_cache.json");
            let is_fresh = std::fs::metadata(&cache_path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
                .is_some_and(|age| age <= Duration::from_secs(30));
            if is_fresh {
                return;
            }
            let (cloud_url_opt, token_opt) = st
                .account
                .read()
                .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
                .unwrap_or((None, None));

            #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
            let mut merged: Vec<MeshNodeSummary> = Vec::new();
            #[cfg(feature = "cloud")]
            {
                let mut seen = HashSet::new();
                if let (Some(url), Some(tok)) = (
                    cloud_url_opt.filter(|s| !s.trim().is_empty()),
                    token_opt.filter(|s| !s.trim().is_empty()),
                ) {
                    let cloud = CloudClient::new(&url);
                    if let Ok(Ok(nodes)) =
                        tokio::time::timeout(Duration::from_secs(3), cloud.list_nodes(&tok)).await
                    {
                        for n in nodes {
                            if n.device_id != st.device_id && seen.insert(n.device_id.clone()) {
                                merged.push(n);
                            }
                        }
                    }
                }
            }
            #[cfg(not(feature = "cloud"))]
            let _ = (cloud_url_opt, token_opt);
            if !merged.is_empty()
                && !kuku_remote::portable::is_portable_mode()
                && !kuku_remote::portable::is_read_only_portable()
                && let Ok(raw) = serde_json::to_string_pretty(&merged)
            {
                let _ = kuku_remote::vault::atomic_write_string(&cache_path, &raw);
            }
        })
    }

    fn list_known_devices(&self) -> Vec<Value> {
        let st = self.ctx.app_state();
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        if let Ok(map) = st.clients.lock() {
            for cli in map.values() {
                if cli.is_connected() {
                    seen.insert(cli.host_id.clone());
                    out.push(json!({
                        "host_id": cli.host_id,
                        "host_name": cli.current_host_name(),
                        "platform": cli.host_platform,
                        "online": true,
                        "connected": true,
                        "transport_kind": cli.active_transport_kind(),
                        "rtt_ms": cli.live_rtt_ms(),
                        "targets": cli.cached_targets(),
                    }));
                }
            }
        }

        let now_ms = kuku_remote::now_epoch_ms();
        if let Ok(leases) = st.authorized_leases.read() {
            for lease in leases.values() {
                if lease.expires_at_ms > now_ms && seen.insert(lease.host_id.clone()) {
                    out.push(json!({
                        "host_id": lease.host_id,
                        "host_name": lease.host_name,
                        "platform": lease.host_platform,
                        "addr": lease.direct_addr,
                        "connected": false,
                        "source": "authorized_session_lease",
                        "has_saved_credential": lease.sealed_session_pin.is_some(),
                        "has_pinned_host_key": lease.host_identity_pubkey_hex.is_some(),
                        "targets": lease.mesh_node.as_ref().map(|n| json!(n.targets)).unwrap_or_else(|| json!([])),
                    }));
                }
            }
        }

        if let Ok(bms) = st.bookmarks.read() {
            for bm in bms.iter() {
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
        }

        // Also surface cached Cloud Mesh / Private Cloud peers (including headless Linux agents)
        let mesh_cache_path = st.data_dir.join("mesh_peers_cache.json");
        if let Ok(raw) = std::fs::read_to_string(&mesh_cache_path)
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
                if hid != st.device_id && seen.insert(hid.to_owned()) {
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
        self.ctx
            .app_state()
            .clients
            .lock()
            .ok()
            .and_then(|m| m.get(host_id).cloned())
            .filter(|c| c.is_connected())
    }

    fn list_connected_clients(&self) -> Vec<Arc<KrpRemoteClient>> {
        self.ctx
            .app_state()
            .clients
            .lock()
            .ok()
            .map(|m| m.values().filter(|c| c.is_connected()).cloned().collect())
            .unwrap_or_default()
    }

    fn open_trusted_ui_panel(&self, panel: &str, host_id: Option<&str>) -> Result<String, String> {
        match &self.ctx {
            McpRuntimeContext::Gui(app) => {
                #[cfg(not(mobile))]
                {
                    let section = match panel {
                        "permissions" => Some("settings"),
                        "terminal" => Some("terminal"),
                        _ => Some("devices"),
                    };
                    let _ = app.emit(
                        "mcp-request-panel",
                        json!({ "panel": panel, "host_id": host_id }),
                    );
                    crate::desktop_tray::show_main_window(app, section);
                    Ok(format!(
                        "Focused KuKu Remote window on '{panel}' panel for human authorization"
                    ))
                }
                #[cfg(mobile)]
                {
                    let _ = (app, host_id);
                    Err(format!(
                        "MCP panel wakeup ('{panel}') is only supported on desktop"
                    ))
                }
            }
            McpRuntimeContext::Headless(_) => Err(
                "KuKu Remote GUI is not currently open; please launch KuKu Remote to complete interactive pairing"
                    .to_owned(),
            ),
        }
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
            let st = self.ctx.app_state();
            if let Some(existing) = self.get_connected_client(&target_ref) {
                return Ok(existing);
            }

            let lease_opt = st.lookup_authorized_session_lease(&target_ref);
            let resolved_hid = lease_opt
                .as_ref()
                .map(|l| l.host_id.clone())
                .unwrap_or_else(|| target_ref.clone());
            if let Some(existing) = self.get_connected_client(&resolved_hid) {
                return Ok(existing);
            }

            let bm_opt = st.bookmarks.read().ok().and_then(|bms| {
                bms.iter()
                    .find(|b| {
                        b.host_id == target_ref
                            || b.addr == target_ref
                            || b.host_id == resolved_hid
                    })
                    .cloned()
            });
            if let Some(ref bm) = bm_opt
                && let Some(existing) = self.get_connected_client(&bm.host_id)
            {
                return Ok(existing);
            }
            if let Ok(mut map) = st.clients.lock() {
                map.retain(|_, c| c.is_connected());
                if map.len() >= MAX_MCP_CONCURRENT_SESSIONS
                    && !map.contains_key(&target_ref)
                    && !map.contains_key(&resolved_hid)
                {
                    return Err(McpStructuredError::new(
                        "SESSION_LIMIT",
                        "SESSION_LIMIT: maximum 8 concurrent remote host sessions reached",
                        false,
                        false,
                    ));
                }
            }

            let (token_opt, uid_opt, cloud_url_opt) = st
                .account
                .read()
                .map(|a| {
                    (
                        a.access_token.clone(),
                        a.lease.as_ref().map(|l| l.user_id.clone()),
                        a.cloud_url.clone(),
                    )
                })
                .unwrap_or((None, None, None));

            let chosen_sh = crate::commands::resolve_preferred_self_hosted_relay(st, None);

            let client_name = format!(
                "{} (MCP)",
                crate::resolve_local_device_name(&st.data_dir)
            );

            // Unseal candidate PIN in strict priority order:
            //   1. Ephemeral one-shot `KUKU_MCP_CRED_FD`
            //   2. 24h in-memory AEAD-sealed `AuthorizedSessionLease`
            //   3. Saved AEAD-sealed bookmark (`hosts.json`)
            let mut candidate_pin: Option<String> = take_ephemeral_fd_pin(&target_ref)
                .or_else(|| take_ephemeral_fd_pin(&resolved_hid))
                .or_else(|| {
                    bm_opt
                        .as_ref()
                        .and_then(|b| take_ephemeral_fd_pin(&b.host_id).or_else(|| take_ephemeral_fd_pin(&b.addr)))
                })
                .or_else(|| lease_opt.as_ref().and_then(|l| st.unseal_lease_pin(l)))
                .or_else(|| bm_opt.as_ref().and_then(|b| b.security_pin.clone()));

            let pinned_pk: Option<String> = bm_opt
                .as_ref()
                .and_then(|b| b.host_identity_pubkey_hex.clone())
                .or_else(|| lease_opt.as_ref().and_then(|l| l.host_identity_pubkey_hex.clone()));

            let register_connected = |cli: Arc<KrpRemoteClient>,
                                      direct_addr: Option<String>,
                                      mesh_node: Option<MeshNodeSummary>,
                                      raw_pin: Option<&str>|
             -> Result<Arc<KrpRemoteClient>, McpStructuredError> {
                if let Some(ref expected_pk) = pinned_pk
                    && let Err(err) = cli.verify_pinned_host_identity(expected_pk)
                {
                    let failed_hid = cli.host_id.clone();
                    cli.disconnect();
                    st.remove_authorized_session_lease(&failed_hid);
                    st.remove_authorized_session_lease(&target_ref);
                    st.remove_authorized_session_lease(&resolved_hid);
                    return Err(McpStructuredError::new(
                        "HOST_IDENTITY_MISMATCH",
                        err,
                        false,
                        false,
                    ));
                }
                if let Ok(mut map) = st.clients.lock() {
                    map.retain(|_, c| c.is_connected());
                    if map.len() >= MAX_MCP_CONCURRENT_SESSIONS
                        && !map.contains_key(&cli.host_id)
                    {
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
                }
                st.record_authorized_session_lease(&cli, direct_addr, mesh_node, None, raw_pin);
                st.clear_silent_upgrade_backoff(&cli.host_id);
                Ok(cli)
            };

            let attempt_id = format!("mcp-nowait-{}", uuid::Uuid::new_v4().simple());
            let dial_res: Result<Arc<KrpRemoteClient>, McpStructuredError> =
                with_connect_attempt_id(attempt_id, async {
                    let mut last_direct_err: Option<String> = None;

                    // 1. Direct address from saved bookmark or active 24h lease
                    let direct_addr_opt = bm_opt
                        .as_ref()
                        .map(|b| b.addr.clone())
                        .or_else(|| lease_opt.as_ref().and_then(|l| l.direct_addr.clone()));
                    if let Some(ref addr) = direct_addr_opt {
                        match KrpRemoteClient::connect_with_account(
                            addr,
                            &client_name,
                            current_os_label(),
                            candidate_pin.clone(),
                            token_opt.clone(),
                            uid_opt.clone(),
                        )
                        .await
                        {
                            Ok(cli) => {
                                return register_connected(
                                    cli,
                                    Some(addr.clone()),
                                    None,
                                    candidate_pin.as_deref(),
                                );
                            }
                            Err(e) => {
                                last_direct_err = Some(e);
                            }
                        }
                    }

                    // 2. Cloud Mesh node (NEVER prematurely reject `node.requires_pin`: allow KRP 24h
                    //    RECONNECT_TICKET_CACHE, enrolled Ed25519 trusted_controllers, same-account
                    //    trust, and unsealed lease/bookmark PINs to complete handshake!)
                    let clean_digits: String =
                        target_ref.chars().filter(|c| c.is_ascii_digit()).collect();
                    #[cfg(feature = "cloud")]
                    if let (Some(url), Some(tok)) = (
                        cloud_url_opt.clone().filter(|s| !s.trim().is_empty()),
                        token_opt.clone().filter(|s| !s.trim().is_empty()),
                    ) {
                        let cloud_cli = CloudClient::new(&url);
                        let mut matched_node = None;
                        if let Ok(nodes) = cloud_cli.list_nodes(&tok).await {
                            if !kuku_remote::portable::is_portable_mode()
                                && !kuku_remote::portable::is_read_only_portable()
                                && let Ok(raw) = serde_json::to_string_pretty(&nodes)
                            {
                                let _ = kuku_remote::vault::atomic_write_string(
                                    &st.data_dir.join("mesh_peers_cache.json"),
                                    &raw,
                                );
                            }
                            matched_node = nodes.into_iter().find(|n| {
                                n.device_id == target_ref
                                    || n.device_id == resolved_hid
                                    || (!clean_digits.is_empty()
                                        && clean_digits.len() == 9
                                        && kuku_proto::derive_peer_code(&n.device_id)
                                            == clean_digits)
                            });
                        }
                        if matched_node.is_none() {
                            matched_node = lease_opt.as_ref().and_then(|l| l.mesh_node.clone());
                        }
                        if matched_node.is_none()
                            && let Ok(raw) =
                                std::fs::read_to_string(st.data_dir.join("mesh_peers_cache.json"))
                            && let Ok(cached_nodes) =
                                serde_json::from_str::<Vec<MeshNodeSummary>>(&raw)
                        {
                            matched_node = cached_nodes.into_iter().find(|n| {
                                n.device_id == target_ref || n.device_id == resolved_hid
                            });
                        }

                        if let Some(node) = matched_node {
                            if candidate_pin.is_none() {
                                candidate_pin = st.bookmarks.read().ok().and_then(|bms| {
                                    bms.iter()
                                        .find(|b| b.host_id == node.device_id)
                                        .and_then(|b| b.security_pin.clone())
                                });
                            }
                            let node_sh = if is_mobile_mesh_target(&node) {
                                None
                            } else {
                                chosen_sh.as_ref()
                            };
                            let (cli, _) = smart_connect_mesh_node(
                                Some(&cloud_cli),
                                Some(&tok),
                                uid_opt.as_deref(),
                                &st.device_id,
                                &client_name,
                                current_os_label(),
                                &node,
                                candidate_pin.clone(),
                                node_sh,
                                None,
                            )
                            .await
                            .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                            return register_connected(
                                cli,
                                None,
                                Some(node),
                                candidate_pin.as_deref(),
                            );
                        }
                    } else if let Some(node) = lease_opt.as_ref().and_then(|l| l.mesh_node.clone())
                    {
                        let node_sh = if uid_opt.is_some() && is_mobile_mesh_target(&node) {
                            None
                        } else {
                            chosen_sh.as_ref()
                        };
                        let (cli, _) = smart_connect_local_peer(
                            uid_opt.as_deref(),
                            &st.device_id,
                            &client_name,
                            current_os_label(),
                            &node,
                            candidate_pin.clone(),
                            node_sh,
                            None,
                            None,
                        )
                        .await
                        .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                        return register_connected(cli, None, Some(node), candidate_pin.as_deref());
                    }
                    #[cfg(not(feature = "cloud"))]
                    {
                        let _ = (&cloud_url_opt, &token_opt, is_mobile_mesh_target);
                        if let Some(node) = lease_opt.as_ref().and_then(|l| l.mesh_node.clone()) {
                            let (cli, _) = smart_connect_local_peer(
                                uid_opt.as_deref(),
                                &st.device_id,
                                &client_name,
                                current_os_label(),
                                &node,
                                candidate_pin.clone(),
                                chosen_sh.as_ref(),
                                None,
                                None,
                            )
                            .await
                            .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                            return register_connected(
                                cli,
                                None,
                                Some(node),
                                candidate_pin.as_deref(),
                            );
                        }
                    }

                    // 3. Self-Hosted Relay targeted 9-digit Peer ID dial (no directory discovery)
                    if let Some(ref cfg) = chosen_sh {
                        let peer_code = if clean_digits.len() == 9 {
                            clean_digits.clone()
                        } else if !resolved_hid.is_empty() {
                            kuku_proto::derive_peer_code(&resolved_hid)
                        } else {
                            String::new()
                        };
                        if peer_code.len() == 9 {
                            let (cli, _) = smart_connect_self_hosted_peer_with_mode(
                                &cfg.ws_url,
                                &peer_code,
                                cfg.access_token.as_deref(),
                                cfg.server_pubkey_hex.as_deref(),
                                cfg.connection_mode.as_deref(),
                                &st.device_id,
                                &client_name,
                                current_os_label(),
                                candidate_pin.clone(),
                            )
                            .await
                            .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                            return register_connected(cli, None, None, candidate_pin.as_deref());
                        }
                    }

                    // 4. Direct IP:Port literal
                    if target_ref.contains(':') || target_ref.parse::<std::net::IpAddr>().is_ok() {
                        let dial_addr = if target_ref.contains(':') {
                            target_ref.clone()
                        } else {
                            format!("{target_ref}:{}", kuku_proto::DEFAULT_KRP_PORT)
                        };
                        let cli = KrpRemoteClient::connect_with_account(
                            &dial_addr,
                            &client_name,
                            current_os_label(),
                            candidate_pin.clone(),
                            token_opt,
                            uid_opt,
                        )
                        .await
                        .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                        return register_connected(
                            cli,
                            Some(dial_addr),
                            None,
                            candidate_pin.as_deref(),
                        );
                    }

                    if let Some(err) = last_direct_err {
                        return Err(McpStructuredError::from_backend_err(&err, false));
                    }

                    Err(McpStructuredError::new(
                        "CREDENTIAL_REQUIRED",
                        format!(
                            "device '{target_ref}' is not yet paired or requires human PIN entry; call kuku_open_panel(panel='pin_auth', host_id='{target_ref}')"
                        ),
                        false,
                        false,
                    ))
                })
                .await;

            if let Some(ref mut p) = candidate_pin {
                zeroize_string(p);
            }
            if let Err(ref err) = dial_res
                && should_evict_lease_on_connect_error(err)
            {
                st.remove_authorized_session_lease(&target_ref);
                st.remove_authorized_session_lease(&resolved_hid);
                if let Some(ref b) = bm_opt {
                    st.remove_authorized_session_lease(&b.host_id);
                }
            }
            dial_res
        })
    }

    fn disconnect_device(&self, host_id: &str) -> Result<(), String> {
        let st = self.ctx.app_state();
        st.clear_silent_upgrade_backoff(host_id);
        if let Ok(mut map) = st.clients.lock()
            && let Some(prev) = map.remove(host_id) {
                prev.disconnect();
            }
        Ok(())
    }
}

pub fn create_gui_mcp_engine(app: AppHandle) -> Arc<McpAdapterEngine> {
    McpAdapterEngine::new(Arc::new(TauriMcpBackendHost {
        ctx: McpRuntimeContext::Gui(app),
    }))
}

/// Spawns the loopback Streamable HTTP MCP listener on `127.0.0.1:<preferred_port>` (default `17581`).
pub fn spawn_mcp_http_server(engine: Arc<McpAdapterEngine>, data_dir: &Path, preferred_port: u16) -> u16 {
    sync_mcp_gateway_enabled_from_disk(data_dir);
    let token = Arc::new(resolve_or_create_mcp_token(data_dir));
    let mut std_listener_opt = None;
    for candidate in [preferred_port, preferred_port.saturating_add(1), 0] {
        if let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", candidate))
            && l.set_nonblocking(true).is_ok() {
                std_listener_opt = Some(l);
                break;
            }
    }
    let Some(std_listener) = std_listener_opt else {
        return 0;
    };
    let bound_port = std_listener.local_addr().map(|a| a.port()).unwrap_or(0);
    if bound_port == 0 {
        return 0;
    }
    if !kuku_remote::portable::is_portable_mode() && !kuku_remote::portable::is_read_only_portable() {
        let port_file = data_dir.join(".mcp_port");
        let _ = kuku_remote::vault::atomic_write_string(&port_file, &bound_port.to_string());
    }

    tauri::async_runtime::spawn(async move {
        let Ok(listener) = TcpListener::from_std(std_listener) else {
            return;
        };
        loop {
            match listener.accept().await {
                Ok((stream, peer)) => {
                    if !peer.ip().is_loopback() {
                        continue;
                    }
                    let eng = Arc::clone(&engine);
                    let tok = Arc::clone(&token);
                    tauri::async_runtime::spawn(async move {
                        let _ = handle_mcp_http_conn(stream, bound_port, eng, tok).await;
                    });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    });

    bound_port
}

const MAX_HTTP_HEADER_LINES: usize = 64;
const MAX_HTTP_HEADERS_TOTAL_BYTES: usize = 16 * 1024;
const MAX_HTTP_CHUNK_META_LINE_BYTES: usize = 256;
const MAX_HTTP_TRAILER_LINES: usize = 32;

fn is_valid_mcp_host_header(host: Option<&str>, bound_port: u16) -> bool {
    let Some(raw) = host.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    raw == format!("127.0.0.1:{bound_port}")
        || raw.eq_ignore_ascii_case(&format!("localhost:{bound_port}"))
}

fn is_allowed_mcp_origin_header(origin: Option<&str>) -> bool {
    let Some(raw) = origin.map(str::trim) else {
        // Non-browser MCP clients (Claude Code, Cursor, kuku CLI) omit Origin.
        return true;
    };
    matches!(
        raw,
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    )
}

async fn read_bounded_http_line<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    max_line_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::with_capacity(max_line_bytes.min(512));
    let n = reader
        .take((max_line_bytes as u64) + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_line_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "HTTP line exceeds maximum byte bound",
        ));
    }
    String::from_utf8(buf).map(Some).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid UTF-8 in HTTP line",
        )
    })
}

enum ParsedHttpIncoming {
    Closed,
    BadRequest(&'static str),
    PayloadTooLarge(Option<String>, String),
    Ready {
        method: String,
        path: String,
        host_hdr: Option<String>,
        origin_hdr: Option<String>,
        duplicate_sec_hdr: bool,
        bearer_tok: Option<String>,
        mcp_session_id: Option<String>,
        body: Vec<u8>,
    },
}

async fn read_mcp_http_request<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
) -> std::io::Result<ParsedHttpIncoming> {
    let Some(req_line) = read_bounded_http_line(reader, 4096).await? else {
        return Ok(ParsedHttpIncoming::Closed);
    };
    let mut total_header_bytes = req_line.len();
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("/").to_owned();
    if method.is_empty() {
        return Ok(ParsedHttpIncoming::BadRequest("EMPTY_REQUEST_LINE"));
    }

    let mut content_len = 0usize;
    let mut is_chunked = false;
    let mut host_hdr: Option<String> = None;
    let mut origin_hdr: Option<String> = None;
    let mut duplicate_sec_hdr = false;
    let mut bearer_tok: Option<String> = None;
    let mut mcp_session_id: Option<String> = None;
    let mut header_lines = 0usize;

    loop {
        let remaining_budget = MAX_HTTP_HEADERS_TOTAL_BYTES.saturating_sub(total_header_bytes);
        if remaining_budget == 0 {
            return Ok(ParsedHttpIncoming::BadRequest("HEADERS_TOO_LARGE"));
        }
        let Some(line) = read_bounded_http_line(reader, remaining_budget).await? else {
            break;
        };
        if line == "\r\n" || line == "\n" {
            break;
        }
        header_lines += 1;
        total_header_bytes += line.len();
        if header_lines > MAX_HTTP_HEADER_LINES || total_header_bytes > MAX_HTTP_HEADERS_TOTAL_BYTES
        {
            return Ok(ParsedHttpIncoming::BadRequest("HEADERS_TOO_LARGE"));
        }
        if let Some((k, v)) = line.split_once(':') {
            let kn = k.trim();
            let vn = v.trim();
            if kn.eq_ignore_ascii_case("content-length") {
                let Ok(parsed_cl) = vn.parse::<usize>() else {
                    return Ok(ParsedHttpIncoming::BadRequest("INVALID_CONTENT_LENGTH"));
                };
                content_len = parsed_cl;
            } else if kn.eq_ignore_ascii_case("transfer-encoding")
                && vn.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            } else if kn.eq_ignore_ascii_case("host") {
                if host_hdr.is_some() {
                    duplicate_sec_hdr = true;
                }
                host_hdr = Some(vn.to_owned());
            } else if kn.eq_ignore_ascii_case("origin") {
                if origin_hdr.is_some() {
                    duplicate_sec_hdr = true;
                }
                origin_hdr = Some(vn.to_owned());
            } else if kn.eq_ignore_ascii_case("mcp-session-id") && !vn.is_empty() {
                let safe_sid: String = vn
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                    .take(96)
                    .collect();
                if !safe_sid.is_empty() {
                    mcp_session_id = Some(safe_sid);
                }
            } else if kn.eq_ignore_ascii_case("authorization")
                && let Some(rest) = vn
                    .strip_prefix("Bearer ")
                    .or_else(|| vn.strip_prefix("bearer "))
            {
                bearer_tok = Some(rest.trim().to_owned());
            }
        }
    }

    let body = if method == "POST" {
        if is_chunked {
            match read_chunked_http_body(reader, MAX_MCP_REQUEST_BYTES).await? {
                Ok(bytes) => bytes,
                Err(too_large_msg) => {
                    return Ok(ParsedHttpIncoming::PayloadTooLarge(
                        mcp_session_id,
                        too_large_msg,
                    ));
                }
            }
        } else {
            if content_len > MAX_MCP_REQUEST_BYTES {
                return Ok(ParsedHttpIncoming::PayloadTooLarge(
                    mcp_session_id,
                    format!("request body > {} KiB", MAX_MCP_REQUEST_BYTES / 1024),
                ));
            }
            let mut buf = vec![0u8; content_len];
            reader.read_exact(&mut buf).await?;
            buf
        }
    } else {
        Vec::new()
    };

    Ok(ParsedHttpIncoming::Ready {
        method,
        path,
        host_hdr,
        origin_hdr,
        duplicate_sec_hdr,
        bearer_tok,
        mcp_session_id,
        body,
    })
}

async fn handle_mcp_http_conn(
    stream: TcpStream,
    bound_port: u16,
    engine: Arc<McpAdapterEngine>,
    expected_token: Arc<String>,
) -> std::io::Result<()> {
    let _ = stream.set_nodelay(true);
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);

    let incoming = match tokio::time::timeout(
        Duration::from_secs(15),
        read_mcp_http_request(&mut reader),
    )
    .await
    {
        Ok(Ok(parsed)) => parsed,
        Ok(Err(_)) => {
            return write_http_json(
                &mut w,
                "400 Bad Request",
                None,
                &json!({ "error": "MALFORMED_HTTP_REQUEST" }),
            )
            .await;
        }
        Err(_) => {
            return write_http_json(
                &mut w,
                "408 Request Timeout",
                None,
                &json!({ "error": "REQUEST_READ_TIMEOUT" }),
            )
            .await;
        }
    };

    let (method, path, host_hdr, origin_hdr, duplicate_sec_hdr, bearer_tok, mcp_session_id, body) =
        match incoming {
            ParsedHttpIncoming::Closed => return Ok(()),
            ParsedHttpIncoming::BadRequest(code) => {
                return write_http_json(&mut w, "400 Bad Request", None, &json!({ "error": code }))
                    .await;
            }
            ParsedHttpIncoming::PayloadTooLarge(sid, msg) => {
                let err = McpStructuredError::new("MESSAGE_TOO_LARGE", msg, false, false);
                return write_http_json(
                    &mut w,
                    "413 Payload Too Large",
                    sid.as_deref(),
                    &err.to_mcp_tool_result(),
                )
                .await;
            }
            ParsedHttpIncoming::Ready {
                method,
                path,
                host_hdr,
                origin_hdr,
                duplicate_sec_hdr,
                bearer_tok,
                mcp_session_id,
                body,
            } => (
                method,
                path,
                host_hdr,
                origin_hdr,
                duplicate_sec_hdr,
                bearer_tok,
                mcp_session_id,
                body,
            ),
        };

    if duplicate_sec_hdr
        || !is_valid_mcp_host_header(host_hdr.as_deref(), bound_port)
        || !is_allowed_mcp_origin_header(origin_hdr.as_deref())
    {
        return write_http_json(
            &mut w,
            "403 Forbidden",
            None,
            &json!({ "error": "FORBIDDEN_ORIGIN_OR_HOST" }),
        )
        .await;
    }

    if method == "GET" && path == "/healthz" {
        return write_http_json(
            &mut w,
            "200 OK",
            None,
            &json!({ "ok": true, "service": "kuku-remote-mcp", "version": kuku_proto::app_display_version() }),
        )
        .await;
    }

    if method == "OPTIONS" && path.starts_with("/mcp") {
        return w
            .write_all(
                b"HTTP/1.1 204 No Content\r\nAllow: POST, OPTIONS\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, Mcp-Session-Id\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
    }

    let authed = bearer_tok
        .as_deref()
        .is_some_and(|given| verify_mcp_token_constant_time(given, &expected_token));
    if !authed {
        return write_http_json(
            &mut w,
            "401 Unauthorized",
            None,
            &json!({ "error": "UNAUTHORIZED" }),
        )
        .await;
    }

    if !path.starts_with("/mcp") {
        return write_http_json(
            &mut w,
            "404 Not Found",
            None,
            &json!({ "error": "NOT_FOUND" }),
        )
        .await;
    }

    if !MCP_GATEWAY_ENABLED.load(std::sync::atomic::Ordering::SeqCst) {
        return write_http_json(
            &mut w,
            "503 Service Unavailable",
            None,
            &json!({ "error": "MCP_GATEWAY_DISABLED" }),
        )
        .await;
    }

    // Per MCP 2025-03-26 Streamable HTTP spec, GET/DELETE on /mcp when standalone SSE is not
    // offered MUST return 405 Method Not Allowed (not 404).
    if method != "POST" {
        let err_body = serde_json::to_vec(&json!({ "error": "METHOD_NOT_ALLOWED" }))
            .unwrap_or_else(|_| b"{}".to_vec());
        let hdr = format!(
            "HTTP/1.1 405 Method Not Allowed\r\nAllow: POST, OPTIONS\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            err_body.len()
        );
        w.write_all(hdr.as_bytes()).await?;
        w.write_all(&err_body).await?;
        return w.flush().await;
    }

    if check_json_depth(&body, MAX_MCP_JSON_DEPTH).is_err() {
        let err = McpStructuredError::new(
            "INVALID_ARGUMENT",
            format!("JSON nesting depth exceeds {MAX_MCP_JSON_DEPTH}"),
            false,
            false,
        );
        return write_http_json(
            &mut w,
            "400 Bad Request",
            mcp_session_id.as_deref(),
            &err.to_mcp_tool_result(),
        )
        .await;
    }

    // Issue a fresh `Mcp-Session-Id` on `initialize` if caller did not supply one, and echo
    // `Mcp-Session-Id` on all subsequent Streamable HTTP responses.
    let response_session_id = mcp_session_id.or_else(|| {
        serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| {
                (v.get("method").and_then(|m| m.as_str()) == Some("initialize"))
                    .then(|| format!("krp-mcp-{}", uuid::Uuid::new_v4().simple()))
            })
    });

    match engine.handle_raw_jsonrpc_bytes(&body).await {
        Ok(Some(resp)) => {
            write_http_json(&mut w, "200 OK", response_session_id.as_deref(), &resp).await
        }
        Ok(None) => {
            let sid_line = response_session_id
                .as_deref()
                .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
                .unwrap_or_default();
            let hdr = format!(
                "HTTP/1.1 202 Accepted\r\n{sid_line}Content-Length: 0\r\nConnection: close\r\n\r\n"
            );
            w.write_all(hdr.as_bytes()).await
        }
        Err(err) => {
            write_http_json(
                &mut w,
                "400 Bad Request",
                response_session_id.as_deref(),
                &err.to_mcp_tool_result(),
            )
            .await
        }
    }
}

async fn read_chunked_http_body<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Result<Vec<u8>, String>> {
    let mut out = Vec::new();
    loop {
        let Some(size_line) =
            read_bounded_http_line(reader, MAX_HTTP_CHUNK_META_LINE_BYTES).await?
        else {
            break;
        };
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        if hex_part.is_empty() {
            continue;
        }
        let chunk_len = usize::from_str_radix(hex_part, 16).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid chunk size")
        })?;
        if chunk_len == 0 {
            let mut trailer_count = 0usize;
            loop {
                let Some(trailer) =
                    read_bounded_http_line(reader, MAX_HTTP_CHUNK_META_LINE_BYTES).await?
                else {
                    break;
                };
                if trailer == "\r\n" || trailer == "\n" {
                    break;
                }
                trailer_count += 1;
                if trailer_count > MAX_HTTP_TRAILER_LINES {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "too many chunked trailer lines",
                    ));
                }
            }
            break;
        }
        if out.len().saturating_add(chunk_len) > max_bytes {
            return Ok(Err(format!("chunked request body > {} KiB", max_bytes / 1024)));
        }
        let prev_len = out.len();
        out.resize(prev_len + chunk_len, 0);
        reader.read_exact(&mut out[prev_len..]).await?;
        let _ = read_bounded_http_line(reader, 16).await?;
    }
    Ok(Ok(out))
}

async fn write_http_json<W: AsyncWriteExt + Unpin>(
    w: &mut W,
    status: &str,
    session_id: Option<&str>,
    val: &Value,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    let sid_line = session_id
        .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
        .unwrap_or_default();
    let hdr = format!(
        "HTTP/1.1 {status}\r\n{sid_line}Content-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    w.write_all(hdr.as_bytes()).await?;
    w.write_all(&bytes).await?;
    w.flush().await
}

fn probe_gui_endpoint_vars(data_dir: &Path) -> (u16, String) {
    let port = std::fs::read_to_string(data_dir.join(".mcp_port"))
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_REMOTE_MCP_PORT);
    let token = resolve_or_create_mcp_token(data_dir);
    (port, token)
}

async fn probe_live_gui_health(client: &reqwest::Client, data_dir: &Path) -> Option<(u16, String)> {
    let (port, token) = probe_gui_endpoint_vars(data_dir);
    let health_url = format!("http://127.0.0.1:{port}/healthz");
    let ok = client
        .get(&health_url)
        .header("Host", format!("127.0.0.1:{port}"))
        .timeout(Duration::from_millis(160))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success());
    ok.then_some((port, token))
}

/// Runs the fail-closed `--mcp` Stdio JSON-RPC 2.0 loop (`docs/11` §4.3 & §8.2):
/// - Proxies transparently to the live `KuKu Remote` GUI (`127.0.0.1:<.mcp_port>/mcp`) when reachable,
/// - Dynamically re-discovers `.mcp_port` + `.mcp_token` if the GUI launches later or restarts mid-session,
/// - Falls back to standalone headless `McpAdapterEngine` when the GUI is not running,
/// - Immediately terminates (`std::process::exit(1)`) on any corrupt JSON line (`SESSION_LOST`).
pub fn run_mcp_stdio_bridge(data_dir: &Path) {
    consume_ephemeral_cred_fd_once();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("unable to initialize tokio runtime for --mcp");

    let data_dir_buf = data_dir.to_path_buf();

    rt.block_on(async move {
        let mut http_builder = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(180))
            .timeout(Duration::from_secs(310));
        if let Ok(tls) = kuku_remote::rustls_http_client_config() {
            http_builder = http_builder.tls_backend_preconfigured(tls);
        }
        let http_client = http_builder.build().ok();
        let mut active_gui = if let Some(ref hc) = http_client {
            probe_live_gui_health(hc, &data_dir_buf).await
        } else {
            None
        };
        let mut last_gui_probe = Instant::now();
        let mut active_session_id: Option<String> = None;
        let mut fallback_engine: Option<Arc<McpAdapterEngine>> = None;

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

            // Fail-closed check: any malformed JSON line terminates immediately (`docs/11` §4.3)!
            let Ok(parsed_val) = serde_json::from_str::<Value>(trimmed) else {
                eprintln!("kuku-remote --mcp: fatal JSON parse error on stdin; failing closed (SESSION_LOST)");
                std::process::exit(1);
            };
            let is_notification = parsed_val.get("id").is_none();
            let req_id_for_err = parsed_val.get("id").cloned().unwrap_or(Value::Null);

            let write_fail_closed_err =
                |out: &mut std::io::Stdout, code: &str, msg: &str| {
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

            // Dynamic `.mcp_port` + `.mcp_token` re-discovery if GUI opened after `--mcp` started
            if active_gui.is_none()
                && let Some(ref hc) = http_client
                && last_gui_probe.elapsed() >= Duration::from_secs(2)
            {
                active_gui = probe_live_gui_health(hc, &data_dir_buf).await;
                last_gui_probe = Instant::now();
            }

            let mut handled_via_http = false;
            if let (Some(hc), Some((bound_port, token))) = (&http_client, active_gui.clone()) {
                let gui_url = format!("http://127.0.0.1:{bound_port}/mcp");
                let mut req = hc
                    .post(&gui_url)
                    .header("Host", format!("127.0.0.1:{bound_port}"))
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
                            // GUI closed or restarted on a new port -> re-probe once!
                            active_gui = probe_live_gui_health(hc, &data_dir_buf).await;
                            last_gui_probe = Instant::now();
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

            if !kuku_remote::vault::load_mcp_local_policy(&data_dir_buf).gateway_enabled {
                write_fail_closed_err(
                    &mut stdout,
                    "MCP_GATEWAY_DISABLED",
                    "local MCP gateway is disabled in KuKu Remote settings",
                );
                continue;
            }

            let eng = fallback_engine.get_or_insert_with(|| {
                let st = Arc::new(RemoteAppState::with_data_dir_headless_mcp(
                    data_dir_buf.clone(),
                ));
                McpAdapterEngine::new(Arc::new(TauriMcpBackendHost {
                    ctx: McpRuntimeContext::Headless(st),
                }))
            });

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
                    if let Ok(out) = serde_json::to_string(&rpc_err) {
                        let _ = writeln!(stdout, "{out}");
                        let _ = stdout.flush();
                    }
                }
            }
        }
    });
}

#[tauri::command]
pub fn get_mcp_gateway_status(state: State<'_, RemoteAppState>) -> RemoteMcpGatewayStatus {
    let port = state
        .mcp_http_port
        .load(std::sync::atomic::Ordering::SeqCst);
    let token = resolve_or_create_mcp_token(&state.data_dir);
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "kuku-remote".to_owned());
    let http_url = if port > 0 {
        format!("http://127.0.0.1:{port}/mcp")
    } else {
        format!("http://127.0.0.1:{DEFAULT_REMOTE_MCP_PORT}/mcp")
    };
    let stdio_cfg = json!({
        "mcpServers": {
            "kuku-remote": {
                "command": exe,
                "args": ["--mcp"]
            }
        }
    });
    let http_cfg = json!({
        "mcpServers": {
            "kuku-remote": {
                "url": http_url,
                "headers": {
                    "Authorization": format!("Bearer {token}")
                }
            }
        }
    });
    let allow_agent_operate = state
        .mcp_engine
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|e| e.ui_allow_agent_operate()))
        .unwrap_or(true);
    if !MCP_GATEWAY_POLICY_LOADED.load(std::sync::atomic::Ordering::SeqCst) {
        sync_mcp_gateway_enabled_from_disk(&state.data_dir);
    }
    let gateway_enabled = MCP_GATEWAY_ENABLED.load(std::sync::atomic::Ordering::SeqCst);
    RemoteMcpGatewayStatus {
        running: port > 0 && gateway_enabled,
        port,
        http_url,
        protocol_version: MCP_PROTOCOL_VERSION.to_owned(),
        tool_count: build_mcp_tool_definitions().len(),
        allow_agent_operate,
        stdio_config_json: serde_json::to_string_pretty(&stdio_cfg).unwrap_or_default(),
        http_config_json: serde_json::to_string_pretty(&http_cfg).unwrap_or_default(),
    }
}

pub(crate) fn filter_mcp_control_states_for_gateway(
    gateway_enabled: bool,
    states: Vec<Value>,
) -> Vec<Value> {
    if !gateway_enabled {
        return Vec::new();
    }
    states
}

#[tauri::command]
pub fn get_mcp_control_states(state: State<'_, RemoteAppState>) -> Vec<Value> {
    if !MCP_GATEWAY_POLICY_LOADED.load(std::sync::atomic::Ordering::SeqCst) {
        sync_mcp_gateway_enabled_from_disk(&state.data_dir);
    }
    let gateway_enabled = MCP_GATEWAY_ENABLED.load(std::sync::atomic::Ordering::SeqCst);
    let states = if let Ok(guard) = state.mcp_engine.lock()
        && let Some(ref eng) = *guard
    {
        eng.ui_list_control_states()
    } else {
        Vec::new()
    };
    filter_mcp_control_states_for_gateway(gateway_enabled, states)
}

#[tauri::command]
pub fn set_mcp_gateway_enabled(
    enabled: bool,
    state: State<'_, RemoteAppState>,
) -> RemoteMcpGatewayStatus {
    MCP_GATEWAY_ENABLED.store(enabled, std::sync::atomic::Ordering::SeqCst);
    MCP_GATEWAY_POLICY_LOADED.store(true, std::sync::atomic::Ordering::SeqCst);
    if !enabled
        && let Ok(guard) = state.mcp_engine.lock()
        && let Some(ref eng) = *guard
    {
        eng.ui_set_human_pause("__global__", false);
    }
    if !kuku_remote::portable::is_portable_mode() && !kuku_remote::portable::is_read_only_portable() {
        kuku_remote::vault::with_migrate_lock(&state.data_dir, || {
            let mut pol = kuku_remote::vault::load_mcp_local_policy(&state.data_dir);
            pol.gateway_enabled = enabled;
            let _ = kuku_remote::vault::save_mcp_local_policy(&state.data_dir, &pol);
        });
    }
    get_mcp_gateway_status(state)
}

#[tauri::command]
pub fn set_mcp_allow_operate(
    allow: bool,
    state: State<'_, RemoteAppState>,
) -> RemoteMcpGatewayStatus {
    if let Ok(guard) = state.mcp_engine.lock()
        && let Some(ref eng) = *guard {
            eng.ui_set_allow_agent_operate(allow);
        }
    get_mcp_gateway_status(state)
}

#[tauri::command]
pub fn set_mcp_human_pause(
    host_id: String,
    paused: bool,
    state: State<'_, RemoteAppState>,
) -> McpSessionTriad {
    if let Ok(guard) = state.mcp_engine.lock()
        && let Some(ref eng) = *guard {
            return eng.ui_set_human_pause(host_id.trim(), paused);
        }
    McpSessionTriad {
        paused,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_mcp_control_states_hides_entries_when_gateway_disabled() {
        let states = vec![json!({
            "host_id": "__global__",
            "mode": "view",
            "paused": true,
            "holder": "human",
            "epoch": 1,
        })];
        assert!(filter_mcp_control_states_for_gateway(false, states.clone()).is_empty());
        assert_eq!(
            filter_mcp_control_states_for_gateway(true, states).len(),
            1
        );
    }
}
