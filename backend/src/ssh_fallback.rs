//! Backend orchestration for per-device SSH fallback terminal configuration and pure-Rust `russh`
//! terminal sessions (`docs/11`, Roadmap `#49`).
//!
//! Storage routing invariant:
//! - **Unsigned-in**: persisted locally in `<data_dir>/device_ssh_fallbacks.json` (`0600`, all
//!   secrets sealed via `enc:v1:*` ChaCha20-Poly1305).
//! - **Signed into KuKu Cloud**: stored exclusively in the account's zero-knowledge Plane B
//!   `VaultSyncDocument` (`/v1/sync/keyring` + `/v1/sync/vault`), encrypted client-side with
//!   `SyncDEK`. Trusted non-portable desktop/mobile devices optionally cache `SyncDEK` sealed at
//!   rest in `.e2ee_sync_dek_cache.enc` (`0600`).
//!
//! Runtime safety invariant (`docs/21` §5.3): never use bare `tokio::spawn`; use `crate::spawn_bg`.

use std::path::Path;

use kuku_proto::{RemoteTerminalSummary, SyncPolicy};
use kuku_remote::portable::is_portable_mode;
#[cfg(feature = "cloud")]
use kuku_remote::sync::decode_32_hex;
#[cfg(feature = "cloud")]
use kuku_remote::vault::open_pin;
use kuku_remote::vault::{atomic_write_string, seal_pin};
#[cfg(any(feature = "ssh-fallback", test))]
use kuku_remote::SshFallbackAuthKind;
use kuku_remote::{
    DeviceSshFallbackConfig, DeviceSshFallbackPublicSummary, DeviceSshFallbackSaveInput,
    SshTestConnectionResult, now_epoch_ms, save_local_ssh_fallbacks,
    zeroize_bytes, zeroize_string,
};
use serde::{Deserialize, Serialize};

use crate::{RemoteAppState, RemoteTerminalAttachedView, RemoteTerminalPollView};

pub const E2EE_SYNC_DEK_CACHE_FILE: &str = ".e2ee_sync_dek_cache.enc";
pub const SSH_FALLBACK_FEATURE_DISABLED_ERR: &str =
    "SSH_FALLBACK_UNSUPPORTED: SSH fallback terminal is not compiled into this build";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct E2eeSyncVaultStatusView {
    pub signed_in: bool,
    pub unlocked: bool,
    pub has_remote_keyring: bool,
    pub sync_policy: SyncPolicy,
    pub keyring_version: u32,
    pub last_sync_at_ms: u64,
    /// `"local"` | `"cloud_e2ee"`
    pub storage_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSshFallbackListView {
    pub vault_status: E2eeSyncVaultStatusView,
    pub items: Vec<DeviceSshFallbackPublicSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedSyncDekRecord {
    user_id: String,
    keyring_version: u32,
    sealed_dek_hex: String,
}

fn current_account_auth(
    state: &RemoteAppState,
) -> (bool, Option<String>, Option<String>, Option<String>, String) {
    state
        .account
        .read()
        .map(|acc| {
            let signed_in = acc.signed_in
                && acc.access_token.as_deref().is_some_and(|s| !s.trim().is_empty());
            let uid = acc.lease.as_ref().map(|l| l.user_id.clone());
            let cloud_url = acc
                .cloud_url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| Some(kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned()));
            (
                signed_in,
                uid,
                cloud_url,
                acc.access_token.clone(),
                acc.trust_mode.clone(),
            )
        })
        .unwrap_or((false, None, None, None, "trusted".to_owned()))
}

pub fn emit_ssh_fallbacks_updated(state: &RemoteAppState) {
    state
        .ui_port()
        .emit_json("kuku-ssh-fallbacks-updated", serde_json::json!({ "ts": now_epoch_ms() }));
}

pub fn clear_trusted_sync_dek_cache(data_dir: &Path) {
    if data_dir.as_os_str().is_empty() {
        return;
    }
    let _ = std::fs::remove_file(data_dir.join(E2EE_SYNC_DEK_CACHE_FILE));
}

fn save_trusted_sync_dek_cache_if_allowed(state: &RemoteAppState) {
    if is_portable_mode() {
        return;
    }
    let (signed_in, uid_opt, _url, _tok, trust_mode) = current_account_auth(state);
    if !signed_in || trust_mode != "trusted" {
        return;
    }
    let Some(uid) = uid_opt.filter(|s| !s.trim().is_empty()) else {
        return;
    };
    let (unlocked, dek_opt, keyring_ver, _policy, _last_ts) =
        crate::piv_auth::sync_dek_metadata(state);
    let Some(mut dek) = dek_opt.filter(|_| unlocked && keyring_ver > 0) else {
        return;
    };
    let mut dek_hex = kuku_proto::hex_encode(&dek);
    zeroize_bytes(&mut dek);
    let sealed_res = seal_pin(&state.data_dir, &dek_hex);
    zeroize_string(&mut dek_hex);
    let Ok(sealed_dek_hex) = sealed_res else {
        return;
    };
    let rec = CachedSyncDekRecord {
        user_id: uid,
        keyring_version: keyring_ver,
        sealed_dek_hex,
    };
    if let Ok(json) = serde_json::to_string_pretty(&rec) {
        let _ = atomic_write_string(&state.data_dir.join(E2EE_SYNC_DEK_CACHE_FILE), &json);
    }
}

#[cfg(feature = "cloud")]
fn load_trusted_sync_dek_cache(data_dir: &Path, expected_user_id: &str) -> Option<(u32, [u8; 32])> {
    if is_portable_mode() || data_dir.as_os_str().is_empty() {
        return None;
    }
    let path = data_dir.join(E2EE_SYNC_DEK_CACHE_FILE);
    let raw = std::fs::read_to_string(&path).ok()?;
    let rec: CachedSyncDekRecord = serde_json::from_str(&raw).ok()?;
    if rec.user_id.trim() != expected_user_id.trim() || rec.keyring_version == 0 {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let (mut dek_hex, was_clear) = open_pin(data_dir, &rec.sealed_dek_hex).ok()?;
    if was_clear {
        zeroize_string(&mut dek_hex);
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let dek = decode_32_hex(&dek_hex).ok()?;
    zeroize_string(&mut dek_hex);
    Some((rec.keyring_version, dek))
}

#[cfg(feature = "cloud")]
async fn fetch_remote_keyring_opt(
    cloud_url: &str,
    access_token: &str,
) -> Result<Option<kuku_proto::SyncKeyringPayload>, String> {
    kuku_remote::CloudClient::new(cloud_url)
        .sync_get_keyring(access_token)
        .await
}

/// Attempts to silently restore `SyncDEK` from the trusted-device sealed cache when signed in,
/// verifying the remote `keyring_version` matches before pulling Plane B vault contents.
/// If already unlocked and cloud push signaled a newer vault revision, refreshes in place.
pub async fn try_auto_unlock_cloud_ssh_vault(state: &RemoteAppState) -> bool {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = state;
        false
    }
    #[cfg(feature = "cloud")]
    {
        if crate::piv_auth::has_unlocked_sync_dek(state) {
            let pushed_rev = state
                .cloud
                .handle
                .lock()
                .ok()
                .and_then(|ch| ch.as_ref().map(|h| h.latest_vault_sync_revision()))
                .unwrap_or(0);
            let local_rev = crate::piv_auth::local_sync_revision(state);
            if pushed_rev > local_rev {
                let _ = crate::piv_auth::trigger_two_plane_sync(state, None).await;
            }
            return crate::piv_auth::has_unlocked_sync_dek(state);
        }
        let (signed_in, uid_opt, cloud_url_opt, tok_opt, trust_mode) = current_account_auth(state);
        if !signed_in || trust_mode != "trusted" || is_portable_mode() {
            return false;
        }
        let (Some(uid), Some(cloud_url), Some(token)) = (uid_opt, cloud_url_opt, tok_opt) else {
            return false;
        };
        let Some((cached_ver, cached_dek)) = load_trusted_sync_dek_cache(&state.data_dir, &uid)
        else {
            return false;
        };
        let Ok(Some(remote_kr)) = fetch_remote_keyring_opt(&cloud_url, &token).await else {
            return false;
        };
        if remote_kr.keyring_version != cached_ver || remote_kr.pending_dek_rotation {
            clear_trusted_sync_dek_cache(&state.data_dir);
            return false;
        }
        crate::piv_auth::set_unlocked_sync_dek_in_ram(
            state,
            cached_dek,
            remote_kr.keyring_version,
            remote_kr.sync_policy,
        );
        if crate::piv_auth::trigger_two_plane_sync(state, None)
            .await
            .is_ok()
        {
            return true;
        }
        // If remote decrypt failed (e.g. rotated externally), drop stale cache.
        crate::piv_auth::clear_sync_dek_on_sign_out(state);
        clear_trusted_sync_dek_cache(&state.data_dir);
        false
    }
}

pub async fn get_e2ee_sync_vault_status(state: &RemoteAppState) -> E2eeSyncVaultStatusView {
    let (signed_in, _uid, cloud_url_opt, tok_opt, _trust_mode) = current_account_auth(state);
    if !signed_in {
        return E2eeSyncVaultStatusView {
            signed_in: false,
            unlocked: true,
            has_remote_keyring: false,
            sync_policy: SyncPolicy::default(),
            keyring_version: 0,
            last_sync_at_ms: 0,
            storage_mode: "local".to_owned(),
            error: None,
        };
    }

    let _ = try_auto_unlock_cloud_ssh_vault(state).await;
    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let (unlocked, _dek, mut keyring_version, mut sync_policy, last_sync_at_ms) =
        crate::piv_auth::sync_dek_metadata(state);
    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let mut has_remote_keyring = keyring_version > 0;
    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let mut error = None;

    #[cfg(feature = "cloud")]
    if !unlocked {
        if let (Some(cloud_url), Some(token)) = (cloud_url_opt, tok_opt) {
            match fetch_remote_keyring_opt(&cloud_url, &token).await {
                Ok(Some(kr)) => {
                    has_remote_keyring = true;
                    keyring_version = kr.keyring_version;
                    sync_policy = kr.sync_policy;
                }
                Ok(None) => {
                    has_remote_keyring = false;
                }
                Err(e) => {
                    error = Some(e);
                }
            }
        }
    } else if keyring_version > 0 {
        has_remote_keyring = true;
    }
    #[cfg(not(feature = "cloud"))]
    {
        let _ = (cloud_url_opt, tok_opt);
    }

    E2eeSyncVaultStatusView {
        signed_in: true,
        unlocked,
        has_remote_keyring,
        sync_policy,
        keyring_version,
        last_sync_at_ms,
        storage_mode: "cloud_e2ee".to_owned(),
        error,
    }
}

pub async fn unlock_or_init_e2ee_sync_vault(
    state: &RemoteAppState,
    passphrase_opt: Option<&str>,
) -> Result<E2eeSyncVaultStatusView, String> {
    let (signed_in, _, _, _, _) = current_account_auth(state);
    if !signed_in {
        return Err("请先登录 KuKu 账号后再解锁或初始化云端加密保险库".into());
    }
    let clean_pw = passphrase_opt
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let _ = crate::piv_auth::trigger_two_plane_sync(state, clean_pw).await?;
    save_trusted_sync_dek_cache_if_allowed(state);
    emit_ssh_fallbacks_updated(state);
    Ok(get_e2ee_sync_vault_status(state).await)
}

pub async fn list_device_ssh_fallbacks(
    state: &RemoteAppState,
) -> Result<DeviceSshFallbackListView, String> {
    let status = get_e2ee_sync_vault_status(state).await;
    let items = if status.signed_in {
        if !status.unlocked {
            Vec::new()
        } else {
            let mut seen = std::collections::HashSet::new();
            let mut list: Vec<DeviceSshFallbackPublicSummary> = state
                .cloud_ssh_fallbacks
                .read()
                .map(|g| {
                    g.iter()
                        .map(|(did, c)| {
                            seen.insert(did.clone());
                            c.to_public_summary("cloud_e2ee")
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !is_portable_mode()
                && let Ok(local_g) = state.local_ssh_fallbacks.read()
            {
                for (did, cfg) in local_g.iter() {
                    if !seen.contains(did)
                        && !crate::piv_auth::has_ssh_fallback_tombstone(state, did)
                    {
                        list.push(cfg.to_public_summary("local"));
                    }
                }
            }
            list
        }
    } else {
        state
            .local_ssh_fallbacks
            .read()
            .map(|g| g.values().map(|c| c.to_public_summary("local")).collect())
            .unwrap_or_default()
    };
    Ok(DeviceSshFallbackListView {
        vault_status: status,
        items,
    })
}

pub async fn get_device_ssh_fallback(
    state: &RemoteAppState,
    device_id: &str,
) -> Result<Option<DeviceSshFallbackPublicSummary>, String> {
    let did = device_id.trim();
    if did.is_empty() {
        return Ok(None);
    }
    let (signed_in, _, _, _, _) = current_account_auth(state);
    if signed_in {
        let _ = try_auto_unlock_cloud_ssh_vault(state).await;
        if !crate::piv_auth::has_unlocked_sync_dek(state) {
            return Ok(None);
        }
        if let Some(cloud_summary) = state
            .cloud_ssh_fallbacks
            .read()
            .ok()
            .and_then(|g| g.get(did).map(|c| c.to_public_summary("cloud_e2ee")))
        {
            return Ok(Some(cloud_summary));
        }
        if !is_portable_mode() && !crate::piv_auth::has_ssh_fallback_tombstone(state, did) {
            return Ok(state
                .local_ssh_fallbacks
                .read()
                .ok()
                .and_then(|g| g.get(did).map(|c| c.to_public_summary("local"))));
        }
        Ok(None)
    } else {
        Ok(state
            .local_ssh_fallbacks
            .read()
            .ok()
            .and_then(|g| g.get(did).map(|c| c.to_public_summary("local"))))
    }
}

#[cfg(feature = "ssh-fallback")]
fn input_relies_on_saved_secret(input: &DeviceSshFallbackSaveInput) -> bool {
    match input.auth_kind {
        SshFallbackAuthKind::Password => {
            !input.clear_password && input.password.as_deref().is_none_or(str::is_empty)
        }
        SshFallbackAuthKind::PrivateKey => {
            !input.clear_private_key
                && input
                    .private_key_pem
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
        }
    }
}

#[cfg(any(feature = "ssh-fallback", test))]
fn load_effective_config_for_device(
    state: &RemoteAppState,
    device_id: &str,
) -> Option<(DeviceSshFallbackConfig, bool)> {
    let did = device_id.trim();
    if did.is_empty() {
        return None;
    }
    let (signed_in, _, _, _, _) = current_account_auth(state);
    if signed_in {
        if let Some(cloud_cfg) = state
            .cloud_ssh_fallbacks
            .read()
            .ok()
            .and_then(|g| g.get(did).cloned())
        {
            return Some((cloud_cfg, true));
        }
        if crate::piv_auth::has_unlocked_sync_dek(state)
            && !is_portable_mode()
            && !crate::piv_auth::has_ssh_fallback_tombstone(state, did)
        {
            return state
                .local_ssh_fallbacks
                .read()
                .ok()
                .and_then(|g| g.get(did).cloned())
                .map(|c| (c, false));
        }
        None
    } else {
        state
            .local_ssh_fallbacks
            .read()
            .ok()
            .and_then(|g| g.get(did).cloned())
            .map(|c| (c, false))
    }
}

pub async fn save_device_ssh_fallback(
    state: &RemoteAppState,
    input: DeviceSshFallbackSaveInput,
) -> Result<DeviceSshFallbackPublicSummary, String> {
    let did = input.device_id.trim().to_owned();
    if did.is_empty() {
        return Err("SSH_CONFIG_INVALID: device_id cannot be empty".into());
    }
    let now = now_epoch_ms();
    let (signed_in, _, _, _, _) = current_account_auth(state);

    if !signed_in {
        let next = {
            let mut g = state
                .local_ssh_fallbacks
                .write()
                .map_err(|_| "local SSH fallbacks lock poisoned".to_owned())?;
            let merged = DeviceSshFallbackConfig::from_save_input(g.get(&did), &input, now)?;
            let summary = merged.to_public_summary("local");
            if let Some(mut old) = g.insert(did.clone(), merged) {
                old.zeroize_secrets();
            }
            if is_portable_mode() {
                drop(g);
                crate::piv_auth::persist_portable_vault_if_writable(state)?;
            } else {
                save_local_ssh_fallbacks(&state.data_dir, &g)?;
            }
            summary
        };
        emit_ssh_fallbacks_updated(state);
        return Ok(next);
    }

    // Signed-in cloud zero-knowledge E2EE mode
    let sync_pw = input
        .sync_passphrase
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !crate::piv_auth::has_unlocked_sync_dek(state) {
        let _ = try_auto_unlock_cloud_ssh_vault(state).await;
    }
    if !crate::piv_auth::has_unlocked_sync_dek(state) {
        let _ = crate::piv_auth::trigger_two_plane_sync(state, sync_pw).await?;
        save_trusted_sync_dek_cache_if_allowed(state);
    }

    let (prev_cloud_opt, merged) = {
        let g = state
            .cloud_ssh_fallbacks
            .read()
            .map_err(|_| "cloud SSH fallbacks lock poisoned".to_owned())?;
        let prev_cloud = g.get(&did).cloned();
        let prev_local_fallback = if prev_cloud.is_none()
            && !is_portable_mode()
            && !crate::piv_auth::has_ssh_fallback_tombstone(state, &did)
        {
            state
                .local_ssh_fallbacks
                .read()
                .ok()
                .and_then(|lg| lg.get(&did).cloned())
        } else {
            None
        };
        let prev_for_merge = prev_cloud.as_ref().or(prev_local_fallback.as_ref());
        let next = DeviceSshFallbackConfig::from_save_input(prev_for_merge, &input, now)?;
        (prev_cloud, next)
    };
    let summary = merged.to_public_summary("cloud_e2ee");
    {
        let mut g = state
            .cloud_ssh_fallbacks
            .write()
            .map_err(|_| "cloud SSH fallbacks lock poisoned".to_owned())?;
        if let Some(mut old) = g.insert(did.clone(), merged) {
            old.zeroize_secrets();
        }
    }
    let prev_ram = crate::piv_auth::snapshot_ssh_fallback_ram_state(state, &did);
    crate::piv_auth::record_ssh_fallback_timestamp(state, &did, now);

    if let Err(err) = crate::piv_auth::trigger_two_plane_sync(state, sync_pw).await {
        // Roll back in-memory mutation & RAM timestamps/tombstones if cloud upload fails
        if let Ok(mut g) = state.cloud_ssh_fallbacks.write() {
            if let Some(prev) = prev_cloud_opt {
                if let Some(mut cur) = g.insert(did.clone(), prev) {
                    cur.zeroize_secrets();
                }
            } else if let Some(mut cur) = g.remove(&did) {
                cur.zeroize_secrets();
            }
        }
        crate::piv_auth::restore_ssh_fallback_ram_state(state, &did, prev_ram);
        return Err(err);
    }

    if !is_portable_mode()
        && let Ok(mut lg) = state.local_ssh_fallbacks.write()
        && let Some(mut migrated) = lg.remove(&did)
    {
        migrated.zeroize_secrets();
        let _ = save_local_ssh_fallbacks(&state.data_dir, &lg);
    }

    save_trusted_sync_dek_cache_if_allowed(state);
    emit_ssh_fallbacks_updated(state);
    Ok(summary)
}

pub async fn delete_device_ssh_fallback(
    state: &RemoteAppState,
    device_id: &str,
    sync_passphrase_opt: Option<&str>,
) -> Result<(), String> {
    let did = device_id.trim().to_owned();
    if did.is_empty() {
        return Ok(());
    }
    #[cfg(feature = "ssh-fallback")]
    for s in state.ssh_sessions.list_sessions(&did) {
        let _ = state.ssh_sessions.close_session(&did, &s.term_id);
    }

    let (signed_in, _, _, _, _) = current_account_auth(state);
    if !signed_in {
        {
            let mut g = state
                .local_ssh_fallbacks
                .write()
                .map_err(|_| "local SSH fallbacks lock poisoned".to_owned())?;
            if let Some(mut removed) = g.remove(&did) {
                removed.zeroize_secrets();
            }
            if is_portable_mode() {
                drop(g);
                crate::piv_auth::persist_portable_vault_if_writable(state)?;
            } else {
                save_local_ssh_fallbacks(&state.data_dir, &g)?;
            }
        }
        emit_ssh_fallbacks_updated(state);
        return Ok(());
    }

    let clean_pw = sync_passphrase_opt
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !crate::piv_auth::has_unlocked_sync_dek(state) {
        let _ = try_auto_unlock_cloud_ssh_vault(state).await;
    }
    if !crate::piv_auth::has_unlocked_sync_dek(state) {
        let _ = crate::piv_auth::trigger_two_plane_sync(state, clean_pw).await?;
        save_trusted_sync_dek_cache_if_allowed(state);
    }

    let prev_opt = state
        .cloud_ssh_fallbacks
        .write()
        .ok()
        .and_then(|mut g| g.remove(&did));
    let prev_ram = crate::piv_auth::snapshot_ssh_fallback_ram_state(state, &did);
    crate::piv_auth::record_ssh_fallback_tombstone(state, &did);
    if let Err(err) = crate::piv_auth::trigger_two_plane_sync(state, clean_pw).await {
        if let Some(prev) = prev_opt
            && let Ok(mut g) = state.cloud_ssh_fallbacks.write()
        {
            g.insert(did.clone(), prev);
        }
        crate::piv_auth::restore_ssh_fallback_ram_state(state, &did, prev_ram);
        return Err(err);
    }
    if let Some(mut removed) = prev_opt {
        removed.zeroize_secrets();
    }
    if !is_portable_mode()
        && let Ok(mut lg) = state.local_ssh_fallbacks.write()
        && let Some(mut removed_local) = lg.remove(&did)
    {
        removed_local.zeroize_secrets();
        let _ = save_local_ssh_fallbacks(&state.data_dir, &lg);
    }
    save_trusted_sync_dek_cache_if_allowed(state);
    emit_ssh_fallbacks_updated(state);
    Ok(())
}

pub async fn test_device_ssh_fallback(
    state: &RemoteAppState,
    input: DeviceSshFallbackSaveInput,
    accept_host_key_fingerprint: Option<String>,
) -> Result<SshTestConnectionResult, String> {
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, input, accept_host_key_fingerprint);
        Err(SSH_FALLBACK_FEATURE_DISABLED_ERR.to_owned())
    }
    #[cfg(feature = "ssh-fallback")]
    {
        let did = input.device_id.trim().to_owned();
        let (signed_in, _, _, _, _) = current_account_auth(state);
        if signed_in && !crate::piv_auth::has_unlocked_sync_dek(state) {
            let _ = try_auto_unlock_cloud_ssh_vault(state).await;
        }
        let existing = load_effective_config_for_device(state, &did).map(|(c, _)| c);
        if existing.is_none()
            && signed_in
            && !crate::piv_auth::has_unlocked_sync_dek(state)
            && input_relies_on_saved_secret(&input)
        {
            return Err(
                "E2EE_SYNC_UNLOCK_REQUIRED: 请先解锁云端加密同步库以读取已保存的 SSH 凭据"
                    .into(),
            );
        }
        let mut candidate =
            DeviceSshFallbackConfig::from_save_input(existing.as_ref(), &input, now_epoch_ms())?;
        // Ensure auth secret is checked even if testing before toggling `enabled` on.
        candidate.enabled = true;
        candidate.validate()?;
        let res = state
            .ssh_sessions
            .test_connection(&candidate, accept_host_key_fingerprint.as_deref())
            .await;
        candidate.zeroize_secrets();
        res
    }
}

pub async fn open_ssh_fallback_terminal(
    state: &RemoteAppState,
    device_id: &str,
    custom_title: Option<String>,
    cols: u16,
    rows: u16,
    accept_host_key_fingerprint: Option<String>,
) -> Result<RemoteTerminalAttachedView, String> {
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, device_id, custom_title, cols, rows, accept_host_key_fingerprint);
        Err(SSH_FALLBACK_FEATURE_DISABLED_ERR.to_owned())
    }
    #[cfg(feature = "ssh-fallback")]
    {
        let did = device_id.trim().to_owned();
        let (signed_in, _, _, _, _) = current_account_auth(state);
        if signed_in && !crate::piv_auth::has_unlocked_sync_dek(state) {
            let _ = try_auto_unlock_cloud_ssh_vault(state).await;
            if !crate::piv_auth::has_unlocked_sync_dek(state) {
                return Err(
                    "E2EE_SYNC_UNLOCK_REQUIRED: 请先解锁云端加密同步库以读取该设备的 SSH 配置"
                        .into(),
                );
            }
        }
        let (mut cfg, is_cloud) = load_effective_config_for_device(state, &did)
            .ok_or_else(|| "SSH_CONFIG_MISSING: 未找到该设备的 SSH 兜底配置".to_owned())?;
        if !cfg.enabled {
            cfg.zeroize_secrets();
            return Err("SSH_CONFIG_DISABLED: 该设备的 SSH 兜底未启用".into());
        }
        let open_res = state
            .ssh_sessions
            .open_session(
                &did,
                &cfg,
                custom_title,
                cols,
                rows,
                accept_host_key_fingerprint.as_deref(),
            )
            .await;
        let prev_fp = cfg.host_key_fingerprint_sha256.clone();
        cfg.zeroize_secrets();
        let (summary, term_num, hydrate_mode, payload, observed_fp) = open_res?;

        if accept_host_key_fingerprint.is_some()
            && !observed_fp.is_empty()
            && prev_fp.as_deref() != Some(observed_fp.as_str())
            && record_accepted_host_key_fingerprint(state, &did, &observed_fp)
            && is_cloud
        {
            let _ = crate::piv_auth::trigger_two_plane_sync(state, None).await;
        }

        Ok(RemoteTerminalAttachedView {
            summary,
            term_num,
            hydrate_mode,
            payload_base64: kuku_remote::sync::encode_base64_standard(&payload),
        })
    }
}

pub fn list_ssh_fallback_terminals(
    state: &RemoteAppState,
    device_id: &str,
) -> Vec<RemoteTerminalSummary> {
    #[cfg(feature = "ssh-fallback")]
    {
        state.ssh_sessions.list_sessions(device_id)
    }
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, device_id);
        Vec::new()
    }
}

pub fn attach_ssh_fallback_terminal(
    state: &RemoteAppState,
    device_id: &str,
    term_id: &str,
    cols: u16,
    rows: u16,
    known_offset: Option<u64>,
) -> Result<RemoteTerminalAttachedView, String> {
    #[cfg(feature = "ssh-fallback")]
    {
        let (summary, term_num, hydrate_mode, payload) =
            state
                .ssh_sessions
                .attach_session(device_id, term_id, cols, rows, known_offset)?;
        Ok(RemoteTerminalAttachedView {
            summary,
            term_num,
            hydrate_mode,
            payload_base64: kuku_remote::sync::encode_base64_standard(&payload),
        })
    }
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, device_id, term_id, cols, rows, known_offset);
        Err(SSH_FALLBACK_FEATURE_DISABLED_ERR.to_owned())
    }
}

pub fn rename_ssh_fallback_terminal(
    state: &RemoteAppState,
    device_id: &str,
    term_id: &str,
    custom_title: Option<String>,
) -> Result<Vec<RemoteTerminalSummary>, String> {
    #[cfg(feature = "ssh-fallback")]
    {
        state
            .ssh_sessions
            .rename_session(device_id, term_id, custom_title)
    }
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, device_id, term_id, custom_title);
        Err(SSH_FALLBACK_FEATURE_DISABLED_ERR.to_owned())
    }
}

pub fn close_ssh_fallback_terminal(
    state: &RemoteAppState,
    device_id: &str,
    term_id: &str,
) -> Vec<RemoteTerminalSummary> {
    #[cfg(feature = "ssh-fallback")]
    {
        state.ssh_sessions.close_session(device_id, term_id)
    }
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, device_id, term_id);
        Vec::new()
    }
}

pub fn write_ssh_fallback_terminal(
    state: &RemoteAppState,
    device_id: &str,
    term_num: u16,
    data_base64: Option<&str>,
    text: Option<&str>,
) -> Result<(), String> {
    #[cfg(feature = "ssh-fallback")]
    {
        if let Some(b64) = data_base64 {
            let raw = kuku_remote::base64_decode(b64)
                .ok_or_else(|| "invalid base64 SSH terminal input".to_owned())?;
            return state.ssh_sessions.write_input(device_id, term_num, raw);
        }
        if let Some(txt) = text
            && !txt.is_empty()
        {
            return state
                .ssh_sessions
                .write_input(device_id, term_num, txt.as_bytes().to_vec());
        }
        Ok(())
    }
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, device_id, term_num, data_base64, text);
        Err(SSH_FALLBACK_FEATURE_DISABLED_ERR.to_owned())
    }
}

pub fn resize_ssh_fallback_terminal(
    state: &RemoteAppState,
    device_id: &str,
    term_num: u16,
    cols: u16,
    rows: u16,
    pixel_width: u16,
    pixel_height: u16,
) -> Result<(), String> {
    #[cfg(feature = "ssh-fallback")]
    {
        state
            .ssh_sessions
            .resize(device_id, term_num, cols, rows, pixel_width, pixel_height)
    }
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, device_id, term_num, cols, rows, pixel_width, pixel_height);
        Err(SSH_FALLBACK_FEATURE_DISABLED_ERR.to_owned())
    }
}

pub fn signal_ssh_fallback_terminal(
    state: &RemoteAppState,
    device_id: &str,
    term_num: u16,
    signal: &str,
) -> Result<(), String> {
    #[cfg(feature = "ssh-fallback")]
    {
        state.ssh_sessions.send_signal(device_id, term_num, signal)
    }
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, device_id, term_num, signal);
        Err(SSH_FALLBACK_FEATURE_DISABLED_ERR.to_owned())
    }
}

pub fn poll_ssh_fallback_terminal_output(
    state: &RemoteAppState,
    device_id: &str,
    term_num: u16,
) -> RemoteTerminalPollView {
    #[cfg(feature = "ssh-fallback")]
    {
        let (bytes, latest_offset, exit_info) =
            state.ssh_sessions.drain_output(device_id, term_num);
        let (exit_code, exit_reason) = match exit_info {
            Some((code, reason)) => (code, Some(reason)),
            None => (None, None),
        };
        RemoteTerminalPollView {
            data_base64: if bytes.is_empty() {
                String::new()
            } else {
                kuku_remote::sync::encode_base64_standard(&bytes)
            },
            latest_offset,
            exit_code,
            exit_reason,
        }
    }
    #[cfg(not(feature = "ssh-fallback"))]
    {
        let _ = (state, device_id, term_num);
        RemoteTerminalPollView {
            data_base64: String::new(),
            latest_offset: None,
            exit_code: None,
            exit_reason: None,
        }
    }
}

/// Persists a newly accepted host-key fingerprint directly on `&RemoteAppState` without needing
/// an `Arc` wrapper (called from Tauri commands).
pub fn record_accepted_host_key_fingerprint(
    state: &RemoteAppState,
    device_id: &str,
    fingerprint: &str,
) -> bool {
    let did = device_id.trim();
    let fp = fingerprint.trim();
    if did.is_empty() || fp.is_empty() {
        return false;
    }
    let (signed_in, _, _, _, _) = current_account_auth(state);
    let now = now_epoch_ms();
    if signed_in {
        let mut updated = false;
        if let Ok(mut g) = state.cloud_ssh_fallbacks.write()
            && let Some(cfg) = g.get_mut(did)
            && cfg.host_key_fingerprint_sha256.as_deref() != Some(fp)
        {
            cfg.host_key_fingerprint_sha256 = Some(fp.to_owned());
            cfg.updated_at_ms = now;
            updated = true;
        }
        if updated {
            crate::piv_auth::record_ssh_fallback_timestamp(state, did, now);
            emit_ssh_fallbacks_updated(state);
        } else if !is_portable_mode() && !crate::piv_auth::has_ssh_fallback_tombstone(state, did) {
            if let Ok(mut lg) = state.local_ssh_fallbacks.write() {
                if let Some(cfg) = lg.get_mut(did)
                    && cfg.host_key_fingerprint_sha256.as_deref() != Some(fp)
                {
                    cfg.host_key_fingerprint_sha256 = Some(fp.to_owned());
                    cfg.updated_at_ms = now;
                    updated = true;
                }
                if updated {
                    let _ = save_local_ssh_fallbacks(&state.data_dir, &lg);
                }
            }
            if updated {
                emit_ssh_fallbacks_updated(state);
            }
        }
        updated
    } else {
        let mut updated = false;
        if let Ok(mut g) = state.local_ssh_fallbacks.write() {
            if let Some(cfg) = g.get_mut(did)
                && cfg.host_key_fingerprint_sha256.as_deref() != Some(fp)
            {
                cfg.host_key_fingerprint_sha256 = Some(fp.to_owned());
                cfg.updated_at_ms = now;
                updated = true;
            }
            if updated && !is_portable_mode() {
                let _ = save_local_ssh_fallbacks(&state.data_dir, &g);
            }
        }
        if updated {
            if is_portable_mode() {
                let _ = crate::piv_auth::persist_portable_vault_if_writable(state);
            }
            emit_ssh_fallbacks_updated(state);
        }
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::RngCore;

    #[tokio::test]
    async fn unsigned_save_list_delete_persists_sealed_locally() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-ssh-local-{}-{}",
            std::process::id(),
            rand::rng().next_u64()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        let status = get_e2ee_sync_vault_status(&state).await;
        assert!(!status.signed_in);
        assert_eq!(status.storage_mode, "local");
        assert!(status.unlocked);

        let saved = save_device_ssh_fallback(
            &state,
            DeviceSshFallbackSaveInput {
                device_id: "node-1".into(),
                enabled: true,
                auto_fallback: true,
                host: "192.168.10.2".into(),
                port: 22,
                username: "ops".into(),
                password: Some("MyLocalSecret!".into()),
                ..Default::default()
            },
        )
        .await
        .expect("save local ssh fallback");
        assert_eq!(saved.storage_scope, "local");
        assert!(saved.has_password);

        let on_disk = std::fs::read_to_string(dir.join("device_ssh_fallbacks.json")).unwrap();
        assert!(!on_disk.contains("MyLocalSecret!"));
        assert!(on_disk.contains("enc:v1:"));

        let list = list_device_ssh_fallbacks(&state).await.unwrap();
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.items[0].device_id, "node-1");

        delete_device_ssh_fallback(&state, "node-1", None)
            .await
            .expect("delete local ssh fallback");
        let list_after = list_device_ssh_fallbacks(&state).await.unwrap();
        assert!(list_after.items.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "ssh-fallback")]
    #[tokio::test]
    async fn test_device_ssh_fallback_requires_unlock_when_signed_in_locked_and_key_blank() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-ssh-locked-test-{}-{}",
            std::process::id(),
            rand::rng().next_u64()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        {
            let mut acc = state.account.write().unwrap();
            acc.signed_in = true;
            acc.access_token = Some("tok_test".into());
            acc.trust_mode = "ephemeral".into();
        }
        assert!(!crate::piv_auth::has_unlocked_sync_dek(&state));

        let err = test_device_ssh_fallback(
            &state,
            DeviceSshFallbackSaveInput {
                device_id: "dev-key".into(),
                enabled: true,
                auto_fallback: false,
                host: "192.168.10.9".into(),
                port: 22,
                username: "root".into(),
                auth_kind: SshFallbackAuthKind::PrivateKey,
                private_key_pem: None,
                clear_private_key: false,
                ..Default::default()
            },
            None,
        )
        .await
        .expect_err("locked cloud vault with blank private key must ask for unlock");
        assert!(
            err.starts_with("E2EE_SYNC_UNLOCK_REQUIRED:"),
            "expected E2EE_SYNC_UNLOCK_REQUIRED, got: {err}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_effective_config_reuses_cloud_and_non_portable_local_and_respects_tombstones() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-ssh-fallback-merge-{}-{}",
            std::process::id(),
            rand::rng().next_u64()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        {
            let mut acc = state.account.write().unwrap();
            acc.signed_in = true;
            acc.access_token = Some("tok_signed_in".into());
        }

        let cloud_cfg = DeviceSshFallbackConfig {
            device_id: "dev-cloud".into(),
            enabled: true,
            auto_fallback: false,
            host: "10.1.0.1".into(),
            port: 22,
            username: "clouduser".into(),
            auth_kind: SshFallbackAuthKind::PrivateKey,
            password: None,
            private_key_pem: Some(
                concat!(
                    "-----BEGIN OPENSSH ",
                    "PRIVATE KEY-----\ncloud\n-----END OPENSSH ",
                    "PRIVATE KEY-----"
                )
                .into(),
            ),
            private_key_passphrase: None,
            host_key_fingerprint_sha256: None,
            startup_command: None,
            updated_at_ms: 1000,
        };
        let local_cfg = DeviceSshFallbackConfig {
            device_id: "dev-local".into(),
            enabled: true,
            auto_fallback: false,
            host: "10.1.0.2".into(),
            port: 2222,
            username: "localuser".into(),
            auth_kind: SshFallbackAuthKind::PrivateKey,
            password: None,
            private_key_pem: Some(
                concat!(
                    "-----BEGIN OPENSSH ",
                    "PRIVATE KEY-----\nlocal\n-----END OPENSSH ",
                    "PRIVATE KEY-----"
                )
                .into(),
            ),
            private_key_passphrase: None,
            host_key_fingerprint_sha256: None,
            startup_command: None,
            updated_at_ms: 1000,
        };
        state
            .cloud_ssh_fallbacks
            .write()
            .unwrap()
            .insert("dev-cloud".into(), cloud_cfg);
        state
            .local_ssh_fallbacks
            .write()
            .unwrap()
            .insert("dev-local".into(), local_cfg);

        // While vault is locked, local fallback is NOT exposed under signed-in mode
        assert!(load_effective_config_for_device(&state, "dev-local").is_none());

        // Unlock vault in RAM
        crate::piv_auth::set_unlocked_sync_dek_in_ram(
            &state,
            [0x42; 32],
            1,
            SyncPolicy::PivOrPassphrase,
        );

        // Cloud config resolves and merges blank private key
        let (eff_cloud, is_cloud) =
            load_effective_config_for_device(&state, "dev-cloud").expect("cloud config");
        assert!(is_cloud);
        let merged_cloud = DeviceSshFallbackConfig::from_save_input(
            Some(&eff_cloud),
            &DeviceSshFallbackSaveInput {
                device_id: "dev-cloud".into(),
                enabled: true,
                host: "10.1.0.1".into(),
                port: 22,
                username: "clouduser".into(),
                auth_kind: SshFallbackAuthKind::PrivateKey,
                private_key_pem: None,
                ..Default::default()
            },
            2000,
        )
        .expect("reuse saved cloud private key");
        assert!(merged_cloud.private_key_pem.is_some());

        // Non-portable local fallback resolves when unlocked and not tombstoned
        let (eff_local, is_local_cloud) =
            load_effective_config_for_device(&state, "dev-local").expect("local fallback");
        assert!(!is_local_cloud);
        let merged_local = DeviceSshFallbackConfig::from_save_input(
            Some(&eff_local),
            &DeviceSshFallbackSaveInput {
                device_id: "dev-local".into(),
                enabled: true,
                host: "10.1.0.2".into(),
                port: 2222,
                username: "localuser".into(),
                auth_kind: SshFallbackAuthKind::PrivateKey,
                private_key_pem: None,
                ..Default::default()
            },
            2000,
        )
        .expect("reuse saved local private key");
        assert!(merged_local.private_key_pem.is_some());

        // Once tombstoned in cloud, local fallback MUST NOT resurrect
        crate::piv_auth::record_ssh_fallback_tombstone(&state, "dev-local");
        assert!(load_effective_config_for_device(&state, "dev-local").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
