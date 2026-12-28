//! `kuku-remote-agent`: Standalone Headless Linux Server & Cross-Platform CLI Daemon (`docs/11` §7).
//!
//! Architectural Guarantees:
//! - **Zero SSH / Zero GUI / Zero X11 / Zero OpenSSL**: Pure Rust (`rustls` + `ring` + `ed25519-dalek`
//!   and `argon2`), single static-friendly binary for headless Linux servers (`Ubuntu`, `Debian`,
//!   `Rocky`, `Alpine`, `Arch`, ARM64 SBCs, Docker/VM nodes).
//! - **Mandatory E2EE + Ed25519 Host Identity**: Every LAN, Cloud Relay, and Self-Hosted Relay
//!   connection negotiates X25519 + ChaCha20-Poly1305 E2EE and signs the session transcript with
//!   `host_ed25519.key` (`0600`).
//! - **Zero Plaintext PIN at Rest**: Verifies credentials via Argon2id (`pin_argon2_hash`) and a
//!   host-key-sealed ChaCha20-Poly1305 verifier (`sealed_pin_verifier_b64`) wiped immediately
//!   after constant-time channel-binding verification (`zeroize`).
//! - **Persistent Multi-Session PTY Multiplexer**: Up to 32 concurrent login-shell PTY sessions
//!   surviving network drops and device switches until natural exit or host reboot.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
#[cfg(feature = "cloud")]
use kuku_proto::percent_encode;
#[cfg(feature = "cloud")]
use kuku_proto::{
    CloudDeviceEnrollRedeemRequest, CloudLoginRequest, CloudQrCreateRequest,
    DEFAULT_OFFICIAL_CLOUD_URL, MeshDeviceRegistration,
};
use kuku_proto::{
    DEFAULT_DISCOVERY_UDP_PORT, DEFAULT_KRP_PORT, KnownUserPaths, KrpInputPacket,
    LanDiscoveryBeacon, McpTargetCapabilities, ParsedKeyAction, PortMappingTargetCapabilities,
    RemoteAppEntry, RemoteFileEntry, RemoteNodeKind, RemoteSystemTelemetry, RemoteTargetSummary,
    TargetCapabilities, account_hint_for_user, derive_peer_code, normalize_private_node_ws_url,
    validate_self_hosted_access_key,
};
#[cfg(feature = "cloud")]
use kuku_remote::{
    CloudClient, PersistedCloudSession, load_cloud_session, save_cloud_session,
    spawn_cloud_mesh_agent,
};
use kuku_remote::{
    HostIdentityKeypair, KrpRemoteClient, PrivateNodeAnnounceMeta, PtySessionManager,
    RemoteHostBackend, StandbySelfHostedConfig, TrustedControllerVault,
    append_security_audit_record, base64_decode, base64_encode, clear_host_auth_brute_force_lockout,
    cli_local_mux_has, cli_local_mux_kill, cli_local_mux_list, cli_local_mux_new_or_attach,
    cli_local_mux_rename, collect_host_system_telemetry, detect_local_lan_ips,
    init_global_controller_identity, init_global_pinned_hosts, load_standby_self_hosted,
    now_epoch_ms, rotate_host_reconnect_secret_epoch, save_standby_self_hosted,
    spawn_krp_host_server, spawn_lan_discovery_responder, spawn_private_node_standby_worker,
    verify_exact_pin_channel_binding, zeroize_bytes, zeroize_string,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

fn default_krp_port() -> u16 {
    DEFAULT_KRP_PORT
}

fn default_fs_scope() -> String {
    "user_home".to_owned()
}

fn default_true() -> bool {
    true
}

fn default_port_mapping_scope() -> String {
    "routable".to_owned()
}

fn default_min_direct_enc() -> String {
    "none".to_owned()
}

pub fn normalize_port_mapping_scope(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "routable" => "routable",
        "lan_private_only" | "lan_only" | "private_only" => "lan_private_only",
        "loopback_only" | "loopback" => "loopback_only",
        "disabled" | "off" | "false" | "none" => "disabled",
        _ => "routable",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDaemonConfig {
    pub device_id: String,
    pub host_name: String,
    #[serde(default = "default_krp_port")]
    pub krp_port: u16,
    /// `"user_home"` | `"full_filesystem"`
    #[serde(default = "default_fs_scope")]
    pub filesystem_scope: String,
    #[serde(default)]
    pub pin_argon2_hash: Option<String>,
    #[serde(default)]
    pub sealed_pin_verifier_b64: Option<String>,
    #[serde(default)]
    pub bound_user_id: Option<String>,
    #[serde(default = "default_true")]
    pub allow_remote_terminal: bool,
    #[serde(default = "default_true")]
    pub allow_port_mapping: bool,
    /// `"routable"` | `"loopback_only"` | `"disabled"`
    #[serde(default = "default_port_mapping_scope")]
    pub port_mapping_scope: String,
    #[serde(default)]
    pub mcp_allowed: bool,
    #[serde(default = "default_true")]
    pub mcp_allow_terminal_exec: bool,
    #[serde(default = "default_true")]
    pub mcp_allow_file_read: bool,
    #[serde(default)]
    pub mcp_allow_file_write: bool,
    /// Optional non-root Unix username to drop privileges to when spawning interactive shells.
    #[serde(default)]
    pub run_shell_as_user: Option<String>,
    /// Minimum direct LAN/P2P encryption floor (`"none"` default | `"weak"` | `"full"`).
    #[serde(default = "default_min_direct_enc")]
    pub min_direct_encryption_mode: String,
    #[serde(default)]
    pub wol_enabled: bool,
    #[serde(default)]
    pub wol_selected_macs: Vec<String>,
    #[serde(default)]
    pub wol_broadcast_addrs: Vec<String>,
    #[serde(default)]
    pub wol_bios_confirmed: bool,
}

impl Default for AgentDaemonConfig {
    fn default() -> Self {
        Self {
            device_id: format!("kcsrv-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            host_name: detect_server_hostname(),
            krp_port: DEFAULT_KRP_PORT,
            filesystem_scope: default_fs_scope(),
            pin_argon2_hash: None,
            sealed_pin_verifier_b64: None,
            bound_user_id: None,
            allow_remote_terminal: true,
            allow_port_mapping: true,
            port_mapping_scope: default_port_mapping_scope(),
            mcp_allowed: false,
            mcp_allow_terminal_exec: true,
            mcp_allow_file_read: true,
            mcp_allow_file_write: false,
            run_shell_as_user: None,
            min_direct_encryption_mode: default_min_direct_enc(),
            wol_enabled: false,
            wol_selected_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            wol_bios_confirmed: false,
        }
    }
}

fn ensure_dir_0700(data_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("unable to create data directory {}: {e}", data_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(data_dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

impl AgentDaemonConfig {
    pub fn sanitized_port_mapping_scope(&self) -> &'static str {
        if !self.allow_port_mapping {
            "disabled"
        } else {
            normalize_port_mapping_scope(&self.port_mapping_scope)
        }
    }

    pub fn is_port_mapping_enabled(&self) -> bool {
        self.allow_port_mapping && normalize_port_mapping_scope(&self.port_mapping_scope) != "disabled"
    }

    pub fn wol_registration_tuple(&self) -> (bool, Vec<String>, Vec<String>) {
        if !self.wol_enabled || !self.wol_bios_confirmed {
            return (false, Vec::new(), Vec::new());
        }
        let macs = kuku_proto::cloud::normalize_wol_mac_list(&self.wol_selected_macs);
        if macs.is_empty() {
            return (false, Vec::new(), Vec::new());
        }
        let bcasts = kuku_proto::cloud::normalize_wol_broadcast_addrs(&self.wol_broadcast_addrs);
        (true, macs, bcasts)
    }

    pub fn load_or_init(data_dir: &Path) -> Result<Self, String> {
        ensure_dir_0700(data_dir)?;
        let cfg_path = data_dir.join("agent_config.json");
        let env_min_enc = std::env::var("KUKU_MIN_DIRECT_ENCRYPTION_MODE")
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .map(|v| {
                kuku_proto::DirectCipherMode::parse_min_floor(&v)
                    .as_str()
                    .to_owned()
            });
        if let Ok(raw) = fs::read_to_string(&cfg_path)
            && let Ok(mut parsed) = serde_json::from_str::<Self>(&raw)
        {
            parsed.port_mapping_scope =
                normalize_port_mapping_scope(&parsed.port_mapping_scope).to_owned();
            let has_explicit_min_enc = serde_json::from_str::<serde_json::Value>(&raw)
                .ok()
                .and_then(|v| {
                    v.as_object()
                        .map(|o| o.contains_key("min_direct_encryption_mode"))
                })
                .unwrap_or(false);
            parsed.min_direct_encryption_mode = if has_explicit_min_enc {
                kuku_proto::DirectCipherMode::parse_min_floor(&parsed.min_direct_encryption_mode)
                    .as_str()
                    .to_owned()
            } else {
                env_min_enc.unwrap_or_else(default_min_direct_enc)
            };
            return Ok(parsed);
        }
        let mut fresh = Self::default();
        if let Some(env_floor) = env_min_enc {
            fresh.min_direct_encryption_mode = env_floor;
        }
        fresh.save_atomic(data_dir)?;
        Ok(fresh)
    }

    pub fn save_atomic(&self, data_dir: &Path) -> Result<(), String> {
        ensure_dir_0700(data_dir)?;
        let json =
            serde_json::to_string_pretty(self).map_err(|e| format!("serialize config: {e}"))?;
        write_file_0600_atomic(&data_dir.join("agent_config.json"), json.as_bytes())
    }
}

fn write_file_0600_atomic(dest: &Path, contents: &[u8]) -> Result<(), String> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(
        ".{}.tmp.{}",
        dest.file_name().and_then(|s| s.to_str()).unwrap_or("cfg"),
        uuid::Uuid::new_v4().simple()
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("unable to create {}: {e}", tmp.display()))?;
        f.write_all(contents)
            .and_then(|_| f.sync_all())
            .map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("unable to write {}: {e}", tmp.display())
            })?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, contents).map_err(|e| format!("unable to write {}: {e}", tmp.display()))?;
    }
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("unable to finalize {}: {e}", dest.display())
    })
}

fn detect_server_hostname() -> String {
    if let Ok(h) = fs::read_to_string("/etc/hostname") {
        let t = h.trim();
        if !t.is_empty() {
            return t.to_owned();
        }
    }
    if let Ok(h) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        let t = h.trim();
        if !t.is_empty() {
            return t.to_owned();
        }
    }
    "kuku-linux-server".to_owned()
}

fn resolve_default_data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("KUKU_AGENT_DATA_DIR") {
        let t = custom.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    #[cfg(unix)]
    {
        // System service / sudo commands running as root share `/etc/kuku-remote-agent` consistently
        // unless a legacy `/root/.config/kuku-remote-agent/agent_config.json` already exists.
        if unsafe { libc::geteuid() } == 0 {
            let sys_dir = PathBuf::from("/etc/kuku-remote-agent");
            let legacy_root = PathBuf::from("/root/.config/kuku-remote-agent");
            if !sys_dir.join("agent_config.json").is_file()
                && legacy_root.join("agent_config.json").is_file()
            {
                return legacy_root;
            }
            return sys_dir;
        }
    }
    if let Some(cfg_home) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
        return cfg_home.join("kuku-remote-agent");
    }
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
    {
        return home.join(".config").join("kuku-remote-agent");
    }
    std::env::temp_dir().join("kuku-remote-agent")
}

/// Derives a 256-bit ChaCha20-Poly1305 sealing key from the host's `host_ed25519.key` file so the
/// channel-binding verifier secret is never stored in plaintext inside `agent_config.json`.
fn derive_pin_sealing_key(data_dir: &Path) -> Result<[u8; 32], String> {
    let mut raw_key = fs::read(data_dir.join("host_ed25519.key"))
        .map_err(|e| format!("host_ed25519.key missing: {e}"))?;
    let mut hasher = Sha256::new();
    hasher.update(b"kuku-agent-pin-seal-v1:");
    hasher.update(&raw_key);
    zeroize_bytes(&mut raw_key);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

fn generate_strong_random_pin() -> String {
    use rand::Rng;
    const LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    const DIGITS: &[u8] = b"23456789";
    let mut rng = rand::rng();
    let mut out = String::with_capacity(11);
    for idx in 0..10 {
        if idx == 5 {
            out.push('-');
        }
        let pool = if idx % 3 == 2 { DIGITS } else { LETTERS };
        out.push(pool[rng.random_range(0..pool.len())] as char);
    }
    out
}

pub fn hash_and_seal_pin(data_dir: &Path, raw_pin: &str) -> Result<(String, String), String> {
    use ring::aead::{LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
    let clean = raw_pin.trim();
    if clean.len() > 32 {
        return Err("PIN length must be at most 32 characters".to_owned());
    }
    kuku_proto::validate_strong_security_pin(clean)?;
    let _ = HostIdentityKeypair::load_or_generate(data_dir)?;
    let mut salt_bytes = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| format!("SaltString encode failed: {e}"))?;
    let phc = Argon2::default()
        .hash_password(clean.as_bytes(), &salt)
        .map_err(|e| format!("Argon2id hash failed: {e}"))?
        .to_string();

    let mut seal_key_bytes = derive_pin_sealing_key(data_dir)?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, &seal_key_bytes)
        .map_err(|_| "AEAD key init failed".to_owned())?;
    zeroize_bytes(&mut seal_key_bytes);
    let aead_key = LessSafeKey::new(unbound);

    let mut nonce_bytes = [0u8; 12];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut nonce_bytes);
    let mut in_out = clean.as_bytes().to_vec();
    aead_key
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            ring::aead::Aad::from(b"kuku-pin-v1"),
            &mut in_out,
        )
        .map_err(|_| "AEAD seal failed".to_owned())?;

    let mut combined = Vec::with_capacity(12 + in_out.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&in_out);
    zeroize_bytes(&mut in_out);
    Ok((phc, base64_encode(&combined)))
}

fn unseal_pin_for_channel_binding(data_dir: &Path, sealed_b64: &str) -> Option<String> {
    use ring::aead::{LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
    let raw = base64_decode(sealed_b64.trim())?;
    if raw.len() < 12 + 16 {
        return None;
    }
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes.copy_from_slice(&raw[..12]);
    let mut ct = raw[12..].to_vec();

    let mut seal_key_bytes = derive_pin_sealing_key(data_dir).ok()?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, &seal_key_bytes).ok()?;
    zeroize_bytes(&mut seal_key_bytes);
    let aead_key = LessSafeKey::new(unbound);
    let plain = aead_key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            ring::aead::Aad::from(b"kuku-pin-v1"),
            &mut ct,
        )
        .ok()?;
    let s = std::str::from_utf8(plain).ok()?.to_owned();
    zeroize_bytes(&mut ct);
    Some(s)
}

pub fn verify_argon2_pin(phc_hash: &str, candidate: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash.trim()) else {
        return false;
    };
    Argon2::default()
        .verify_password(candidate.trim().as_bytes(), &parsed)
        .is_ok()
}

/// Scrubs sensitive patterns before writing a single-line JSON event to `audit.jsonl` (`docs/11` §11).
pub fn append_audit_event(
    data_dir: &Path,
    event_kind: &str,
    session_id: &str,
    detail: Option<&str>,
) {
    let clean_detail = detail.map(|d| {
        let mut s: String = d.chars().filter(|c| !c.is_control()).take(240).collect();
        for marker in ["pin=", "password=", "token=", "secret=", "Bearer "] {
            if let Some(pos) = s.find(marker) {
                s.replace_range(pos + marker.len().., "[REDACTED]");
            }
        }
        s
    });
    let line_obj = serde_json::json!({
        "ts_ms": now_epoch_ms(),
        "event": event_kind,
        "session_id": session_id,
        "detail": clean_detail,
    });
    let Ok(mut line) = serde_json::to_string(&line_obj) else {
        return;
    };
    line.push('\n');
    let audit_path = data_dir.join("audit.jsonl");
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&audit_path)
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
    #[cfg(not(unix))]
    {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&audit_path) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

pub struct HeadlessServerBackend {
    data_dir: PathBuf,
    staging_dir: PathBuf,
    cfg: RwLock<AgentDaemonConfig>,
    host_key: HostIdentityKeypair,
    trusted_controllers: TrustedControllerVault,
    pty_mgr: PtySessionManager,
    kick_epoch: AtomicU64,
    bound_krp_port: std::sync::atomic::AtomicU16,
    active_sessions: Mutex<Vec<String>>,
}

impl HeadlessServerBackend {
    pub fn new(data_dir: PathBuf, cfg: AgentDaemonConfig) -> Result<Self, String> {
        let staging_dir = data_dir.join("staging");
        let _ = fs::create_dir_all(&staging_dir);
        let host_key = HostIdentityKeypair::load_or_generate(&data_dir)?;
        let trusted_controllers = TrustedControllerVault::load_or_create(&data_dir)?;
        let mux_dir = data_dir.join("kuku-mux");
        Ok(Self {
            data_dir,
            staging_dir,
            cfg: RwLock::new(cfg),
            host_key,
            trusted_controllers,
            pty_mgr: PtySessionManager::with_mux_dir(mux_dir),
            kick_epoch: AtomicU64::new(0),
            bound_krp_port: std::sync::atomic::AtomicU16::new(0),
            active_sessions: Mutex::new(Vec::new()),
        })
    }

    pub fn set_bound_krp_port(&self, port: u16) {
        self.bound_krp_port.store(port, Ordering::SeqCst);
    }

    pub fn kick_all_controllers(&self, reason: &str) {
        rotate_host_reconnect_secret_epoch();
        self.kick_epoch.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut g) = self.active_sessions.lock() {
            g.clear();
        }
        append_audit_event(&self.data_dir, "kick_all_controllers", "local_cli", Some(reason));
    }

    pub fn set_bound_user_id(&self, uid: Option<String>) {
        if let Ok(mut g) = self.cfg.write() {
            g.bound_user_id = uid;
            let _ = g.save_atomic(&self.data_dir);
        }
    }

    pub fn effective_port_mapping_enabled(&self) -> bool {
        self.cfg
            .read()
            .map(|c| c.is_port_mapping_enabled())
            .unwrap_or(true)
    }

    pub fn effective_port_mapping_scope(&self) -> &'static str {
        self.cfg
            .read()
            .map(|c| c.sanitized_port_mapping_scope())
            .unwrap_or("routable")
    }

    pub fn effective_port_mapping_blocked_local_ports(&self) -> Vec<u16> {
        self.cfg
            .read()
            .ok()
            .map(|c| {
                if c.krp_port > 0 {
                    vec![c.krp_port]
                } else {
                    Vec::new()
                }
            })
            .unwrap_or_default()
    }

    fn detect_user_home_dir() -> PathBuf {
        if let Some(env_home) = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
        {
            return env_home;
        }
        #[cfg(unix)]
        {
            let euid = unsafe { libc::geteuid() };
            let pw = unsafe { libc::getpwuid(euid) };
            if !pw.is_null() {
                let dir_ptr = unsafe { (*pw).pw_dir };
                if !dir_ptr.is_null()
                    && let Ok(s) = unsafe { std::ffi::CStr::from_ptr(dir_ptr) }.to_str()
                {
                    let p = PathBuf::from(s);
                    if p.is_dir() {
                        return p;
                    }
                }
            }
            if euid == 0 {
                let root_dir = PathBuf::from("/root");
                if root_dir.is_dir() {
                    return root_dir;
                }
            }
        }
        std::env::temp_dir()
    }

    fn fs_root_for_scope(&self, scope: &str) -> PathBuf {
        if scope == "full_filesystem" {
            #[cfg(windows)]
            {
                return PathBuf::from("C:\\");
            }
            #[cfg(not(windows))]
            {
                return PathBuf::from("/");
            }
        }
        if scope == "sandbox_shared" {
            let sb = self.staging_dir.join("shared_files");
            let _ = fs::create_dir_all(&sb);
            return sb;
        }
        Self::detect_user_home_dir()
    }

    pub fn resolve_scoped_path(
        &self,
        raw_path: Option<&str>,
    ) -> Result<(PathBuf, String, Option<String>), String> {
        self.resolve_scoped_path_inner(raw_path, false)
    }

    fn resolve_scoped_path_inner(
        &self,
        raw_path: Option<&str>,
        for_leaf_delete: bool,
    ) -> Result<(PathBuf, String, Option<String>), String> {
        let scope = self
            .cfg
            .read()
            .map(|c| c.filesystem_scope.clone())
            .unwrap_or_else(|_| "user_home".to_owned());
        let root = self.fs_root_for_scope(&scope);
        let known = detect_known_user_paths();

        let raw_untrimmed = raw_path.unwrap_or("");
        if raw_untrimmed.contains('\0') {
            return Err("INVALID_PATH: NUL byte in path is forbidden".to_owned());
        }
        let mut trimmed = raw_untrimmed.trim();
        if let Some(stripped) = trimmed
            .strip_prefix(r"\\?\")
            .or_else(|| trimmed.strip_prefix("//?/"))
        {
            trimmed = stripped;
        }
        if matches!(trimmed, "@drives" | "/@drives") && scope != "full_filesystem" {
            return Err(
                "FILESYSTEM_SCOPE_DENIED: @drives requires --fs-scope full_filesystem".to_owned(),
            );
        }

        let (_, home_segs) = split_cli_win_or_validated_segments(&known.home, cfg!(windows))?;
        let scoped_temp_str = if scope == "full_filesystem" {
            known.temp.clone()
        } else {
            root.join(".kuku-tmp").to_string_lossy().into_owned()
        };

        // Expand `@home`, `@desktop`, `@downloads`, `@documents`, `@temp`, `~`, `$HOME`, `%USERPROFILE%`, `%TEMP%`
        let expand_prefix = |s: &str| -> Result<Option<(String, String)>, String> {
            let docs = known
                .documents
                .clone()
                .unwrap_or_else(|| format!("{}/Documents", known.home));
            let is_sandbox = scope == "sandbox_shared";
            let deny_sandbox = || -> Result<Option<(String, String)>, String> {
                Err(
                    "FILESYSTEM_SCOPE_DENIED: virtual/env prefix outside sandbox_shared is forbidden"
                        .to_owned(),
                )
            };
            let at_cand = s.strip_prefix('/').unwrap_or(s);
            if let Some(after_at) = at_cand.strip_prefix('@') {
                let sp = after_at.find(['/', '\\']).unwrap_or(after_at.len());
                let tag = after_at[..sp].to_ascii_lowercase();
                let tail = after_at[sp..].trim_start_matches(['/', '\\']);
                let base = match tag.as_str() {
                    "home" => {
                        if is_sandbox {
                            return deny_sandbox();
                        }
                        Some(known.home.clone())
                    }
                    "desktop" => {
                        if is_sandbox {
                            return deny_sandbox();
                        }
                        Some(known.desktop.clone())
                    }
                    "downloads" | "download" => {
                        if is_sandbox {
                            Some(root.join("Downloads").to_string_lossy().into_owned())
                        } else {
                            Some(known.downloads.clone())
                        }
                    }
                    "documents" | "docs" => {
                        if is_sandbox {
                            Some(root.join("Documents").to_string_lossy().into_owned())
                        } else {
                            Some(docs)
                        }
                    }
                    "temp" | "tmp" => Some(scoped_temp_str.clone()),
                    _ => None,
                };
                if let Some(b) = base {
                    return Ok(Some((b, tail.to_owned())));
                }
            }
            if s == "~" || s.starts_with("~/") || s.starts_with("~\\") {
                if is_sandbox {
                    return deny_sandbox();
                }
                let tail = s[1..].trim_start_matches(['/', '\\']);
                return Ok(Some((known.home.clone(), tail.to_owned())));
            }
            if let Some(after_pct) = s.strip_prefix('%')
                && let Some(end_pct) = after_pct.find('%')
            {
                let var = after_pct[..end_pct].to_ascii_uppercase();
                let rest = &after_pct[end_pct + 1..];
                if rest.is_empty() || rest.starts_with(['/', '\\']) {
                    let tail = rest.trim_start_matches(['/', '\\']);
                    let base = match var.as_str() {
                        "USERPROFILE" | "HOME" => {
                            if is_sandbox {
                                return deny_sandbox();
                            }
                            Some(known.home.clone())
                        }
                        "TEMP" | "TMP" => Some(scoped_temp_str.clone()),
                        "APPDATA" | "LOCALAPPDATA" if is_sandbox => return deny_sandbox(),
                        _ => None,
                    };
                    if let Some(b) = base {
                        return Ok(Some((b, tail.to_owned())));
                    }
                }
            }
            if let Some(after_dollar) = s.strip_prefix('$') {
                let parsed_dollar = if let Some(braced) = after_dollar.strip_prefix('{') {
                    braced.find('}').map(|eb| (&braced[..eb], &braced[eb + 1..]))
                } else {
                    let sp = after_dollar.find(['/', '\\']).unwrap_or(after_dollar.len());
                    Some((&after_dollar[..sp], &after_dollar[sp..]))
                };
                if let Some((expr, rest)) = parsed_dollar
                    && (rest.is_empty() || rest.starts_with(['/', '\\']))
                {
                    let tail = rest.trim_start_matches(['/', '\\']);
                    let norm = expr
                        .strip_prefix("env:")
                        .or_else(|| expr.strip_prefix("ENV:"))
                        .unwrap_or(expr)
                        .to_ascii_uppercase();
                    let base = match norm.as_str() {
                        "HOME" | "USERPROFILE" => {
                            if is_sandbox {
                                return deny_sandbox();
                            }
                            Some(known.home.clone())
                        }
                        "TEMP" | "TMP" | "TMPDIR" => Some(scoped_temp_str.clone()),
                        "APPDATA" | "LOCALAPPDATA" if is_sandbox => return deny_sandbox(),
                        _ => None,
                    };
                    if let Some(b) = base {
                        return Ok(Some((b, tail.to_owned())));
                    }
                }
            }
            Ok(None)
        };

        let expanded = expand_prefix(trimmed)?;

        let (fs_path, rel_parts): (PathBuf, Vec<String>) = if scope == "full_filesystem" {
            if let Some((base, rel)) = expanded {
                let (drive_opt, mut b) = split_cli_win_or_validated_segments(&base, cfg!(windows))?;
                b.extend(split_cli_validated_segments(&rel)?);
                let mut p = if let Some(ref drv) = drive_opt {
                    PathBuf::from(format!("{drv}\\"))
                } else {
                    root.clone()
                };
                for seg in &b {
                    p.push(seg);
                }
                (p, b)
            } else {
                let (drive_opt, abs_segs) =
                    split_cli_win_or_validated_segments(trimmed, cfg!(windows))?;
                let mut p = if let Some(ref drv) = drive_opt {
                    PathBuf::from(format!("{drv}\\"))
                } else {
                    root.clone()
                };
                for seg in &abs_segs {
                    p.push(seg);
                }
                (p, abs_segs)
            }
        } else {
            // `user_home` or `sandbox_shared` scope
            let (_, root_segs) =
                split_cli_win_or_validated_segments(&root.to_string_lossy(), cfg!(windows))?;
            if let Some((base, rel)) = expanded {
                let (drive_opt, mut abs_segs) =
                    split_cli_win_or_validated_segments(&base, cfg!(windows))?;
                abs_segs.extend(split_cli_validated_segments(&rel)?);
                if !root_segs.is_empty() && abs_segs.starts_with(&root_segs) {
                    let sub = abs_segs[root_segs.len()..].to_vec();
                    let mut p = root.clone();
                    for seg in &sub {
                        p.push(seg);
                    }
                    (p, sub)
                } else if scope == "user_home" {
                    let abs_path = if let Some(drv) = drive_opt {
                        PathBuf::from(format!("{drv}\\{}", abs_segs.join("\\")))
                    } else {
                        PathBuf::from(format!("/{}", abs_segs.join("/")))
                    };
                    (abs_path, abs_segs)
                } else {
                    return Err(
                        "FILESYSTEM_SCOPE_DENIED: expanded path is outside sandbox_shared"
                            .to_owned(),
                    );
                }
            } else {
                let raw_segs = split_cli_validated_segments(trimmed)?;
                if !root_segs.is_empty() && raw_segs.starts_with(&root_segs) {
                    // Prevent double-prefixing `/home/ubuntu/foo` -> `/home/ubuntu/home/ubuntu/foo`!
                    let sub = raw_segs[root_segs.len()..].to_vec();
                    let mut p = root.clone();
                    for seg in &sub {
                        p.push(seg);
                    }
                    (p, sub)
                } else if scope == "user_home"
                    && !home_segs.is_empty()
                    && raw_segs.starts_with(&home_segs)
                {
                    let sub = raw_segs[home_segs.len()..].to_vec();
                    let mut p = root.clone();
                    for seg in &sub {
                        p.push(seg);
                    }
                    (p, sub)
                } else {
                    const SYSTEM_ONLY_ROOTS: &[&str] = &[
                        "etc", "var", "usr", "opt", "proc", "sys", "dev", "run", "srv", "mnt",
                        "media", "boot", "tmp", "private", "System", "Users", "home", "root",
                        "Volumes",
                    ];
                    if trimmed.starts_with('/')
                        && raw_segs
                            .first()
                            .is_some_and(|first| SYSTEM_ONLY_ROOTS.contains(&first.as_str()))
                        && !root.join(&raw_segs[0]).exists()
                    {
                        return Err(
                            "FILESYSTEM_SCOPE_DENIED: system path requires --fs-scope full_filesystem"
                                .to_owned(),
                        );
                    }
                    let mut p = root.clone();
                    for seg in &raw_segs {
                        p.push(seg);
                    }
                    (p, raw_segs)
                }
            }
        };

        let carveout = (scope == "sandbox_shared").then(|| self.staging_dir.join("shared_files"));
        let allowed_roots: Vec<PathBuf> = if scope == "full_filesystem" {
            Vec::new()
        } else if scope == "sandbox_shared" {
            vec![root.clone()]
        } else {
            let mut roots = vec![
                root.clone(),
                PathBuf::from(&known.home),
                PathBuf::from(&known.desktop),
                PathBuf::from(&known.downloads),
            ];
            if let Some(ref docs) = known.documents {
                roots.push(PathBuf::from(docs));
            }
            roots
        };

        // Always enforce deepest-existing-ancestor canonical confinement (fail-closed!) and
        // block `self.data_dir` (`host_ed25519.key` / `agent_config.json`) across ALL scopes!
        let check_target = if for_leaf_delete
            && fs::symlink_metadata(&fs_path).is_ok_and(|m| m.file_type().is_symlink())
        {
            if cli_path_touches_data_dir(&fs_path, &self.data_dir, carveout.as_deref(), false) {
                return Err(
                    "FILESYSTEM_SCOPE_DENIED: access to agent data_dir is forbidden".to_owned(),
                );
            }
            fs_path.parent().unwrap_or(&fs_path)
        } else {
            fs_path.as_path()
        };
        verify_cli_canonical_ancestor_within_roots(
            check_target,
            &allowed_roots,
            Some(&self.data_dir),
            carveout.as_deref(),
        )?;

        let display_path = if rel_parts.is_empty() {
            "/".to_owned()
        } else {
            format!("/{}", rel_parts.join("/"))
        };
        let parent_path = if rel_parts.is_empty() {
            None
        } else if rel_parts.len() == 1 {
            Some("/".to_owned())
        } else {
            Some(format!("/{}", rel_parts[..rel_parts.len() - 1].join("/")))
        };
        Ok((fs_path, display_path, parent_path))
    }
}

impl RemoteHostBackend for HeadlessServerBackend {
    fn host_identity(&self) -> (String, String, String) {
        let cfg = self.cfg.read().unwrap();
        (cfg.device_id.clone(), cfg.host_name.clone(), "linux".to_owned())
    }

    fn host_identity_keypair(&self) -> Option<&HostIdentityKeypair> {
        Some(&self.host_key)
    }

    fn pty_manager(&self) -> Option<&PtySessionManager> {
        Some(&self.pty_mgr)
    }

    fn allows_remote_terminal(&self) -> bool {
        self.cfg
            .read()
            .map(|c| c.allow_remote_terminal)
            .unwrap_or(true)
    }

    fn tcp_tunnel_scope(&self) -> &'static str {
        self.effective_port_mapping_scope()
    }

    fn allows_port_mapping(&self) -> bool {
        self.effective_port_mapping_enabled()
    }

    fn port_mapping_scope(&self) -> &'static str {
        self.effective_port_mapping_scope()
    }

    fn min_direct_encryption_mode(&self) -> kuku_proto::DirectCipherMode {
        self.cfg
            .read()
            .map(|c| kuku_proto::DirectCipherMode::parse_min_floor(&c.min_direct_encryption_mode))
            .unwrap_or(kuku_proto::DirectCipherMode::None)
    }

    fn advertised_candidate_addrs(&self) -> Vec<String> {
        let port = self.bound_krp_port.load(Ordering::SeqCst);
        if port == 0 {
            return Vec::new();
        }
        let mut addrs = detect_local_lan_ips(port);
        addrs.truncate(8);
        addrs
    }

    fn wol_registration_config(&self) -> (bool, Vec<String>, Vec<String>) {
        self.cfg
            .read()
            .map(|c| c.wol_registration_tuple())
            .unwrap_or((false, Vec::new(), Vec::new()))
    }

    fn port_mapping_blocked_local_ports(&self) -> Vec<u16> {
        self.effective_port_mapping_blocked_local_ports()
    }

    fn check_mcp_permission(&self, mcp_origin: bool, scope: &str) -> Result<(), String> {
        if !mcp_origin {
            return Ok(());
        }
        let cfg = self
            .cfg
            .read()
            .map_err(|_| "MCP_SCOPE_DENIED: config lock poisoned".to_owned())?;
        if !cfg.mcp_allowed {
            return Err(
                "MCP_SCOPE_DENIED: headless server has not enabled --allow-mcp in agent_config.json"
                    .to_owned(),
            );
        }
        let ok = match scope {
            "terminal" | "terminal_exec" => cfg.mcp_allow_terminal_exec,
            "file_read" => cfg.mcp_allow_file_read,
            "file_write" => cfg.mcp_allow_file_write,
            "screen_capture" | "gui_input" => false,
            _ => false,
        };
        if !ok {
            return Err(format!("MCP_SCOPE_DENIED: scope '{scope}' is disabled on this server"));
        }
        Ok(())
    }

    fn system_telemetry(&self, _target_id: &str) -> Option<RemoteSystemTelemetry> {
        Some(collect_host_system_telemetry(self.pty_mgr.active_count(), false))
    }

    fn requires_pin(&self) -> bool {
        self.cfg
            .read()
            .map(|c| c.pin_argon2_hash.is_some() || c.sealed_pin_verifier_b64.is_some())
            .unwrap_or(false)
    }

    fn has_credential_auth(&self) -> bool {
        self.requires_pin()
    }

    fn trusted_cloud_authority_pubkey(&self) -> Option<String> {
        kuku_remote::trusted_cloud_authority_pubkey()
    }

    fn requires_verification_for(
        &self,
        verified_client_account_uid: Option<&str>,
        _is_self_hosted: bool,
        _is_lan: bool,
    ) -> bool {
        if let (Some(client_uid), Some(host_uid)) = (
            verified_client_account_uid.map(str::trim).filter(|s| !s.is_empty()),
            self.bound_account_user_id(),
        ) && !host_uid.starts_with("private:")
            && client_uid == host_uid
        {
            return false;
        }
        true
    }

    fn verify_pin(&self, pin: Option<&str>) -> bool {
        let Some(candidate) = pin.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let hash_opt = self
            .cfg
            .read()
            .ok()
            .and_then(|c| c.pin_argon2_hash.clone());
        match hash_opt {
            Some(phc) => verify_argon2_pin(&phc, candidate),
            None => false,
        }
    }

    fn verify_trusted_controller(
        &self,
        pubkey_hex: &str,
    ) -> Option<kuku_proto::TrustedControllerEntry> {
        self.trusted_controllers
            .verify_and_touch(pubkey_hex, now_epoch_ms())
    }

    fn enroll_trusted_controller(
        &self,
        controller_id: &str,
        pubkey_hex: &str,
        client_name: &str,
        client_platform: &str,
    ) -> Option<kuku_proto::TrustedControllerEntry> {
        let enrolled = self.trusted_controllers.enroll(
            controller_id,
            pubkey_hex,
            client_name,
            client_platform,
            Vec::new(),
            now_epoch_ms(),
        );
        if let Some(ref e) = enrolled {
            append_audit_event(
                &self.data_dir,
                "trusted_controller_enrolled",
                controller_id,
                Some(&format!(
                    "name={} platform={} fp={}",
                    e.display_name, e.platform, e.pubkey_fingerprint
                )),
            );
        }
        enrolled
    }

    fn check_controller_scope(
        &self,
        controller_pubkey_hex: Option<&str>,
        scope: &str,
    ) -> Result<(), String> {
        if scope == "terminal_exec" && !self.allows_remote_terminal() {
            return Err("TERMINAL_DISABLED: remote terminal is disabled on this server".into());
        }
        if let Some(pk) = controller_pubkey_hex
            && let Some(entry) = self
                .trusted_controllers
                .verify_and_touch(pk, now_epoch_ms())
            && !entry.has_scope(scope)
        {
            return Err(format!("SCOPE_DENIED: controller lacks '{scope}' permission"));
        }
        Ok(())
    }

    fn on_security_event(&self, event: &str, session_id: &str, detail: Option<&str>) {
        append_audit_event(&self.data_dir, event, session_id, detail);
        append_security_audit_record(&self.data_dir, event, session_id, detail);
    }

    fn verify_pin_channel_bound(&self, transcript_id: &[u8; 32], proof: &str) -> Option<bool> {
        let sealed_opt = self
            .cfg
            .read()
            .ok()
            .and_then(|c| c.sealed_pin_verifier_b64.clone())?;
        let mut plain_pin = unseal_pin_for_channel_binding(&self.data_dir, &sealed_opt)?;
        let ok = verify_exact_pin_channel_binding(transcript_id, proof, &plain_pin);
        zeroize_string(&mut plain_pin);
        Some(ok)
    }

    fn bound_account_user_id(&self) -> Option<String> {
        self.cfg.read().ok().and_then(|c| c.bound_user_id.clone())
    }

    fn session_kick_epoch(&self) -> u64 {
        self.kick_epoch.load(Ordering::SeqCst)
    }

    fn session_kick_message(&self) -> (String, String) {
        (
            "kicked_by_host_user".to_owned(),
            "Server administrator terminated active remote sessions".to_owned(),
        )
    }

    fn on_controller_connected(
        &self,
        session_id: &str,
        client_name: &str,
        client_platform: &str,
        peer_desc: &str,
        is_relay: bool,
    ) {
        if let Ok(mut list) = self.active_sessions.lock() {
            list.push(session_id.to_owned());
        }
        append_audit_event(
            &self.data_dir,
            "controller_connected",
            session_id,
            Some(&format!(
                "client={client_name} platform={client_platform} peer={peer_desc} relay={is_relay}"
            )),
        );
    }

    fn on_controller_activity(
        &self,
        session_id: &str,
        activity_kind: &str,
        detail: Option<&str>,
    ) {
        if matches!(
            activity_kind,
            "terminal_session"
                | "terminal_open"
                | "mcp_terminal_open"
                | "terminal_attach"
                | "terminal_close"
                | "exec_command"
                | "mcp_exec_command"
                | "mcp_command"
                | "file_upload"
                | "file_download"
        ) {
            append_audit_event(&self.data_dir, activity_kind, session_id, detail);
        }
    }

    fn on_controller_disconnected(&self, session_id: &str) {
        if let Ok(mut list) = self.active_sessions.lock() {
            list.retain(|s| s != session_id);
        }
        append_audit_event(&self.data_dir, "controller_disconnected", session_id, None);
    }

    fn staging_dir(&self) -> PathBuf {
        self.staging_dir.clone()
    }

    fn list_targets(&self) -> Vec<RemoteTargetSummary> {
        let cfg = self.cfg.read().unwrap();
        let mcp = McpTargetCapabilities {
            mcp_allowed: cfg.mcp_allowed,
            allow_terminal_exec: cfg.mcp_allow_terminal_exec,
            allow_file_read: cfg.mcp_allow_file_read,
            allow_file_write: cfg.mcp_allow_file_write,
            allow_screen_capture: false,
            allow_gui_input: false,
            ..Default::default()
        };
        let mut capabilities = TargetCapabilities::for_linux_server(&cfg.filesystem_scope, mcp);
        let pm_scope = cfg.sanitized_port_mapping_scope();
        let pm_supported = cfg.is_port_mapping_enabled();
        capabilities.port_mapping = Some(PortMappingTargetCapabilities {
            supported: pm_supported,
            scope: pm_scope.to_owned(),
            supports_probe: true,
            supports_socks5_via_tcp: true,
            max_concurrent_streams: 128,
            guest_blocked: false,
        });
        if !cfg.allow_remote_terminal {
            capabilities.terminal = None;
        } else if let Some(ref mut term_caps) = capabilities.terminal {
            term_caps.known_paths = Some(detect_known_user_paths());
            term_caps.supports_tcp_tunnel = self.allows_remote_terminal();
            term_caps.tcp_tunnel_scope = pm_scope.to_owned();
        }
        vec![RemoteTargetSummary {
            id: "primary".to_owned(),
            name: cfg.host_name.clone(),
            status: "online".to_owned(),
            resolution: (0, 0),
            refresh_rate: 0,
            android_api: None,
            capabilities,
            battery_percent: None,
        }]
    }

    fn start_target(&self, _target_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn stop_target(&self, _target_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn clone_target(&self, _target_id: &str, _new_name: Option<&str>) -> Result<String, String> {
        Err("CAPABILITY_UNSUPPORTED: headless server cannot be cloned".to_owned())
    }

    fn list_apps(&self, _target_id: &str) -> Result<Vec<RemoteAppEntry>, String> {
        Ok(Vec::new())
    }

    fn launch_app(
        &self,
        _target_id: &str,
        _package_name: &str,
        _auto_start: bool,
        _orientation: Option<&str>,
    ) -> Result<String, String> {
        Err("CAPABILITY_UNSUPPORTED: headless Linux server has no GUI applications".to_owned())
    }

    fn install_staged_package(
        &self,
        _target_id: &str,
        _package_path: &Path,
        _auto_launch: bool,
    ) -> Result<(Option<String>, String), String> {
        Err("CAPABILITY_UNSUPPORTED: APK installation requires Android target".to_owned())
    }

    fn list_remote_files(
        &self,
        _target_id: &str,
        path: Option<&str>,
    ) -> Result<(String, Option<String>, Vec<RemoteFileEntry>), String> {
        let (fs_dir, display_dir, parent) = self.resolve_scoped_path(path)?;
        let rd = fs::read_dir(&fs_dir)
            .map_err(|e| format!("unable to read directory {display_dir}: {e}"))?;
        let mut entries = Vec::new();
        for item in rd.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let Ok(meta) = item.metadata() else {
                continue;
            };
            let is_dir = meta.is_dir();
            let size_bytes = if is_dir { 0 } else { meta.len() };
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let child_path = if display_dir == "/" {
                format!("/{name}")
            } else {
                format!("{display_dir}/{name}")
            };
            entries.push(RemoteFileEntry {
                name,
                path: child_path,
                is_dir,
                size_bytes,
                modified_ms,
            });
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok((display_dir, parent, entries))
    }

    fn create_remote_dir(&self, _target_id: &str, path: &str) -> Result<(), String> {
        let (fs_dir, display_dir, _) = self.resolve_scoped_path(Some(path))?;
        if display_dir == "/" {
            return Err("cannot recreate root directory".to_owned());
        }
        fs::create_dir_all(&fs_dir).map_err(|e| format!("create_dir failed: {e}"))
    }

    fn delete_remote_file(&self, _target_id: &str, path: &str) -> Result<(), String> {
        let (fs_path, display_path, _) = self.resolve_scoped_path_inner(Some(path), true)?;
        if display_path == "/" {
            return Err("DELETE_PROTECTED_PATH: cannot delete root directory".to_owned());
        }
        let scope = self
            .cfg
            .read()
            .map(|c| c.filesystem_scope.clone())
            .unwrap_or_else(|_| "user_home".to_owned());
        let shared_root = self.fs_root_for_scope(&scope);
        let known = detect_known_user_paths();
        let carveout = (scope == "sandbox_shared").then(|| self.staging_dir.join("shared_files"));
        ensure_cli_safe_delete_target(
            &fs_path,
            &known,
            &shared_root,
            &self.data_dir,
            carveout.as_deref(),
        )?;
        let meta = fs::symlink_metadata(&fs_path).map_err(|e| format!("not found: {e}"))?;
        if meta.file_type().is_symlink() {
            fs::remove_file(&fs_path)
                .or_else(|_| fs::remove_dir(&fs_path))
                .map_err(|e| format!("delete symlink failed: {e}"))
        } else if meta.is_dir() {
            fs::remove_dir_all(&fs_path).map_err(|e| format!("delete dir failed: {e}"))
        } else {
            fs::remove_file(&fs_path).map_err(|e| format!("delete file failed: {e}"))
        }
    }

    fn stat_remote_file(
        &self,
        _target_id: &str,
        path: &str,
    ) -> Result<Option<RemoteFileEntry>, String> {
        let (fs_path, display_path, _) = self.resolve_scoped_path(Some(path))?;
        let Ok(meta) = fs::metadata(&fs_path) else {
            return Ok(None);
        };
        let is_dir = meta.is_dir();
        let size_bytes = if is_dir { 0 } else { meta.len() };
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let name = fs_path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&display_path)
            .to_owned();
        Ok(Some(RemoteFileEntry {
            name,
            path: display_path,
            is_dir,
            size_bytes,
            modified_ms,
        }))
    }

    fn push_staged_file(
        &self,
        target_id: &str,
        staged_path: &Path,
        original_name: &str,
    ) -> Result<String, String> {
        self.push_staged_file_to(target_id, staged_path, original_name, None)
    }

    fn push_staged_file_to(
        &self,
        _target_id: &str,
        staged_path: &Path,
        original_name: &str,
        dest_dir: Option<&str>,
    ) -> Result<String, String> {
        let target_dir_str = dest_dir
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("@downloads/KuKuShare");
        let (fs_dir, display_dir, _) = self.resolve_scoped_path(Some(target_dir_str))?;
        let clean_name = Path::new(original_name)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .unwrap_or("uploaded.bin");
        atomic_stage_server_upload(staged_path, &fs_dir, clean_name)?;
        if display_dir == "/" {
            Ok(format!("/{clean_name}"))
        } else {
            Ok(format!("{display_dir}/{clean_name}"))
        }
    }

    fn stage_remote_file_for_download(
        &self,
        _target_id: &str,
        remote_path: &str,
    ) -> Result<(PathBuf, String, bool), String> {
        let (fs_path, display_path, _) = self.resolve_scoped_path(Some(remote_path))?;
        if display_path == "/" || !fs_path.is_file() {
            return Err("target path is not a regular file".to_owned());
        }
        let name = fs_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("download.bin")
            .to_owned();
        Ok((fs_path, name, false))
    }

    fn latest_frame_seq(&self, _target_id: &str) -> Option<u32> {
        None
    }

    fn latest_rgba_frame(&self, _target_id: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        None
    }

    fn set_clipboard(&self, _target_id: &str, _text: &str) -> Result<(), String> {
        Err("CAPABILITY_UNSUPPORTED: headless Linux server has no GUI clipboard".to_owned())
    }

    fn get_clipboard(&self, _target_id: &str) -> Result<String, String> {
        Err("CAPABILITY_UNSUPPORTED: headless Linux server has no GUI clipboard".to_owned())
    }

    fn dispatch_input(&self, _target_id: &str, _packet: KrpInputPacket) -> Result<(), String> {
        Err("CAPABILITY_UNSUPPORTED: headless Linux server has no GUI display input".to_owned())
    }

    fn send_key_combo(&self, _target_id: &str, combo: &str) -> Result<String, String> {
        let parsed = kuku_proto::parse_key_chord(combo, &[])
            .map_err(|e| format!("INVALID_ARGUMENT: {e}"))?;
        match parsed {
            ParsedKeyAction::SystemMacro("release_all_modifiers") => {
                Ok("no-op modifier release on headless server".into())
            }
            ParsedKeyAction::SystemMacro("sleep") => schedule_headless_power_action(false),
            ParsedKeyAction::SystemMacro("hibernate") => schedule_headless_power_action(true),
            _ => Err(
                "CAPABILITY_UNSUPPORTED: headless Linux server has no GUI keyboard input"
                    .to_owned(),
            ),
        }
    }
}

fn split_cli_validated_segments(input: &str) -> Result<Vec<String>, String> {
    if input.contains('\0') {
        return Err("INVALID_PATH: NUL byte in path segment is forbidden".to_owned());
    }
    let mut v = Vec::new();
    for seg in input.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("PATH_TRAVERSAL_FORBIDDEN: '..' is not allowed".to_owned());
        }
        if seg.contains(':') {
            return Err(
                "INVALID_PATH: ':' in path segment (NTFS ADS / drive escape) is forbidden"
                    .to_owned(),
            );
        }
        v.push(seg.to_owned());
    }
    Ok(v)
}

fn split_cli_win_or_validated_segments(
    input: &str,
    allow_leading_drive: bool,
) -> Result<(Option<String>, Vec<String>), String> {
    if input.contains('\0') {
        return Err("INVALID_PATH: NUL byte in path is forbidden".to_owned());
    }
    let stripped = input
        .strip_prefix(r"\\?\")
        .or_else(|| input.strip_prefix("//?/"))
        .unwrap_or(input);
    if allow_leading_drive {
        let cand = if let Some(after_slash) = stripped.strip_prefix('/')
            && after_slash.len() >= 2
            && after_slash.as_bytes()[0].is_ascii_alphabetic()
            && after_slash.as_bytes()[1] == b':'
            && (after_slash.len() == 2 || matches!(after_slash.as_bytes()[2], b'/' | b'\\'))
        {
            after_slash
        } else {
            stripped
        };
        if cand.len() >= 2
            && cand.as_bytes()[0].is_ascii_alphabetic()
            && cand.as_bytes()[1] == b':'
            && (cand.len() == 2 || matches!(cand.as_bytes()[2], b'/' | b'\\'))
        {
            let drv = cand[..2].to_ascii_uppercase();
            let rest = &cand[2..];
            return Ok((Some(drv), split_cli_validated_segments(rest)?));
        }
    }
    Ok((None, split_cli_validated_segments(stripped)?))
}

fn cli_normalize_path_key_and_depth(p: &Path, case_insensitive: bool) -> (String, usize) {
    let raw = p.to_string_lossy();
    let stripped = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
        .unwrap_or(&raw);
    let unified = stripped.replace('\\', "/");
    let cand = if let Some(after_slash) = unified.strip_prefix('/')
        && after_slash.len() >= 2
        && after_slash.as_bytes()[0].is_ascii_alphabetic()
        && after_slash.as_bytes()[1] == b':'
        && (after_slash.len() == 2 || after_slash.as_bytes()[2] == b'/')
    {
        after_slash
    } else {
        unified.as_str()
    };
    let (drive, rest, has_unix_root) = if cand.len() >= 2
        && cand.as_bytes()[0].is_ascii_alphabetic()
        && cand.as_bytes()[1] == b':'
        && (cand.len() == 2 || cand.as_bytes()[2] == b'/')
    {
        (
            Some(cand[..2].to_ascii_lowercase()),
            &cand[2..],
            false,
        )
    } else {
        (None, cand, cand.starts_with('/'))
    };
    let fold = case_insensitive || drive.is_some();
    let mut segs: Vec<String> = Vec::new();
    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            segs.pop();
            continue;
        }
        segs.push(if fold {
            seg.to_ascii_lowercase()
        } else {
            seg.to_owned()
        });
    }
    let depth = segs.len();
    let key = if let Some(drv) = drive {
        if segs.is_empty() {
            drv
        } else {
            format!("{drv}/{}", segs.join("/"))
        }
    } else if has_unix_root {
        if segs.is_empty() {
            "/".to_owned()
        } else {
            format!("/{}", segs.join("/"))
        }
    } else {
        segs.join("/")
    };
    (key, depth)
}

fn cli_path_key_eq_or_descendant(child_key: &str, root_key: &str) -> bool {
    if root_key.is_empty() {
        return false;
    }
    if child_key == root_key {
        return true;
    }
    if root_key == "/" {
        return child_key.starts_with('/');
    }
    child_key
        .strip_prefix(root_key)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn cli_canonical_non_following(p: &Path) -> Option<PathBuf> {
    let is_sym = fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if !is_sym
        && let Ok(c) = fs::canonicalize(p)
    {
        return Some(c);
    }
    let parent = p.parent()?;
    let name = p.file_name()?;
    fs::canonicalize(parent).ok().map(|cp| cp.join(name))
}

fn cli_path_touches_data_dir(
    target: &Path,
    data_dir: &Path,
    carveout: Option<&Path>,
    block_ancestors: bool,
) -> bool {
    let ci = cfg!(any(target_os = "windows", target_os = "macos"));
    let mut non_following_keys = vec![cli_normalize_path_key_and_depth(target, ci).0];
    if let Some(cnf) = cli_canonical_non_following(target) {
        non_following_keys.push(cli_normalize_path_key_and_depth(&cnf, ci).0);
    }
    let followed_key = fs::canonicalize(target)
        .ok()
        .map(|cf| cli_normalize_path_key_and_depth(&cf, ci).0);

    let mut data_keys = vec![cli_normalize_path_key_and_depth(data_dir, ci).0];
    if let Ok(cd) = fs::canonicalize(data_dir) {
        data_keys.push(cli_normalize_path_key_and_depth(&cd, ci).0);
    }

    let mut carve_keys = Vec::new();
    if let Some(cv) = carveout {
        carve_keys.push(cli_normalize_path_key_and_depth(cv, ci).0);
        if let Ok(ccv) = fs::canonicalize(cv) {
            carve_keys.push(cli_normalize_path_key_and_depth(&ccv, ci).0);
        }
    }

    for tk in &non_following_keys {
        if !carve_keys.is_empty()
            && carve_keys
                .iter()
                .any(|ck| cli_path_key_eq_or_descendant(tk, ck))
        {
            continue;
        }
        for dk in &data_keys {
            if cli_path_key_eq_or_descendant(tk, dk)
                || (block_ancestors && cli_path_key_eq_or_descendant(dk, tk))
            {
                return true;
            }
        }
    }
    if let Some(ref fk) = followed_key
        && (carve_keys.is_empty()
            || !carve_keys
                .iter()
                .any(|ck| cli_path_key_eq_or_descendant(fk, ck)))
    {
        for dk in &data_keys {
            if cli_path_key_eq_or_descendant(fk, dk) {
                return true;
            }
        }
    }
    false
}

fn verify_cli_canonical_ancestor_within_roots(
    fs_path: &Path,
    allowed_roots: &[PathBuf],
    data_dir: Option<&Path>,
    carveout: Option<&Path>,
) -> Result<(), String> {
    let mut cur_opt = Some(fs_path);
    let mut found_existing: Option<&Path> = None;
    while let Some(cur) = cur_opt {
        if !cur.as_os_str().is_empty() && fs::symlink_metadata(cur).is_ok() {
            found_existing = Some(cur);
            break;
        }
        cur_opt = cur.parent();
    }
    let cur = found_existing.ok_or_else(|| {
        "FILESYSTEM_SCOPE_DENIED: no existing ancestor directory found".to_owned()
    })?;
    let canon_cur = fs::canonicalize(cur).map_err(|e| {
        format!("FILESYSTEM_SCOPE_DENIED: canonicalization of ancestor failed: {e}")
    })?;
    let canon_prospective = match fs_path.strip_prefix(cur) {
        Ok(rel) if !rel.as_os_str().is_empty() => canon_cur.join(rel),
        _ => canon_cur.clone(),
    };

    if !allowed_roots.is_empty() {
        let canon_roots: Vec<PathBuf> = allowed_roots
            .iter()
            .filter_map(|r| fs::canonicalize(r).ok())
            .collect();
        if canon_roots.is_empty() {
            return Err(
                "FILESYSTEM_SCOPE_DENIED: allowed filesystem_scope roots cannot be canonicalized"
                    .to_owned(),
            );
        }
        let ok = canon_roots
            .iter()
            .any(|cr| canon_cur.starts_with(cr) && canon_prospective.starts_with(cr));
        if !ok {
            return Err(
                "FILESYSTEM_SCOPE_DENIED: canonical ancestor escapes allowed filesystem_scope"
                    .to_owned(),
            );
        }
    }

    if let Some(dd) = data_dir
        && (cli_path_touches_data_dir(fs_path, dd, carveout, false)
            || cli_path_touches_data_dir(&canon_cur, dd, carveout, false)
            || cli_path_touches_data_dir(&canon_prospective, dd, carveout, false))
    {
        return Err("FILESYSTEM_SCOPE_DENIED: access to agent data_dir is forbidden".to_owned());
    }
    Ok(())
}

fn ensure_cli_safe_delete_target(
    fs_path: &Path,
    known: &KnownUserPaths,
    shared_root: &Path,
    data_dir: &Path,
    carveout: Option<&Path>,
) -> Result<(), String> {
    if fs_path.as_os_str().is_empty() || fs_path.parent().is_none() {
        return Err("DELETE_PROTECTED_PATH: refusing to delete filesystem root".to_owned());
    }
    let ci = cfg!(any(target_os = "windows", target_os = "macos"));
    let (norm_key, depth) = cli_normalize_path_key_and_depth(fs_path, ci);
    let (lower_key, _) = cli_normalize_path_key_and_depth(fs_path, true);
    let normal_comp_count = fs_path
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .count();
    if depth < 2 || ( !lower_key.contains(':') && normal_comp_count < 2 ) {
        return Err(format!(
            "DELETE_PROTECTED_PATH: refusing to delete top-level root path '{}'",
            fs_path.display()
        ));
    }

    const PROTECTED_SYSTEM_KEYS: &[&str] = &[
        "/",
        "/users",
        "/home",
        "/volumes",
        "/var",
        "/private/var",
        "/etc",
        "/private/etc",
        "/tmp",
        "/private/tmp",
        "/system",
        "/root",
        "c:",
        "c:/users",
        "c:/windows",
        "c:/program files",
        "c:/program files (x86)",
        "c:/programdata",
    ];
    let check_sys_key = |k_lower: &str| -> bool {
        if PROTECTED_SYSTEM_KEYS.contains(&k_lower) {
            return true;
        }
        if k_lower.len() >= 2
            && k_lower.as_bytes()[0].is_ascii_alphabetic()
            && k_lower.as_bytes()[1] == b':'
        {
            let after_drv = &k_lower[2..];
            if matches!(
                after_drv,
                ""
                    | "/users"
                    | "/windows"
                    | "/program files"
                    | "/program files (x86)"
                    | "/programdata"
            ) {
                return true;
            }
        }
        false
    };
    if check_sys_key(&lower_key) {
        return Err(format!(
            "DELETE_PROTECTED_PATH: refusing to delete protected system root '{}'",
            fs_path.display()
        ));
    }

    let mut cand_keys = vec![norm_key];
    if let Some(cnf) = cli_canonical_non_following(fs_path) {
        let (ck, cdepth) = cli_normalize_path_key_and_depth(&cnf, ci);
        let (clower, _) = cli_normalize_path_key_and_depth(&cnf, true);
        if cdepth < 2 || check_sys_key(&clower) {
            return Err(format!(
                "DELETE_PROTECTED_PATH: canonical target '{}' is a protected system root",
                cnf.display()
            ));
        }
        cand_keys.push(ck);
    }

    let mut protected_roots: Vec<PathBuf> = vec![
        PathBuf::from(&known.home),
        PathBuf::from(&known.desktop),
        PathBuf::from(&known.downloads),
        PathBuf::from(&known.temp),
        std::env::temp_dir(),
        shared_root.to_path_buf(),
        shared_root.join(".kuku-tmp"),
    ];
    if let Some(ref docs) = known.documents {
        protected_roots.push(PathBuf::from(docs));
    }
    if let Some(cv) = carveout {
        protected_roots.push(cv.to_path_buf());
    }
    for pr in &protected_roots {
        if pr.as_os_str().is_empty() {
            continue;
        }
        let (pk, _) = cli_normalize_path_key_and_depth(pr, ci);
        if cand_keys.iter().any(|ck| ck == &pk) {
            return Err(format!(
                "DELETE_PROTECTED_PATH: refusing to delete protected user/app directory '{}'",
                fs_path.display()
            ));
        }
        if let Ok(cpr) = fs::canonicalize(pr) {
            let (cpk, _) = cli_normalize_path_key_and_depth(&cpr, ci);
            if cand_keys.iter().any(|ck| ck == &cpk) {
                return Err(format!(
                    "DELETE_PROTECTED_PATH: refusing to delete protected directory '{}'",
                    fs_path.display()
                ));
            }
        }
    }

    if cli_path_touches_data_dir(fs_path, data_dir, carveout, true) {
        return Err(
            "DELETE_PROTECTED_PATH: refusing to delete agent data_dir or its ancestors/contents"
                .to_owned(),
        );
    }
    Ok(())
}

fn detect_known_user_paths() -> KnownUserPaths {
    let home = HeadlessServerBackend::detect_user_home_dir()
        .to_string_lossy()
        .trim_end_matches('/')
        .to_owned();
    let xdg_raw = fs::read_to_string(format!("{home}/.config/user-dirs.dirs")).ok();
    let resolve_xdg = |key: &str, sub: &str| -> String {
        if let Ok(v) = std::env::var(key) {
            let t = v.trim();
            if !t.is_empty() {
                return t.to_owned();
            }
        }
        if let Some(ref raw) = xdg_raw {
            for line in raw.lines() {
                let tr = line.trim();
                if tr.starts_with('#') || !tr.starts_with(key) {
                    continue;
                }
                if let Some(eq_val) = tr[key.len()..].trim().strip_prefix('=') {
                    let unq = eq_val.trim().trim_matches('"');
                    if !unq.is_empty() {
                        return if let Some(tail) = unq.strip_prefix("$HOME") {
                            format!("{home}{tail}")
                        } else {
                            unq.to_owned()
                        };
                    }
                }
            }
        }
        format!("{home}/{sub}")
    };
    KnownUserPaths {
        desktop: resolve_xdg("XDG_DESKTOP_DIR", "Desktop"),
        downloads: resolve_xdg("XDG_DOWNLOAD_DIR", "Downloads"),
        documents: Some(resolve_xdg("XDG_DOCUMENTS_DIR", "Documents")),
        home,
        temp: std::env::temp_dir().to_string_lossy().into_owned(),
    }
}

fn atomic_stage_server_upload(
    staged_path: &Path,
    fs_dir: &Path,
    clean_name: &str,
) -> Result<PathBuf, String> {
    fs::create_dir_all(fs_dir).map_err(|e| format!("unable to create destination dir: {e}"))?;
    let part_path = fs_dir.join(format!(
        ".kuku-upload-{}.part",
        uuid::Uuid::new_v4().simple()
    ));
    let mut src_f =
        fs::File::open(staged_path).map_err(|e| format!("unable to open staged file: {e}"))?;
    let write_res = (|| -> Result<(), String> {
        let mut part_f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)
            .map_err(|e| format!("unable to create .part upload file: {e}"))?;
        std::io::copy(&mut src_f, &mut part_f)
            .map_err(|e| format!("unable to write .part upload file: {e}"))?;
        part_f
            .flush()
            .and_then(|_| part_f.sync_all())
            .map_err(|e| format!("unable to flush .part upload file: {e}"))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&part_path);
        return Err(err);
    }
    let dest = fs_dir.join(clean_name);
    if let Err(e) = fs::rename(&part_path, &dest) {
        let _ = fs::remove_file(&part_path);
        return Err(format!("atomic rename failed: {e}"));
    }
    Ok(dest)
}

fn schedule_headless_power_action(hibernate: bool) -> Result<String, String> {
    let power_state = fs::read_to_string("/sys/power/state").map_err(|e| {
        format!("CAPABILITY_UNSUPPORTED: unable to read /sys/power/state on server: {e}")
    })?;
    let power_disk = fs::read_to_string("/sys/power/disk").ok();
    let has_tok = |want: &str| power_state.split_whitespace().any(|t| t == want);
    if hibernate {
        if !has_tok("disk") || power_disk.as_deref().is_some_and(|d| d.contains("[disabled]")) {
            return Err(
                "CAPABILITY_UNSUPPORTED: Linux /sys/power/state does not advertise hibernation ('disk') on this server"
                    .into(),
            );
        }
    } else if !has_tok("mem") && !has_tok("freeze") && !has_tok("standby") {
        return Err(
            "CAPABILITY_UNSUPPORTED: Linux /sys/power/state does not advertise sleep ('mem'/'freeze') on this server"
                .into(),
        );
    }
    if !cfg!(test) {
        let verb = if hibernate { "hibernate" } else { "suspend" };
        let _ = std::thread::Builder::new()
            .name("kuku-srv-pwr".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(800));
                kuku_remote::cloud::notify_host_power_suspending_and_wait(
                    Duration::from_millis(400),
                );
                let ok = std::process::Command::new("systemctl")
                    .arg(verb)
                    .status()
                    .is_ok_and(|s| s.success());
                if !ok {
                    let _ = std::process::Command::new("loginctl").arg(verb).status();
                }
                kuku_remote::cloud::set_host_power_suspended(false);
            });
    }
    Ok(format!(
        "scheduled server {} (800ms flush delay)",
        if hibernate { "hibernate" } else { "sleep" }
    ))
}

fn build_systemd_unit(exe_path: &Path, data_dir: &Path, user_mode: bool) -> String {
    let wanted_by = if user_mode {
        "default.target"
    } else {
        "multi-user.target"
    };
    let oom_line = if user_mode {
        ""
    } else {
        "OOMScoreAdjust=-500\n"
    };
    format!(
        "[Unit]\n\
         Description=KuKu Remote Headless Server Agent (Zero-SSH E2EE PTY & MCP Host)\n\
         After=network-online.target\n\
         Wants=network-online.target\n\n\
         [Service]\n\
         Type=simple\n\
         ExecStart=\"{}\" daemon --data-dir \"{}\"\n\
         Restart=always\n\
         RestartSec=3\n\
         UMask=0077\n\
         {oom_line}\
         KillMode=process\n\n\
         [Install]\n\
         WantedBy={wanted_by}\n",
        exe_path.display(),
        data_dir.display()
    )
}

#[cfg(feature = "cloud")]
fn compute_sas_code_6(pubkey_hex: &str, qr_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"kuku-qr-sas-v1:");
    hasher.update(pubkey_hex.as_bytes());
    hasher.update(b":");
    hasher.update(qr_id.as_bytes());
    let digest = hasher.finalize();
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{num:06}")
}

/// Computes exponential reconnect backoff (`1_000ms` base -> `30_000ms` cap) with `±20%` bounded
/// jitter (`800ms..=36_000ms`) so server fleets never thunder-herd Cloud/Relay endpoints after
/// transient network partitions.
#[cfg(feature = "cloud")]
pub fn compute_signal_backoff_ms(attempt: u32, jitter_seed: u64) -> u64 {
    const BASE_MS: u64 = 1_000;
    const MAX_CAP_MS: u64 = 30_000;
    let shift = attempt.min(5);
    let exp_ms = BASE_MS.saturating_mul(1u64 << shift).min(MAX_CAP_MS);
    // Mix `jitter_seed` via SplitMix64 into `[-200, +200]` permille (`0.80x ..= 1.20x`).
    let mut z = jitter_seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    let permille = 800u64 + (z % 401);
    ((exp_ms.saturating_mul(permille)) / 1_000).clamp(800, 36_000)
}

fn read_live_daemon_pid(data_dir: &Path) -> Option<u32> {
    let raw = fs::read_to_string(data_dir.join("daemon.pid")).ok()?;
    let pid = raw.trim().parse::<u32>().ok().filter(|&p| p > 1)?;
    #[cfg(unix)]
    {
        let alive = unsafe {
            libc::kill(pid as libc::pid_t, 0) == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        };
        if !alive {
            return None;
        }
    }
    Some(pid)
}

fn detect_systemd_unit_installed() -> Option<String> {
    for candidate in [
        PathBuf::from("/etc/systemd/system/kuku-remote-agent.service"),
        PathBuf::from("/lib/systemd/system/kuku-remote-agent.service"),
    ] {
        if candidate.is_file() {
            return Some(candidate.display().to_string());
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let user_unit = home.join(".config/systemd/user/kuku-remote-agent.service");
        if user_unit.is_file() {
            return Some(user_unit.display().to_string());
        }
    }
    None
}

const DESKTOP_PRELOGIN_SYSTEMD_UNIT_PATH: &str = "/etc/systemd/system/kuku-remote.service";

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesktopPreloginServiceSummary {
    unit_path: String,
    active_state: Option<String>,
    enabled_state: Option<String>,
}

fn format_desktop_prelogin_service_status(summary: &DesktopPreloginServiceSummary) -> String {
    let active = summary
        .active_state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    let enabled = summary
        .enabled_state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    format!(
        "installed at {} (active={active}, enabled={enabled}; run 'systemctl status kuku-remote.service')",
        summary.unit_path
    )
}

fn detect_desktop_prelogin_service_at(
    unit_path: &Path,
    query_state: impl Fn(&str) -> Option<String>,
) -> Option<DesktopPreloginServiceSummary> {
    if !unit_path.is_file() {
        return None;
    }
    Some(DesktopPreloginServiceSummary {
        unit_path: unit_path.display().to_string(),
        active_state: query_state("is-active"),
        enabled_state: query_state("is-enabled"),
    })
}

fn detect_desktop_prelogin_service() -> Option<DesktopPreloginServiceSummary> {
    detect_desktop_prelogin_service_at(Path::new(DESKTOP_PRELOGIN_SYSTEMD_UNIT_PATH), |verb| {
        let out = std::process::Command::new("systemctl")
            .args([verb, "kuku-remote.service"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if text.is_empty() { None } else { Some(text) }
    })
}

#[cfg(feature = "cloud")]
fn ensure_bootstrap_pin_sealed(data_dir: &Path, cfg: &mut AgentDaemonConfig) -> Result<(), String> {
    if cfg.pin_argon2_hash.is_none() || cfg.sealed_pin_verifier_b64.is_none() {
        let mut bootstrap_pin = generate_strong_random_pin();
        let (phc, sealed) = hash_and_seal_pin(data_dir, &bootstrap_pin)?;
        cfg.pin_argon2_hash = Some(phc);
        cfg.sealed_pin_verifier_b64 = Some(sealed);
        zeroize_string(&mut bootstrap_pin);
    }
    Ok(())
}

#[cfg(feature = "cloud")]
fn notify_or_start_agent_daemon(data_dir: &Path) {
    #[cfg(unix)]
    {
        if let Some(pid) = read_live_daemon_pid(data_dir) {
            unsafe {
                let _ = libc::kill(pid as i32, libc::SIGHUP);
            }
            return;
        }
        let is_root = unsafe { libc::geteuid() } == 0;
        if is_root && Path::new("/etc/systemd/system/kuku-remote-agent.service").is_file() {
            let _ = std::process::Command::new("systemctl")
                .args(["start", "kuku-remote-agent.service"])
                .status();
        } else if !is_root
            && let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
            && home
                .join(".config/systemd/user/kuku-remote-agent.service")
                .is_file()
        {
            let _ = std::process::Command::new("systemctl")
                .args(["--user", "start", "kuku-remote-agent.service"])
                .status();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
    }
}

fn print_usage() {
    eprintln!(
        "kuku-remote-agent v{} — Headless E2EE Remote Terminal & MCP Server Agent\n\n\
         USAGE:\n\
           kuku-remote-agent daemon [--data-dir <dir>] [--name <name>] [--port <u16>] [--fs-scope user_home|full_filesystem] [--allow-mcp]\n\
           kuku-remote-agent set-pin [--data-dir <dir>] [--stdin | --pin <code> | --clear]\n\
           kuku-remote-agent bind | login [--data-dir <dir>] [--name <name>] [--token <kkenr_...>] [--allow-mcp] [--cloud-url <url>] [--email <email> [--password-stdin]]\n\
           kuku-remote-agent enroll [--token] <kkenr_...> [--data-dir <dir>] [--name <name>] [--allow-mcp] [--cloud-url <url>]\n\
           kuku-remote-agent private-relay [--data-dir <dir>] --ws-url <ws://host:port> [--key <access_key>]\n\
           kuku-remote-agent status | --status [--data-dir <dir>] [--json]\n\
           kuku-remote-agent doctor | --doctor [--data-dir <dir>] [--json]\n\
           kuku-remote-agent trusted <list|revoke|clear> [id_or_pubkey] [--data-dir <dir>] [--json]\n\
           kuku-remote-agent audit [--data-dir <dir>] [--tail <lines>]\n\
           kuku-remote-agent lterm <list|new|attach|has|kill|rename> [args] [--json]\n\
           kuku-remote-agent term -d <host:port> [--pin <code>] <list|new|has|kill|rename|exec> [args] [--json]\n\
           kuku-remote-agent wol <status|enable|disable> [--mac <AA:BB:..>] [--broadcast <IP>] [--apply-os] [--confirm-bios] [--data-dir <dir>] [--json]\n\
           kuku-remote-agent kick-all [--data-dir <dir>]\n\
           kuku-remote-agent systemd-install [--data-dir <dir>] [--user] [--write <unit_path>]\n",
        env!("KUKU_NATIVE_BUILD_VERSION")
    );
}

#[tokio::main]
async fn main() {
    kuku_proto::register_native_build_version(env!("KUKU_NATIVE_BUILD_VERSION"));
    kuku_proto::register_native_release_key(env!("KUKU_DERIVED_RELEASE_KEY"));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let subcmd = args.first().map(String::as_str).unwrap_or("help");

    if matches!(subcmd, "--version" | "-V" | "version") {
        println!("kuku-remote-agent {}", env!("KUKU_NATIVE_BUILD_VERSION"));
        return;
    }
    if matches!(subcmd, "--help" | "-h" | "help") {
        print_usage();
        return;
    }

    let mut data_dir = resolve_default_data_dir();
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--data-dir" && i + 1 < args.len() {
            data_dir = PathBuf::from(&args[i + 1]);
            break;
        }
        i += 1;
    }

    let _ = init_global_controller_identity(&data_dir);
    init_global_pinned_hosts(&data_dir);
    #[cfg(feature = "cloud")]
    kuku_remote::init_cloud_authority_cache_dir(&data_dir);

    let rest = args.get(1..).unwrap_or(&[]);
    if let Err(err) = run_cli(subcmd, rest, &data_dir).await {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

async fn run_cli(subcmd: &str, rest: &[String], data_dir: &Path) -> Result<(), String> {
    match subcmd {
        "set-pin" => {
            let mut cfg = AgentDaemonConfig::load_or_init(data_dir)?;
            if rest.iter().any(|a| a == "--clear") {
                let mut next_pin = generate_strong_random_pin();
                let (phc, sealed) = hash_and_seal_pin(data_dir, &next_pin)?;
                cfg.pin_argon2_hash = Some(phc);
                cfg.sealed_pin_verifier_b64 = Some(sealed);
                cfg.save_atomic(data_dir)?;
                clear_host_auth_brute_force_lockout(&cfg.device_id);
                rotate_host_reconnect_secret_epoch();
                append_audit_event(data_dir, "pin_rotated_random", "local_cli", None);
                println!("Rotated Security PIN to new random zero-trust PIN: {next_pin}");
                zeroize_string(&mut next_pin);
                return Ok(());
            }
            let mut raw_pin = String::new();
            if let Some(pos) = rest.iter().position(|a| a == "--pin") {
                raw_pin = rest.get(pos + 1).cloned().unwrap_or_default();
            } else {
                if !rest.iter().any(|a| a == "--stdin") {
                    eprint!("Enter new Security PIN (8-32 chars, >=2 character types): ");
                    let _ = std::io::stderr().flush();
                }
                std::io::stdin()
                    .read_line(&mut raw_pin)
                    .map_err(|e| format!("failed reading PIN from stdin: {e}"))?;
            }
            let res = hash_and_seal_pin(data_dir, &raw_pin);
            zeroize_string(&mut raw_pin);
            let (phc, sealed) = res?;
            cfg.pin_argon2_hash = Some(phc);
            cfg.sealed_pin_verifier_b64 = Some(sealed);
            cfg.save_atomic(data_dir)?;
            clear_host_auth_brute_force_lockout(&cfg.device_id);
            rotate_host_reconnect_secret_epoch();
            append_audit_event(data_dir, "pin_updated_argon2id", "local_cli", None);
            println!("Security PIN updated (Argon2id + ChaCha20-Poly1305 sealed).");
            Ok(())
        }
        "trusted" => {
            let vault = TrustedControllerVault::load_or_create(data_dir)?;
            let json_mode = rest.iter().any(|a| a == "--json");
            let pos: Vec<&str> = rest
                .iter()
                .filter(|a| !a.starts_with('-'))
                .map(String::as_str)
                .collect();
            let action = pos.first().copied().unwrap_or("list");
            match action {
                "list" | "ls" => {
                    let list = vault.list_active(now_epoch_ms());
                    if json_mode {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&list).unwrap_or_else(|_| "[]".into())
                        );
                    } else if list.is_empty() {
                        println!("No trusted Ed25519 controllers enrolled.");
                    } else {
                        for e in list {
                            println!(
                                "{}\t{}\t{}\t{}",
                                e.pubkey_fingerprint, e.display_name, e.platform, e.controller_id
                            );
                        }
                    }
                    Ok(())
                }
                "revoke" | "rm" => {
                    let target = pos
                        .get(1)
                        .copied()
                        .ok_or_else(|| "usage: trusted revoke <controller_id_or_pubkey>".to_owned())?;
                    let removed = vault.revoke(target, now_epoch_ms());
                    if removed {
                        rotate_host_reconnect_secret_epoch();
                        append_audit_event(
                            data_dir,
                            "trusted_controller_revoked",
                            "local_cli",
                            Some(&format!("target={target}")),
                        );
                    }
                    println!("revoked={removed}");
                    Ok(())
                }
                "clear" => {
                    let count = vault.clear_all(now_epoch_ms());
                    if count > 0 {
                        rotate_host_reconnect_secret_epoch();
                        append_audit_event(
                            data_dir,
                            "trusted_controllers_cleared",
                            "local_cli",
                            Some(&format!("count={count}")),
                        );
                    }
                    println!("cleared={count}");
                    Ok(())
                }
                other => Err(format!("unknown trusted action '{other}' (expected list|revoke|clear)")),
            }
        }
        "bind" | "login" | "enroll" => {
            #[cfg(not(feature = "cloud"))]
            {
                let _ = rest;
                Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
            }
            #[cfg(feature = "cloud")]
            {
            let mut cfg = AgentDaemonConfig::load_or_init(data_dir)?;
            let host_key = HostIdentityKeypair::load_or_generate(data_dir)?;
            let mut cloud_url = DEFAULT_OFFICIAL_CLOUD_URL.to_owned();
            let mut email = String::new();
            let mut enroll_token = String::new();
            let mut custom_name: Option<String> = None;
            let mut allow_mcp_flag = false;
            let mut j = 0usize;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--cloud-url" if j + 1 < rest.len() => {
                        cloud_url = rest[j + 1].trim().trim_end_matches('/').to_owned();
                        j += 2;
                    }
                    "--name" if j + 1 < rest.len() => {
                        let nm = rest[j + 1].trim();
                        if !nm.is_empty() {
                            custom_name = Some(nm.chars().take(64).collect());
                        }
                        j += 2;
                    }
                    "--email" if j + 1 < rest.len() => {
                        email = rest[j + 1].trim().to_owned();
                        j += 2;
                    }
                    "--token" | "--enroll" if j + 1 < rest.len() => {
                        enroll_token = rest[j + 1].trim().to_owned();
                        j += 2;
                    }
                    "--allow-mcp" => {
                        allow_mcp_flag = true;
                        j += 1;
                    }
                    "--data-dir" if j + 1 < rest.len() => {
                        j += 2;
                    }
                    arg if subcmd == "enroll" && !arg.starts_with('-') && enroll_token.is_empty() => {
                        enroll_token = arg.trim().to_owned();
                        j += 1;
                    }
                    arg if arg.starts_with("kkenr_") && enroll_token.is_empty() => {
                        enroll_token = arg.trim().to_owned();
                        j += 1;
                    }
                    _ => j += 1,
                }
            }
            if subcmd == "enroll" && enroll_token.is_empty() {
                return Err(
                    "usage: kuku-remote-agent enroll [--token] <kkenr_...> [--name <name>] [--allow-mcp]"
                        .to_owned(),
                );
            }
            let explicit_name_set = custom_name.is_some();
            if let Some(nm) = custom_name {
                cfg.host_name = nm;
            }
            if allow_mcp_flag {
                cfg.mcp_allowed = true;
            }
            cfg.save_atomic(data_dir)?;

            let cli = CloudClient::new(&cloud_url);

            // Fast-path Mode 0: One-Click Single-Use Device Enrollment Token (`kkenr_...`)!
            if !enroll_token.is_empty() {
                let redeem_req = CloudDeviceEnrollRedeemRequest {
                    enroll_token,
                    device_id: cfg.device_id.clone(),
                    device_name: cfg.host_name.clone(),
                    os_platform: "linux_server".to_owned(),
                    node_kind: RemoteNodeKind::LinuxServer,
                    apk_flavor: None,
                    public_key_hex: host_key.pubkey_hex(),
                };
                let redeemed = cli.redeem_device_enroll_token(&redeem_req).await?;
                if !explicit_name_set
                    && let Some(preset) = redeemed.preset_name.filter(|s| !s.trim().is_empty())
                {
                    cfg.host_name = preset;
                }
                if redeemed.allow_mcp {
                    cfg.mcp_allowed = true;
                }
                ensure_bootstrap_pin_sealed(data_dir, &mut cfg)?;
                save_cloud_session(
                    data_dir,
                    &PersistedCloudSession {
                        cloud_base_url: cloud_url.clone(),
                        access_token: redeemed.login.access_token,
                        refresh_token: redeemed.login.refresh_token,
                        lease: redeemed.login.lease.clone(),
                    },
                )?;
                cfg.bound_user_id = Some(redeemed.login.lease.user_id.clone());
                cfg.save_atomic(data_dir)?;
                append_audit_event(
                    data_dir,
                    "cloud_token_enrolled",
                    "local_cli",
                    Some(&format!("user_id={}", redeemed.login.lease.user_id)),
                );
                notify_or_start_agent_daemon(data_dir);
                println!(
                    "  [Online] Enrolled {} ({} · Peer ID: {}) into KuKu Cloud account {}.",
                    cfg.host_name,
                    cfg.device_id,
                    derive_peer_code(&cfg.device_id),
                    redeemed.login.lease.email
                );
                return Ok(());
            }

            // Default Mode A (`docs/11` §4.2): Zero-password Cloud QR / Shortcode Pairing!
            if email.is_empty() {
                let create_req = CloudQrCreateRequest {
                    device_id: cfg.device_id.clone(),
                    device_name: cfg.host_name.clone(),
                    os_platform: "linux_server".to_owned(),
                    node_kind: RemoteNodeKind::LinuxServer,
                    apk_flavor: None,
                    public_key_hex: host_key.pubkey_hex(),
                };
                let created = cli.qr_create(&create_req).await?;
                let cloud_trimmed = cloud_url.trim().trim_end_matches('/');
                let is_default_cloud = cloud_trimmed.is_empty()
                    || cloud_trimmed
                        .eq_ignore_ascii_case(DEFAULT_OFFICIAL_CLOUD_URL.trim_end_matches('/'))
                    || cloud_trimmed.eq_ignore_ascii_case("https://api.kukuvm.com")
                    || cloud_trimmed.eq_ignore_ascii_case("https://cloud.kukuvm.com")
                    || cloud_trimmed.eq_ignore_ascii_case("https://control-remote.kukuvm.com");
                let cloud_tail = if is_default_cloud {
                    String::new()
                } else {
                    format!("&cloud={}", percent_encode(cloud_trimmed))
                };
                let qr_uri = format!(
                    "kukuremote://qrlogin?id=1&dev=w&os=linux_server&cid={}{cloud_tail}",
                    percent_encode(&created.qr_id),
                );
                let sas = compute_sas_code_6(&host_key.pubkey_hex(), &created.qr_id);
                println!("╭────────────────────────────────────────────────────────────────────╮");
                println!("│  KuKu Remote Headless Server Zero-Password Cloud Pairing           │");
                println!("╰────────────────────────────────────────────────────────────────────╯");
                println!("  Server Name : {}", cfg.host_name);
                println!("  Device ID   : {} (Peer ID: {})", cfg.device_id, derive_peer_code(&cfg.device_id));
                println!("  SAS Code    : {}-{}  (verify on your phone / PC)", &sas[..3], &sas[3..]);
                println!("  Pairing ID  : {}", created.qr_id);
                println!("  Pairing URI : {qr_uri}");
                if let Some(qr_art) = render_qr_half_blocks(&qr_uri) {
                    println!("\n{qr_art}");
                }
                println!("\nOpen KuKu Remote on your signed-in phone or PC -> Scan / Paste Pairing URI to authorize (valid 3m)...");

                let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
                let mut announced_scan = false;
                let mut poll_err_attempt = 0u32;
                while tokio::time::Instant::now() < deadline {
                    let sleep_ms = if poll_err_attempt == 0 {
                        1_500
                    } else {
                        compute_signal_backoff_ms(poll_err_attempt.saturating_sub(1), now_epoch_ms())
                            .min(6_000)
                    };
                    tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                    match cli.qr_status(&created.qr_id, &created.secret).await {
                        Ok(st) => {
                            poll_err_attempt = 0;
                            if st.status == "scanned" && !announced_scan {
                                announced_scan = true;
                                println!(
                                    "  [Scanned] {} — please tap Confirm on your device...",
                                    st.scanner_email.as_deref().unwrap_or("authorized device")
                                );
                            }
                            if let Some(resp) = st.login {
                                save_cloud_session(
                                    data_dir,
                                    &PersistedCloudSession {
                                        cloud_base_url: cloud_url.clone(),
                                        access_token: resp.access_token,
                                        refresh_token: resp.refresh_token,
                                        lease: resp.lease.clone(),
                                    },
                                )?;
                                cfg.bound_user_id = Some(resp.lease.user_id.clone());
                                ensure_bootstrap_pin_sealed(data_dir, &mut cfg)?;
                                cfg.save_atomic(data_dir)?;
                                append_audit_event(
                                    data_dir,
                                    "cloud_qr_bound",
                                    "local_cli",
                                    Some(&format!("user_id={}", resp.lease.user_id)),
                                );
                                notify_or_start_agent_daemon(data_dir);
                                println!(
                                    "  [Confirmed] Bound {} ({}) to KuKu Cloud account {}.",
                                    cfg.host_name, cfg.device_id, resp.lease.email
                                );
                                return Ok(());
                            }
                            if st.status == "expired" {
                                break;
                            }
                        }
                        Err(_) => {
                            poll_err_attempt = poll_err_attempt.saturating_add(1);
                        }
                    }
                }
                return Err("QR pairing challenge expired before confirmation; re-run 'kuku-remote-agent bind'".to_owned());
            }

            let mut password = String::new();
            if !rest.iter().any(|a| a == "--password-stdin") {
                eprint!("Enter KuKu Cloud password for {email}: ");
                let _ = std::io::stderr().flush();
            }
            std::io::stdin()
                .read_line(&mut password)
                .map_err(|e| format!("failed reading password: {e}"))?;
            let clean_pw = password.trim().to_owned();
            zeroize_string(&mut password);

            let login_req = CloudLoginRequest {
                email: email.clone(),
                password: clean_pw,
                device_id: cfg.device_id.clone(),
                device_name: cfg.host_name.clone(),
                os_platform: "linux".to_owned(),
                node_kind: RemoteNodeKind::LinuxServer,
                apk_flavor: None,
                public_key_hex: host_key.pubkey_hex(),
            };
            let resp = cli.login(&login_req).await?;
            save_cloud_session(
                data_dir,
                &PersistedCloudSession {
                    cloud_base_url: cloud_url.clone(),
                    access_token: resp.access_token,
                    refresh_token: resp.refresh_token,
                    lease: resp.lease.clone(),
                },
            )?;
            cfg.bound_user_id = Some(resp.lease.user_id.clone());
            ensure_bootstrap_pin_sealed(data_dir, &mut cfg)?;
            cfg.save_atomic(data_dir)?;
            append_audit_event(
                data_dir,
                "cloud_account_bound",
                "local_cli",
                Some(&format!("user_id={}", resp.lease.user_id)),
            );
            notify_or_start_agent_daemon(data_dir);
            println!(
                "Bound {} ({}) to KuKu Cloud user {}.",
                cfg.host_name, cfg.device_id, resp.lease.email
            );
            Ok(())
            }
        }
        "private-relay" => {
            let cfg = AgentDaemonConfig::load_or_init(data_dir)?;
            let mut ws_url = String::new();
            let mut access_key: Option<String> = None;
            let mut j = 0usize;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--ws-url" if j + 1 < rest.len() => {
                        ws_url = rest[j + 1].trim().to_owned();
                        j += 2;
                    }
                    "--key" if j + 1 < rest.len() => {
                        access_key = Some(rest[j + 1].trim().to_owned());
                        j += 2;
                    }
                    _ => j += 1,
                }
            }
            if ws_url.is_empty() {
                return Err("--ws-url <ws://relay-host:port> is required".to_owned());
            }
            let clean_ws = normalize_private_node_ws_url(&ws_url)
                .map_err(|e| format!("invalid self-hosted relay URL ({e})"))?;
            let clean_key = validate_self_hosted_access_key(access_key.as_deref())?;
            let peer_code = derive_peer_code(&cfg.device_id);
            let sh_cfg = StandbySelfHostedConfig {
                ws_url: clean_ws.clone(),
                room_id: peer_code.clone(),
                access_token: Some(clean_key),
                ..Default::default()
            };
            save_standby_self_hosted(data_dir, &sh_cfg)?;
            println!(
                "Configured Self-Hosted Relay ({clean_ws}) · Peer ID: {peer_code}"
            );
            Ok(())
        }
        "status" | "--status" => {
            let cfg = AgentDaemonConfig::load_or_init(data_dir)?;
            let host_key = HostIdentityKeypair::load_or_generate(data_dir)?;
            #[cfg(feature = "cloud")]
            let cloud = load_cloud_session(data_dir);
            #[cfg(not(feature = "cloud"))]
            let cloud_bound_email: Option<String> = None;
            #[cfg(feature = "cloud")]
            let cloud_bound_email = cloud.as_ref().map(|c| c.lease.email.clone());
            let sh = load_standby_self_hosted(data_dir);
            let peer_code = derive_peer_code(&cfg.device_id);
            let daemon_pid = read_live_daemon_pid(data_dir);
            let lan_addrs = if cfg.krp_port > 0 {
                detect_local_lan_ips(cfg.krp_port)
            } else {
                Vec::new()
            };
            let trusted_count = TrustedControllerVault::load_or_create(data_dir)
                .map(|v| v.list_active(now_epoch_ms()).len())
                .unwrap_or(0);
            let local_mux_count = cli_local_mux_list(&data_dir.join("kuku-mux"))
                .map(|v| v.len())
                .unwrap_or(0);
            let pubkey_hex = host_key.pubkey_hex();
            let pubkey_fp = kuku_remote::ed25519_pubkey_fingerprint(&pubkey_hex);
            let systemd_unit = detect_systemd_unit_installed();
            let desktop_service = if systemd_unit.is_none() {
                detect_desktop_prelogin_service()
            } else {
                None
            };
            let pin_ready =
                cfg.pin_argon2_hash.is_some() && cfg.sealed_pin_verifier_b64.is_some();

            let status_json = serde_json::json!({
                "version": env!("KUKU_NATIVE_BUILD_VERSION"),
                "daemon_running": daemon_pid.is_some(),
                "daemon_pid": daemon_pid,
                "device_id": cfg.device_id,
                "peer_code": peer_code,
                "host_name": cfg.host_name,
                "ed25519_pubkey_hex": pubkey_hex,
                "ed25519_fingerprint": pubkey_fp,
                "krp_port": cfg.krp_port,
                "lan_addrs": lan_addrs,
                "filesystem_scope": cfg.filesystem_scope,
                "pin_configured": pin_ready,
                "trusted_controller_count": trusted_count,
                "active_local_mux_sessions": local_mux_count,
                "allow_remote_terminal": cfg.allow_remote_terminal,
                "allow_port_mapping": cfg.allow_port_mapping,
                "port_mapping_scope": cfg.sanitized_port_mapping_scope(),
                "wol_enabled": cfg.wol_registration_tuple().0,
                "wol_selected_macs": cfg.wol_selected_macs,
                "wol_broadcast_addrs": cfg.wol_broadcast_addrs,
                "mcp_allowed": cfg.mcp_allowed,
                "mcp_scopes": {
                    "terminal_exec": cfg.mcp_allow_terminal_exec,
                    "file_read": cfg.mcp_allow_file_read,
                    "file_write": cfg.mcp_allow_file_write,
                },
                "cloud_bound_email": cloud_bound_email,
                "private_relay_ws": sh.as_ref().map(|s| s.ws_url.clone()),
                "systemd_unit_path": systemd_unit,
                "desktop_prelogin_service": desktop_service.as_ref().map(|svc| serde_json::json!({
                    "unit_path": svc.unit_path,
                    "active": svc.active_state,
                    "enabled": svc.enabled_state,
                })),
                "data_dir": data_dir.display().to_string(),
            });
            if rest.iter().any(|a| a == "--json") {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&status_json).unwrap_or_default()
                );
            } else {
                println!(
                    "KuKu Remote Headless Agent v{}",
                    env!("KUKU_NATIVE_BUILD_VERSION")
                );
                println!(
                    "  Daemon State   : {}",
                    match daemon_pid {
                        Some(pid) => format!("running (PID {pid})"),
                        None => "stopped (start via 'kuku-remote-agent daemon' or systemd)".to_owned(),
                    }
                );
                println!("  Device ID      : {} (Peer ID: {})", cfg.device_id, peer_code);
                println!("  Hostname       : {}", cfg.host_name);
                println!("  Ed25519 PubKey : {} ({pubkey_fp})", pubkey_hex);
                println!(
                    "  LAN Endpoints  : {}",
                    if lan_addrs.is_empty() {
                        format!("port {}", cfg.krp_port)
                    } else {
                        lan_addrs.join(", ")
                    }
                );
                println!("  FS Scope       : {}", cfg.filesystem_scope);
                println!(
                    "  Security PIN   : {}",
                    if pin_ready {
                        "enabled (Argon2id + ChaCha20-Poly1305 channel-bound)"
                    } else {
                        "not set (run 'kuku-remote-agent set-pin')"
                    }
                );
                println!("  Trusted Peers  : {trusted_count} enrolled Ed25519 controller(s)");
                println!("  Mux Sessions   : {local_mux_count} local session(s)");
                println!(
                    "  MCP Automation : {}",
                    if cfg.mcp_allowed {
                        format!(
                            "enabled (exec={}, read={}, write={})",
                            cfg.mcp_allow_terminal_exec,
                            cfg.mcp_allow_file_read,
                            cfg.mcp_allow_file_write
                        )
                    } else {
                        "disabled".to_owned()
                    }
                );
                #[cfg(feature = "cloud")]
                println!(
                    "  Cloud Binding  : {}",
                    cloud
                        .as_ref()
                        .map(|c| format!("{} ({})", c.lease.email, c.cloud_base_url))
                        .unwrap_or_else(|| "unbound".to_owned())
                );
                #[cfg(not(feature = "cloud"))]
                println!("  Cloud Binding  : disabled (self-hosted build)");
                println!(
                    "  Private Relay  : {}",
                    sh.as_ref()
                        .map(|s| s.ws_url.clone())
                        .unwrap_or_else(|| "not configured".to_owned())
                );
                println!(
                    "  Systemd Unit   : {}",
                    systemd_unit.unwrap_or_else(|| "not installed (see 'systemd-install')".to_owned())
                );
                if let Some(svc) = desktop_service {
                    println!(
                        "  Desktop Service: {}",
                        format_desktop_prelogin_service_status(&svc)
                    );
                }
                println!("  Data Dir       : {}", data_dir.display());
            }
            Ok(())
        }
        "doctor" | "--doctor" => run_doctor_cli(rest, data_dir),
        "audit" => {
            let mut tail_lines = 50usize;
            let mut j = 0usize;
            while j < rest.len() {
                if rest[j] == "--tail" && j + 1 < rest.len() {
                    tail_lines = rest[j + 1].parse::<usize>().unwrap_or(50).clamp(1, 5000);
                    j += 2;
                } else {
                    j += 1;
                }
            }
            let audit_path = data_dir.join("audit.jsonl");
            if !audit_path.is_file() {
                println!("No audit entries recorded yet at {}", audit_path.display());
                return Ok(());
            }
            let raw = fs::read_to_string(&audit_path)
                .map_err(|e| format!("unable to read {}: {e}", audit_path.display()))?;
            let all_lines: Vec<&str> = raw.lines().collect();
            let start = all_lines.len().saturating_sub(tail_lines);
            for line in &all_lines[start..] {
                println!("{line}");
            }
            Ok(())
        }
        "kick-all" => {
            ensure_dir_0700(data_dir)?;
            write_file_0600_atomic(&data_dir.join("kick.signal"), b"kick\n")?;
            println!("Dispatched kick-all signal to running kuku-remote-agent daemon.");
            Ok(())
        }
        "systemd-install" => {
            let exe = std::env::current_exe()
                .unwrap_or_else(|_| PathBuf::from("/usr/local/bin/kuku-remote-agent"));
            let user_mode = rest.iter().any(|a| a == "--user");
            let unit = build_systemd_unit(&exe, data_dir, user_mode);
            if let Some(pos) = rest.iter().position(|a| a == "--write")
                && let Some(dest) = rest.get(pos + 1) {
                    if let Some(parent) = Path::new(dest).parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    fs::write(dest, unit.as_bytes())
                        .map_err(|e| format!("unable to write systemd unit {dest}: {e}"))?;
                    println!("Wrote systemd unit to {dest}");
                    return Ok(());
                }
            print!("{unit}");
            Ok(())
        }
        "daemon" => run_daemon(rest, data_dir).await,
        "wol" => run_wol_cli(rest, data_dir),
        "lterm" => run_lterm_cli(rest, data_dir),
        "term" => run_remote_term_cli(rest, data_dir).await,
        _ => {
            print_usage();
            Ok(())
        }
    }
}

fn run_wol_cli(rest: &[String], data_dir: &Path) -> Result<(), String> {
    let sub = rest.first().map(String::as_str).unwrap_or("status");
    let json_mode = rest.iter().any(|a| a == "--json");
    let mut cfg = AgentDaemonConfig::load_or_init(data_dir)?;

    match sub {
        "status" => {
            let report = kuku_remote::wol::inspect_local_wol_readiness(&cfg.wol_selected_macs);
            let (effective_enabled, effective_macs, effective_bcasts) = cfg.wol_registration_tuple();
            if json_mode {
                let payload = serde_json::json!({
                    "wol_enabled": effective_enabled,
                    "wol_bios_confirmed": cfg.wol_bios_confirmed,
                    "wol_selected_macs": effective_macs,
                    "wol_broadcast_addrs": effective_bcasts,
                    "readiness": report,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).unwrap_or_default()
                );
            } else {
                println!(
                    "Wake-on-LAN Host Status: {}",
                    if effective_enabled { "ENABLED" } else { "DISABLED" }
                );
                println!("  BIOS/UEFI Confirmed : {}", cfg.wol_bios_confirmed);
                println!("  OS Readiness        : {}", report.os_ready);
                println!(
                    "  Selected MACs       : {}",
                    if effective_macs.is_empty() {
                        "(none)".to_owned()
                    } else {
                        effective_macs.join(", ")
                    }
                );
                println!("Adapters:");
                for a in &report.adapters {
                    println!(
                        "  - {} [{}] mac={} link_up={} os_wol={}",
                        a.id,
                        if a.is_wireless { "wifi" } else { "wired" },
                        a.mac,
                        a.is_up,
                        a.os_detail
                    );
                }
                println!("Checks:");
                for c in &report.checks {
                    println!("  [{}] {}: {}", c.status.to_uppercase(), c.key, c.detail);
                    if let Some(ref hint) = c.fix_hint {
                        println!("         -> Fix: {hint}");
                    }
                }
            }
            Ok(())
        }
        "enable" => {
            let mut macs: Vec<String> = Vec::new();
            let mut broadcasts: Vec<String> = Vec::new();
            let mut confirm_bios = false;
            let mut apply_os = false;
            let mut idx = 1usize;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--mac" => {
                        if idx + 1 >= rest.len() {
                            return Err("missing value after --mac".to_owned());
                        }
                        macs.push(rest[idx + 1].clone());
                        idx += 2;
                    }
                    "--broadcast" => {
                        if idx + 1 >= rest.len() {
                            return Err("missing value after --broadcast".to_owned());
                        }
                        broadcasts.push(rest[idx + 1].clone());
                        idx += 2;
                    }
                    "--confirm-bios" => {
                        confirm_bios = true;
                        idx += 1;
                    }
                    "--apply-os" => {
                        apply_os = true;
                        idx += 1;
                    }
                    "--data-dir" => {
                        idx += 2;
                    }
                    "--json" => {
                        idx += 1;
                    }
                    other => {
                        return Err(format!("unknown option for wol enable: {other}"));
                    }
                }
            }
            let initial = kuku_remote::wol::inspect_local_wol_readiness(&macs);
            let target_macs = if macs.is_empty() {
                initial.recommended_macs.clone()
            } else {
                kuku_proto::cloud::normalize_wol_mac_list(&macs)
            };
            if target_macs.is_empty() {
                return Err("wol_verification_required: no eligible physical NIC MAC address found; pass --mac <AA:BB:CC:DD:EE:FF>".to_owned());
            }
            if apply_os {
                let ids: Vec<String> = initial
                    .adapters
                    .iter()
                    .filter(|a| target_macs.contains(&a.mac))
                    .map(|a| a.id.clone())
                    .collect();
                let setup = kuku_remote::wol::apply_local_wol_os_setup(&ids, false);
                if !setup.applied && !setup.manual_commands.is_empty() {
                    eprintln!(
                        "Note: OS setup incomplete ({}): {}",
                        setup.message,
                        setup.manual_commands.join(" ; ")
                    );
                }
            }
            let verify = kuku_remote::wol::verify_local_wol_availability(&target_macs, &broadcasts, 0);
            if !verify.ok {
                let reason = verify
                    .failure_reason
                    .unwrap_or_else(|| "wol_verification_failed".to_owned());
                return Err(reason);
            }
            if !confirm_bios {
                return Err("wol_bios_confirm_required: confirm motherboard BIOS/UEFI Wake-on-LAN & disable ErP Deep Sleep, then re-run with --confirm-bios".to_owned());
            }
            cfg.wol_enabled = true;
            cfg.wol_bios_confirmed = true;
            cfg.wol_selected_macs = verify.verified_macs.clone();
            cfg.wol_broadcast_addrs = verify.broadcast_addrs.clone();
            cfg.save_atomic(data_dir)?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "wol_enabled": true,
                        "wol_selected_macs": cfg.wol_selected_macs,
                        "wol_broadcast_addrs": cfg.wol_broadcast_addrs,
                        "packets_sent": verify.packets_sent,
                    }))
                    .unwrap_or_default()
                );
            } else {
                println!(
                    "Wake-on-LAN host mode ENABLED (MACs: {}, Broadcasts: {}, self-test packets: {}).",
                    cfg.wol_selected_macs.join(", "),
                    cfg.wol_broadcast_addrs.join(", "),
                    verify.packets_sent
                );
            }
            Ok(())
        }
        "disable" => {
            cfg.wol_enabled = false;
            cfg.save_atomic(data_dir)?;
            if json_mode {
                println!("{{\"wol_enabled\":false}}");
            } else {
                println!("Wake-on-LAN host mode DISABLED.");
            }
            Ok(())
        }
        other => Err(format!("unknown wol subcommand '{other}' (expected status|enable|disable)")),
    }
}

fn run_lterm_cli(rest: &[String], data_dir: &Path) -> Result<(), String> {
    if std::env::var("KUKU_IN_MUX").ok().as_deref() == Some("1") {
        return Err(
            "Local terminal operations are not allowed inside an active KuKu mux session"
                .to_owned(),
        );
    }
    let mux_dir = data_dir.join("kuku-mux");
    let json_mode = rest.iter().any(|a| a == "--json");
    let action = rest
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("list");
    let pos_args: Vec<&str> = rest
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .skip(1)
        .collect();

    match action {
        "list" | "ls" => {
            let sessions = cli_local_mux_list(&mux_dir)?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&sessions).unwrap_or_else(|_| "[]".into())
                );
            } else if sessions.is_empty() {
                println!("No active local kuku-mux sessions.");
            } else {
                for s in sessions {
                    println!(
                        "{}\t{}\t{}x{}\t{}",
                        s.term_id,
                        s.custom_title.as_deref().unwrap_or(&s.shell),
                        s.cols,
                        s.rows,
                        s.cwd
                    );
                }
            }
            Ok(())
        }
        "has" => {
            let sid = pos_args
                .first()
                .copied()
                .ok_or_else(|| "usage: lterm has <session_id>".to_owned())?;
            let exists = cli_local_mux_has(&mux_dir, sid);
            if json_mode {
                println!("{}", serde_json::json!({ "term_id": sid, "exists": exists }));
            } else {
                println!("{exists}");
            }
            if exists {
                Ok(())
            } else {
                Err(format!("session '{sid}' not found"))
            }
        }
        "new" => {
            let detached = rest.iter().any(|a| a == "-d" || a == "--detached");
            let title = pos_args.first().copied();
            let sid = cli_local_mux_new_or_attach(&mux_dir, None, title, detached)?;
            if json_mode {
                println!("{}", serde_json::json!({ "term_id": sid, "status": "created" }));
            } else {
                println!("{sid}");
            }
            Ok(())
        }
        "attach" => {
            let sid = pos_args
                .first()
                .copied()
                .ok_or_else(|| "usage: lterm attach <session_id>".to_owned())?;
            let _ = cli_local_mux_new_or_attach(&mux_dir, Some(sid), None, false)?;
            Ok(())
        }
        "kill" => {
            let sid = pos_args
                .first()
                .copied()
                .ok_or_else(|| "usage: lterm kill <session_id>".to_owned())?;
            cli_local_mux_kill(&mux_dir, sid)?;
            if json_mode {
                println!("{}", serde_json::json!({ "term_id": sid, "killed": true }));
            } else {
                println!("killed {sid}");
            }
            Ok(())
        }
        "rename" => {
            let sid = pos_args
                .first()
                .copied()
                .ok_or_else(|| "usage: lterm rename <session_id> <title>".to_owned())?;
            let title = pos_args
                .get(1)
                .copied()
                .ok_or_else(|| "usage: lterm rename <session_id> <title>".to_owned())?;
            cli_local_mux_rename(&mux_dir, sid, title)?;
            if json_mode {
                println!("{}", serde_json::json!({ "term_id": sid, "title": title }));
            } else {
                println!("renamed {sid} -> {title}");
            }
            Ok(())
        }
        other => Err(format!("unknown lterm action '{other}'")),
    }
}

async fn run_remote_term_cli(rest: &[String], data_dir: &Path) -> Result<(), String> {
    let mut dest_addr = String::new();
    let mut pin: Option<String> = None;
    let mut target_id = "server-host".to_owned();
    let mut json_mode = false;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "-d" | "--device" if i + 1 < rest.len() => {
                dest_addr = rest[i + 1].trim().to_owned();
                i += 2;
            }
            "--pin" if i + 1 < rest.len() => {
                pin = Some(rest[i + 1].trim().to_owned());
                i += 2;
            }
            "--target" if i + 1 < rest.len() => {
                target_id = rest[i + 1].trim().to_owned();
                i += 2;
            }
            "--data-dir" if i + 1 < rest.len() => {
                i += 2;
            }
            "--json" => {
                json_mode = true;
                i += 1;
            }
            arg => {
                positional.push(arg.to_owned());
                i += 1;
            }
        }
    }
    if dest_addr.is_empty() {
        return Err("usage: kuku-remote-agent term -d <host:port> <list|new|has|kill|rename|exec>".into());
    }
    let action = positional.first().map(String::as_str).unwrap_or("list");
    #[cfg(feature = "cloud")]
    let uid = load_cloud_session(data_dir).map(|c| c.lease.user_id);
    #[cfg(not(feature = "cloud"))]
    let uid: Option<String> = {
        let _ = data_dir;
        None
    };
    let cli = KrpRemoteClient::connect_with_account(
        &dest_addr,
        "kuku-remote-agent-cli",
        std::env::consts::OS,
        pin,
        None,
        uid,
    )
    .await?;

    let resolved_tid = cli
        .cached_targets()
        .first()
        .map(|t| t.id.clone())
        .unwrap_or(target_id);

    let out = match action {
        "list" | "ls" => {
            let list = cli.list_terminals(&resolved_tid).await?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&list).unwrap_or_else(|_| "[]".into())
                );
            } else {
                for s in list {
                    println!(
                        "{}\t{}\t{}\t{}x{}\t{}",
                        s.term_id,
                        s.state,
                        s.custom_title.as_deref().unwrap_or(&s.shell),
                        s.cols,
                        s.rows,
                        s.cwd
                    );
                }
            }
            Ok(())
        }
        "has" => {
            let sid = positional
                .get(1)
                .ok_or_else(|| "usage: term -d <host:port> has <term_id>".to_owned())?;
            let list = cli.list_terminals(&resolved_tid).await?;
            let exists = list.iter().any(|s| &s.term_id == sid && s.state != "exited");
            if json_mode {
                println!("{}", serde_json::json!({ "term_id": sid, "exists": exists }));
            } else {
                println!("{exists}");
            }
            if exists {
                Ok(())
            } else {
                Err(format!("remote session '{sid}' not found"))
            }
        }
        "new" => {
            let title = positional.get(1).cloned();
            let (summary, _, _, _) = cli
                .open_terminal(&resolved_tid, title, None, 120, 36, None, true, false)
                .await?;
            let _ = cli.detach_terminal(&resolved_tid, &summary.term_id).await;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&summary).unwrap_or_default()
                );
            } else {
                println!("{}", summary.term_id);
            }
            Ok(())
        }
        "kill" => {
            let sid = positional
                .get(1)
                .ok_or_else(|| "usage: term -d <host:port> kill <term_id>".to_owned())?;
            let _ = cli.close_terminal(&resolved_tid, sid, true).await?;
            if json_mode {
                println!("{}", serde_json::json!({ "term_id": sid, "killed": true }));
            } else {
                println!("killed {sid}");
            }
            Ok(())
        }
        "rename" => {
            let sid = positional
                .get(1)
                .ok_or_else(|| "usage: term -d <host:port> rename <term_id> <title>".to_owned())?;
            let title = positional
                .get(2)
                .cloned()
                .ok_or_else(|| "usage: term -d <host:port> rename <term_id> <title>".to_owned())?;
            let _ = cli.rename_terminal(&resolved_tid, sid, Some(title.clone())).await?;
            if json_mode {
                println!("{}", serde_json::json!({ "term_id": sid, "title": title }));
            } else {
                println!("renamed {sid} -> {title}");
            }
            Ok(())
        }
        "exec" => {
            let cmd = positional[1..].join(" ");
            if cmd.trim().is_empty() {
                return Err("usage: term -d <host:port> exec <command>".into());
            }
            let res = cli
                .exec_command(
                    &resolved_tid,
                    &cmd,
                    None,
                    None,
                    std::collections::HashMap::new(),
                    Some(30_000),
                    None,
                    false,
                )
                .await?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                if !res.stdout.is_empty() {
                    print!("{}", res.stdout);
                }
                if !res.stderr.is_empty() {
                    eprint!("{}", res.stderr);
                }
            }
            Ok(())
        }
        other => Err(format!("unknown term action '{other}'")),
    };
    cli.disconnect();
    out
}

#[derive(Debug, Clone, Serialize)]
struct DoctorCheckItem {
    id: &'static str,
    status: &'static str, // "pass" | "warn" | "fail"
    summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    remediation: Option<String>,
}

fn collect_doctor_checks(data_dir: &Path) -> Result<Vec<DoctorCheckItem>, String> {
    let cfg = AgentDaemonConfig::load_or_init(data_dir)?;
    let mut checks = Vec::with_capacity(7);

    // 1. Data directory & file permissions (`0700` / `0600`)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(data_dir)
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0);
        let cfg_mode = fs::metadata(data_dir.join("agent_config.json"))
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0o600);
        if (dir_mode & 0o077) == 0 && (cfg_mode & 0o077) == 0 {
            checks.push(DoctorCheckItem {
                id: "data_dir_permissions",
                status: "pass",
                summary: format!(
                    "Data directory {} hardened (dir {:04o}, config {:04o})",
                    data_dir.display(),
                    dir_mode,
                    cfg_mode
                ),
                remediation: None,
            });
        } else {
            checks.push(DoctorCheckItem {
                id: "data_dir_permissions",
                status: "warn",
                summary: format!(
                    "Permissive mode on {} (dir {:04o}, config {:04o})",
                    data_dir.display(),
                    dir_mode,
                    cfg_mode
                ),
                remediation: Some(format!(
                    "chmod 700 '{}' && chmod 600 '{}'/*",
                    data_dir.display(),
                    data_dir.display()
                )),
            });
        }
    }
    #[cfg(not(unix))]
    {
        checks.push(DoctorCheckItem {
            id: "data_dir_permissions",
            status: "pass",
            summary: format!("Data directory {} initialized", data_dir.display()),
            remediation: None,
        });
    }

    // 2. Host Ed25519 identity keypair
    match HostIdentityKeypair::load_or_generate(data_dir) {
        Ok(hk) => {
            let fp = kuku_remote::ed25519_pubkey_fingerprint(&hk.pubkey_hex());
            checks.push(DoctorCheckItem {
                id: "host_identity_key",
                status: "pass",
                summary: format!("Ed25519 host identity key valid (fingerprint {fp})"),
                remediation: None,
            });
        }
        Err(e) => {
            checks.push(DoctorCheckItem {
                id: "host_identity_key",
                status: "fail",
                summary: format!("Ed25519 host identity key unreadable: {e}"),
                remediation: Some(format!(
                    "Inspect ownership and permissions of '{}/host_ed25519.key'",
                    data_dir.display()
                )),
            });
        }
    }

    // 3. Zero-trust Argon2id + ChaCha20-Poly1305 channel-binding PIN
    let pin_valid = match (
        cfg.pin_argon2_hash.as_deref(),
        cfg.sealed_pin_verifier_b64.as_deref(),
    ) {
        (Some(phc), Some(sealed)) => {
            PasswordHash::new(phc.trim()).is_ok()
                && unseal_pin_for_channel_binding(data_dir, sealed).is_some_and(|mut s| {
                    let ok = !s.is_empty();
                    zeroize_string(&mut s);
                    ok
                })
        }
        _ => false,
    };
    if pin_valid {
        checks.push(DoctorCheckItem {
            id: "zero_trust_pin",
            status: "pass",
            summary: "Argon2id + ChaCha20-Poly1305 channel-binding PIN verified".to_owned(),
            remediation: None,
        });
    } else {
        checks.push(DoctorCheckItem {
            id: "zero_trust_pin",
            status: "warn",
            summary: "Security PIN is not configured yet (auto-generated on daemon start if bound)".to_owned(),
            remediation: Some("Run 'kuku-remote-agent set-pin' to set a strong Security PIN".to_owned()),
        });
    }

    // 4. Cloud Mesh or Private Relay connectivity binding
    #[cfg(feature = "cloud")]
    let cloud = load_cloud_session(data_dir);
    let sh = load_standby_self_hosted(data_dir);
    #[cfg(feature = "cloud")]
    let cloud_bound = cloud.as_ref().map(|c| (c.lease.email.as_str(), c.cloud_base_url.as_str()));
    #[cfg(not(feature = "cloud"))]
    let cloud_bound: Option<(&str, &str)> = None;
    if let Some((email, cloud_base_url)) = cloud_bound {
        checks.push(DoctorCheckItem {
            id: "connectivity_binding",
            status: "pass",
            summary: format!("Bound to Cloud account {email} ({cloud_base_url})"),
            remediation: None,
        });
    } else if let Some(ref s) = sh {
        checks.push(DoctorCheckItem {
            id: "connectivity_binding",
            status: "pass",
            summary: format!("Configured for Private Self-Hosted Relay ({})", s.ws_url),
            remediation: None,
        });
    } else if pin_valid {
        checks.push(DoctorCheckItem {
            id: "connectivity_binding",
            status: "pass",
            summary: "LAN-only zero-cloud mode ready (PIN configured)".to_owned(),
            remediation: None,
        });
    } else {
        checks.push(DoctorCheckItem {
            id: "connectivity_binding",
            status: "fail",
            summary: "Neither Cloud account, Private Relay, nor Security PIN is configured".to_owned(),
            remediation: Some(
                "Run 'kuku-remote-agent bind', 'kuku-remote-agent private-relay --ws-url ...', or 'kuku-remote-agent set-pin'".to_owned(),
            ),
        });
    }

    // 5. Login shell, PTY multiplexer (`/dev/ptmx`) & UTF-8 locale readiness
    let mux_dir = data_dir.join("kuku-mux");
    let mux_probe = kuku_remote::probe_terminal_mux_info(Some(&mux_dir));
    let lang = std::env::var("LANG")
        .or_else(|_| std::env::var("LC_CTYPE"))
        .unwrap_or_default();
    let utf8_ok = lang.to_ascii_uppercase().contains("UTF-8") || lang.to_ascii_uppercase().contains("UTF8");
    #[cfg(unix)]
    let pty_dev_ok = Path::new("/dev/ptmx").exists();
    #[cfg(not(unix))]
    let pty_dev_ok = true;

    if pty_dev_ok && !mux_probe.default_shell.is_empty() {
        checks.push(DoctorCheckItem {
            id: "pty_and_locale",
            status: "pass",
            summary: format!(
                "PTY ready · shell={} · mux={} · locale={}",
                mux_probe.default_shell,
                mux_probe.mux_backend,
                if utf8_ok { lang } else { "auto-fallback C.UTF-8".to_owned() }
            ),
            remediation: None,
        });
    } else {
        checks.push(DoctorCheckItem {
            id: "pty_and_locale",
            status: "fail",
            summary: "Pseudo-terminal device (/dev/ptmx) or login shell unavailable".to_owned(),
            remediation: Some("Ensure devpts is mounted at /dev/pts and /dev/ptmx is accessible".to_owned()),
        });
    }

    // 6. LAN Interfaces & KRP Port State
    let daemon_pid = read_live_daemon_pid(data_dir);
    let lan_addrs = if cfg.krp_port > 0 {
        detect_local_lan_ips(cfg.krp_port)
    } else {
        Vec::new()
    };
    if cfg.krp_port == 0 {
        checks.push(DoctorCheckItem {
            id: "network_and_port",
            status: "pass",
            summary: "Outbound-only relay mode (krp_port=0, zero inbound listening sockets)".to_owned(),
            remediation: None,
        });
    } else if let Some(pid) = daemon_pid {
        checks.push(DoctorCheckItem {
            id: "network_and_port",
            status: "pass",
            summary: format!(
                "Daemon active (PID {pid}) · LAN endpoints: {}",
                if lan_addrs.is_empty() {
                    format!("0.0.0.0:{}", cfg.krp_port)
                } else {
                    lan_addrs.join(", ")
                }
            ),
            remediation: None,
        });
    } else {
        match std::net::TcpListener::bind(("0.0.0.0", cfg.krp_port)) {
            Ok(sock) => {
                drop(sock);
                checks.push(DoctorCheckItem {
                    id: "network_and_port",
                    status: "pass",
                    summary: format!(
                        "Port {} is available · LAN endpoints: {}",
                        cfg.krp_port,
                        if lan_addrs.is_empty() {
                            "loopback".to_owned()
                        } else {
                            lan_addrs.join(", ")
                        }
                    ),
                    remediation: None,
                });
            }
            Err(e) => {
                checks.push(DoctorCheckItem {
                    id: "network_and_port",
                    status: "warn",
                    summary: format!(
                        "Preferred port {} is already in use ({e}); daemon will fall back to an ephemeral port",
                        cfg.krp_port
                    ),
                    remediation: Some("Specify '--port <u16>' or stop the conflicting process".to_owned()),
                });
            }
        }
    }

    // 7. Systemd persistent service installation
    if let Some(unit_path) = detect_systemd_unit_installed() {
        checks.push(DoctorCheckItem {
            id: "systemd_service",
            status: "pass",
            summary: format!("Systemd service unit installed at {unit_path}"),
            remediation: None,
        });
    } else {
        checks.push(DoctorCheckItem {
            id: "systemd_service",
            status: "warn",
            summary: "Systemd unit not installed (daemon will not auto-start across reboots)".to_owned(),
            remediation: Some(
                "Run 'sudo kuku-remote-agent systemd-install --write /etc/systemd/system/kuku-remote-agent.service && sudo systemctl enable --now kuku-remote-agent'".to_owned(),
            ),
        });
    }

    Ok(checks)
}

fn run_doctor_cli(rest: &[String], data_dir: &Path) -> Result<(), String> {
    let checks = collect_doctor_checks(data_dir)?;
    let fail_count = checks.iter().filter(|c| c.status == "fail").count();
    let warn_count = checks.iter().filter(|c| c.status == "warn").count();
    if rest.iter().any(|a| a == "--json") {
        let report = serde_json::json!({
            "version": env!("KUKU_NATIVE_BUILD_VERSION"),
            "healthy": fail_count == 0,
            "fail_count": fail_count,
            "warn_count": warn_count,
            "checks": checks,
        });
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    } else {
        println!(
            "KuKu Remote Agent Doctor v{} ({})",
            env!("KUKU_NATIVE_BUILD_VERSION"),
            data_dir.display()
        );
        for item in &checks {
            let badge = match item.status {
                "pass" => "[PASS]",
                "warn" => "[WARN]",
                _ => "[FAIL]",
            };
            println!("  {badge} {:<22} {}", item.id, item.summary);
            if let Some(ref hint) = item.remediation {
                println!("         -> Fix: {hint}");
            }
        }
    }
    if fail_count > 0 {
        Err(format!(
            "doctor detected {fail_count} blocking issue(s); follow the remediation steps above"
        ))
    } else {
        Ok(())
    }
}

#[cfg(feature = "cloud")]
fn spawn_server_cloud_mesh(
    cs: &PersistedCloudSession,
    device_id: &str,
    host_name: &str,
    bound_port: u16,
    backend: &Arc<HeadlessServerBackend>,
    backend_dyn: &Arc<dyn RemoteHostBackend>,
) -> kuku_remote::CloudMeshHandle {
    let lan_addrs = if bound_port > 0 {
        detect_local_lan_ips(bound_port)
    } else {
        Vec::new()
    };
    let (wol_enabled, wol_macs, wol_broadcast_addrs) = backend.wol_registration_config();
    let reg = MeshDeviceRegistration {
        device_id: device_id.to_owned(),
        display_name: host_name.to_owned(),
        os_platform: "linux".to_owned(),
        node_kind: RemoteNodeKind::LinuxServer,
        apk_flavor: None,
        public_key_hex: backend.host_key.pubkey_hex(),
        krp_port: bound_port,
        lan_addrs,
        wan_addrs: Vec::new(),
        wol_enabled,
        wol_macs,
        wol_broadcast_addrs,
        requires_pin: backend.requires_pin(),
        targets: backend.list_targets(),
        ext: kuku_proto::KrpExtBag::new(),
    };
    spawn_cloud_mesh_agent(
        cs.cloud_base_url.clone(),
        cs.access_token.clone(),
        reg,
        cs.lease.policy.clone(),
        Some(Arc::clone(backend_dyn)),
    )
}

async fn run_daemon(rest: &[String], data_dir: &Path) -> Result<(), String> {
    let mut cfg = AgentDaemonConfig::load_or_init(data_dir)?;
    let mut changed = false;
    let mut j = 0usize;
    while j < rest.len() {
        match rest[j].as_str() {
            "--name" if j + 1 < rest.len() => {
                let nm = rest[j + 1].trim();
                if !nm.is_empty() {
                    cfg.host_name = nm.chars().take(64).collect();
                    changed = true;
                }
                j += 2;
            }
            "--port" if j + 1 < rest.len() => {
                cfg.krp_port = rest[j + 1]
                    .parse::<u16>()
                    .map_err(|_| "invalid --port value".to_owned())?;
                changed = true;
                j += 2;
            }
            "--fs-scope" if j + 1 < rest.len() => {
                let sc = rest[j + 1].trim();
                if !matches!(sc, "sandbox_shared" | "user_home" | "full_filesystem") {
                    return Err(
                        "--fs-scope must be 'sandbox_shared', 'user_home', or 'full_filesystem'"
                            .to_owned(),
                    );
                }
                cfg.filesystem_scope = sc.to_owned();
                changed = true;
                j += 2;
            }
            "--allow-mcp" => {
                cfg.mcp_allowed = true;
                changed = true;
                j += 1;
            }
            "--allow-mcp-write" => {
                cfg.mcp_allowed = true;
                cfg.mcp_allow_file_write = true;
                changed = true;
                j += 1;
            }
            "--port-mapping-scope" if j + 1 < rest.len() => {
                let sc = rest[j + 1].trim();
                if !matches!(sc, "routable" | "lan_private_only" | "loopback_only" | "disabled") {
                    return Err(
                        "--port-mapping-scope must be 'routable', 'lan_private_only', 'loopback_only', or 'disabled'"
                            .to_owned(),
                    );
                }
                cfg.allow_port_mapping = sc != "disabled";
                cfg.port_mapping_scope = sc.to_owned();
                changed = true;
                j += 2;
            }
            _ => j += 1,
        }
    }
    if changed {
        cfg.save_atomic(data_dir)?;
    }

    #[cfg(feature = "cloud")]
    let cloud_sess = load_cloud_session(data_dir);
    let standby_sh = load_standby_self_hosted(data_dir);
    #[cfg(feature = "cloud")]
    let has_cloud_binding = cloud_sess.is_some();
    #[cfg(not(feature = "cloud"))]
    let has_cloud_binding = false;
    // Zero Server-Trust Invariant: headless Linux servers MUST ALWAYS have a local Argon2id
    // Security Code configured so even full Cloud Signaling Server compromise cannot open a shell!
    if cfg.pin_argon2_hash.is_none() || cfg.sealed_pin_verifier_b64.is_none() {
        if !has_cloud_binding && standby_sh.is_none() {
            return Err(
                "refusing to start unauthenticated daemon: set a PIN ('kuku-remote-agent set-pin'), bind a Cloud account ('bind'), or configure a Private Relay ('private-relay')"
                    .to_owned(),
            );
        }
        let mut bootstrap_pin = generate_strong_random_pin();
        let (phc, sealed) = hash_and_seal_pin(data_dir, &bootstrap_pin)?;
        cfg.pin_argon2_hash = Some(phc);
        cfg.sealed_pin_verifier_b64 = Some(sealed);
        cfg.save_atomic(data_dir)?;
        eprintln!(
            "======================================================================\n\
             [ZERO-TRUST SECURITY] Auto-generated initial Security PIN: {bootstrap_pin}\n\
             Enter this PIN ONCE when first connecting from your phone/PC to enroll\n\
             its Ed25519 controller key, or customize via 'kuku-remote-agent set-pin'.\n\
             ======================================================================"
        );
        zeroize_string(&mut bootstrap_pin);
    }

    let preferred_port = cfg.krp_port;
    let device_id = cfg.device_id.clone();
    let host_name = cfg.host_name.clone();
    let backend = Arc::new(HeadlessServerBackend::new(data_dir.to_path_buf(), cfg)?);
    #[cfg(feature = "cloud")]
    if let Some(ref cs) = cloud_sess {
        backend.set_bound_user_id(Some(cs.lease.user_id.clone()));
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let backend_dyn: Arc<dyn RemoteHostBackend> = Arc::clone(&backend) as Arc<dyn RemoteHostBackend>;

    let bound_port = if preferred_port > 0 {
        let p = spawn_krp_host_server(
            &format!("0.0.0.0:{preferred_port}"),
            Arc::clone(&backend_dyn),
            shutdown_rx.clone(),
        )
        .or_else(|_| spawn_krp_host_server("0.0.0.0:0", Arc::clone(&backend_dyn), shutdown_rx.clone()))?;
        backend.set_bound_krp_port(p);
        let beacon_backend = Arc::clone(&backend);
        spawn_lan_discovery_responder(
            DEFAULT_DISCOVERY_UDP_PORT,
            Arc::new(move || {
                let (hid, hname, _) = beacon_backend.host_identity();
                let mut candidate_addrs = detect_local_lan_ips(p);
                candidate_addrs.truncate(8);
                LanDiscoveryBeacon {
                    protocol_version: 1,
                    host_id: hid,
                    host_name: hname,
                    platform: "linux".to_owned(),
                    krp_port: p,
                    requires_pin: beacon_backend.requires_pin(),
                    target_count: 1,
                    running_count: 1,
                    account_id_hint: beacon_backend
                        .bound_account_user_id()
                        .map(|u| account_hint_for_user(&u)),
                    candidate_addrs,
                }
            }),
            shutdown_rx.clone(),
        );
        p
    } else {
        0
    };

    #[cfg(feature = "cloud")]
    let mut active_cloud_sess = cloud_sess;
    #[cfg(feature = "cloud")]
    let mut cloud_handle = active_cloud_sess.as_ref().map(|cs| {
        spawn_server_cloud_mesh(
            cs,
            &device_id,
            &host_name,
            bound_port,
            &backend,
            &backend_dyn,
        )
    });

    let private_sh_tx = standby_sh.map(|sh_cfg| {
        spawn_private_node_standby_worker(
            sh_cfg,
            PrivateNodeAnnounceMeta {
                node_kind: RemoteNodeKind::LinuxServer,
                apk_flavor: None,
                krp_port: bound_port,
            },
            Arc::clone(&backend_dyn),
        )
    });

    let pid_file = data_dir.join("daemon.pid");
    let _ = write_file_0600_atomic(&pid_file, format!("{}\n", std::process::id()).as_bytes());

    append_audit_event(
        data_dir,
        "daemon_started",
        "system",
        Some(&format!(
            "pid={} port={bound_port} peer_code={}",
            std::process::id(),
            derive_peer_code(&device_id)
        )),
    );
    eprintln!(
        "kuku-remote-agent online · host={} · id={} (Peer ID: {}) · port={} · pubkey={}",
        host_name,
        device_id,
        derive_peer_code(&device_id),
        bound_port,
        backend.host_key.pubkey_hex()
    );

    let kick_file = data_dir.join("kick.signal");
    let mut ticker = tokio::time::interval(Duration::from_millis(800));
    #[cfg(feature = "cloud")]
    let mut signal_backoff_attempt: u32 = 0;
    #[cfg(feature = "cloud")]
    let mut next_signal_retry_at = tokio::time::Instant::now() + Duration::from_secs(6);
    #[cfg(feature = "cloud")]
    let mut revoked_access_token: Option<String> = None;

    #[cfg(feature = "cloud")]
    #[allow(clippy::too_many_arguments)]
    async fn step_daemon_cloud_tick(
        data_dir: &Path,
        kick_file: &Path,
        device_id: &str,
        fallback_host_name: &str,
        bound_port: u16,
        backend: &Arc<HeadlessServerBackend>,
        backend_dyn: &Arc<dyn RemoteHostBackend>,
        active_cloud_sess: &mut Option<PersistedCloudSession>,
        cloud_handle: &mut Option<kuku_remote::CloudMeshHandle>,
        signal_backoff_attempt: &mut u32,
        next_signal_retry_at: &mut tokio::time::Instant,
        revoked_access_token: &mut Option<String>,
    ) {
        if kick_file.exists() {
            let _ = fs::remove_file(kick_file);
            backend.kick_all_controllers("cli_kick_signal");
        }
        let live_host_name = backend
            .cfg
            .read()
            .map(|c| c.host_name.clone())
            .unwrap_or_else(|_| fallback_host_name.to_owned());
        if let Some(handle) = cloud_handle.as_ref() {
            if handle.is_online() {
                *signal_backoff_attempt = 0;
                *revoked_access_token = None;
                *next_signal_retry_at = tokio::time::Instant::now() + Duration::from_secs(5);
            } else if tokio::time::Instant::now() >= *next_signal_retry_at {
                let seed = now_epoch_ms()
                    ^ u64::from(std::process::id())
                    ^ u64::from(*signal_backoff_attempt);
                let delay_ms = compute_signal_backoff_ms(*signal_backoff_attempt, seed);
                *signal_backoff_attempt = signal_backoff_attempt.saturating_add(1);
                *next_signal_retry_at =
                    tokio::time::Instant::now() + Duration::from_millis(delay_ms);

                if handle.is_auth_expired() {
                    let mut rotated_cs: Option<PersistedCloudSession> = None;
                    if let Some(cs) = active_cloud_sess.as_ref() {
                        if !cs.refresh_token.trim().is_empty()
                            && let Ok(refreshed) = CloudClient::new(&cs.cloud_base_url)
                                .refresh_session(&cs.refresh_token, device_id)
                                .await
                        {
                            rotated_cs = Some(PersistedCloudSession {
                                cloud_base_url: cs.cloud_base_url.clone(),
                                access_token: refreshed.access_token,
                                refresh_token: refreshed.refresh_token,
                                lease: refreshed.lease,
                            });
                        } else if let Some(disk_cs) = load_cloud_session(data_dir)
                            && disk_cs.access_token != cs.access_token
                        {
                            rotated_cs = Some(disk_cs);
                        }
                    }
                    if let Some(updated_cs) = rotated_cs {
                        let _ = save_cloud_session(data_dir, &updated_cs);
                        backend.set_bound_user_id(Some(updated_cs.lease.user_id.clone()));
                        handle.shutdown();
                        let new_h = spawn_server_cloud_mesh(
                            &updated_cs,
                            device_id,
                            &live_host_name,
                            bound_port,
                            backend,
                            backend_dyn,
                        );
                        *active_cloud_sess = Some(updated_cs);
                        *cloud_handle = Some(new_h);
                        *signal_backoff_attempt = 0;
                        *revoked_access_token = None;
                        append_audit_event(data_dir, "cloud_session_refreshed", "system", None);
                    } else {
                        // Signal task has permanently exited on auth expiry/RemoteAccountSignOut;
                        // shut down the dead handle instead of spinning `reconnect_now()`.
                        *revoked_access_token = active_cloud_sess
                            .as_ref()
                            .map(|cs| cs.access_token.clone());
                        handle.shutdown();
                        *cloud_handle = None;
                        *active_cloud_sess = None;
                        append_audit_event(data_dir, "cloud_session_revoked", "system", None);
                    }
                } else {
                    kuku_remote::reset_network_transports();
                    handle.reconnect_now();
                }
            }
        } else if let Some(cs) = load_cloud_session(data_dir)
            && revoked_access_token
                .as_deref()
                .is_none_or(|rev| rev != cs.access_token)
        {
            backend.set_bound_user_id(Some(cs.lease.user_id.clone()));
            let h = spawn_server_cloud_mesh(
                &cs,
                device_id,
                &live_host_name,
                bound_port,
                backend,
                backend_dyn,
            );
            *active_cloud_sess = Some(cs);
            *cloud_handle = Some(h);
            *signal_backoff_attempt = 0;
            *revoked_access_token = None;
        }
    }

    #[cfg(unix)]
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| format!("failed to register SIGTERM handler: {e}"))?;
    #[cfg(unix)]
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .map_err(|e| format!("failed to register SIGHUP handler: {e}"))?;

    let stop_reason: &'static str = loop {
        #[cfg(unix)]
        {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    break "sigint";
                }
                _ = sigterm.recv() => {
                    break "sigterm";
                }
                _ = sighup.recv() => {
                    if let Ok(reloaded) = AgentDaemonConfig::load_or_init(data_dir)
                        && let Ok(mut g) = backend.cfg.write()
                    {
                        *g = reloaded;
                        append_audit_event(data_dir, "config_reloaded_sighup", "system", None);
                    }
                    #[cfg(feature = "cloud")]
                    if let Some(cs) = load_cloud_session(data_dir) {
                        let token_changed = active_cloud_sess
                            .as_ref()
                            .map(|prev| prev.access_token != cs.access_token)
                            .unwrap_or(true);
                        if token_changed {
                            if let Some(ref old_h) = cloud_handle {
                                old_h.shutdown();
                            }
                            backend.set_bound_user_id(Some(cs.lease.user_id.clone()));
                            let cur_name = backend
                                .cfg
                                .read()
                                .map(|c| c.host_name.clone())
                                .unwrap_or_else(|_| host_name.clone());
                            let new_h = spawn_server_cloud_mesh(
                                &cs,
                                &device_id,
                                &cur_name,
                                bound_port,
                                &backend,
                                &backend_dyn,
                            );
                            active_cloud_sess = Some(cs);
                            cloud_handle = Some(new_h);
                            signal_backoff_attempt = 0;
                        }
                    }
                }
                _ = ticker.tick() => {
                    #[cfg(feature = "cloud")]
                    step_daemon_cloud_tick(
                        data_dir,
                        &kick_file,
                        &device_id,
                        &host_name,
                        bound_port,
                        &backend,
                        &backend_dyn,
                        &mut active_cloud_sess,
                        &mut cloud_handle,
                        &mut signal_backoff_attempt,
                        &mut next_signal_retry_at,
                        &mut revoked_access_token,
                    )
                    .await;
                    #[cfg(not(feature = "cloud"))]
                    if kick_file.exists() {
                        let _ = fs::remove_file(&kick_file);
                        backend.kick_all_controllers("cli_kick_signal");
                    }
                }
            }
        }
        #[cfg(not(unix))]
        {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    break "sigint";
                }
                _ = ticker.tick() => {
                    #[cfg(feature = "cloud")]
                    step_daemon_cloud_tick(
                        data_dir,
                        &kick_file,
                        &device_id,
                        &host_name,
                        bound_port,
                        &backend,
                        &backend_dyn,
                        &mut active_cloud_sess,
                        &mut cloud_handle,
                        &mut signal_backoff_attempt,
                        &mut next_signal_retry_at,
                        &mut revoked_access_token,
                    )
                    .await;
                    #[cfg(not(feature = "cloud"))]
                    if kick_file.exists() {
                        let _ = fs::remove_file(&kick_file);
                        backend.kick_all_controllers("cli_kick_signal");
                    }
                }
            }
        }
    };

    eprintln!("kuku-remote-agent shutting down cleanly ({stop_reason})...");
    let _ = shutdown_tx.send(true);
    #[cfg(feature = "cloud")]
    if let Some(ref handle) = cloud_handle {
        handle.shutdown();
    }
    if let Some(ref sh_tx) = private_sh_tx {
        let _ = sh_tx.send(true);
    }
    let _ = fs::remove_file(&pid_file);
    tokio::time::sleep(Duration::from_millis(60)).await;
    append_audit_event(data_dir, "daemon_stopped", "system", Some(stop_reason));
    Ok(())
}

/// Pure-Rust QR Code (Model 2, Byte Mode, ECC-L, Versions 1..=12) rendered using UTF-8 half-block
/// characters (`▀`, `▄`, `█`, ` `) so headless server operators can scan the pairing URI directly
/// from any SSH / TTY console without external crates.
#[cfg(feature = "cloud")]
fn render_qr_half_blocks(payload: &str) -> Option<String> {
    let data = payload.as_bytes();
    // (version, total_codewords, ec_per_block, g1_blocks, g1_data_cw, g2_blocks, g2_data_cw, align_centers)
    #[allow(clippy::type_complexity)]
    const SPECS: &[(usize, usize, usize, usize, usize, usize, usize, &[usize])] = &[
        (1, 26, 7, 1, 19, 0, 0, &[]),
        (2, 44, 10, 1, 34, 0, 0, &[6, 18]),
        (3, 70, 15, 1, 55, 0, 0, &[6, 22]),
        (4, 100, 20, 1, 80, 0, 0, &[6, 26]),
        (5, 134, 26, 1, 108, 0, 0, &[6, 30]),
        (6, 172, 18, 2, 68, 0, 0, &[6, 34]),
        (7, 196, 20, 2, 78, 0, 0, &[6, 22, 38]),
        (8, 242, 24, 2, 97, 0, 0, &[6, 24, 42]),
        (9, 292, 30, 2, 116, 0, 0, &[6, 26, 46]),
        (10, 346, 18, 2, 68, 2, 69, &[6, 28, 50]),
        (11, 404, 20, 4, 81, 0, 0, &[6, 30, 54]),
        (12, 466, 24, 2, 92, 2, 93, &[6, 32, 58]),
    ];

    let spec = SPECS.iter().find(|&&(ver, _, _, g1b, g1d, g2b, g2d, _)| {
        let cap_bytes = g1b * g1d + g2b * g2d;
        let hdr_bits = 4 + if ver <= 9 { 8 } else { 16 };
        (hdr_bits + data.len() * 8) <= cap_bytes * 8
    })?;
    let (ver, _total_cw, ec_len, g1_blocks, g1_dcw, g2_blocks, g2_dcw, align) = *spec;
    let total_data_cw = g1_blocks * g1_dcw + g2_blocks * g2_dcw;

    // 1. Encode byte-mode bitstream
    let mut bits: Vec<bool> = Vec::with_capacity(total_data_cw * 8);
    let push_bits = |v: &mut Vec<bool>, val: usize, n: usize| {
        for i in (0..n).rev() {
            v.push(((val >> i) & 1) != 0);
        }
    };
    push_bits(&mut bits, 0b0100, 4); // Byte mode
    push_bits(&mut bits, data.len(), if ver <= 9 { 8 } else { 16 });
    for &b in data {
        push_bits(&mut bits, b as usize, 8);
    }
    let term = (total_data_cw * 8).saturating_sub(bits.len()).min(4);
    push_bits(&mut bits, 0, term);
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let mut codewords: Vec<u8> = Vec::with_capacity(total_data_cw);
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for &bit in chunk {
            byte = (byte << 1) | u8::from(bit);
        }
        codewords.push(byte);
    }
    let mut pad_toggle = false;
    while codewords.len() < total_data_cw {
        codewords.push(if pad_toggle { 0x11 } else { 0xEC });
        pad_toggle = !pad_toggle;
    }

    // 2. GF(256) Reed-Solomon ECC
    let gf_mul = |mut a: u8, mut b: u8| -> u8 {
        let mut res = 0u8;
        for _ in 0..8 {
            if (b & 1) != 0 {
                res ^= a;
            }
            let hi = (a & 0x80) != 0;
            a <<= 1;
            if hi {
                a ^= 0x1D;
            }
            b >>= 1;
        }
        res
    };
    let mut poly = vec![1u8];
    let mut root = 1u8;
    for _ in 0..ec_len {
        let mut next = vec![0u8; poly.len() + 1];
        for (i, &c) in poly.iter().enumerate() {
            next[i] ^= c;
            next[i + 1] ^= gf_mul(c, root);
        }
        poly = next;
        root = gf_mul(root, 2);
    }
    let rs_encode = |block: &[u8]| -> Vec<u8> {
        let mut rem = vec![0u8; ec_len];
        for &b in block {
            let factor = b ^ rem[0];
            rem.rotate_left(1);
            rem[ec_len - 1] = 0;
            for (r, &g) in rem.iter_mut().zip(poly.iter().skip(1)) {
                *r ^= gf_mul(g, factor);
            }
        }
        rem
    };

    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(g1_blocks + g2_blocks);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(g1_blocks + g2_blocks);
    let mut offset = 0usize;
    for _ in 0..g1_blocks {
        let b = &codewords[offset..offset + g1_dcw];
        offset += g1_dcw;
        ec_blocks.push(rs_encode(b));
        data_blocks.push(b);
    }
    for _ in 0..g2_blocks {
        let b = &codewords[offset..offset + g2_dcw];
        offset += g2_dcw;
        ec_blocks.push(rs_encode(b));
        data_blocks.push(b);
    }

    let max_dcw = g1_dcw.max(g2_dcw);
    let mut interleaved: Vec<u8> = Vec::with_capacity(total_data_cw + ec_blocks.len() * ec_len);
    for i in 0..max_dcw {
        for b in &data_blocks {
            if i < b.len() {
                interleaved.push(b[i]);
            }
        }
    }
    for i in 0..ec_len {
        for eb in &ec_blocks {
            interleaved.push(eb[i]);
        }
    }

    // 3. Matrix layout
    let size = ver * 4 + 17;
    let mut modules = vec![vec![false; size]; size];
    let mut is_fn = vec![vec![false; size]; size];
    let mut set_fn = |r: usize, c: usize, dark: bool| {
        if r < size && c < size {
            modules[r][c] = dark;
            is_fn[r][c] = true;
        }
    };

    // Finder patterns + separators
    for &(fr, fc) in &[(0usize, 0usize), (0, size - 7), (size - 7, 0)] {
        for dr in -1isize..=7 {
            for dc in -1isize..=7 {
                let r = fr as isize + dr;
                let c = fc as isize + dc;
                if r >= 0 && r < size as isize && c >= 0 && c < size as isize {
                    let in_box = (0..=6).contains(&dr) && (0..=6).contains(&dc);
                    let dark = in_box
                        && (dr == 0
                            || dr == 6
                            || dc == 0
                            || dc == 6
                            || ((2..=4).contains(&dr) && (2..=4).contains(&dc)));
                    set_fn(r as usize, c as usize, dark);
                }
            }
        }
    }

    // Timing patterns
    for i in 8..(size - 8) {
        set_fn(6, i, i % 2 == 0);
        set_fn(i, 6, i % 2 == 0);
    }

    // Alignment patterns
    for &ar in align {
        for &ac in align {
            let overlaps_finder = (ar < 9 && (ac < 9 || ac >= size - 8))
                || (ar >= size - 8 && ac < 9);
            if overlaps_finder {
                continue;
            }
            for dr in -2isize..=2 {
                for dc in -2isize..=2 {
                    let dark = dr.abs().max(dc.abs()) != 1;
                    set_fn((ar as isize + dr) as usize, (ac as isize + dc) as usize, dark);
                }
            }
        }
    }

    // Dark module + reserve format info areas
    set_fn(size - 8, 8, true);
    for i in 0..9 {
        if i != 6 {
            set_fn(8, i, false);
            set_fn(i, 8, false);
        }
    }
    for i in 0..8 {
        set_fn(8, size - 1 - i, false);
        set_fn(size - 1 - i, 8, false);
    }
    // Version info for ver >= 7
    if ver >= 7 {
        let mut v_rem = ver as u32;
        for _ in 0..12 {
            v_rem = (v_rem << 1) ^ ((v_rem >> 11) * 0x1F25);
        }
        let v_bits = ((ver as u32) << 12) | v_rem;
        for i in 0..18 {
            let dark = ((v_bits >> i) & 1) != 0;
            let a = size - 11 + (i % 3);
            let b = i / 3;
            set_fn(a, b, dark);
            set_fn(b, a, dark);
        }
    }

    // Place data bits with mask 0 ((r + c) % 2 == 0)
    let mut bit_idx = 0usize;
    let total_bits = interleaved.len() * 8;
    let mut right = size as isize - 1;
    let mut upward = true;
    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for step in 0..size {
            let r = if upward { size - 1 - step } else { step };
            for dx in 0..2isize {
                let c = (right - dx) as usize;
                if !is_fn[r][c] {
                    let raw_bit = if bit_idx < total_bits {
                        ((interleaved[bit_idx / 8] >> (7 - (bit_idx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    bit_idx += 1;
                    let mask = (r + c).is_multiple_of(2);
                    modules[r][c] = raw_bit ^ mask;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }

    // Format info for ECC-L (01) + Mask 0 (000) => data=0b01000, BCH+XOR = 0x77C4
    let fmt: u16 = 0x77C4;
    for (i, row) in modules.iter_mut().enumerate().take(6) {
        row[8] = ((fmt >> i) & 1) != 0;
    }
    modules[7][8] = ((fmt >> 6) & 1) != 0;
    modules[8][8] = ((fmt >> 7) & 1) != 0;
    modules[8][7] = ((fmt >> 8) & 1) != 0;
    for i in 9..15 {
        modules[8][14 - i] = ((fmt >> i) & 1) != 0;
    }
    for i in 0..8 {
        modules[8][size - 1 - i] = ((fmt >> i) & 1) != 0;
    }
    for i in 8..15 {
        modules[size - 15 + i][8] = ((fmt >> i) & 1) != 0;
    }

    // 4. Render with 2-module quiet zone using UTF-8 half-block glyphs (inverted for dark terminals:
    //    light modules = bright blocks, dark modules = space/background, or standard dark=█ on light).
    //    Using white quiet zone (`█` = light, ` ` = dark) scans cleanly on dark terminal backgrounds!
    let quiet = 2usize;
    let total = size + quiet * 2;
    let is_light = |r: usize, c: usize| -> bool {
        if r < quiet || c < quiet || r >= quiet + size || c >= quiet + size {
            true
        } else {
            !modules[r - quiet][c - quiet]
        }
    };
    let mut out = String::new();
    let mut r = 0usize;
    while r < total {
        out.push_str("  ");
        for c in 0..total {
            let top = is_light(r, c);
            let bot = if r + 1 < total { is_light(r + 1, c) } else { true };
            out.push(match (top, bot) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push('\n');
        r += 2;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuku_remote::compute_pin_channel_binding;

    #[test]
    fn argon2id_and_sealed_channel_binding_pin_roundtrip_without_plaintext_storage() {
        let dir = std::env::temp_dir().join(format!("kuku-agent-cli-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let cfg = AgentDaemonConfig::load_or_init(&dir).unwrap();
        let (phc, sealed) = hash_and_seal_pin(&dir, "Secret#9876").unwrap();
        assert!(phc.starts_with("$argon2id$"));
        assert!(!phc.contains("Secret#9876"));
        assert!(!sealed.contains("Secret#9876"));

        let mut updated = cfg;
        updated.pin_argon2_hash = Some(phc);
        updated.sealed_pin_verifier_b64 = Some(sealed);
        updated.save_atomic(&dir).unwrap();

        let raw_on_disk = fs::read_to_string(dir.join("agent_config.json")).unwrap();
        assert!(
            !raw_on_disk.contains("Secret#9876"),
            "agent_config.json MUST NEVER store plaintext PIN!"
        );

        let backend = HeadlessServerBackend::new(dir.clone(), updated).unwrap();
        assert!(backend.requires_pin());
        assert!(backend.verify_pin(Some("Secret#9876")));
        assert!(!backend.verify_pin(Some("WrongPin")));

        let tid = [0x42u8; 32];
        let good_proof = compute_pin_channel_binding(&tid, "Secret#9876");
        let bad_proof = compute_pin_channel_binding(&tid, "WrongPin");
        assert_eq!(backend.verify_pin_channel_bound(&tid, &good_proof), Some(true));
        assert_eq!(backend.verify_pin_channel_bound(&tid, &bad_proof), Some(false));

        // Verify path traversal is blocked and audit log scrubs secrets
        assert!(backend.resolve_scoped_path(Some("../../etc/shadow")).is_err());
        append_audit_event(&dir, "auth_attempt", "s1", Some("user=root password=supersecret"));
        let audit_raw = fs::read_to_string(dir.join("audit.jsonl")).unwrap();
        assert!(!audit_raw.contains("supersecret"));
        assert!(audit_raw.contains("[REDACTED]"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn tty_half_block_qr_renders_for_pairing_uri() {
        let uri = "kukuremote://qrlogin?v=1&id=qr-123456&dev=kcsrv-abcdef123456&cloud=https%3A%2F%2Fcloud.kukuvm.com";
        let rendered = render_qr_half_blocks(uri).expect("QR should render for pairing URI");
        assert!(rendered.contains('█'));
        assert!(rendered.contains('▀') || rendered.contains('▄'));
        assert!(rendered.lines().count() >= 15);
    }

    #[tokio::test]
    async fn headless_server_fail_closes_without_pin_and_allows_signed_same_account() {
        let dir =
            std::env::temp_dir().join(format!("kuku-agent-cli-failclosed-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let mut cfg = AgentDaemonConfig::load_or_init(&dir).unwrap();
        cfg.bound_user_id = Some("owner-srv-1".into());
        cfg.save_atomic(&dir).unwrap();

        let backend = Arc::new(HeadlessServerBackend::new(dir.clone(), cfg).unwrap());
        assert!(!backend.has_credential_auth());
        assert!(!backend.allows_manual_approval());
        assert!(!backend.requires_verification_for(Some("owner-srv-1"), true, false));
        assert!(backend.requires_verification_for(Some("stranger-2"), false, true));

        let (shut_tx, shut_rx) = watch::channel(false);
        let port = spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&backend) as Arc<dyn RemoteHostBackend>,
            shut_rx,
        )
        .unwrap();

        let err = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "Stranger",
            "macos",
            None,
            None,
            Some("stranger-2".into()),
        )
        .await
        .err()
        .expect("headless server without PIN or manual approval must fail-close");
        assert!(
            err.contains("remote_control_disabled") || err.contains("拒绝远控连接"),
            "unexpected fail-closed error: {err}"
        );

        let _ = shut_tx.send(true);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn exponential_signal_backoff_scales_caps_and_jitters_cleanly() {
        for seed in 0..32u64 {
            let b0 = compute_signal_backoff_ms(0, seed);
            let b2 = compute_signal_backoff_ms(2, seed);
            let b9 = compute_signal_backoff_ms(9, seed);
            assert!((800..=1_200).contains(&b0), "attempt 0 out of bounds: {b0}");
            assert!((3_200..=4_800).contains(&b2), "attempt 2 out of bounds: {b2}");
            assert!((24_000..=36_000).contains(&b9), "capped attempt out of bounds: {b9}");
        }
        let distinct: std::collections::HashSet<u64> =
            (1..=16).map(|s| compute_signal_backoff_ms(3, s)).collect();
        assert!(distinct.len() >= 6, "jitter must spread fleet reconnect times");
    }

    #[test]
    fn doctor_reports_missing_binding_then_passes_once_pin_is_configured() {
        let dir =
            std::env::temp_dir().join(format!("kuku-agent-cli-doctor-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let initial = collect_doctor_checks(&dir).unwrap();
        assert!(
            initial
                .iter()
                .any(|c| c.id == "connectivity_binding" && c.status == "fail"),
            "fresh unconfigured directory must flag missing connectivity/PIN"
        );

        let mut cfg = AgentDaemonConfig::load_or_init(&dir).unwrap();
        let (phc, sealed) = hash_and_seal_pin(&dir, "Doctor#2026").unwrap();
        cfg.pin_argon2_hash = Some(phc);
        cfg.sealed_pin_verifier_b64 = Some(sealed);
        cfg.krp_port = 0;
        cfg.save_atomic(&dir).unwrap();

        let ready = collect_doctor_checks(&dir).unwrap();
        assert!(
            ready.iter().all(|c| c.status != "fail"),
            "doctor must report zero hard failures once zero-trust PIN is sealed: {ready:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scoped_path_no_double_prefix_atomic_upload_and_stat_remote_file_work() {
        let dir =
            std::env::temp_dir().join(format!("kuku-agent-cli-paths-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = AgentDaemonConfig::load_or_init(&dir).unwrap();
        let backend = HeadlessServerBackend::new(dir.clone(), cfg).unwrap();

        let targets = backend.list_targets();
        let term = targets[0].capabilities.terminal.as_ref().unwrap();
        assert!(term.supports_tcp_tunnel);
        assert_eq!(term.tcp_tunnel_scope, "routable");
        let kp = term.known_paths.as_ref().expect("known_paths populated");
        assert!(!kp.home.is_empty());

        // Passing `$HOME/sub/file.txt`, `~/sub/file.txt`, or literal `<home>/sub/file.txt`
        // must NEVER double-prefix `$HOME`!
        let literal_abs = format!("{}/sub/file.txt", kp.home);
        let expected_fs = PathBuf::from(&literal_abs);
        for candidate in [literal_abs.as_str(), "~/sub/file.txt", "$HOME/sub/file.txt", "@home/sub/file.txt"] {
            let (resolved_fs, disp, _) = backend.resolve_scoped_path(Some(candidate)).unwrap();
            assert_eq!(resolved_fs, expected_fs, "candidate={candidate}");
            assert_eq!(disp, "/sub/file.txt");
        }

        // System path outside `user_home` is denied unless `--fs-scope full_filesystem`
        assert!(backend.resolve_scoped_path(Some("/etc/shadow")).is_err());

        // Atomic `.part` upload & `stat_remote_file` via `@temp`
        let src_staged = dir.join("staged_src.txt");
        fs::write(&src_staged, b"headless-atomic-ok").unwrap();
        let sub_dir = format!("@temp/kuku-srv-up-{}", uuid::Uuid::new_v4().simple());
        backend
            .push_staged_file_to("primary", &src_staged, "hello.txt", Some(&sub_dir))
            .unwrap();
        let st = backend
            .stat_remote_file("primary", &format!("{sub_dir}/hello.txt"))
            .unwrap()
            .expect("uploaded file stat");
        assert_eq!(st.name, "hello.txt");
        assert_eq!(st.size_bytes, 18);
        assert!(
            backend
                .stat_remote_file("primary", &format!("{sub_dir}/nope.txt"))
                .unwrap()
                .is_none()
        );
        assert!(
            backend
                .send_key_combo("primary", "bogus_invalid_chord")
                .unwrap_err()
                .starts_with("INVALID_ARGUMENT:")
        );

        let (sub_fs, _, _) = backend.resolve_scoped_path(Some(&sub_dir)).unwrap();
        assert!(
            sub_fs.starts_with(Path::new(&kp.home).join(".kuku-tmp")),
            "@temp in user_home must confine inside <home>/.kuku-tmp, got {}",
            sub_fs.display()
        );
        let _ = fs::remove_dir_all(&sub_fs);

        // ADS (`:`), NUL, and `data_dir` (`host_ed25519.key` / `agent_config.json`) must be rejected
        assert!(backend.resolve_scoped_path(Some("secret.txt:zone")).is_err());
        assert!(backend.resolve_scoped_path(Some("bad\0name.txt")).is_err());
        assert!(
            backend
                .resolve_scoped_path(Some(&dir.join("host_ed25519.key").to_string_lossy()))
                .is_err()
        );
        if let Ok(mut g) = backend.cfg.write() {
            g.filesystem_scope = "full_filesystem".to_owned();
        }
        assert!(
            backend
                .resolve_scoped_path(Some(&dir.join("host_ed25519.key").to_string_lossy()))
                .is_err(),
            "even full_filesystem must block reading/overwriting agent data_dir"
        );
        assert!(
            backend
                .delete_remote_file("primary", "/")
                .is_err()
        );
        assert!(
            backend
                .delete_remote_file("primary", &kp.home)
                .is_err()
        );

        // `sandbox_shared` blocks `@home`, parent-symlink escapes, and deletes symlink without `remove_dir_all`
        if let Ok(mut g) = backend.cfg.write() {
            g.filesystem_scope = "sandbox_shared".to_owned();
        }
        assert!(backend.resolve_scoped_path(Some("@home")).is_err());
        let outside_dir = std::env::temp_dir().join(format!(
            "kuku-agent-cli-outside-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&outside_dir).unwrap();
        let sentinel = outside_dir.join("must_survive.txt");
        fs::write(&sentinel, b"keep").unwrap();
        #[cfg(unix)]
        {
            let sb_root = dir.join("staging").join("shared_files");
            let link_path = sb_root.join("escape_link");
            std::os::unix::fs::symlink(&outside_dir, &link_path).unwrap();
            assert!(
                backend
                    .resolve_scoped_path(Some("/escape_link/new_sub/pwn.txt"))
                    .is_err(),
                "parent symlink outside sandbox_shared must fail closed"
            );
            backend
                .delete_remote_file("primary", "/escape_link")
                .expect("deleting symlink itself inside sandbox_shared must succeed");
            assert!(!link_path.exists());
            assert!(
                sentinel.is_file(),
                "deleting a directory symlink must never remove_dir_all its target"
            );
        }
        let _ = fs::remove_dir_all(&outside_dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_daemon_config_port_mapping_defaults_and_scopes() {
        let legacy_json = r#"{"device_id":"kcsrv-legacy","host_name":"srv-legacy"}"#;
        let legacy: AgentDaemonConfig = serde_json::from_str(legacy_json).unwrap();
        assert!(legacy.allow_port_mapping);
        assert_eq!(legacy.port_mapping_scope, "routable");
        assert!(legacy.is_port_mapping_enabled());
        assert_eq!(legacy.sanitized_port_mapping_scope(), "routable");

        let loopback_json = r#"{"device_id":"kcsrv-lb","host_name":"srv-lb","port_mapping_scope":"loopback_only"}"#;
        let loopback: AgentDaemonConfig = serde_json::from_str(loopback_json).unwrap();
        assert!(loopback.allow_port_mapping);
        assert!(loopback.is_port_mapping_enabled());
        assert_eq!(loopback.sanitized_port_mapping_scope(), "loopback_only");

        let disabled_json = r#"{"device_id":"kcsrv-dis","host_name":"srv-dis","port_mapping_scope":"disabled"}"#;
        let disabled: AgentDaemonConfig = serde_json::from_str(disabled_json).unwrap();
        assert!(!disabled.is_port_mapping_enabled());
        assert_eq!(disabled.sanitized_port_mapping_scope(), "disabled");

        let flag_off_json = r#"{"device_id":"kcsrv-off","host_name":"srv-off","allow_port_mapping":false,"port_mapping_scope":"routable"}"#;
        let flag_off: AgentDaemonConfig = serde_json::from_str(flag_off_json).unwrap();
        assert!(!flag_off.is_port_mapping_enabled());
        assert_eq!(flag_off.sanitized_port_mapping_scope(), "disabled");

        let dir =
            std::env::temp_dir().join(format!("kuku-agent-cli-pm-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let mut cfg = AgentDaemonConfig::load_or_init(&dir).unwrap();
        cfg.allow_remote_terminal = false;
        cfg.allow_port_mapping = true;
        cfg.port_mapping_scope = "loopback_only".to_owned();
        let backend = HeadlessServerBackend::new(dir.clone(), cfg).unwrap();
        assert!(backend.effective_port_mapping_enabled());
        assert_eq!(backend.effective_port_mapping_scope(), "loopback_only");
        assert_eq!(backend.tcp_tunnel_scope(), "loopback_only");
        let targets = backend.list_targets();
        assert!(targets[0].capabilities.terminal.is_none());
        let pm = targets[0]
            .capabilities
            .port_mapping
            .as_ref()
            .expect("port_mapping capability must be populated");
        assert!(pm.supported);
        assert_eq!(pm.scope, "loopback_only");
        assert!(pm.supports_probe);
        assert!(pm.supports_socks5_via_tcp);
        assert_eq!(pm.max_concurrent_streams, 128);
        assert!(!pm.guest_blocked);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_prelogin_service_status_detection_and_formatting() {
        let dir =
            std::env::temp_dir().join(format!("kuku-agent-cli-desktop-svc-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("kuku-remote.service");
        assert!(detect_desktop_prelogin_service_at(&missing, |_| Some("active".to_owned())).is_none());

        fs::write(&missing, b"[Unit]\nDescription=KuKu Remote\n").unwrap();
        let found = detect_desktop_prelogin_service_at(&missing, |verb| match verb {
            "is-active" => Some("active".to_owned()),
            "is-enabled" => Some("enabled".to_owned()),
            _ => None,
        })
        .expect("existing desktop unit file should be detected");
        assert_eq!(found.unit_path, missing.display().to_string());
        assert_eq!(found.active_state.as_deref(), Some("active"));
        assert_eq!(found.enabled_state.as_deref(), Some("enabled"));

        let line = format_desktop_prelogin_service_status(&found);
        assert!(line.contains("active=active"));
        assert!(line.contains("enabled=enabled"));
        assert!(line.contains("systemctl status kuku-remote.service"));

        let unknown_line = format_desktop_prelogin_service_status(&DesktopPreloginServiceSummary {
            unit_path: DESKTOP_PRELOGIN_SYSTEMD_UNIT_PATH.to_owned(),
            active_state: None,
            enabled_state: Some("  ".to_owned()),
        });
        assert!(unknown_line.contains("active=unknown"));
        assert!(unknown_line.contains("enabled=unknown"));
        assert!(unknown_line.contains("systemctl status kuku-remote.service"));

        let _ = fs::remove_dir_all(&dir);
    }
}
