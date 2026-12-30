//! Zero-Tauri cross-platform `KuKu Remote` data directory resolution & ChaCha20-Poly1305 AEAD
//! bookmark/PIN vault (`docs/11` §9.2–9.3), shared identically between the desktop/mobile GUI
//! (`kuku-remote-app`) and the official `kuku` CLI (`kuku-cli`).

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::{
    is_sealed_secret_at_rest, open_secret_at_rest, seal_secret_at_rest, zeroize_bytes,
    zeroize_string,
};

/// RAII wrapper around a fixed-size sensitive byte array that zeroizes on `Drop`.
#[derive(Clone)]
pub struct ZeroizingBytes<const N: usize>([u8; N]);

impl<const N: usize> ZeroizingBytes<N> {
    pub fn new(bytes: [u8; N]) -> Self {
        Self(bytes)
    }

    pub fn zeroed() -> Self {
        Self([0u8; N])
    }

    /// Transfers ownership of the inner array while zeroizing the wrapper buffer.
    pub fn into_inner(mut self) -> [u8; N] {
        let out = self.0;
        zeroize_bytes(&mut self.0);
        std::mem::forget(self);
        out
    }
}

impl<const N: usize> Default for ZeroizingBytes<N> {
    fn default() -> Self {
        Self::zeroed()
    }
}

impl<const N: usize> std::ops::Deref for ZeroizingBytes<N> {
    type Target = [u8; N];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<const N: usize> std::ops::DerefMut for ZeroizingBytes<N> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<const N: usize> AsRef<[u8]> for ZeroizingBytes<N> {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl<const N: usize> AsMut<[u8]> for ZeroizingBytes<N> {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

impl<const N: usize> From<[u8; N]> for ZeroizingBytes<N> {
    fn from(bytes: [u8; N]) -> Self {
        Self(bytes)
    }
}

impl<const N: usize> Drop for ZeroizingBytes<N> {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
    }
}

impl<const N: usize> std::fmt::Debug for ZeroizingBytes<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ZeroizingBytes<{N}>([REDACTED])")
    }
}

/// RAII wrapper around a `Vec<u8>` that zeroizes its contents and spare capacity on `Drop`.
#[derive(Clone, Default)]
pub struct ZeroizingVec(Vec<u8>);

impl ZeroizingVec {
    pub fn new(vec: Vec<u8>) -> Self {
        Self(vec)
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self(Vec::with_capacity(cap))
    }

    /// Transfers ownership of the inner `Vec<u8>` without zeroizing it.
    pub fn into_inner(mut self) -> Vec<u8> {
        let out = std::mem::take(&mut self.0);
        std::mem::forget(self);
        out
    }
}

impl std::ops::Deref for ZeroizingVec {
    type Target = Vec<u8>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ZeroizingVec {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl AsRef<[u8]> for ZeroizingVec {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl AsMut<[u8]> for ZeroizingVec {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

impl From<Vec<u8>> for ZeroizingVec {
    fn from(vec: Vec<u8>) -> Self {
        Self(vec)
    }
}

impl Drop for ZeroizingVec {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        zeroize_bytes(&mut self.0);
        self.0.zeroize();
    }
}

impl std::fmt::Debug for ZeroizingVec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ZeroizingVec([REDACTED; {}])", self.0.len())
    }
}

/// RAII wrapper around a `String` that zeroizes its contents on `Drop`.
#[derive(Clone, Default)]
pub struct ZeroizingString(String);

impl ZeroizingString {
    pub fn new(s: String) -> Self {
        Self(s)
    }

    pub fn into_inner(mut self) -> String {
        let out = std::mem::take(&mut self.0);
        std::mem::forget(self);
        out
    }
}

impl std::ops::Deref for ZeroizingString {
    type Target = String;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ZeroizingString {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl AsRef<str> for ZeroizingString {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<String> for ZeroizingString {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl Drop for ZeroizingString {
    fn drop(&mut self) {
        zeroize_string(&mut self.0);
    }
}

impl std::fmt::Debug for ZeroizingString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ZeroizingString([REDACTED; {}])", self.0.len())
    }
}

const MASTER_KEY_FILE: &str = ".host_pin_master.key";
const MIGRATE_LOCK_FILE: &str = ".migrate.lock";
const MCP_POLICY_FILE: &str = "mcp_policy.json";
const NETWORK_PROXY_FILE: &str = "network_proxy.json";

fn default_policy_true() -> bool {
    true
}

/// Machine-local MCP gateway & human emergency-pause policy persisted at `<data_dir>/mcp_policy.json` (`0600`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedMcpLocalPolicy {
    #[serde(default = "default_policy_true")]
    pub gateway_enabled: bool,
    #[serde(default = "default_policy_true")]
    pub allow_agent_operate: bool,
    #[serde(default)]
    pub global_paused: bool,
}

impl Default for PersistedMcpLocalPolicy {
    fn default() -> Self {
        Self {
            gateway_enabled: true,
            allow_agent_operate: true,
            global_paused: false,
        }
    }
}

/// Loads `<data_dir>/mcp_policy.json`, falling back to safe defaults when absent or unreadable.
pub fn load_mcp_local_policy(data_dir: &Path) -> PersistedMcpLocalPolicy {
    if data_dir.as_os_str().is_empty() {
        return PersistedMcpLocalPolicy::default();
    }
    fs::read_to_string(data_dir.join(MCP_POLICY_FILE))
        .ok()
        .and_then(|s| serde_json::from_str::<PersistedMcpLocalPolicy>(&s).ok())
        .unwrap_or_default()
}

/// Atomically persists `<data_dir>/mcp_policy.json` with `0600` owner-only permissions.
pub fn save_mcp_local_policy(
    data_dir: &Path,
    policy: &PersistedMcpLocalPolicy,
) -> Result<(), String> {
    if data_dir.as_os_str().is_empty() {
        return Err("MCP policy data_dir is unavailable".into());
    }
    let json = serde_json::to_string_pretty(policy)
        .map_err(|e| format!("failed to serialize mcp_policy.json: {e}"))?;
    atomic_write_string(&data_dir.join(MCP_POLICY_FILE), &json)
}

/// Reads at most the trailing `128 KiB` of `<data_dir>/mcp_audit.jsonl` via `SeekFrom::End`
/// and returns up to `limit` (`1..=200`) most-recent JSON records in reverse chronological order.
pub fn read_mcp_audit_tail(data_dir: &Path, limit: usize) -> Vec<serde_json::Value> {
    if data_dir.as_os_str().is_empty() {
        return Vec::new();
    }
    let max_lines = limit.clamp(1, 200);
    let path = data_dir.join("mcp_audit.jsonl");
    let Ok(mut file) = fs::File::open(&path) else {
        return Vec::new();
    };
    let Ok(file_len) = file.metadata().map(|m| m.len()) else {
        return Vec::new();
    };
    if file_len == 0 {
        return Vec::new();
    }
    const MAX_TAIL_BYTES: u64 = 128 * 1024;
    let seeked_mid_file = file_len > MAX_TAIL_BYTES;
    if seeked_mid_file {
        let offset = file_len - MAX_TAIL_BYTES;
        if file.seek(SeekFrom::End(-(MAX_TAIL_BYTES as i64))).is_err()
            && file.seek(SeekFrom::Start(offset)).is_err()
        {
            return Vec::new();
        }
    }
    let mut buf = Vec::with_capacity(file_len.min(MAX_TAIL_BYTES) as usize);
    if (&mut file).take(MAX_TAIL_BYTES).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let slice = if seeked_mid_file {
        match buf.iter().position(|&b| b == b'\n') {
            Some(pos) => &buf[pos + 1..],
            None => return Vec::new(),
        }
    } else {
        &buf[..]
    };
    let raw = String::from_utf8_lossy(slice);
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..]
        .iter()
        .rev()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .unwrap_or_else(|_| serde_json::json!({ "raw": line }))
        })
        .collect()
}

/// Network scope classification for a [`SavedHostEndpoint`] stored on a [`SavedHostBookmark`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedHostEndpointScope {
    LocalLan,
    OverlayMesh,
    Custom,
}

/// Individual reachable endpoint saved on a [`SavedHostBookmark`] for multi-path direct dialing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedHostEndpoint {
    pub addr: String,
    pub scope: SavedHostEndpointScope,
    #[serde(default)]
    pub last_ok_ms: u64,
}

/// Saved host connection bookmark stored in `<remote_data_dir>/hosts.json` with AEAD-sealed PIN.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedHostBookmark {
    pub host_id: String,
    pub host_name: String,
    pub addr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_identity_pubkey_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_code: Option<String>,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<SavedHostEndpoint>,
}

/// Extracts a literal [`std::net::IpAddr`] from an endpoint string (`"192.168.1.5:17582"`,
/// `"udp://100.64.1.2:17582"`, `"[fd7a:115c::1]:17582"`, `"[fe80::1%en0]:17582"`, or bare IP).
pub fn parse_endpoint_ip(raw: &str) -> Option<std::net::IpAddr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("peer:")
        || lower.contains("/v1/relay")
        || lower.contains("/v1/self-relay")
    {
        return None;
    }
    let without_scheme = if lower.starts_with("wss://")
        || lower.starts_with("udp://")
        || lower.starts_with("tcp://")
    {
        &trimmed[6..]
    } else if lower.starts_with("ws://") {
        &trimmed[5..]
    } else if lower.starts_with("https://") {
        &trimmed[8..]
    } else if lower.starts_with("http://") {
        &trimmed[7..]
    } else {
        trimmed
    };
    let authority = without_scheme
        .split(['/', '?'])
        .next()
        .unwrap_or(without_scheme)
        .trim();
    if authority.is_empty() {
        return None;
    }
    if let Ok(sa) = authority.parse::<std::net::SocketAddr>() {
        return Some(sa.ip().to_canonical());
    }
    if let Ok(ip) = authority.parse::<std::net::IpAddr>() {
        return Some(ip.to_canonical());
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        let port_ok = after.is_empty()
            || after
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok());
        if !port_ok {
            return None;
        }
        let ip_part = inside.split('%').next().unwrap_or(inside);
        return ip_part
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(std::net::IpAddr::V6);
    }
    if let Some((ip_part, _zone)) = authority.split_once('%')
        && let Ok(v6) = ip_part.parse::<std::net::Ipv6Addr>()
    {
        return Some(std::net::IpAddr::V6(v6));
    }
    if let Some((host_part, port_part)) = authority.rsplit_once(':')
        && !port_part.is_empty()
        && port_part.parse::<u16>().is_ok()
        && let Ok(v4) = host_part.parse::<std::net::Ipv4Addr>()
    {
        return Some(std::net::IpAddr::V4(v4));
    }
    None
}

/// Returns `true` when `ip` belongs to a virtual overlay mesh network (`100.64.0.0/10`,
/// Tailscale `fd7a:115c::/32`, Radmin `26.0.0.0/8`, or an active local virtual-only NIC subnet).
pub fn is_overlay_ip(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => {
            crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
                || v4.octets()[0] == 26
                || (crate::discovery::find_local_virtual_nic_bind_v4(v4).is_some()
                    && crate::discovery::find_local_physical_lan_bind_v4(v4).is_none())
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c
        }
    }
}

/// Returns `true` when an endpoint descriptor resolves to a virtual overlay mesh IP.
pub fn is_overlay_peer_desc(desc: &str) -> bool {
    parse_endpoint_ip(desc).is_some_and(is_overlay_ip)
}

/// Classifies an endpoint address string into [`SavedHostEndpointScope`].
pub fn classify_endpoint_scope(addr: &str) -> SavedHostEndpointScope {
    let Some(ip) = parse_endpoint_ip(addr) else {
        return SavedHostEndpointScope::Custom;
    };
    if is_overlay_ip(ip) {
        return SavedHostEndpointScope::OverlayMesh;
    }
    let is_local_lan = match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            !(o[0] == 198 && (o[1] == 18 || o[1] == 19))
                && (v4.is_loopback() || v4.is_private() || v4.is_link_local())
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            let is_fakeip = s[0] == 0xfdfe && s[1] == 0xdcba;
            let is_ula = (s[0] & 0xfe00) == 0xfc00;
            let is_link_local = (s[0] & 0xffc0) == 0xfe80;
            !is_fakeip && (v6.is_loopback() || is_ula || is_link_local)
        }
    };
    if is_local_lan {
        SavedHostEndpointScope::LocalLan
    } else {
        SavedHostEndpointScope::Custom
    }
}

pub fn normalize_direct_endpoint_candidate(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("peer:")
        || lower.starts_with("ws://")
        || lower.starts_with("wss://")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.contains("://") && !(lower.starts_with("udp://") || lower.starts_with("tcp://"))
        || lower.contains("/v1/relay")
        || lower.contains("/v1/self-relay")
    {
        return None;
    }
    let is_udp = lower.starts_with("udp://");
    let stripped = if is_udp || lower.starts_with("tcp://") {
        trimmed[6..].trim()
    } else {
        trimmed
    };
    if stripped.is_empty()
        || stripped.contains('/')
        || stripped.contains('?')
        || stripped.contains('#')
    {
        return None;
    }
    // S06: Never strip `udp://` from a public WAN / Custom-scope UDP address OR an ephemeral
    // non-default UDP port (e.g. HostUdpMux fallback `bind(0)` port `:59664`) and persist it as
    // a bare TCP endpoint in `SavedHostBookmark.endpoints`.
    if is_udp {
        if classify_endpoint_scope(stripped) == SavedHostEndpointScope::Custom {
            return None;
        }
        if let Ok(sa) = stripped.parse::<std::net::SocketAddr>()
            && sa.port() != kuku_proto::DEFAULT_KRP_PORT
        {
            return None;
        }
    }
    if let Ok(sa) = stripped.parse::<std::net::SocketAddr>() {
        if sa.port() == 0 {
            return None;
        }
        return Some(sa.to_string());
    }
    let unbracketed = if stripped.starts_with('[') && stripped.ends_with(']') && stripped.len() >= 2 {
        &stripped[1..stripped.len() - 1]
    } else {
        stripped
    };
    if let Ok(ip) = unbracketed.parse::<std::net::IpAddr>() {
        return Some(std::net::SocketAddr::new(ip, kuku_proto::DEFAULT_KRP_PORT).to_string());
    }
    if stripped.starts_with('[') || stripped.ends_with(']') {
        return None;
    }
    let (host, port) = if let Some((h, p_str)) = stripped.rsplit_once(':') {
        let Ok(p) = p_str.parse::<u16>() else {
            return None;
        };
        if p == 0 {
            return None;
        }
        (h, p)
    } else {
        (stripped, kuku_proto::DEFAULT_KRP_PORT)
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains(':')
        || !host
            .bytes()
            .any(|b| b.is_ascii_alphanumeric())
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
    {
        return None;
    }
    if host
        .split('.')
        .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()))
    {
        // All-numeric dotted strings must parse as valid IPv4.
        return None;
    }
    Some(format!("{}:{port}", host.to_ascii_lowercase()))
}

/// Merges `existing`, `primary_addr`, and `extra_addrs` with case-insensitive deduplication,
/// preserving both `LocalLan` and `OverlayMesh` endpoints, updating `last_ok_ms` for `primary_addr`,
/// and capping the resulting list at 12 entries.
pub fn merge_bookmark_endpoints(
    existing: &[SavedHostEndpoint],
    primary_addr: &str,
    extra_addrs: &[String],
    now_ms: u64,
) -> Vec<SavedHostEndpoint> {
    const MAX_BOOKMARK_ENDPOINTS: usize = 12;

    let mut out: Vec<SavedHostEndpoint> = Vec::with_capacity(existing.len() + extra_addrs.len() + 1);
    let mut upsert = |raw: &str, existing_last_ok: u64, is_primary: bool| {
        let Some(clean) = normalize_direct_endpoint_candidate(raw) else {
            return;
        };
        let scope = classify_endpoint_scope(&clean);
        if let Some(found) = out.iter_mut().find(|e| e.addr.eq_ignore_ascii_case(&clean)) {
            found.scope = scope;
            if is_primary {
                found.last_ok_ms = found.last_ok_ms.max(now_ms);
            } else if existing_last_ok > found.last_ok_ms {
                found.last_ok_ms = existing_last_ok;
            }
        } else {
            out.push(SavedHostEndpoint {
                addr: clean,
                scope,
                last_ok_ms: if is_primary {
                    existing_last_ok.max(now_ms)
                } else {
                    existing_last_ok
                },
            });
        }
    };

    for ep in existing {
        upsert(&ep.addr, ep.last_ok_ms, false);
    }
    let primary_norm = normalize_direct_endpoint_candidate(primary_addr);
    if let Some(ref p) = primary_norm {
        upsert(p, now_ms, true);
    }
    for extra in extra_addrs {
        upsert(extra, 0, false);
    }

    if out.len() <= MAX_BOOKMARK_ENDPOINTS {
        return out;
    }

    // Preserve primary, most-recently-verified endpoints, and diversity across LocalLan & OverlayMesh.
    let mut selected: Vec<SavedHostEndpoint> = Vec::with_capacity(MAX_BOOKMARK_ENDPOINTS);
    let mut used = vec![false; out.len()];

    fn take_idx(
        idx: usize,
        out: &[SavedHostEndpoint],
        used: &mut [bool],
        selected: &mut Vec<SavedHostEndpoint>,
    ) {
        if !used[idx] && selected.len() < MAX_BOOKMARK_ENDPOINTS {
            used[idx] = true;
            selected.push(out[idx].clone());
        }
    }

    if let Some(ref p) = primary_norm
        && let Some(idx) = out.iter().position(|e| e.addr.eq_ignore_ascii_case(p))
    {
        take_idx(idx, &out, &mut used, &mut selected);
    }

    // Reserve at least 1 best candidate per present scope BEFORE verified filling so
    // 12 older verified LocalLan entries cannot starve a newly learned OverlayMesh endpoint.
    for target_scope in [
        SavedHostEndpointScope::LocalLan,
        SavedHostEndpointScope::OverlayMesh,
    ] {
        if selected.iter().any(|e| e.scope == target_scope) {
            continue;
        }
        if let Some(best_idx) = (0..out.len())
            .filter(|&i| !used[i] && out[i].scope == target_scope)
            .max_by_key(|&i| (out[i].last_ok_ms > 0, out[i].last_ok_ms))
        {
            take_idx(best_idx, &out, &mut used, &mut selected);
        }
    }

    // Keep verified endpoints sorted by newest `last_ok_ms` first.
    let mut verified_indices: Vec<usize> = (0..out.len())
        .filter(|&i| !used[i] && out[i].last_ok_ms > 0)
        .collect();
    verified_indices.sort_by(|&a, &b| out[b].last_ok_ms.cmp(&out[a].last_ok_ms));
    for idx in verified_indices {
        take_idx(idx, &out, &mut used, &mut selected);
    }

    // Ensure up to 4 LocalLan and up to 4 OverlayMesh candidates remain when capping.
    for target_scope in [
        SavedHostEndpointScope::LocalLan,
        SavedHostEndpointScope::OverlayMesh,
    ] {
        let mut kept = selected
            .iter()
            .filter(|e| e.scope == target_scope)
            .count();
        for (idx, item) in out.iter().enumerate() {
            if kept >= 4 || selected.len() >= MAX_BOOKMARK_ENDPOINTS {
                break;
            }
            if !used[idx] && item.scope == target_scope {
                take_idx(idx, &out, &mut used, &mut selected);
                kept += 1;
            }
        }
    }

    for idx in 0..out.len() {
        if selected.len() >= MAX_BOOKMARK_ENDPOINTS {
            break;
        }
        take_idx(idx, &out, &mut used, &mut selected);
    }

    selected
}

/// Returns `true` when `raw` is a legacy `udp://` endpoint that violates S06 (public WAN /
/// `Custom` scope OR ephemeral non-default UDP port such as `:59664`). Bare TCP endpoints
/// (including user-configured public port-forwards) always return `false`.
fn is_legacy_invalid_udp_bookmark_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.len() < 6 || !trimmed[..6].eq_ignore_ascii_case("udp://") {
        return false;
    }
    let stripped = trimmed[6..].trim();
    if classify_endpoint_scope(stripped) == SavedHostEndpointScope::Custom {
        return true;
    }
    stripped
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|sa| sa.port() != kuku_proto::DEFAULT_KRP_PORT)
}

/// Prunes legacy S06-rejected `udp://` ephemeral/public endpoints persisted in older `hosts.json`
/// files while conservatively preserving all user-configured bare TCP endpoints (including custom
/// public port-forwards). Returns `true` if `bm` was modified.
pub fn prune_legacy_udp_bookmark_endpoints(bm: &mut SavedHostBookmark) -> bool {
    let before_len = bm.endpoints.len();
    bm.endpoints
        .retain(|ep| !is_legacy_invalid_udp_bookmark_endpoint(&ep.addr));
    let mut changed = bm.endpoints.len() != before_len;
    if is_legacy_invalid_udp_bookmark_endpoint(&bm.addr)
        && let Some(replacement) = bm.endpoints.first().map(|ep| ep.addr.clone())
    {
        bm.addr = replacement;
        changed = true;
    }
    changed
}

/// Normalizes `bm.peer_code` when present, or backfills it deterministically from `bm.host_id`
/// whenever `host_id` is a persistent device ID (not empty and not `"direct-*"` / `"peer-*"`).
pub fn backfill_saved_host_bookmark_peer_code(bm: &mut SavedHostBookmark) {
    if let Some(raw) = bm.peer_code.as_deref() {
        let clean = kuku_proto::normalize_peer_code(raw);
        if !clean.is_empty() {
            bm.peer_code = Some(clean);
            return;
        }
        bm.peer_code = None;
    }
    let hid = bm.host_id.trim();
    if !hid.is_empty() && !hid.starts_with("direct-") && !hid.starts_with("peer-") {
        let derived = kuku_proto::derive_peer_code(hid);
        if !derived.is_empty() {
            bm.peer_code = Some(derived);
        }
    }
}

/// Resolves the canonical `KuKu Remote` local data directory across macOS, Windows, and Linux,
/// honoring USB Portable Mode discovery (`docs/22` §3.1) before standard OS directories.
pub fn resolve_remote_data_dir() -> PathBuf {
    crate::portable::resolve_remote_data_dir()
}

/// Best-effort page-locking for sensitive RAM buffers (`VMK`, `SyncDEK`, `access_token`).
pub fn mlock_bytes(buf: &[u8]) {
    if buf.is_empty() {
        return;
    }
    #[cfg(unix)]
    unsafe {
        let _ = libc::mlock(buf.as_ptr().cast::<libc::c_void>(), buf.len());
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualLock(lp_address: *const std::ffi::c_void, dw_size: usize) -> i32;
        }
        unsafe {
            let _ = VirtualLock(buf.as_ptr().cast::<std::ffi::c_void>(), buf.len());
        }
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = buf;
    }
}

/// Releases a prior best-effort page lock before dropping/zeroizing.
pub fn munlock_bytes(buf: &[u8]) {
    if buf.is_empty() {
        return;
    }
    #[cfg(unix)]
    unsafe {
        let _ = libc::munlock(buf.as_ptr().cast::<libc::c_void>(), buf.len());
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualUnlock(lp_address: *const std::ffi::c_void, dw_size: usize) -> i32;
        }
        unsafe {
            let _ = VirtualUnlock(buf.as_ptr().cast::<std::ffi::c_void>(), buf.len());
        }
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = buf;
    }
}

fn master_key_path(data_dir: &Path) -> PathBuf {
    data_dir.join(MASTER_KEY_FILE)
}

#[cfg(unix)]
fn set_owner_only_perms(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_owner_only_perms(_path: &Path) {}

/// Writes `bytes` atomically to `path` via a sibling temp file + rename, applying `0600` on Unix.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if crate::portable::is_read_only_portable() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create parent directory {}: {e}", parent.display()))?;
    }
    let tmp_name = format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("kuku_vault"),
        std::process::id(),
        rand::rng().next_u64()
    );
    let tmp_path = path.with_file_name(tmp_name);

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|e| format!("failed to create temp file {}: {e}", tmp_path.display()))?
    };

    #[cfg(not(unix))]
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| format!("failed to create temp file {}: {e}", tmp_path.display()))?;

    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("failed to write temp file {}: {e}", tmp_path.display()));
    }
    drop(file);
    set_owner_only_perms(&tmp_path);

    let backoffs_ms = [15u64, 30, 60];
    let mut last_err = String::new();
    for delay_ms in backoffs_ms {
        match fs::rename(&tmp_path, path) {
            Ok(()) => {
                set_owner_only_perms(path);
                return Ok(());
            }
            Err(e) => {
                last_err = e.to_string();
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err(format!("failed to replace {}: {last_err}", path.display()))
}

/// Writes UTF-8 JSON/text atomically to `path`.
pub fn atomic_write_string(path: &Path, content: &str) -> Result<(), String> {
    atomic_write_bytes(path, content.as_bytes())
}

fn try_read_existing_master_key(path: &Path) -> Option<[u8; 32]> {
    let mut raw = fs::read(path).ok()?;
    if raw.len() == 32 {
        let mut key = [0u8; 32];
        key.copy_from_slice(&raw);
        zeroize_bytes(&mut raw);
        set_owner_only_perms(path);
        return Some(key);
    }
    let parsed = if let Ok(text) = std::str::from_utf8(&raw)
        && let Ok(mut decoded) = kuku_proto::hex_decode_vec(text.trim())
    {
        let key_opt = if decoded.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&decoded);
            set_owner_only_perms(path);
            Some(key)
        } else {
            None
        };
        zeroize_bytes(&mut decoded);
        key_opt
    } else {
        None
    };
    zeroize_bytes(&mut raw);
    parsed
}

/// Loads `<data_dir>/.host_pin_master.key` or creates a fresh 32-byte key with `0600` permissions,
/// serialized under `.migrate.lock` with a re-read check so concurrent processes never clobber it.
pub fn load_or_create_master_key(data_dir: &Path) -> Result<[u8; 32], String> {
    if crate::portable::is_portable_mode() {
        return Err("Portable mode forbids .host_pin_master.key".into());
    }
    let _ = fs::create_dir_all(data_dir);
    let path = master_key_path(data_dir);
    if let Some(key) = try_read_existing_master_key(&path) {
        return Ok(key);
    }

    with_migrate_lock(data_dir, || {
        if let Some(key) = try_read_existing_master_key(&path) {
            return Ok(key);
        }
        let mut key = ZeroizingBytes::<32>::zeroed();
        rand::rng().fill_bytes(&mut *key);
        atomic_write_bytes(&path, key.as_ref())?;
        Ok(key.into_inner())
    })
}

/// Seals `pin` into `"enc:v1:<hex_nonce>:<hex_ct>"` using the machine-local master key.
pub fn seal_pin(data_dir: &Path, pin: &str) -> Result<String, String> {
    let trimmed = pin.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if is_sealed_secret_at_rest(trimmed) {
        return Ok(trimmed.to_owned());
    }
    let mut key = load_or_create_master_key(data_dir)?;
    let res = seal_secret_at_rest(&key, trimmed);
    zeroize_bytes(&mut key);
    res
}

/// Opens a stored PIN value. Returns `(plaintext, was_cleartext)`.
pub fn open_pin(data_dir: &Path, stored: &str) -> Result<(String, bool), String> {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return Ok((String::new(), false));
    }
    if !is_sealed_secret_at_rest(trimmed) {
        return Ok((trimmed.to_owned(), true));
    }
    let mut key = load_or_create_master_key(data_dir)?;
    let res = open_secret_at_rest(&key, trimmed);
    zeroize_bytes(&mut key);
    res.map(|plain| (plain, false))
}

struct MigrateLockGuard {
    path: PathBuf,
}

impl Drop for MigrateLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(unix)]
fn is_unix_lock_pid_dead(lock_path: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(lock_path) else {
        return false;
    };
    let Some(pid_str) = raw.lines().find_map(|l| l.trim().strip_prefix("pid=")) else {
        return false;
    };
    let Ok(pid) = pid_str.trim().parse::<libc::pid_t>() else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return false;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Runs `f` while holding `<data_dir>/.migrate.lock` (stale locks from dead PIDs or older than 30s are cleared).
pub fn with_migrate_lock<F, R>(data_dir: &Path, f: F) -> R
where
    F: FnOnce() -> R,
{
    if crate::portable::is_read_only_portable() {
        return f();
    }
    let _ = fs::create_dir_all(data_dir);
    let lock_path = data_dir.join(MIGRATE_LOCK_FILE);
    let mut guard: Option<MigrateLockGuard> = None;

    for attempt in 0..20 {
        #[cfg(unix)]
        let open_res = {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&lock_path)
        };
        #[cfg(not(unix))]
        let open_res = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path);

        match open_res {
            Ok(mut f_lock) => {
                let _ = writeln!(f_lock, "pid={}", std::process::id());
                set_owner_only_perms(&lock_path);
                guard = Some(MigrateLockGuard {
                    path: lock_path.clone(),
                });
                break;
            }
            Err(_) => {
                #[cfg(unix)]
                if is_unix_lock_pid_dead(&lock_path) {
                    let _ = fs::remove_file(&lock_path);
                    continue;
                }
                if let Ok(meta) = fs::metadata(&lock_path)
                    && let Ok(modified) = meta.modified()
                    && SystemTime::now()
                        .duration_since(modified)
                        .unwrap_or_default()
                        > Duration::from_secs(30)
                {
                    let _ = fs::remove_file(&lock_path);
                    continue;
                }
                if attempt < 19 {
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
        }
    }

    let result = f();
    drop(guard);
    result
}

/// Loads and unseals `<data_dir>/hosts.json`, migrating any legacy cleartext PINs atomically.
pub fn load_saved_host_bookmarks(data_dir: &Path) -> Vec<SavedHostBookmark> {
    let mut list: Vec<SavedHostBookmark> = fs::read_to_string(data_dir.join("hosts.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut needs_migration = false;
    for bm in &mut list {
        backfill_saved_host_bookmark_peer_code(bm);
        if prune_legacy_udp_bookmark_endpoints(bm) {
            needs_migration = true;
        }
        if let Some(raw_pin) = bm.security_pin.as_deref() {
            let trimmed = raw_pin.trim();
            if trimmed.is_empty() {
                bm.security_pin = None;
                continue;
            }
            match open_pin(data_dir, trimmed) {
                Ok((plain, was_cleartext)) => {
                    if was_cleartext {
                        needs_migration = true;
                    }
                    bm.security_pin = if plain.is_empty() { None } else { Some(plain) };
                }
                Err(err) => {
                    tracing::warn!(
                        host_id = %bm.host_id,
                        error = %err,
                        "failed to decrypt saved host PIN; clearing unreadable entry"
                    );
                    bm.security_pin = None;
                }
            }
        }
    }
    if needs_migration {
        let snapshot = list.clone();
        with_migrate_lock(data_dir, || {
            let _ = save_saved_host_bookmarks(data_dir, &snapshot);
        });
    }
    list
}

/// Seals all non-empty PINs and writes `<data_dir>/hosts.json` atomically.
/// Fails closed if sealing any PIN fails, never persisting cleartext `security_pin`.
pub fn save_saved_host_bookmarks(data_dir: &Path, list: &[SavedHostBookmark]) -> Result<(), String> {
    let mut sealed_list = Vec::with_capacity(list.len());
    for bm in list {
        let mut copy = bm.clone();
        backfill_saved_host_bookmark_peer_code(&mut copy);
        if let Some(raw_pin) = copy.security_pin.as_deref() {
            let trimmed = raw_pin.trim();
            if trimmed.is_empty() {
                copy.security_pin = None;
            } else {
                let sealed = seal_pin(data_dir, trimmed)?;
                copy.security_pin = Some(sealed);
            }
        }
        sealed_list.push(copy);
    }
    let json = serde_json::to_string_pretty(&sealed_list)
        .map_err(|e| format!("failed to serialize hosts.json: {e}"))?;
    atomic_write_string(&data_dir.join("hosts.json"), &json)
}

/// Loads `<data_dir>/network_proxy.json`, transparently unsealing any AEAD-protected
/// `customUrl` in memory (and auto-migrating plaintext entries on disk).
pub fn load_network_proxy_settings(
    data_dir: &Path,
) -> crate::system_proxy::NetworkProxySettings {
    if data_dir.as_os_str().is_empty() {
        return crate::system_proxy::NetworkProxySettings::default();
    }
    let Ok(raw) = fs::read_to_string(data_dir.join(NETWORK_PROXY_FILE)) else {
        return crate::system_proxy::NetworkProxySettings::default();
    };
    let Ok(mut parsed) =
        serde_json::from_str::<crate::system_proxy::NetworkProxySettings>(&raw)
    else {
        return crate::system_proxy::NetworkProxySettings::default();
    };

    let trimmed = parsed.custom_url.trim().to_owned();
    if trimmed.is_empty() {
        parsed.custom_url.clear();
        return parsed;
    }

    match open_pin(data_dir, &trimmed) {
        Ok((plain, was_cleartext)) => {
            parsed.custom_url = plain;
            if was_cleartext {
                let snapshot = parsed.clone();
                with_migrate_lock(data_dir, || {
                    let _ = save_network_proxy_settings(data_dir, &snapshot);
                });
            }
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                "failed to decrypt saved custom network proxy URL; clearing unreadable entry"
            );
            parsed.custom_url.clear();
        }
    }
    parsed
}

/// Seals any non-empty `customUrl` via ChaCha20-Poly1305 AEAD (`enc:v1:...`) and atomically
/// persists `<data_dir>/network_proxy.json` with `0600` owner-only permissions on Unix.
pub fn save_network_proxy_settings(
    data_dir: &Path,
    settings: &crate::system_proxy::NetworkProxySettings,
) -> Result<(), String> {
    if data_dir.as_os_str().is_empty() {
        return Err("network proxy data_dir is unavailable".into());
    }
    let mut to_store = settings.clone();
    let trimmed = to_store.custom_url.trim().to_owned();
    if trimmed.is_empty() {
        to_store.custom_url.clear();
    } else {
        to_store.custom_url = seal_pin(data_dir, &trimmed)?;
    }
    let json = serde_json::to_string_pretty(&to_store)
        .map_err(|e| format!("failed to serialize network_proxy.json: {e}"))?;
    atomic_write_string(&data_dir.join(NETWORK_PROXY_FILE), &json)
}

#[cfg(test)]
mod network_proxy_vault_tests {
    use super::*;
    use crate::system_proxy::{NetworkProxyMode, NetworkProxySettings};

    #[test]
    fn network_proxy_settings_seals_custom_url_at_rest_and_migrates_plaintext() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-vault-proxy-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();

        // Missing file returns defaults.
        assert_eq!(
            load_network_proxy_settings(&dir),
            NetworkProxySettings::default()
        );

        let settings = NetworkProxySettings {
            mode: NetworkProxyMode::Custom,
            custom_url: "http://alice:TopSecretPass@127.0.0.1:7890".into(),
            control_plane_only: true,
            bypass_hosts: "localhost,*.internal".into(),
        };
        save_network_proxy_settings(&dir, &settings).unwrap();

        let raw_on_disk = fs::read_to_string(dir.join(NETWORK_PROXY_FILE)).unwrap();
        assert!(
            raw_on_disk.contains("enc:v1:"),
            "customUrl must be AEAD-sealed on disk"
        );
        assert!(
            !raw_on_disk.contains("TopSecretPass"),
            "proxy password must NEVER be stored in cleartext"
        );

        let loaded = load_network_proxy_settings(&dir);
        assert_eq!(loaded, settings);

        // Plaintext migration: writing raw plaintext JSON is accepted on load and sealed on disk.
        let plain_json = r#"{"mode":"custom","customUrl":"http://bob:Plain123@127.0.0.1:8888","controlPlaneOnly":false,"bypassHosts":""}"#;
        fs::write(dir.join(NETWORK_PROXY_FILE), plain_json).unwrap();
        let migrated = load_network_proxy_settings(&dir);
        assert_eq!(migrated.mode, NetworkProxyMode::Custom);
        assert_eq!(migrated.custom_url, "http://bob:Plain123@127.0.0.1:8888");
        assert!(!migrated.control_plane_only);

        let migrated_on_disk = fs::read_to_string(dir.join(NETWORK_PROXY_FILE)).unwrap();
        assert!(migrated_on_disk.contains("enc:v1:"));
        assert!(!migrated_on_disk.contains("Plain123"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zeroizing_wrappers_and_fail_closed_bookmarks_work() {
        {
            let mut b = ZeroizingBytes::new([0xAAu8; 16]);
            assert_eq!(b.len(), 16);
            assert_eq!(b[0], 0xAA);
            b[1] = 0xBB;
            assert_eq!(b.into_inner()[1], 0xBB);
        }
        let v = ZeroizingVec::new(vec![1, 2, 3, 4]);
        assert_eq!(&*v, &[1, 2, 3, 4]);
        let inner = v.into_inner();
        assert_eq!(inner, vec![1, 2, 3, 4]);

        let s = ZeroizingString::new("secret-pin".to_owned());
        assert_eq!(&*s, "secret-pin");
        drop(s);

        // Fail closed: if `.host_pin_master.key` cannot be read/created (e.g. blocked by a directory),
        // `save_saved_host_bookmarks` MUST return Err and MUST NOT write plaintext `security_pin`!
        let dir = std::env::temp_dir().join(format!(
            "kuku-vault-failclosed-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(dir.join(MASTER_KEY_FILE)).unwrap();
        let res = save_saved_host_bookmarks(
            &dir,
            &[SavedHostBookmark {
                host_id: "h1".into(),
                host_name: "Host".into(),
                addr: "127.0.0.1:17580".into(),
                security_pin: Some("123456".into()),
                host_identity_pubkey_hex: None,
                ..Default::default()
            }],
        );
        assert!(res.is_err());
        assert!(!dir.join("hosts.json").exists());

        #[cfg(unix)]
        {
            // Stale dead PID lock file must be cleared automatically
            let lock_path = dir.join(MIGRATE_LOCK_FILE);
            fs::write(&lock_path, "pid=99999999\n").unwrap();
            let ran = with_migrate_lock(&dir, || 42usize);
            assert_eq!(ran, 42);
            assert!(!lock_path.exists());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_host_bookmark_legacy_json_deserializes_and_backfills_peer_code() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-vault-bookmark-backfill-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();

        let legacy_json = r#"[
            {"host_id":"device-abc-123","host_name":"Studio Mac","addr":"10.0.1.5:17580"},
            {"host_id":"direct-192.168.1.9:17580","host_name":"192.168.1.9:17580","addr":"192.168.1.9:17580"},
            {"host_id":"peer-999888777","host_name":"Legacy Peer","addr":"peer:999888777"}
        ]"#;
        fs::write(dir.join("hosts.json"), legacy_json).unwrap();

        let loaded = load_saved_host_bookmarks(&dir);
        assert_eq!(loaded.len(), 3);
        assert_eq!(
            loaded[0].peer_code.as_deref(),
            Some(kuku_proto::derive_peer_code("device-abc-123").as_str())
        );
        assert_eq!(loaded[0].updated_at_ms, 0);
        assert_eq!(loaded[1].peer_code, None);
        assert_eq!(loaded[2].peer_code, None);

        let mut to_save = loaded.clone();
        to_save[0].updated_at_ms = 1_770_000_000_123;
        to_save[0].peer_code = None; // verify save_saved_host_bookmarks also backfills
        save_saved_host_bookmarks(&dir, &to_save).unwrap();

        let reloaded = load_saved_host_bookmarks(&dir);
        assert_eq!(
            reloaded[0].peer_code.as_deref(),
            Some(kuku_proto::derive_peer_code("device-abc-123").as_str())
        );
        assert_eq!(reloaded[0].updated_at_ms, 1_770_000_000_123);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn classify_endpoint_scope_and_merge_bookmark_endpoints_work() {
        assert_eq!(
            classify_endpoint_scope("192.168.1.10:17582"),
            SavedHostEndpointScope::LocalLan
        );
        assert_eq!(
            classify_endpoint_scope("udp://10.0.2.15:17582"),
            SavedHostEndpointScope::LocalLan
        );
        assert_eq!(
            classify_endpoint_scope("100.100.12.34:17582"),
            SavedHostEndpointScope::OverlayMesh
        );
        assert_eq!(
            classify_endpoint_scope("[fd7a:115c:a1e0::12]:17582"),
            SavedHostEndpointScope::OverlayMesh
        );
        assert_eq!(
            classify_endpoint_scope("26.12.34.56:17582"),
            SavedHostEndpointScope::OverlayMesh
        );
        assert_eq!(
            classify_endpoint_scope("my-host.ts.net:17582"),
            SavedHostEndpointScope::Custom
        );
        assert_eq!(
            classify_endpoint_scope("203.0.113.10:17582"),
            SavedHostEndpointScope::Custom
        );

        let existing = vec![
            SavedHostEndpoint {
                addr: "192.168.1.10:17582".into(),
                scope: SavedHostEndpointScope::LocalLan,
                last_ok_ms: 100,
            },
            SavedHostEndpoint {
                addr: "100.64.5.6:17582".into(),
                scope: SavedHostEndpointScope::OverlayMesh,
                last_ok_ms: 200,
            },
        ];
        let mut extras: Vec<String> = (1..=15)
            .map(|i| format!("192.168.1.{}:17582", 100 + i))
            .collect();
        extras.push("[FD7A:115C:A1E0::12]:17582".into());
        extras.push("peer:123456789".into());

        let merged = merge_bookmark_endpoints(
            &existing,
            "udp://192.168.1.10:17582",
            &extras,
            5_000,
        );
        assert_eq!(merged.len(), 12);
        assert_eq!(
            merged
                .iter()
                .find(|e| e.addr == "192.168.1.10:17582")
                .map(|e| e.last_ok_ms),
            Some(5_000)
        );
        assert!(
            merged
                .iter()
                .any(|e| e.addr == "100.64.5.6:17582" && e.scope == SavedHostEndpointScope::OverlayMesh && e.last_ok_ms == 200)
        );
        assert!(
            merged
                .iter()
                .any(|e| e.addr.eq_ignore_ascii_case("[fd7a:115c:a1e0::12]:17582") && e.scope == SavedHostEndpointScope::OverlayMesh)
        );
        assert!(!merged.iter().any(|e| e.addr.starts_with("peer:")));
    }

    #[test]
    fn normalize_direct_endpoint_and_diversity_starvation_prevention() {
        assert_eq!(
            normalize_direct_endpoint_candidate("100.92.14.8").as_deref(),
            Some("100.92.14.8:17582")
        );
        assert_eq!(
            normalize_direct_endpoint_candidate("TCP://fd7a:115c:0000::1").as_deref(),
            Some("[fd7a:115c::1]:17582")
        );
        assert_eq!(
            normalize_direct_endpoint_candidate("udp://[FD7A:115C:0000::1]:17582").as_deref(),
            Some("[fd7a:115c::1]:17582")
        );
        assert_eq!(
            normalize_direct_endpoint_candidate("macbook.local").as_deref(),
            Some("macbook.local:17582")
        );
        assert!(normalize_direct_endpoint_candidate("bad addr").is_none());
        assert!(normalize_direct_endpoint_candidate("192.168.1.5:99999").is_none());
        assert!(normalize_direct_endpoint_candidate("192.168.1.5:0").is_none());
        assert!(normalize_direct_endpoint_candidate("ws://1.2.3.4:17582").is_none());
        assert!(normalize_direct_endpoint_candidate("peer:123456789").is_none());
        assert!(normalize_direct_endpoint_candidate("[fd7a::1").is_none());
        assert!(normalize_direct_endpoint_candidate("192.168.1.999").is_none());
        // Public WAN / ephemeral STUN-mapped UDP endpoints must never become bare TCP bookmarks.
        assert!(normalize_direct_endpoint_candidate("udp://183.253.1.2:44968").is_none());
        assert_eq!(
            normalize_direct_endpoint_candidate("192.168.1.5:17582").as_deref(),
            Some("192.168.1.5:17582")
        );
        assert_eq!(
            normalize_direct_endpoint_candidate("tcp://192.168.1.5:17582").as_deref(),
            Some("192.168.1.5:17582")
        );

        // 12 verified LocalLan endpoints + 1 unverified OverlayMesh endpoint must still preserve the overlay.
        let existing: Vec<SavedHostEndpoint> = (1..=12)
            .map(|i| SavedHostEndpoint {
                addr: format!("192.168.1.{i}:17582"),
                scope: SavedHostEndpointScope::LocalLan,
                last_ok_ms: 100 + i as u64,
            })
            .collect();
        let extras = vec!["[fd7a:115c:0000::7]:17582".to_owned()];
        let merged = merge_bookmark_endpoints(&existing, "192.168.1.12:17582", &extras, 9_000);
        assert_eq!(merged.len(), 12);
        assert!(merged.iter().any(|e| {
            e.addr == "[fd7a:115c::7]:17582" && e.scope == SavedHostEndpointScope::OverlayMesh
        }));
    }
}
