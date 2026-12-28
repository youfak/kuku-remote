//! Safe Loopback MCP Gateway & Control State Adapter for HarmonyOS (`docs/11` & `docs/12`).
//!
//! Exposes `RemoteMcpGatewayStatus` and `McpAdapterEngine` human-pause / operate-mode controls
//! matching `kuku-remote/src/api/remote.ts` (`get_mcp_gateway_status`, `set_mcp_gateway_enabled`,
//! `get_mcp_control_states`, `set_mcp_allow_operate`, `set_mcp_human_pause`, `get_mcp_audit_recent`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

#[cfg(feature = "cloud")]
use kuku_remote::{CloudClient, smart_connect_mesh_node};
use kuku_remote::{
    DEFAULT_REMOTE_MCP_PORT, KrpRemoteClient, MAX_MCP_CONCURRENT_SESSIONS, MCP_PROTOCOL_VERSION,
    McpAdapterEngine, McpBackendHost, McpSessionTriad, McpStructuredError,
    build_mcp_tool_definitions,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::OhosRemoteRuntime;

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

pub struct OhosMcpState {
    enabled: AtomicBool,
    engine: Arc<McpAdapterEngine>,
}

struct OhosMcpBackend {
    rt: Weak<OhosRemoteRuntime>,
    cached_files_dir: Option<PathBuf>,
}

impl OhosMcpBackend {
    fn try_data_dir(&self) -> Result<PathBuf, String> {
        self.rt
            .upgrade()
            .map(|r| r.current_files_dir())
            .or_else(|| self.cached_files_dir.clone())
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                "HarmonyOS runtime unavailable: private application files directory not initialized"
                    .to_owned()
            })
    }

    fn insert_client_bounded(
        rt: &OhosRemoteRuntime,
        cli: Arc<KrpRemoteClient>,
    ) -> Result<Arc<KrpRemoteClient>, McpStructuredError> {
        let mut map = rt.clients.lock().map_err(|_| {
            cli.disconnect();
            McpStructuredError::new("INTERNAL_ERROR", "HarmonyOS client table poisoned", false, false)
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

impl McpBackendHost for OhosMcpBackend {
    fn data_dir(&self) -> PathBuf {
        // Fail closed to empty PathBuf (never world-writable /tmp) when runtime is unavailable.
        self.try_data_dir().unwrap_or_default()
    }

    fn list_known_devices(&self) -> Vec<Value> {
        let Some(rt) = self.rt.upgrade() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Ok(map) = rt.clients.lock() {
            for cli in map.values() {
                if cli.is_connected() && seen.insert(cli.host_id.clone()) {
                    out.push(json!({
                        "host_id": cli.host_id,
                        "host_name": cli.current_host_name(),
                        "platform": cli.host_platform,
                        "connected": true,
                        "transport_kind": cli.active_transport_kind(),
                        "rtt_ms": cli.live_rtt_ms(),
                        "targets": cli.cached_targets(),
                    }));
                }
            }
        }
        if let Ok(bms) = rt.bookmarks.read() {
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
        out
    }

    fn get_connected_client(&self, host_id: &str) -> Option<Arc<KrpRemoteClient>> {
        let rt = self.rt.upgrade()?;
        rt.clients
            .lock()
            .ok()
            .and_then(|m| m.get(host_id).cloned())
            .filter(|c| c.is_connected())
    }

    fn list_connected_clients(&self) -> Vec<Arc<KrpRemoteClient>> {
        let Some(rt) = self.rt.upgrade() else {
            return Vec::new();
        };
        rt.clients
            .lock()
            .ok()
            .map(|m| m.values().filter(|c| c.is_connected()).cloned().collect())
            .unwrap_or_default()
    }

    fn open_trusted_ui_panel(&self, panel: &str, host_id: Option<&str>) -> Result<String, String> {
        if let Some(rt) = self.rt.upgrade() {
            let section = match panel {
                "permissions" => "settings",
                "terminal" => "terminal",
                _ => "devices",
            };
            rt.events
                .emit("mcp-request-panel", json!({ "panel": panel, "host_id": host_id }));
            rt.events.emit("navigate-main-section", json!(section));
            return Ok(format!(
                "Focused KuKu Remote HarmonyOS workspace on '{section}' section"
            ));
        }
        Err("HarmonyOS runtime unavailable".into())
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
            let rt = self.rt.upgrade().ok_or_else(|| {
                McpStructuredError::new("SESSION_LOST", "HarmonyOS runtime dropped", false, false)
            })?;
            if let Some(existing) = self.get_connected_client(&target_ref) {
                return Ok(existing);
            }
            let bm_opt = rt.bookmarks.read().ok().and_then(|bms| {
                bms.iter()
                    .find(|b| b.host_id == target_ref || b.addr == target_ref)
                    .cloned()
            });
            if let Some(ref bm) = bm_opt
                && let Some(existing) = self.get_connected_client(&bm.host_id)
            {
                return Ok(existing);
            }
            if let Ok(mut map) = rt.clients.lock() {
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
            let acc = rt.snapshot_account();
            let uid_opt = acc
                .lease
                .as_ref()
                .map(|l| l.user_id.clone())
                .or_else(|| acc.user_id.clone());
            let client_name = format!("{} (MCP)", rt.current_device_name());
            let os_tag = rt.os_platform_tag();

            if let Some(bm) = bm_opt {
                let cli = KrpRemoteClient::connect_with_account(
                    &bm.addr,
                    &client_name,
                    &os_tag,
                    bm.security_pin.clone(),
                    acc.access_token.clone(),
                    uid_opt,
                )
                .await
                .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                if let Some(ref pk) = bm.host_identity_pubkey_hex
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
                return Self::insert_client_bounded(&rt, cli);
            }

            #[cfg(feature = "cloud")]
            if let (Some(url), Some(tok)) = (acc.cloud_url.clone(), acc.access_token.clone()) {
                let cloud = CloudClient::new(&url);
                if let Ok(nodes) = cloud.list_nodes(&tok).await
                    && let Some(node) = nodes.into_iter().find(|n| n.device_id == target_ref)
                {
                    let mut saved_pin = rt.bookmarks.read().ok().and_then(|bms| {
                        bms.iter()
                            .find(|b| b.host_id == node.device_id)
                            .and_then(|b| b.security_pin.clone())
                    });
                    let pinned_pk = rt.bookmarks.read().ok().and_then(|bms| {
                        bms.iter()
                            .find(|b| b.host_id == node.device_id)
                            .and_then(|b| b.host_identity_pubkey_hex.clone())
                    });
                    let chosen_sh = rt.resolve_preferred_self_hosted_relay(None);
                    // Do NOT prematurely reject `node.requires_pin`: KRP 24h reconnect tickets,
                    // enrolled Ed25519 trusted_controllers, same-account trust, and saved PINs
                    // authenticate seamlessly inside `smart_connect_mesh_node`.
                    let connect_res = smart_connect_mesh_node(
                        Some(&cloud),
                        Some(&tok),
                        uid_opt.as_deref(),
                        &rt.current_device_id(),
                        &client_name,
                        &os_tag,
                        &node,
                        saved_pin.clone(),
                        chosen_sh.as_ref(),
                        None,
                    )
                    .await;
                    if let Some(ref mut p) = saved_pin {
                        kuku_remote::zeroize_string(p);
                    }
                    let (cli, _) = connect_res
                        .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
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
                    return Self::insert_client_bounded(&rt, cli);
                }
            }
            #[cfg(not(feature = "cloud"))]
            let _ = &uid_opt;

            Err(McpStructuredError::new(
                "CREDENTIAL_REQUIRED",
                format!("device '{target_ref}' is not paired"),
                false,
                false,
            ))
        })
    }

    fn disconnect_device(&self, host_id: &str) -> Result<(), String> {
        if let Some(rt) = self.rt.upgrade()
            && let Ok(mut map) = rt.clients.lock()
            && let Some(prev) = map.remove(host_id)
        {
            prev.disconnect();
        }
        Ok(())
    }
}

fn resolve_or_create_mcp_token(data_dir: &Path) -> Result<String, String> {
    if data_dir.as_os_str().is_empty() {
        return Err("HarmonyOS MCP data_dir is unavailable".into());
    }
    let token_path = data_dir.join(".mcp_token");
    if let Ok(existing) = std::fs::read_to_string(&token_path) {
        let trimmed = existing.trim();
        if trimmed.len() >= 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(trimmed.to_owned());
        }
    }
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    kuku_remote::vault::atomic_write_string(&token_path, &token)?;
    Ok(token)
}

impl OhosMcpState {
    pub fn new(rt: Weak<OhosRemoteRuntime>) -> Self {
        let cached_files_dir = rt
            .upgrade()
            .map(|r| r.current_files_dir())
            .filter(|p| !p.as_os_str().is_empty());
        let initial_enabled = cached_files_dir
            .as_deref()
            .map(|dir| kuku_remote::vault::load_mcp_local_policy(dir).gateway_enabled)
            .unwrap_or(false);
        let backend = Arc::new(OhosMcpBackend {
            rt,
            cached_files_dir,
        });
        Self {
            enabled: AtomicBool::new(initial_enabled),
            engine: McpAdapterEngine::new(backend),
        }
    }

    pub fn status(&self, data_dir: &Path) -> RemoteMcpGatewayStatus {
        let http_url = format!("http://127.0.0.1:{DEFAULT_REMOTE_MCP_PORT}/mcp");
        let (stdio_config_json, http_config_json) = match resolve_or_create_mcp_token(data_dir) {
            Ok(token) => {
                let stdio_cfg = json!({
                    "mcpServers": {
                        "kuku-remote": {
                            "command": "kuku-remote",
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
                (
                    serde_json::to_string_pretty(&stdio_cfg).unwrap_or_default(),
                    serde_json::to_string_pretty(&http_cfg).unwrap_or_default(),
                )
            }
            Err(_) => (String::new(), String::new()),
        };
        RemoteMcpGatewayStatus {
            running: false,
            port: 0,
            http_url,
            protocol_version: MCP_PROTOCOL_VERSION.to_owned(),
            tool_count: build_mcp_tool_definitions().len(),
            allow_agent_operate: self.engine.ui_allow_agent_operate(),
            stdio_config_json,
            http_config_json,
        }
    }

    pub fn set_enabled(&self, enabled: bool, data_dir: &Path) -> RemoteMcpGatewayStatus {
        self.enabled.store(enabled, Ordering::SeqCst);
        if !data_dir.as_os_str().is_empty() {
            kuku_remote::vault::with_migrate_lock(data_dir, || {
                let mut pol = kuku_remote::vault::load_mcp_local_policy(data_dir);
                pol.gateway_enabled = enabled;
                let _ = kuku_remote::vault::save_mcp_local_policy(data_dir, &pol);
            });
        }
        self.status(data_dir)
    }

    pub fn set_allow_operate(&self, allow: bool, data_dir: &Path) -> RemoteMcpGatewayStatus {
        self.engine.ui_set_allow_agent_operate(allow);
        self.status(data_dir)
    }

    pub fn control_states(&self) -> Vec<Value> {
        self.engine.ui_list_control_states()
    }

    pub fn set_human_pause(&self, host_id: &str, paused: bool) -> McpSessionTriad {
        self.engine.ui_set_human_pause(host_id.trim(), paused)
    }
}

pub fn read_mcp_audit_recent(data_dir: &Path, limit: usize) -> Vec<Value> {
    kuku_remote::vault::read_mcp_audit_tail(data_dir, limit)
}
