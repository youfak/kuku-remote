//! Backend orchestration for USB Portable Mode, Hardware PIV Authentication (`9A`/`9D` &
//! corporate `82`/`83` fallback), `<300ms` removal lock/zeroization, and Two-Plane E2EE Sync
//! (`docs/22` §3–§5).
//!
//! Runtime safety invariant (`docs/21` §5.3): uses `crate::spawn_bg` exclusively — never bare
//! `tokio::spawn` or `Handle::current()`.

use std::collections::BTreeMap;
#[cfg(feature = "cloud")]
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
#[cfg(feature = "cloud")]
use std::time::Duration;

#[cfg(feature = "cloud")]
use kuku_proto::{
    DeviceTrustMode, MeshDeviceRegistration, PivChallengeRequest, PivEnrollFinishRequest,
    PivRenewRequest, PivVerifyRequest, canonical_piv_auth_message, canonical_piv_enroll_message,
    derive_piv_portable_device_id,
};
use kuku_proto::{
    DEFAULT_OFFICIAL_CLOUD_URL, SyncKeyslotEntry, SyncPolicy, SyncPrefsV2Payload, hex_encode,
};
#[cfg(feature = "cloud")]
use kuku_remote::piv::{
    build_passphrase_keyslot, build_piv_keyslot, generate_p256_keypair,
    seal_piv_bootstrap_envelope, write_printed_info, write_slot_cert_der,
};
use kuku_remote::piv::{
    PivBootstrapSecretPayload, PivCardTransport, PivPresenceWatcher, PivSlot,
    connect_first_piv_card, find_enrolled_kuku_slot, open_piv_bootstrap_envelope,
    open_portable_vault_with_piv, probe_pin_retries, read_printed_info, seal_portable_vault_bytes,
    select_available_piv_slot_pair, verify_pin,
};
#[cfg(any(feature = "cloud", test))]
use kuku_remote::portable::{PORTABLE_CONFIG_FILE, PortableConfig};
#[cfg(feature = "cloud")]
use kuku_remote::portable::{
    PORTABLE_DATA_SUBDIR, PORTABLE_PREFS_PUBLIC_FILE, PivBindingPublicMeta, PivBoundKeyMeta,
    save_piv_binding_meta,
};
use kuku_remote::portable::{
    PIV_BINDING_META_FILE, PORTABLE_VAULT_FILE, PortableModeStatus, atomic_write_bytes_with_retry,
    is_portable_mode, is_read_only_portable, load_piv_binding_meta, portable_allow_host_mode,
    portable_config, portable_runtime_info,
};
#[cfg(feature = "cloud")]
use kuku_remote::sync::{
    VaultSyncBookmarkItem, VaultSyncDocument, VaultSyncRelayItem, VaultSyncSshFallbackItem,
    build_sync_keyring, decode_base64_standard, merge_prefs_v2, merge_vault_sync_documents,
    new_random_32, open_sync_vault_compat, rotate_sync_dek_for_remaining_slots, seal_sync_vault,
    unwrap_sync_dek_with_passphrase, unwrap_sync_dek_with_piv,
};
use kuku_remote::sync::{decode_32_hex, set_pref_v2_field};
use kuku_remote::vault::{ZeroizingString, mlock_bytes, munlock_bytes};
#[cfg(feature = "cloud")]
use kuku_remote::{
    CloudClient, VaultPutResult, save_saved_host_bookmarks, spawn_cloud_mesh_agent,
};
use kuku_remote::{
    now_epoch_ms, save_self_hosted_relays, zeroize_bytes,
    zeroize_string,
};
#[cfg(any(feature = "cloud", test))]
use rand::RngCore;
use serde::{Deserialize, Serialize};

#[cfg(feature = "cloud")]
use crate::{active_apk_flavor, current_os_label};
use crate::{AccountSessionView, RemoteAppState};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PivRuntimeStatusView {
    pub portable_mode: bool,
    pub read_only_ram: bool,
    pub allow_host_mode: bool,
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlocked_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlocked_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub km_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_base_url: Option<String>,
    pub sync_policy: SyncPolicy,
    pub last_sync_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_error: Option<String>,
    pub pending_dek_rotation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PivDetectedCardView {
    pub present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atr_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_retries_remaining: Option<u8>,
    pub enrolled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrolled_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrolled_cloud_url: Option<String>,
    pub auth_slot: String,
    pub km_slot: String,
    pub corporate_slot_conflict: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct PivUnlockRequest {
    pub pin: String,
    #[serde(default)]
    pub force_retry: bool,
    #[serde(default)]
    pub passphrase_opt: Option<String>,
    #[serde(default)]
    pub cloud_url_override: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PivProvisionRequest {
    pub target_dir: String,
    #[serde(default)]
    pub label: String,
    pub pin: String,
    #[serde(default)]
    pub sync_passphrase: Option<String>,
    #[serde(default)]
    pub recovery_passphrase: Option<String>,
    #[serde(default = "default_true")]
    pub require_piv_to_unlock: bool,
    #[serde(default = "default_touch_policy")]
    pub touch_policy: String,
    #[serde(default = "default_removal_policy")]
    pub removal_policy: String,
}

fn default_true() -> bool {
    true
}

fn default_touch_policy() -> String {
    "cached_15s".to_owned()
}

fn default_removal_policy() -> String {
    "lock_and_disconnect".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PivSyncOutcome {
    pub prefs_fields_count: usize,
    pub bookmarks_count: usize,
    pub relays_count: usize,
    pub revision: u64,
    pub keyring_version: u32,
    pub rotated_dek: bool,
}

#[derive(Default)]
struct PivSecretRam {
    vmk: Option<[u8; 32]>,
    sync_dek: Option<[u8; 32]>,
    vault_id: String,
    vault_revision: u64,
    sync_revision: u64,
    keyring_version: u32,
    sync_policy: SyncPolicy,
    pending_dek_rotation: bool,
    prefs_v2: SyncPrefsV2Payload,
    deleted_tombstones: BTreeMap<String, u64>,
    vault_keyslots: Vec<SyncKeyslotEntry>,
    bookmark_timestamps: BTreeMap<String, u64>,
    relay_timestamps: BTreeMap<String, u64>,
    ssh_fallback_timestamps: BTreeMap<String, u64>,
    standby_updated_at_ms: u64,
    network_proxy_updated_at_ms: u64,
    unlocked_key_id: Option<String>,
    unlocked_label: Option<String>,
    auth_slot: Option<PivSlot>,
    km_slot: Option<PivSlot>,
    auth_pub_fp_hex: Option<String>,
    cloud_base_url: Option<String>,
    reader_name: Option<String>,
    atr_hex: Option<String>,
    locked: bool,
    lock_reason: Option<String>,
    last_sync_at_ms: u64,
    last_sync_error: Option<String>,
}

impl PivSecretRam {
    fn set_vmk(&mut self, key: [u8; 32]) {
        self.clear_vmk();
        let boxed = key;
        mlock_bytes(&boxed);
        self.vmk = Some(boxed);
    }

    fn clear_vmk(&mut self) {
        if let Some(mut old) = self.vmk.take() {
            munlock_bytes(&old);
            zeroize_bytes(&mut old);
        }
    }

    fn set_sync_dek(&mut self, key: [u8; 32]) {
        self.clear_sync_dek();
        let boxed = key;
        mlock_bytes(&boxed);
        self.sync_dek = Some(boxed);
    }

    fn clear_sync_dek(&mut self) {
        if let Some(mut old) = self.sync_dek.take() {
            munlock_bytes(&old);
            zeroize_bytes(&mut old);
        }
    }

    fn zeroize_all(&mut self, reason: Option<String>) {
        self.clear_vmk();
        self.clear_sync_dek();
        zeroize_string(&mut self.vault_id);
        self.vault_revision = 0;
        self.sync_revision = 0;
        self.keyring_version = 0;
        self.sync_policy = SyncPolicy::default();
        self.pending_dek_rotation = false;
        self.prefs_v2 = SyncPrefsV2Payload::default();
        self.deleted_tombstones.clear();
        self.vault_keyslots.clear();
        self.bookmark_timestamps.clear();
        self.relay_timestamps.clear();
        self.ssh_fallback_timestamps.clear();
        self.standby_updated_at_ms = 0;
        self.network_proxy_updated_at_ms = 0;
        self.unlocked_key_id = None;
        self.unlocked_label = None;
        self.auth_slot = None;
        self.km_slot = None;
        self.auth_pub_fp_hex = None;
        if let Some(ref mut url) = self.cloud_base_url {
            zeroize_string(url);
        }
        self.cloud_base_url = None;
        self.reader_name = None;
        self.atr_hex = None;
        self.locked = true;
        self.lock_reason = reason;
        self.last_sync_at_ms = 0;
        self.last_sync_error = None;
    }
}

impl Drop for PivSecretRam {
    fn drop(&mut self) {
        self.zeroize_all(None);
    }
}

pub struct PivSessionController {
    ram: RwLock<PivSecretRam>,
    watcher: Mutex<Option<PivPresenceWatcher>>,
    vault_write_lock: Mutex<()>,
    session_gen: AtomicU64,
}

impl PivSessionController {
    pub fn new_for_data_dir(data_dir: &std::path::Path) -> Self {
        let info = portable_runtime_info();
        let has_piv_vault = data_dir.join(PORTABLE_VAULT_FILE).is_file()
            || data_dir.join(PIV_BINDING_META_FILE).is_file();
        let require_lock = info.mode.is_portable()
            && info
                .config
                .as_ref()
                .is_none_or(|c| c.require_piv_to_unlock)
            && has_piv_vault;
        let lock_reason = if require_lock {
            Some("便携安全保险库已锁定，请插入绑定的硬件安全密钥并输入 PIV PIN 解锁".to_owned())
        } else {
            None
        };
        let mut ram = PivSecretRam::default();
        ram.locked = require_lock;
        ram.lock_reason = lock_reason;
        Self {
            ram: RwLock::new(ram),
            watcher: Mutex::new(None),
            vault_write_lock: Mutex::new(()),
            session_gen: AtomicU64::new(0),
        }
    }

    pub fn is_locked(&self) -> bool {
        self.ram.read().map(|g| g.locked).unwrap_or(false)
    }

    pub fn status(&self) -> PivRuntimeStatusView {
        let info = portable_runtime_info();
        let g = self.ram.read();
        let Ok(ram) = g else {
            return PivRuntimeStatusView {
                portable_mode: info.mode.is_portable(),
                read_only_ram: info.mode == PortableModeStatus::PortableReadOnlyRam,
                allow_host_mode: portable_allow_host_mode(),
                locked: true,
                ..Default::default()
            };
        };
        PivRuntimeStatusView {
            portable_mode: info.mode.is_portable(),
            read_only_ram: info.mode == PortableModeStatus::PortableReadOnlyRam,
            allow_host_mode: portable_allow_host_mode(),
            locked: ram.locked,
            lock_reason: ram.lock_reason.clone(),
            unlocked_key_id: ram.unlocked_key_id.clone(),
            unlocked_label: ram.unlocked_label.clone(),
            auth_slot: ram.auth_slot.map(|s| s.as_str().to_owned()),
            km_slot: ram.km_slot.map(|s| s.as_str().to_owned()),
            cloud_base_url: ram.cloud_base_url.clone(),
            sync_policy: ram.sync_policy,
            last_sync_at_ms: ram.last_sync_at_ms,
            last_sync_error: ram.last_sync_error.clone(),
            pending_dek_rotation: ram.pending_dek_rotation,
        }
    }

    fn stop_watcher(&self) {
        if let Ok(mut w) = self.watcher.lock()
            && let Some(mut old) = w.take()
        {
            old.stop();
        }
    }
}

pub trait PivStateHost: Send + Sync {
    fn access(&self, f: &mut dyn FnMut(&RemoteAppState));
}

impl PivStateHost for RemoteAppState {
    fn access(&self, f: &mut dyn FnMut(&RemoteAppState)) {
        f(self);
    }
}

pub fn detect_piv_card() -> PivDetectedCardView {
    match connect_first_piv_card() {
        Ok(None) => PivDetectedCardView {
            present: false,
            auth_slot: "9A".into(),
            km_slot: "9D".into(),
            error: Some("未检测到已插入的硬件安全密钥 (PC/SC)".into()),
            ..Default::default()
        },
        Ok(Some((_ctx, mut card))) => {
            let reader_name = Some(card.reader_name().to_owned());
            let atr_hex = Some(card.atr_hex());
            let retries = probe_pin_retries(&mut card).ok().flatten();
            if let Ok(Some((pair, parsed))) = find_enrolled_kuku_slot(&mut card) {
                PivDetectedCardView {
                    present: true,
                    reader_name,
                    atr_hex,
                    pin_retries_remaining: retries,
                    enrolled: true,
                    enrolled_key_id: Some(parsed.key_id),
                    enrolled_cloud_url: Some(parsed.cloud_url),
                    auth_slot: pair.auth_slot.as_str().to_owned(),
                    km_slot: pair.km_slot.as_str().to_owned(),
                    corporate_slot_conflict: pair.auth_slot != PivSlot::Slot9A,
                    error: None,
                }
            } else {
                match select_available_piv_slot_pair(&mut card) {
                    Ok((pair, conflict)) => PivDetectedCardView {
                        present: true,
                        reader_name,
                        atr_hex,
                        pin_retries_remaining: retries,
                        enrolled: false,
                        enrolled_key_id: None,
                        enrolled_cloud_url: None,
                        auth_slot: pair.auth_slot.as_str().to_owned(),
                        km_slot: pair.km_slot.as_str().to_owned(),
                        corporate_slot_conflict: conflict,
                        error: None,
                    },
                    Err(e) => PivDetectedCardView {
                        present: true,
                        reader_name,
                        atr_hex,
                        pin_retries_remaining: retries,
                        enrolled: false,
                        auth_slot: "9A".into(),
                        km_slot: "9D".into(),
                        corporate_slot_conflict: true,
                        error: Some(e),
                        ..Default::default()
                    },
                }
            }
        }
        Err(e) => PivDetectedCardView {
            present: false,
            auth_slot: "9A".into(),
            km_slot: "9D".into(),
            error: Some(e),
            ..Default::default()
        },
    }
}

pub async fn detect_piv_card_async() -> PivDetectedCardView {
    tokio::task::spawn_blocking(detect_piv_card)
        .await
        .unwrap_or_else(|e| PivDetectedCardView {
            present: false,
            auth_slot: "9A".into(),
            km_slot: "9D".into(),
            error: Some(format!("PIV 探测线程异常: {e}")),
            ..Default::default()
        })
}

pub fn set_sync_pref_field_in_ram(state: &RemoteAppState, key: &str, val: serde_json::Value) {
    if let Ok(mut ram) = state.piv.ram.write() {
        set_pref_v2_field(&mut ram.prefs_v2, key, val, now_epoch_ms());
    }
}

pub fn record_bookmark_timestamp(state: &RemoteAppState, host_id: &str, ts_ms: u64) {
    let clean = host_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.bookmark_timestamps.insert(clean.to_owned(), ts_ms);
        ram.deleted_tombstones.remove(&format!("bm:{clean}"));
    }
}

pub fn record_bookmark_tombstone(state: &RemoteAppState, host_id: &str) {
    let clean = host_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.bookmark_timestamps.remove(clean);
        ram.deleted_tombstones
            .insert(format!("bm:{clean}"), now_epoch_ms());
    }
}

pub fn record_relay_timestamp(state: &RemoteAppState, relay_id: &str, ts_ms: u64) {
    let clean = relay_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.relay_timestamps.insert(clean.to_owned(), ts_ms);
        ram.deleted_tombstones.remove(&format!("relay:{clean}"));
    }
}

pub fn record_relay_tombstone(state: &RemoteAppState, relay_id: &str) {
    let clean = relay_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.relay_timestamps.remove(clean);
        ram.deleted_tombstones
            .insert(format!("relay:{clean}"), now_epoch_ms());
    }
}

pub fn record_ssh_fallback_timestamp(state: &RemoteAppState, device_id: &str, ts_ms: u64) {
    let clean = device_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.ssh_fallback_timestamps.insert(clean.to_owned(), ts_ms);
        ram.deleted_tombstones.remove(&format!("ssh:{clean}"));
    }
}

pub fn record_ssh_fallback_tombstone(state: &RemoteAppState, device_id: &str) {
    let clean = device_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.ssh_fallback_timestamps.remove(clean);
        ram.deleted_tombstones
            .insert(format!("ssh:{clean}"), now_epoch_ms());
    }
}

pub(crate) fn has_ssh_fallback_tombstone(state: &RemoteAppState, device_id: &str) -> bool {
    let clean = device_id.trim();
    if clean.is_empty() {
        return false;
    }
    state
        .piv
        .ram
        .read()
        .map(|ram| ram.deleted_tombstones.contains_key(&format!("ssh:{clean}")))
        .unwrap_or(false)
}

pub fn snapshot_ssh_fallback_ram_state(
    state: &RemoteAppState,
    device_id: &str,
) -> (Option<u64>, Option<u64>) {
    let clean = device_id.trim();
    if clean.is_empty() {
        return (None, None);
    }
    state
        .piv
        .ram
        .read()
        .map(|ram| {
            (
                ram.ssh_fallback_timestamps.get(clean).copied(),
                ram.deleted_tombstones.get(&format!("ssh:{clean}")).copied(),
            )
        })
        .unwrap_or((None, None))
}

pub fn restore_ssh_fallback_ram_state(
    state: &RemoteAppState,
    device_id: &str,
    prev: (Option<u64>, Option<u64>),
) {
    let clean = device_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut ram) = state.piv.ram.write() {
        if let Some(ts) = prev.0 {
            ram.ssh_fallback_timestamps.insert(clean.to_owned(), ts);
        } else {
            ram.ssh_fallback_timestamps.remove(clean);
        }
        let tomb_key = format!("ssh:{clean}");
        if let Some(tomb_ts) = prev.1 {
            ram.deleted_tombstones.insert(tomb_key, tomb_ts);
        } else {
            ram.deleted_tombstones.remove(&tomb_key);
        }
    }
}

pub fn has_unlocked_sync_dek(state: &RemoteAppState) -> bool {
    state
        .piv
        .ram
        .read()
        .map(|ram| ram.sync_dek.is_some())
        .unwrap_or(false)
}

pub fn local_sync_revision(state: &RemoteAppState) -> u64 {
    state
        .piv
        .ram
        .read()
        .map(|ram| ram.sync_revision)
        .unwrap_or(0)
}

pub fn sync_dek_metadata(state: &RemoteAppState) -> (bool, Option<[u8; 32]>, u32, SyncPolicy, u64) {
    state
        .piv
        .ram
        .read()
        .map(|ram| {
            (
                ram.sync_dek.is_some(),
                ram.sync_dek,
                ram.keyring_version,
                ram.sync_policy,
                ram.last_sync_at_ms,
            )
        })
        .unwrap_or((false, None, 0, SyncPolicy::default(), 0))
}

pub fn set_unlocked_sync_dek_in_ram(
    state: &RemoteAppState,
    dek: [u8; 32],
    keyring_version: u32,
    sync_policy: SyncPolicy,
) {
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.set_sync_dek(dek);
        ram.keyring_version = keyring_version;
        ram.sync_policy = sync_policy;
    }
}

pub fn clear_sync_dek_on_sign_out(state: &RemoteAppState) {
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.clear_sync_dek();
        ram.sync_revision = 0;
        ram.keyring_version = 0;
        ram.sync_policy = SyncPolicy::default();
        ram.pending_dek_rotation = false;
        ram.ssh_fallback_timestamps.clear();
        ram.last_sync_at_ms = 0;
        ram.last_sync_error = None;
    }
}

pub fn record_standby_updated_now(state: &RemoteAppState) {
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.standby_updated_at_ms = now_epoch_ms();
    }
}

pub fn record_network_proxy_updated_now(state: &RemoteAppState) {
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.network_proxy_updated_at_ms = now_epoch_ms();
    }
}

pub fn persist_portable_vault_if_writable(state: &RemoteAppState) -> Result<(), String> {
    if !is_portable_mode() || is_read_only_portable() {
        return Ok(());
    }
    let _write_guard = state
        .piv
        .vault_write_lock
        .lock()
        .map_err(|_| "vault write lock poisoned".to_owned())?;

    let bookmarks = state
        .bookmarks
        .read()
        .map(|g| g.clone())
        .map_err(|_| "bookmarks lock poisoned".to_owned())?;
    let self_hosted_relays = state
        .self_hosted_relays
        .read()
        .map(|g| g.clone())
        .map_err(|_| "self_hosted_relays lock poisoned".to_owned())?;
    let ssh_fallbacks = state
        .cloud_ssh_fallbacks
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| {
            state
                .local_ssh_fallbacks
                .read()
                .map(|l| l.clone())
                .unwrap_or_default()
        });
    let standby_self_hosted: Option<kuku_remote::StandbySelfHostedConfig> = None;
    let network_proxy = state
        .network_proxy
        .read()
        .map(|g| g.clone())
        .map_err(|_| "network_proxy lock poisoned".to_owned())?;
    let ui_prefs_json = state
        .ui_preferences
        .read()
        .ok()
        .and_then(|g| serde_json::to_string(&*g).ok());
    let cached_lease = state
        .account
        .read()
        .ok()
        .and_then(|a| a.lease.clone());

    let (vault_id, next_rev, keyslots, vmk, mut payload) = {
        let ram = state
            .piv
            .ram
            .read()
            .map_err(|_| "PIV RAM lock poisoned".to_owned())?;
        if ram.locked {
            return Ok(());
        }
        let Some(vmk) = ram.vmk else {
            return Ok(());
        };
        if ram.vault_keyslots.is_empty() {
            return Ok(());
        }
        let next_rev = ram.vault_revision.saturating_add(1);
        let payload = kuku_remote::piv::PortableVaultPayload {
            bookmarks,
            self_hosted_relays,
            ssh_fallbacks,
            standby_self_hosted,
            network_proxy,
            port_mapping_rules_json: None,
            ui_preferences_json: ui_prefs_json,
            cached_lease,
            cloud_base_url: ram.cloud_base_url.clone(),
            prefs_v2: ram.prefs_v2.clone(),
            sync_dek_hex: ram.sync_dek.map(|k| hex_encode(&k)),
            sync_revision: ram.sync_revision,
            deleted_tombstones: ram.deleted_tombstones.clone(),
            updated_at_ms: now_epoch_ms(),
        };
        (
            ram.vault_id.clone(),
            next_rev,
            ram.vault_keyslots.clone(),
            vmk,
            payload,
        )
    };

    let sealed_res = seal_portable_vault_bytes(&vault_id, next_rev, keyslots, &vmk, &payload);
    if let Some(ref mut dek_hex) = payload.sync_dek_hex {
        zeroize_string(dek_hex);
    }
    let sealed = sealed_res?;
    atomic_write_bytes_with_retry(&state.data_dir.join(PORTABLE_VAULT_FILE), &sealed)?;
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.vault_revision = ram.vault_revision.max(next_rev);
    }
    Ok(())
}

fn apply_synced_ui_prefs_and_emit(
    state: &RemoteAppState,
    prefs_v2: &SyncPrefsV2Payload,
    vault_ui_prefs_json: Option<&str>,
) {
    let updated_prefs = {
        let mut guard = match state.ui_preferences.write() {
            Ok(g) => g,
            Err(_) => return,
        };
        if let Some(raw_json) = vault_ui_prefs_json
            && let Ok(parsed) = serde_json::from_str::<crate::UiPreferencesView>(raw_json)
        {
            *guard = parsed;
        }
        crate::apply_prefs_v2_to_ui_prefs(&mut guard, prefs_v2);
        guard.clone()
    };
    if is_portable_mode() && !is_read_only_portable() {
        crate::persist_portable_public_ui_prefs(&state.data_dir, &updated_prefs);
    }
    state.ui_port().emit_json(
        "kuku-ui-preferences-updated",
        serde_json::to_value(&updated_prefs).unwrap_or_default(),
    );
}

pub fn lock_and_zeroize(state: &RemoteAppState, reason: &str) {
    state.piv.session_gen.fetch_add(1, Ordering::SeqCst);
    state.piv.stop_watcher();

    if portable_config().clear_clipboard_on_lock {
        clear_system_clipboard_best_effort();
    }

    // Disconnect all active remote control clients and shut down CloudMeshHandle
    #[cfg(feature = "ssh-fallback")]
    state.ssh_sessions.close_all_sessions();
    let active_clients: Vec<Arc<kuku_remote::KrpRemoteClient>> = state
        .clients
        .lock()
        .map(|mut g| g.drain().map(|(_, c)| c).collect())
        .unwrap_or_default();
    for client in active_clients {
        client.disconnect();
    }
    state.port_mapping.on_all_hosts_disconnected();
    state.shutdown_cloud();
    state.clear_authorized_session_leases();
    crate::cloud_account::init_authority_cache_and_lease(&state.data_dir, None);

    if let Ok(mut acc) = state.account.write() {
        if let Some(ref mut tok) = acc.access_token {
            zeroize_string(tok);
        }
        if let Some(ref mut rtok) = acc.refresh_token {
            zeroize_string(rtok);
        }
        *acc = AccountSessionView::default();
    }
    if let Ok(mut bms) = state.bookmarks.write() {
        for bm in bms.iter_mut() {
            if let Some(ref mut pin) = bm.security_pin {
                zeroize_string(pin);
            }
        }
        bms.clear();
    }
    if let Ok(mut relays) = state.self_hosted_relays.write() {
        for r in relays.iter_mut() {
            if let Some(ref mut tok) = r.access_token {
                zeroize_string(tok);
            }
        }
        relays.clear();
    }
    if let Ok(mut ssh_cfgs) = state.cloud_ssh_fallbacks.write() {
        for cfg in ssh_cfgs.values_mut() {
            cfg.zeroize_secrets();
        }
        ssh_cfgs.clear();
    }
    crate::ssh_fallback::clear_trusted_sync_dek_cache(&state.data_dir);
    if let Ok(mut standby) = state.standby_sh_config.write() {
        if let Some(ref mut cfg) = *standby
            && let Some(ref mut tok) = cfg.access_token
        {
            zeroize_string(tok);
        }
        *standby = None;
    }
    if let Ok(mut proxy) = state.network_proxy.write() {
        zeroize_string(&mut proxy.custom_url);
        *proxy = Default::default();
    }
    kuku_remote::system_proxy::set_user_proxy_override(Default::default());
    if let Ok(mut pending) = state.pending_auth_sealed_pins.lock() {
        for (sealed, _) in pending.values_mut() {
            zeroize_string(sealed);
        }
        pending.clear();
    }
    if let Ok(mut grace) = state.handoff_grace.lock() {
        grace.clear();
    }
    if let Ok(mut prefs) = state.ui_preferences.write() {
        if let Some(ref mut rid) = prefs.preferred_self_hosted_relay_id {
            zeroize_string(rid);
        }
        *prefs = crate::UiPreferencesView::default();
        crate::apply_ui_preferences_runtime(&prefs);
    }
    if is_portable_mode()
        && !is_read_only_portable()
        && state.data_dir.join("cloud_session.json").exists()
    {
        crate::cloud_account::clear_persisted_cloud_session(&state.data_dir);
    }
    if let Ok(mut ram) = state.piv.ram.write() {
        ram.zeroize_all(Some(reason.to_owned()));
    }
    let st = state.piv.status();
    state
        .ui_port()
        .emit_json("piv-status-updated", serde_json::to_value(&st).unwrap_or_default());
}

fn clear_system_clipboard_best_effort() {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("pbcopy")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(b"");
                }
                child.wait()
            });
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Set-Clipboard -Value $null",
            ])
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        if std::process::Command::new("wl-copy")
            .arg("--clear")
            .spawn()
            .is_err()
        {
            let _ = std::process::Command::new("xclip")
                .args(["-selection", "clipboard", "/dev/null"])
                .spawn();
        }
    }
}

pub async fn unlock_with_piv(
    state: &RemoteAppState,
    host: Arc<dyn PivStateHost>,
    mut req: PivUnlockRequest,
) -> Result<PivRuntimeStatusView, String> {
    let cfg = portable_config();
    let pin_z = ZeroizingString::new(std::mem::take(&mut req.pin));
    let passphrase_z = req.passphrase_opt.take().map(ZeroizingString::new);
    let force_retry = req.force_retry;
    let cloud_url_override = req
        .cloud_url_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let vault_path = state.data_dir.join(PORTABLE_VAULT_FILE);
    let threshold = cfg.pin_retry_guard_threshold;

    struct UnlockCardStep1 {
        reader_name: String,
        atr_hex: String,
        pair: kuku_remote::piv::PivSlotPair,
        parsed_cert: kuku_remote::piv::ParsedKukuPivCert,
        opened_vault: Option<(
            [u8; 32],
            kuku_remote::piv::PortableVaultHeader,
            kuku_remote::piv::PortableVaultPayload,
        )>,
        boot_secret: Option<PivBootstrapSecretPayload>,
        pin_z: ZeroizingString,
    }

    let step1 = tokio::task::spawn_blocking(move || -> Result<UnlockCardStep1, String> {
        let (_ctx, mut card) = connect_first_piv_card()?
            .ok_or_else(|| "请先插入已绑定的硬件安全密钥".to_owned())?;
        verify_pin(&mut card, &pin_z, threshold, force_retry)?;

        let reader_name = card.reader_name().to_owned();
        let atr_hex = card.atr_hex();
        let (pair, parsed_cert) = find_enrolled_kuku_slot(&mut card)?
            .ok_or_else(|| "当前安全密钥未写入 KuKu 远控 PIV 身份证书".to_owned())?;

        let mut opened_vault = None;
        let mut boot_secret = None;
        if vault_path.is_file() {
            let raw = std::fs::read(&vault_path)
                .map_err(|e| format!("读取便携保险库 vault.enc 失败: {e}"))?;
            opened_vault = Some(open_portable_vault_with_piv(
                &mut card,
                &parsed_cert.key_id,
                pair.km_slot,
                &raw,
            )?);
        } else if let Ok(Some(raw_boot)) = read_printed_info(&mut card)
            && let Ok((_kid, boot)) = open_piv_bootstrap_envelope(&mut card, &raw_boot)
        {
            boot_secret = Some(boot);
        }
        drop(card);
        Ok(UnlockCardStep1 {
            reader_name,
            atr_hex,
            pair,
            parsed_cert,
            opened_vault,
            boot_secret,
            pin_z,
        })
    })
    .await
    .map_err(|e| format!("PIV 解锁线程异常: {e}"))??;

    let UnlockCardStep1 {
        reader_name,
        atr_hex,
        pair,
        parsed_cert,
        opened_vault,
        boot_secret,
        pin_z,
    } = step1;
    let key_id = parsed_cert.key_id.clone();

    let mut primary_cloud_url = cloud_url_override
        .clone()
        .unwrap_or_else(|| parsed_cert.cloud_url.clone());
    let mut fallback_cloud_urls: Vec<String> = Vec::new();

    if let Some((_, _, ref payload)) = opened_vault
        && let Some(ref u) = payload.cloud_base_url
        && !u.trim().is_empty()
        && cloud_url_override.is_none()
    {
        primary_cloud_url = u.clone();
    } else if let Some(ref boot) = boot_secret
        && cloud_url_override.is_none()
    {
        if !boot.cloud_base_url.trim().is_empty() {
            primary_cloud_url = boot.cloud_base_url.clone();
        }
        fallback_cloud_urls = boot.fallback_cloud_urls.clone();
    }
    if primary_cloud_url.trim().is_empty() {
        primary_cloud_url = DEFAULT_OFFICIAL_CLOUD_URL.to_owned();
    }

    let mut candidate_urls = vec![primary_cloud_url.clone()];
    if cloud_url_override.is_none() {
        for fb in fallback_cloud_urls {
            let trimmed = fb.trim().trim_end_matches('/').to_owned();
            if !trimmed.is_empty() && !candidate_urls.iter().any(|u| u == &trimmed) {
                candidate_urls.push(trimmed);
            }
        }
    }

    #[cfg(feature = "cloud")]
    let (selected_cloud_url, portable_did, online_res) = {
        // Branch B: Online anti-phishing challenge-response login using hardware Slot 9A/82
        // Drop `card` before every network `.await` and run PC/SC signing in `spawn_blocking`.
        let portable_did = derive_piv_portable_device_id(&key_id);
        let mut client_nonce_bytes = [0u8; 16];
        rand::rng().fill_bytes(&mut client_nonce_bytes);
        let client_nonce = hex_encode(&client_nonce_bytes);

        let mut selected_cloud_url = primary_cloud_url.clone();
        let mut challenge_res: Result<(String, kuku_proto::PivChallengeResponse), String> =
            Err("no candidate cloud URL".to_owned());
        for cand_url in &candidate_urls {
            let client = CloudClient::new(cand_url);
            match client
                .piv_challenge(&PivChallengeRequest {
                    key_id: key_id.clone(),
                    portable_device_id: portable_did.clone(),
                    client_nonce: client_nonce.clone(),
                })
                .await
            {
                Ok(ch) => {
                    selected_cloud_url = cand_url.clone();
                    challenge_res = Ok((cand_url.clone(), ch));
                    break;
                }
                Err(e) => {
                    challenge_res = Err(e);
                }
            }
        }

        let online_res = match challenge_res {
            Ok((eff_url, ch)) => {
                let auth_msg = canonical_piv_auth_message(
                    &eff_url,
                    &ch.challenge_id,
                    &ch.server_nonce,
                    &client_nonce,
                    &portable_did,
                    &parsed_cert.pub_fp_hex,
                );
                let auth_slot = pair.auth_slot;
                let pin_bytes_for_sign = ZeroizingString::new(pin_z.as_ref().to_owned());
                let sig_res = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
                    let (_ctx, mut card) = connect_first_piv_card()?
                        .ok_or_else(|| "安全密钥在挑战签名期间被拔出".to_owned())?;
                    let sig = match card.sign_piv_message(auth_slot, auth_msg.as_bytes()) {
                        Ok(sig) => sig,
                        Err(err) if err.contains("6982") => {
                            verify_pin(&mut card, &pin_bytes_for_sign, threshold, force_retry)?;
                            card.sign_piv_message(auth_slot, auth_msg.as_bytes())?
                        }
                        Err(err) => return Err(err),
                    };
                    drop(card);
                    Ok(sig)
                })
                .await
                .map_err(|e| format!("PIV 签名线程异常: {e}"))?;

                match sig_res {
                    Ok(sig_bytes) => {
                        let host_label =
                            format!("KuKu 便携密钥 · {}", crate::detect_local_device_name());
                        match CloudClient::new(&eff_url)
                            .piv_verify_mfa(&PivVerifyRequest {
                                challenge_id: ch.challenge_id,
                                key_id: key_id.clone(),
                                portable_device_id: portable_did.clone(),
                                client_nonce,
                                signature_hex: hex_encode(&sig_bytes),
                                host_label,
                                os_platform: current_os_label().to_owned(),
                                public_key_hex: state.device_pubkey_hex.clone(),
                                trust_mode: DeviceTrustMode::PivPortable,
                            })
                            .await
                        {
                            Ok(kuku_proto::cloud::CloudLoginOrMfaResponse::Authenticated(resp)) => {
                                Ok(*resp)
                            }
                            Ok(kuku_proto::cloud::CloudLoginOrMfaResponse::MfaRequired(mfa)) => {
                                let json = serde_json::to_string(&mfa).unwrap_or_default();
                                Err(format!("MFA_REQUIRED:{json}"))
                            }
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        (selected_cloud_url, portable_did, online_res)
    };
    #[cfg(not(feature = "cloud"))]
    let (selected_cloud_url, online_res): (String, Result<kuku_proto::CloudLoginResponse, String>) = {
        let _ = candidate_urls;
        (
            primary_cloud_url.clone(),
            Err(crate::cloud_account::CLOUD_DISABLED_ERR.to_owned()),
        )
    };

    let mut unlocked_vmk: Option<[u8; 32]> = None;
    let mut unlocked_sync_dek: Option<[u8; 32]> = None;
    let mut vault_id = format!("vlt_{key_id}");
    let mut vault_rev = 0u64;
    let mut sync_rev = 0u64;
    let mut prefs_v2 = SyncPrefsV2Payload::default();
    let mut deleted_tombstones = BTreeMap::new();
    let mut vault_keyslots = Vec::new();
    let mut bookmark_timestamps = BTreeMap::new();
    let mut relay_timestamps = BTreeMap::new();
    let mut ssh_fallback_timestamps = BTreeMap::new();
    let mut vault_ui_prefs_json: Option<String> = None;

    if let Some((vmk, hdr, payload)) = opened_vault {
        unlocked_vmk = Some(vmk);
        vault_id = hdr.vault_id;
        vault_rev = hdr.revision;
        vault_keyslots = hdr.keyslots;
        sync_rev = payload.sync_revision;
        prefs_v2 = payload.prefs_v2.clone();
        deleted_tombstones = payload.deleted_tombstones.clone();
        vault_ui_prefs_json = payload.ui_preferences_json.clone();

        if let Some(ref dek_hex) = payload.sync_dek_hex
            && let Ok(dek) = decode_32_hex(dek_hex)
        {
            unlocked_sync_dek = Some(dek);
        }

        let ts_fallback = payload.updated_at_ms.max(1);
        for bm in &payload.bookmarks {
            bookmark_timestamps.insert(bm.host_id.clone(), ts_fallback);
        }
        for r in &payload.self_hosted_relays {
            let r_ts = if r.updated_at_ms > 0 {
                r.updated_at_ms
            } else {
                ts_fallback
            };
            relay_timestamps.insert(r.id.clone(), r_ts);
        }
        for (did, cfg) in &payload.ssh_fallbacks {
            ssh_fallback_timestamps.insert(did.clone(), cfg.updated_at_ms.max(ts_fallback));
        }
        if let Ok(mut ssh_cfgs) = state.cloud_ssh_fallbacks.write() {
            *ssh_cfgs = payload.ssh_fallbacks.clone();
        }

        let mut merged_relays = payload.self_hosted_relays.clone();
        if let Some(ref legacy) = payload.standby_self_hosted
            && let Ok(clean_ws) = kuku_proto::normalize_private_node_ws_url(&legacy.ws_url)
            && !merged_relays
                .iter()
                .any(|n| n.ws_url.trim_end_matches('/') == clean_ws.trim_end_matches('/'))
        {
            merged_relays.push(kuku_proto::SelfHostedRelayNode {
                id: format!("sh-{}", uuid::Uuid::new_v4().simple()),
                name: "Self-Hosted Relay".to_owned(),
                ws_url: clean_ws,
                access_token: legacy.access_token.clone(),
                server_pubkey_hex: legacy.server_pubkey_hex.clone(),
                connection_mode: legacy.connection_mode.clone(),
                link_mode: None,
                updated_at_ms: ts_fallback,
            });
        }
        if let Ok(mut bms) = state.bookmarks.write() {
            *bms = payload.bookmarks.clone();
        }
        if let Ok(mut relays) = state.self_hosted_relays.write() {
            *relays = merged_relays.clone();
        }
        if let Ok(mut proxy) = state.network_proxy.write() {
            *proxy = payload.network_proxy.clone();
        }
        kuku_remote::system_proxy::set_user_proxy_override(payload.network_proxy.clone());

        if !is_portable_mode() {
            let _ = save_self_hosted_relays(&state.data_dir, &merged_relays);
        }
        crate::ops::reconfigure_private_cloud_standby(state);
        if let Some(ref lease) = payload.cached_lease
            && lease.is_valid_at(now_epoch_ms())
        {
            crate::cloud_account::init_authority_cache_and_lease(
                &state.data_dir,
                Some(lease.clone()),
            );
        }
    }

    let binding_label = load_piv_binding_meta(&state.data_dir)
        .and_then(|m| {
            m.keys
                .into_iter()
                .find(|k| k.key_id == key_id)
                .map(|k| k.label)
        })
        .filter(|s| !s.is_empty());

    {
        let mut ram = state
            .piv
            .ram
            .write()
            .map_err(|_| "PIV RAM lock poisoned".to_owned())?;
        if let Some(vmk) = unlocked_vmk {
            ram.set_vmk(vmk);
        }
        if let Some(dek) = unlocked_sync_dek {
            ram.set_sync_dek(dek);
        }
        ram.vault_id = vault_id;
        ram.vault_revision = vault_rev;
        ram.sync_revision = sync_rev;
        ram.prefs_v2 = prefs_v2.clone();
        ram.deleted_tombstones = deleted_tombstones;
        ram.vault_keyslots = vault_keyslots;
        ram.bookmark_timestamps = bookmark_timestamps;
        ram.relay_timestamps = relay_timestamps;
        ram.ssh_fallback_timestamps = ssh_fallback_timestamps;
        ram.unlocked_key_id = Some(key_id.clone());
        ram.unlocked_label = binding_label;
        ram.auth_slot = Some(pair.auth_slot);
        ram.km_slot = Some(pair.km_slot);
        ram.auth_pub_fp_hex = Some(parsed_cert.pub_fp_hex.clone());
        ram.cloud_base_url = Some(selected_cloud_url.clone());
        ram.reader_name = Some(reader_name.clone());
        ram.atr_hex = Some(atr_hex.clone());
        ram.locked = false;
        ram.lock_reason = None;
    }

    apply_synced_ui_prefs_and_emit(state, &prefs_v2, vault_ui_prefs_json.as_deref());

    match online_res {
        Ok(login_resp) => {
            #[cfg(feature = "cloud")]
            {
                activate_piv_online_session(
                    state,
                    login_resp,
                    &selected_cloud_url,
                    &portable_did,
                );
                // Perform initial Two-Plane Sync (best-effort)
                if let Err(sync_err) = trigger_two_plane_sync_with_pin_host(
                    state,
                    passphrase_z.as_ref().map(|s| s.as_str()),
                    Some(pin_z.as_ref()),
                )
                .await
                    && let Ok(mut ram) = state.piv.ram.write()
                {
                    ram.last_sync_error = Some(sync_err);
                }
            }
            #[cfg(not(feature = "cloud"))]
            {
                let _ = login_resp;
            }
        }
        Err(offline_err) => {
            if offline_err.starts_with("MFA_REQUIRED:") {
                drop(pin_z);
                drop(passphrase_z);
                lock_and_zeroize(state, "需要完成 TOTP 双因素认证");
                return Err(offline_err);
            }
            // Allow offline / LAN-only unlock when local vault.enc was decrypted
            if unlocked_vmk.is_none() {
                drop(pin_z);
                drop(passphrase_z);
                lock_and_zeroize(state, &format!("PIV 云端鉴权失败且无本地便携库: {offline_err}"));
                return Err(offline_err);
            }
            if let Ok(mut ram) = state.piv.ram.write() {
                ram.last_sync_error = Some(format!("离线模式解锁（云端暂不可达: {offline_err}）"));
            }
        }
    }
    drop(pin_z);
    drop(passphrase_z);

    // Start PC/SC presence watchdog (`<300ms` hardware removal lock)
    let gen_id = state.piv.session_gen.fetch_add(1, Ordering::SeqCst) + 1;
    state.piv.stop_watcher();
    let host_for_watch = Arc::clone(&host);
    if let Ok(w) = PivPresenceWatcher::spawn(reader_name, atr_hex, move |reason| {
        host_for_watch.access(&mut |st| {
            if st.piv.session_gen.load(Ordering::SeqCst) == gen_id {
                lock_and_zeroize(st, &reason);
            }
        });
    }) && let Ok(mut wg) = state.piv.watcher.lock()
    {
        *wg = Some(w);
    }

    // Spawn background silent short-token renewal + WSS revocation/sync listener via crate::spawn_bg
    let host_bg = Arc::clone(&host);
    crate::spawn_bg(async move {
        piv_background_maintenance_loop(host_bg, gen_id).await;
    });

    let st = state.piv.status();
    state
        .ui_port()
        .emit_json("piv-status-updated", serde_json::to_value(&st).unwrap_or_default());
    Ok(st)
}

#[cfg(feature = "cloud")]
fn activate_piv_online_session(
    state: &RemoteAppState,
    res: kuku_proto::CloudLoginResponse,
    cloud_url: &str,
    portable_did: &str,
) {
    crate::cloud_account::clear_persisted_cloud_session(&state.data_dir);
    crate::cloud_account::init_authority_cache_and_lease(&state.data_dir, Some(res.lease.clone()));
    let url_for_pk = cloud_url.to_owned();
    crate::spawn_bg(async move {
        if let Ok(pk) = CloudClient::new(&url_for_pk).fetch_authority_pubkey().await {
            kuku_remote::set_trusted_cloud_authority_pubkey(Some(&pk));
        }
    });

    let reg = MeshDeviceRegistration {
        device_id: portable_did.to_owned(),
        display_name: format!("KuKu 便携密钥 · {}", crate::detect_local_device_name()),
        os_platform: current_os_label().to_owned(),
        node_kind: crate::ops::current_node_kind(),
        apk_flavor: Some(active_apk_flavor()),
        public_key_hex: state.device_pubkey_hex.clone(),
        krp_port: 0,
        lan_addrs: Vec::new(),
        wan_addrs: Vec::new(),
        wol_enabled: false,
        wol_macs: Vec::new(),
        wol_broadcast_addrs: Vec::new(),
        requires_pin: false,
        targets: Vec::new(),
        ext: kuku_proto::KrpExtBag::new(),
    };
    let (cloud_online, cloud_err) = if !state.is_lan_only_mode() {
        let handle = spawn_cloud_mesh_agent(
            cloud_url.to_owned(),
            res.access_token.clone(),
            reg,
            res.policy.clone(),
            None,
        );
        let on = handle.is_online();
        let err = handle.last_error();
        state.replace_cloud_handle(Some(handle));
        (on, err)
    } else {
        state.replace_cloud_handle(None);
        (false, None)
    };

    let view = AccountSessionView {
        signed_in: true,
        email: Some(res.email),
        display_name: Some(res.display_name),
        avatar: (!res.avatar.trim().is_empty()).then_some(res.avatar),
        client_prefs_json: None,
        cloud_url: Some(cloud_url.to_owned()),
        device_id: portable_did.to_owned(),
        access_token: Some(res.access_token),
        refresh_token: None,
        lease: Some(res.lease),
        policy: res.policy,
        cloud_online,
        cloud_error: cloud_err,
        trust_mode: "piv_portable".into(),
        temp_idle_timeout_mins: 30,
    };
    if let Ok(mut g) = state.account.write() {
        *g = view;
    }
}

async fn piv_background_maintenance_loop(host: Arc<dyn PivStateHost>, gen_id: u64) {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = (host, gen_id);
    }
    #[cfg(feature = "cloud")]
    {
        let mut last_renew_ms = now_epoch_ms();
        let mut last_seen_vault_rev = 0u64;
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let mut active_alive = false;
            let mut revoked_hit = false;
            let mut pushed_rev = 0u64;
            host.access(&mut |state| {
                if state.piv.session_gen.load(Ordering::SeqCst) != gen_id || state.piv.is_locked() {
                    return;
                }
                active_alive = true;
                let (revoked_kid, rev) = {
                    if let Ok(ch) = state.cloud.handle.lock() {
                        if let Some(ref h) = *ch {
                            (h.take_revoked_piv_key_id(), h.latest_vault_sync_revision())
                        } else {
                            (None, 0)
                        }
                    } else {
                        (None, 0)
                    }
                };
                pushed_rev = rev;
                let cur_kid = state
                    .piv
                    .ram
                    .read()
                    .ok()
                    .and_then(|g| g.unlocked_key_id.clone());
                if let (Some(revoked), Some(active)) = (revoked_kid, cur_kid)
                    && revoked == active
                {
                    lock_and_zeroize(state, "当前安全密钥已被云端挂失吊销，会话已立即锁定");
                    revoked_hit = true;
                }
            });
            if !active_alive || revoked_hit {
                break;
            }
            if pushed_rev > last_seen_vault_rev {
                last_seen_vault_rev = pushed_rev;
                let _ = trigger_two_plane_sync_with_pin_host(&*host, None, None).await;
            }
            // Silent 25-minute short-lived token renewal while physical PIV card remains inserted
            let now = now_epoch_ms();
            if now.saturating_sub(last_renew_ms) >= 25 * 60 * 1000 {
                last_renew_ms = now;
                if let Err(err) = silent_renew_piv_token_host(&*host).await {
                    if err.contains("吊销") || err.contains("revoked") || err.contains("401") {
                        host.access(&mut |state| {
                            lock_and_zeroize(state, &format!("PIV 会话续期被拒绝: {err}"));
                        });
                        break;
                    } else if err.contains("6982") || err.contains("PIN") {
                        host.access(&mut |state| {
                            if let Ok(mut ram) = state.piv.ram.write() {
                                ram.last_sync_error = Some(err.clone());
                            }
                            let st = state.piv.status();
                            state.ui_port().emit_json(
                                "piv-status-updated",
                                serde_json::to_value(&st).unwrap_or_default(),
                            );
                        });
                    }
                }
            }
        }
    }
}

#[cfg(feature = "cloud")]
struct RenewPrep {
    cloud_url: String,
    access_token: String,
    key_id: String,
    auth_slot: PivSlot,
    pub_fp: String,
}

#[cfg(feature = "cloud")]
async fn silent_renew_piv_token_host(host: &dyn PivStateHost) -> Result<(), String> {
    let mut prep: Option<Result<RenewPrep, String>> = None;
    host.access(&mut |state| {
        prep = Some((|| {
            let (cloud_url, key_id, auth_slot, pub_fp) = {
                let ram = state.piv.ram.read().map_err(|_| "ram lock".to_owned())?;
                (
                    ram.cloud_base_url.clone().ok_or("no cloud_url")?,
                    ram.unlocked_key_id.clone().ok_or("no key_id")?,
                    ram.auth_slot.unwrap_or(PivSlot::Slot9A),
                    ram.auth_pub_fp_hex.clone().unwrap_or_default(),
                )
            };
            let access_token = {
                let acc = state.account.read().map_err(|_| "acc lock".to_owned())?;
                acc.access_token.clone().ok_or("no access_token")?
            };
            Ok(RenewPrep {
                cloud_url,
                access_token,
                key_id,
                auth_slot,
                pub_fp,
            })
        })());
    });
    let RenewPrep {
        cloud_url,
        access_token,
        key_id,
        auth_slot,
        pub_fp,
    } = prep.unwrap_or_else(|| Err("state unavailable".to_owned()))?;
    let portable_did = derive_piv_portable_device_id(&key_id);
    let mut cn = [0u8; 16];
    rand::rng().fill_bytes(&mut cn);
    let client_nonce = hex_encode(&cn);
    let client = CloudClient::new(&cloud_url);
    let ch = client
        .piv_challenge(&PivChallengeRequest {
            key_id: key_id.clone(),
            portable_device_id: portable_did.clone(),
            client_nonce: client_nonce.clone(),
        })
        .await?;

    let msg = canonical_piv_auth_message(
        &cloud_url,
        &ch.challenge_id,
        &ch.server_nonce,
        &client_nonce,
        &portable_did,
        &pub_fp,
    );
    let sig_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        let (_ctx, mut card) = connect_first_piv_card()?
            .ok_or_else(|| "安全密钥已拔出".to_owned())?;
        let sig = match card.sign_piv_message(auth_slot, msg.as_bytes()) {
            Ok(sig) => sig,
            Err(err) if err.contains("6982") => {
                return Err(
                    "硬件安全密钥 PIN 会话已失效 (SW=6982)，请重新验证 PIV PIN 以续期会话"
                        .to_owned(),
                );
            }
            Err(err) => return Err(err),
        };
        drop(card);
        Ok(sig)
    })
    .await
    .map_err(|e| format!("PIV 续期签名线程异常: {e}"))??;

    let renewed = client
        .piv_renew(
            &access_token,
            &PivRenewRequest {
                key_id,
                challenge_id: ch.challenge_id,
                client_nonce,
                signature_hex: hex_encode(&sig_bytes),
            },
        )
        .await?;

    host.access(&mut |state| {
        activate_piv_online_session(state, renewed.clone(), &cloud_url, &portable_did);
    });
    Ok(())
}

pub async fn provision_portable_usb(
    state: &RemoteAppState,
    req: PivProvisionRequest,
) -> Result<String, String> {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = (state, req);
        Err(crate::cloud_account::CLOUD_DISABLED_ERR.to_owned())
    }
    #[cfg(feature = "cloud")]
    {
        provision_portable_usb_cloud(state, req).await
    }
}

#[cfg(feature = "cloud")]
async fn provision_portable_usb_cloud(
    state: &RemoteAppState,
    mut req: PivProvisionRequest,
) -> Result<String, String> {
    let pin_z = ZeroizingString::new(std::mem::take(&mut req.pin));
    let trimmed_pin = pin_z.trim().to_owned();
    if trimmed_pin.is_empty() || trimmed_pin == "123456" {
        return Err("安全红线：禁止使用出厂默认 PIV PIN (123456)，请先设置自定义 6–8 位 PIN".into());
    }
    let target_root = PathBuf::from(req.target_dir.trim());
    if target_root.as_os_str().is_empty() {
        return Err("请指定便携 U 盘输出目录".into());
    }
    let (user_id, access_token, cloud_url, bookmarks, relays, standby, net_proxy, ui_prefs) = {
        let acc = state.account.read().map_err(|_| "account lock".to_owned())?;
        if !acc.signed_in {
            return Err("请先登录 KuKu 账号后再制作安全便携 U 盘".into());
        }
        let uid = acc
            .lease
            .as_ref()
            .map(|l| l.user_id.clone())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "缺少账号租约 user_id".to_owned())?;
        let tok = acc
            .access_token
            .clone()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "缺少有效云端 access_token".to_owned())?;
        let url = acc
            .cloud_url
            .clone()
            .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
        let bms = state
            .bookmarks
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let rel = state
            .self_hosted_relays
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let stby = state
            .standby_sh_config
            .read()
            .ok()
            .and_then(|g| g.clone());
        let proxy = state
            .network_proxy
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let prefs = state
            .ui_preferences
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        (uid, tok, url, bms, rel, stby, proxy, prefs)
    };

    let client = CloudClient::new(&cloud_url);
    let enroll_start = client.piv_enroll_start(&access_token).await?;

    let pin_for_gen = ZeroizingString::new(trimmed_pin.clone());
    let enroll_nonce_for_gen = enroll_start.enroll_nonce.clone();
    let user_id_for_gen = user_id.clone();
    let (slot_pair, skipped_corp, auth_pub, km_pub, pop_sig_hex, atr_hex) =
        tokio::task::spawn_blocking(move || -> Result<_, String> {
            let (_ctx, mut card) = connect_first_piv_card()?
                .ok_or_else(|| "未检测到硬件安全密钥，请先插入 YubiKey / CanoKey / Nitrokey".to_owned())?;
            verify_pin(&mut card, pin_for_gen.trim(), 2, false)?;
            let (pair, skipped) = select_available_piv_slot_pair(&mut card)?;
            let auth_pub = generate_p256_keypair(&mut card, pair.auth_slot)?;
            let km_pub = generate_p256_keypair(&mut card, pair.km_slot)?;
            let auth_pub_hex = hex_encode(&auth_pub);
            let km_pub_hex = hex_encode(&km_pub);
            let pop_msg = canonical_piv_enroll_message(
                &user_id_for_gen,
                &enroll_nonce_for_gen,
                &auth_pub_hex,
                &km_pub_hex,
            );
            let sig = card.sign_piv_message(pair.auth_slot, pop_msg.as_bytes())?;
            let atr = card.atr_hex();
            drop(card);
            Ok((pair, skipped, auth_pub, km_pub, hex_encode(&sig), atr))
        })
        .await
        .map_err(|e| format!("PIV 密钥生成线程异常: {e}"))??;

    let finish = client
        .piv_enroll_finish(
            &access_token,
            &PivEnrollFinishRequest {
                enroll_nonce: enroll_start.enroll_nonce,
                label: if req.label.trim().is_empty() {
                    format!("KuKu Portable ({}/{})", slot_pair.auth_slot, slot_pair.km_slot)
                } else {
                    req.label.trim().to_owned()
                },
                auth_slot: slot_pair.auth_slot.as_str().to_owned(),
                key_mgmt_slot: slot_pair.km_slot.as_str().to_owned(),
                algorithm: "ECDSA_P256".into(),
                auth_pubkey_hex: hex_encode(&auth_pub),
                km_pubkey_hex: hex_encode(&km_pub),
                pop_signature_hex: pop_sig_hex,
                attestation_vendor: if atr_hex.contains("59756269") {
                    "Yubico".into()
                } else {
                    "PIV-Token".into()
                },
                touch_policy: req.touch_policy.clone(),
            },
        )
        .await?;

    let key_id = finish.credential.key_id.clone();
    let cert_der = decode_base64_standard(&finish.cert_der_b64)?;
    let boot_secret = PivBootstrapSecretPayload {
        cloud_base_url: cloud_url.clone(),
        fallback_cloud_urls: Vec::new(),
        fallback_relay_ws_urls: Vec::new(),
        sync_root_hint: "v1".into(),
        updated_at_ms: now_epoch_ms(),
    };
    let sealed_boot =
        seal_piv_bootstrap_envelope(&key_id, slot_pair.km_slot, &km_pub, &boot_secret)?;

    let pin_for_write = ZeroizingString::new(trimmed_pin);
    let auth_slot_for_write = slot_pair.auth_slot;
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let (_ctx, mut card) = connect_first_piv_card()?
            .ok_or_else(|| "写入证书时安全密钥连接中断".to_owned())?;
        verify_pin(&mut card, pin_for_write.trim(), 2, false)?;
        write_slot_cert_der(&mut card, auth_slot_for_write, &cert_der)?;
        write_printed_info(&mut card, &sealed_boot)?;
        drop(card);
        Ok(())
    })
    .await
    .map_err(|e| format!("PIV 写卡线程异常: {e}"))??;
    drop(pin_z);

    // Write portable config & encrypted `vault.enc` to target USB folder
    let cfg = PortableConfig {
        require_piv_to_unlock: req.require_piv_to_unlock,
        preferred_auth_slot: slot_pair.auth_slot.as_str().to_owned(),
        preferred_key_mgmt_slot: slot_pair.km_slot.as_str().to_owned(),
        touch_policy: req.touch_policy,
        removal_policy: req.removal_policy,
        ..Default::default()
    };
    atomic_write_bytes_with_retry(
        &target_root.join(PORTABLE_CONFIG_FILE),
        cfg.to_toml_string().as_bytes(),
    )?;

    let usb_data_dir = target_root.join(PORTABLE_DATA_SUBDIR);
    let _ = std::fs::create_dir_all(&usb_data_dir);

    let sync_dek = new_random_32();
    let vmk = new_random_32();
    let vault_id = format!("vlt_{key_id}");
    let vmk_ctx = format!("kuku-vmk-v1|{vault_id}");
    let mut vmk_slots = vec![build_piv_keyslot(
        "ks_piv_primary",
        &key_id,
        slot_pair.km_slot,
        &km_pub,
        &vmk_ctx,
        &vmk,
    )?];
    if let Some(ref rec_pw) = req.recovery_passphrase
        && rec_pw.trim().len() >= 6
    {
        vmk_slots.push(build_passphrase_keyslot(
            "ks_recovery_passphrase",
            rec_pw.trim(),
            &vmk_ctx,
            &vmk,
        )?);
    }

    let now = now_epoch_ms();
    let mut bm_timestamps = BTreeMap::new();
    for bm in &bookmarks {
        bm_timestamps.insert(bm.host_id.clone(), now);
    }
    let mut rel_timestamps = BTreeMap::new();
    for r in &relays {
        rel_timestamps.insert(r.id.clone(), r.updated_at_ms.max(now));
    }

    let mut vault_payload = kuku_remote::piv::PortableVaultPayload {
        bookmarks: bookmarks.clone(),
        self_hosted_relays: relays.clone(),
        ssh_fallbacks: state
            .cloud_ssh_fallbacks
            .read()
            .map(|g| g.clone())
            .unwrap_or_default(),
        standby_self_hosted: standby.clone(),
        network_proxy: net_proxy.clone(),
        ui_preferences_json: serde_json::to_string(&ui_prefs).ok(),
        cloud_base_url: Some(cloud_url.clone()),
        sync_dek_hex: Some(hex_encode(&sync_dek)),
        sync_revision: 1,
        updated_at_ms: now,
        ..Default::default()
    };
    let vault_bytes_res =
        seal_portable_vault_bytes(&vault_id, 1, vmk_slots.clone(), &vmk, &vault_payload);
    if let Some(ref mut dek_hex) = vault_payload.sync_dek_hex {
        zeroize_string(dek_hex);
    }
    let vault_bytes = vault_bytes_res?;
    atomic_write_bytes_with_retry(&usb_data_dir.join(PORTABLE_VAULT_FILE), &vault_bytes)?;

    if let Ok(pub_json) = serde_json::to_vec_pretty(&serde_json::json!({
        "language": ui_prefs.language,
        "theme": ui_prefs.theme,
    })) {
        let _ = atomic_write_bytes_with_retry(
            &usb_data_dir.join(PORTABLE_PREFS_PUBLIC_FILE),
            &pub_json,
        );
    }

    let meta = PivBindingPublicMeta {
        schema_version: 1,
        cloud_base_url: cloud_url.clone(),
        keys: vec![PivBoundKeyMeta {
            key_id: key_id.clone(),
            label: finish.credential.label.clone(),
            auth_slot: slot_pair.auth_slot.as_str().to_owned(),
            key_mgmt_slot: slot_pair.km_slot.as_str().to_owned(),
            auth_pubkey_fp_hex: finish.credential.auth_pubkey_fp_hex.clone(),
            km_pubkey_hex: hex_encode(&km_pub),
            cloud_base_url: cloud_url,
        }],
        updated_at_ms: now,
    };
    save_piv_binding_meta(&usb_data_dir, &meta)?;

    // Upload initial Cloud Two-Plane E2EE keyring (`piv_or_passphrase`) & encrypted vault
    let sync_pw = req
        .sync_passphrase
        .as_deref()
        .or(req.recovery_passphrase.as_deref());
    let keyring = build_sync_keyring(
        1,
        SyncPolicy::PivOrPassphrase,
        &sync_dek,
        &[(key_id.clone(), slot_pair.km_slot, km_pub)],
        sync_pw,
        now,
    )?;
    let _ = client.sync_put_keyring(&access_token, &keyring).await?;
    let mut sync_doc = VaultSyncDocument {
        schema_version: 1,
        standby_self_hosted: None,
        standby_updated_at_ms: now,
        network_proxy: Some(net_proxy),
        network_proxy_updated_at_ms: now,
        updated_at_ms: now,
        ..Default::default()
    };
    for bm in bookmarks {
        sync_doc.bookmarks.insert(
            bm.host_id.clone(),
            VaultSyncBookmarkItem {
                bookmark: bm,
                updated_at_ms: now,
                deleted_at_ms: None,
            },
        );
    }
    for r in relays {
        sync_doc.self_hosted_relays.insert(
            r.id.clone(),
            VaultSyncRelayItem {
                relay: r,
                updated_at_ms: now,
                deleted_at_ms: None,
            },
        );
    }
    let sealed_sync = seal_sync_vault(
        &sync_dek,
        keyring.keyring_version,
        keyring.sync_policy,
        1,
        &sync_doc,
        now,
    )?;
    let _ = client.sync_put_vault(&access_token, 0, &sealed_sync).await?;

    if let Ok(mut ram) = state.piv.ram.write() {
        ram.vault_keyslots = vmk_slots;
        ram.bookmark_timestamps = bm_timestamps;
        ram.relay_timestamps = rel_timestamps;
        ram.standby_updated_at_ms = now;
        ram.network_proxy_updated_at_ms = now;
        ram.set_sync_dek(sync_dek);
        ram.keyring_version = keyring.keyring_version;
        ram.sync_policy = keyring.sync_policy;
        ram.sync_revision = 1;
    }

    let conflict_note = if skipped_corp {
        format!(
            "（检测到企业智能卡已占用 9A/9D，已自动写入回退槽位 {}/{}）",
            slot_pair.auth_slot, slot_pair.km_slot
        )
    } else {
        String::new()
    };
    Ok(format!(
        "安全便携 U 盘已就绪：{} · Key ID {}{}",
        usb_data_dir.display(),
        key_id,
        conflict_note
    ))
}

pub async fn trigger_two_plane_sync(
    state: &RemoteAppState,
    passphrase_opt: Option<&str>,
) -> Result<PivSyncOutcome, String> {
    trigger_two_plane_sync_with_pin_host(state, passphrase_opt, None).await
}

async fn trigger_two_plane_sync_with_pin_host(
    host: &dyn PivStateHost,
    passphrase_opt: Option<&str>,
    pin_opt: Option<&str>,
) -> Result<PivSyncOutcome, String> {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = (host, passphrase_opt, pin_opt);
        Err(crate::cloud_account::CLOUD_DISABLED_ERR.to_owned())
    }
    #[cfg(feature = "cloud")]
    {
        trigger_two_plane_sync_with_pin_host_cloud(host, passphrase_opt, pin_opt).await
    }
}

#[cfg(feature = "cloud")]
fn clear_stale_sync_dek_state(host: &dyn PivStateHost) {
    host.access(&mut |state| {
        if let Ok(mut ram) = state.piv.ram.write() {
            ram.clear_sync_dek();
            ram.keyring_version = 0;
            ram.sync_revision = 0;
        }
        crate::ssh_fallback::clear_trusted_sync_dek_cache(&state.data_dir);
    });
}

#[cfg(feature = "cloud")]
fn open_remote_vault_with_compat(
    dek: &[u8; 32],
    policy: SyncPolicy,
    allow_policy_upgrade_fallback: bool,
    payload: &kuku_proto::EncryptedVaultSyncPayload,
) -> Result<VaultSyncDocument, String> {
    match open_sync_vault_compat(dek, policy, payload) {
        Ok((doc, _healed)) => Ok(doc),
        Err(err)
            if err == "sync vault AEAD decryption failed"
                && allow_policy_upgrade_fallback
                && policy == SyncPolicy::HardwareOnly =>
        {
            match open_sync_vault_compat(dek, SyncPolicy::PivOrPassphrase, payload) {
                Ok((doc, _healed)) => Ok(doc),
                Err(_) => Err(err),
            }
        }
        Err(err) => Err(err),
    }
}

#[cfg(feature = "cloud")]
async fn trigger_two_plane_sync_with_pin_host_cloud(
    host: &dyn PivStateHost,
    passphrase_opt: Option<&str>,
    pin_opt: Option<&str>,
) -> Result<PivSyncOutcome, String> {
    let mut auth_prep: Option<Result<(String, String, SyncPrefsV2Payload), String>> = None;
    host.access(&mut |state| {
        auth_prep = Some((|| {
            let (cloud_url, token) = {
                let acc = state.account.read().map_err(|_| "account lock".to_owned())?;
                if !acc.signed_in {
                    return Err("请先登录账号后再同步设置".into());
                }
                let cloud_url = acc
                    .cloud_url
                    .clone()
                    .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
                let token = acc
                    .access_token
                    .clone()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "缺少有效云端会话令牌".to_owned())?;
                (cloud_url, token)
            };
            let local_prefs = state
                .piv
                .ram
                .read()
                .map(|g| g.prefs_v2.clone())
                .unwrap_or_default();
            Ok((cloud_url, token, local_prefs))
        })());
    });
    let (cloud_url, access_token, local_prefs) =
        auth_prep.unwrap_or_else(|| Err("state unavailable".to_owned()))?;
    let client = CloudClient::new(&cloud_url);

    // 1. Plane A: Lightweight LWW preferences merge
    let remote_prefs = client.sync_get_prefs(&access_token).await?;
    let merged_prefs = merge_prefs_v2(&local_prefs, &remote_prefs);
    let saved_prefs = client.sync_put_prefs(&access_token, &merged_prefs).await?;
    host.access(&mut |state| {
        if let Ok(mut ram) = state.piv.ram.write() {
            ram.prefs_v2 = saved_prefs.clone();
        }
        apply_synced_ui_prefs_and_emit(state, &saved_prefs, None);
    });

    // 2. Plane B: Keyring + Zero-Knowledge E2EE Vault Sync
    let mut keyring_opt = client.sync_get_keyring(&access_token).await?;
    let mut rotated_dek = false;
    let now = now_epoch_ms();

    struct SyncDekPrep {
        ram_dek_opt: Option<[u8; 32]>,
        ram_keyring_version: u32,
        key_id_opt: Option<String>,
        km_slot: PivSlot,
        bookmarks_snapshot: Vec<kuku_remote::SavedHostBookmark>,
        relays_snapshot: Vec<kuku_proto::SelfHostedRelayNode>,
        ssh_fallbacks_snapshot: BTreeMap<String, kuku_remote::DeviceSshFallbackConfig>,
        standby_snapshot: Option<kuku_remote::StandbySelfHostedConfig>,
        proxy_snapshot: kuku_remote::system_proxy::NetworkProxySettings,
        bookmark_timestamps: BTreeMap<String, u64>,
        relay_timestamps: BTreeMap<String, u64>,
        ssh_fallback_timestamps: BTreeMap<String, u64>,
        deleted_tombstones: BTreeMap<String, u64>,
        standby_updated_at_ms: u64,
        network_proxy_updated_at_ms: u64,
    }
    let mut dek_prep: Option<Result<SyncDekPrep, String>> = None;
    host.access(&mut |state| {
        dek_prep = Some((|| {
            let ram = state.piv.ram.read().map_err(|_| "ram lock".to_owned())?;
            let bms = state
                .bookmarks
                .read()
                .map(|b| b.clone())
                .unwrap_or_default();
            let relays = state
                .self_hosted_relays
                .read()
                .map(|r| r.clone())
                .unwrap_or_default();
            let ssh_fallbacks = state
                .cloud_ssh_fallbacks
                .read()
                .map(|s| s.clone())
                .unwrap_or_default();
            let standby_snapshot: Option<kuku_remote::StandbySelfHostedConfig> = None;
            let proxy = state
                .network_proxy
                .read()
                .map(|p| p.clone())
                .unwrap_or_default();
            Ok(SyncDekPrep {
                ram_dek_opt: ram.sync_dek,
                ram_keyring_version: ram.keyring_version,
                key_id_opt: ram.unlocked_key_id.clone(),
                km_slot: ram.km_slot.unwrap_or(PivSlot::Slot9D),
                bookmarks_snapshot: bms,
                relays_snapshot: relays,
                ssh_fallbacks_snapshot: ssh_fallbacks,
                standby_snapshot,
                proxy_snapshot: proxy,
                bookmark_timestamps: ram.bookmark_timestamps.clone(),
                relay_timestamps: ram.relay_timestamps.clone(),
                ssh_fallback_timestamps: ram.ssh_fallback_timestamps.clone(),
                deleted_tombstones: ram.deleted_tombstones.clone(),
                standby_updated_at_ms: ram.standby_updated_at_ms,
                network_proxy_updated_at_ms: ram.network_proxy_updated_at_ms,
            })
        })());
    });
    let SyncDekPrep {
        ram_dek_opt,
        ram_keyring_version,
        key_id_opt,
        km_slot,
        bookmarks_snapshot,
        relays_snapshot,
        ssh_fallbacks_snapshot,
        standby_snapshot,
        proxy_snapshot,
        bookmark_timestamps,
        relay_timestamps,
        ssh_fallback_timestamps,
        deleted_tombstones,
        standby_updated_at_ms,
        network_proxy_updated_at_ms,
    } = dek_prep.unwrap_or_else(|| Err("state unavailable".to_owned()))?;

    let mut active_dek = if let Some(kr) = keyring_opt.as_ref() {
        let can_reuse_ram_dek = ram_dek_opt.is_some()
            && ram_keyring_version > 0
            && ram_keyring_version == kr.keyring_version
            && !kr.pending_dek_rotation;
        if can_reuse_ram_dek {
            ram_dek_opt.unwrap()
        } else {
            let stale_ram_dek = ram_dek_opt.is_some() && ram_keyring_version != kr.keyring_version;
            if let Some(pw) = passphrase_opt.map(str::trim).filter(|s| !s.is_empty()) {
                match unwrap_sync_dek_with_passphrase(pw, kr) {
                    Ok(dek) => dek,
                    Err(err) => {
                        if stale_ram_dek {
                            clear_stale_sync_dek_state(host);
                        }
                        return Err(err);
                    }
                }
            } else {
                let kr_for_piv = kr.clone();
                let kid_owned = key_id_opt.clone().unwrap_or_default();
                let pin_owned = pin_opt.map(|p| ZeroizingString::new(p.to_owned()));
                let piv_res = tokio::task::spawn_blocking(move || -> Result<[u8; 32], String> {
                    let (_ctx, mut card) = connect_first_piv_card()?.ok_or_else(|| {
                        if stale_ram_dek {
                            "E2EE_SYNC_UNLOCK_REQUIRED: 云端同步密钥已更新，请重新输入云同步口令解锁"
                                .to_owned()
                        } else {
                            "E2EE_SYNC_UNLOCK_REQUIRED: 请输入云同步加密口令或插入硬件安全密钥以解封云端加密配置"
                                .to_owned()
                        }
                    })?;
                    if let Some(ref pin) = pin_owned {
                        let _ = verify_pin(&mut card, pin, 2, false);
                    }
                    let dek = unwrap_sync_dek_with_piv(&mut card, &kid_owned, km_slot, &kr_for_piv)?;
                    drop(card);
                    Ok(dek)
                })
                .await
                .map_err(|e| format!("PIV 解封同步密钥线程异常: {e}"))?;
                match piv_res {
                    Ok(dek) => dek,
                    Err(err) => {
                        if stale_ram_dek {
                            clear_stale_sync_dek_state(host);
                        }
                        return Err(err);
                    }
                }
            }
        }
    } else if let Some(pw) = passphrase_opt.map(str::trim).filter(|s| !s.is_empty()) {
        if pw.len() < 6 {
            return Err("同步恢复口令长度至少 6 位".into());
        }
        let dek = ram_dek_opt.unwrap_or_else(new_random_32);
        let new_kr = build_sync_keyring(
            1,
            SyncPolicy::PivOrPassphrase,
            &dek,
            &[],
            Some(pw),
            now,
        )?;
        let saved_kr = client.sync_put_keyring(&access_token, &new_kr).await?;
        keyring_opt = Some(saved_kr);
        dek
    } else {
        return Err(
            "E2EE_SYNC_INIT_REQUIRED: 首次使用云端加密同步，请先设置云同步加密口令".into(),
        );
    };

    let mut old_dek = active_dek;
    let old_keyring_ver = keyring_opt.as_ref().map(|k| k.keyring_version).unwrap_or(1);
    let old_sync_policy = keyring_opt
        .as_ref()
        .map(|k| k.sync_policy)
        .unwrap_or(SyncPolicy::PivOrPassphrase);
    let pending_rotation = keyring_opt
        .as_ref()
        .is_some_and(|k| k.pending_dek_rotation);

    // Build local VaultSyncDocument snapshot using per-item timestamps & tombstones
    let effective_proxy_opt =
        if network_proxy_updated_at_ms == 0
            && proxy_snapshot == kuku_remote::system_proxy::NetworkProxySettings::default()
        {
            None
        } else {
            Some(proxy_snapshot)
        };
    let mut local_doc = VaultSyncDocument {
        schema_version: 1,
        standby_self_hosted: standby_snapshot,
        standby_updated_at_ms,
        network_proxy: effective_proxy_opt,
        network_proxy_updated_at_ms,
        updated_at_ms: now,
        ..Default::default()
    };
    for bm in bookmarks_snapshot {
        let ram_ts = bookmark_timestamps.get(&bm.host_id).copied().unwrap_or(0);
        let ts = ram_ts.max(bm.updated_at_ms).max(1);
        local_doc.bookmarks.insert(
            bm.host_id.clone(),
            VaultSyncBookmarkItem {
                bookmark: bm,
                updated_at_ms: ts,
                deleted_at_ms: None,
            },
        );
    }
    for r in relays_snapshot {
        let ts = relay_timestamps
            .get(&r.id)
            .copied()
            .unwrap_or(r.updated_at_ms);
        local_doc.self_hosted_relays.insert(
            r.id.clone(),
            VaultSyncRelayItem {
                relay: r,
                updated_at_ms: ts,
                deleted_at_ms: None,
            },
        );
    }
    for (did, cfg) in ssh_fallbacks_snapshot {
        let ram_ts = ssh_fallback_timestamps.get(&did).copied().unwrap_or(0);
        let ts = ram_ts.max(cfg.updated_at_ms).max(1);
        local_doc.ssh_fallbacks.insert(
            did,
            VaultSyncSshFallbackItem {
                config: cfg,
                updated_at_ms: ts,
                deleted_at_ms: None,
            },
        );
    }
    for (tomb_key, del_ts) in &deleted_tombstones {
        if let Some(hid) = tomb_key.strip_prefix("bm:")
            && !local_doc.bookmarks.contains_key(hid)
        {
            local_doc.bookmarks.insert(
                hid.to_owned(),
                VaultSyncBookmarkItem {
                    bookmark: kuku_remote::SavedHostBookmark {
                        host_id: hid.to_owned(),
                        ..Default::default()
                    },
                    updated_at_ms: *del_ts,
                    deleted_at_ms: Some(*del_ts),
                },
            );
        } else if let Some(rid) = tomb_key.strip_prefix("relay:")
            && !local_doc.self_hosted_relays.contains_key(rid)
        {
            local_doc.self_hosted_relays.insert(
                rid.to_owned(),
                VaultSyncRelayItem {
                    relay: kuku_proto::SelfHostedRelayNode {
                        id: rid.to_owned(),
                        ..Default::default()
                    },
                    updated_at_ms: *del_ts,
                    deleted_at_ms: Some(*del_ts),
                },
            );
        } else if let Some(did) = tomb_key.strip_prefix("ssh:")
            && !local_doc.ssh_fallbacks.contains_key(did)
        {
            let tomb_cfg = kuku_remote::DeviceSshFallbackConfig {
                device_id: did.to_owned(),
                enabled: false,
                auto_fallback: false,
                host: String::new(),
                port: 22,
                username: String::new(),
                auth_kind: Default::default(),
                password: None,
                private_key_pem: None,
                private_key_passphrase: None,
                host_key_fingerprint_sha256: None,
                startup_command: None,
                updated_at_ms: 0,
            };
            local_doc.ssh_fallbacks.insert(
                did.to_owned(),
                VaultSyncSshFallbackItem {
                    config: tomb_cfg,
                    updated_at_ms: *del_ts,
                    deleted_at_ms: Some(*del_ts),
                },
            );
        }
    }

    // Fetch and decrypt the existing cloud vault BEFORE rotating SyncDEK so pending rotation
    // decrypts the pre-rotation ciphertext with `old_dek` and re-seals under `new_dek`.
    let remote_vault = match client.sync_get_vault(&access_token).await {
        Ok(v) => v,
        Err(err) => {
            zeroize_bytes(&mut old_dek);
            zeroize_bytes(&mut active_dek);
            return Err(err);
        }
    };
    let mut expected_rev = remote_vault.as_ref().map(|v| v.revision).unwrap_or(0);
    let mut merged_doc = if let Some(ref rv) = remote_vault {
        match open_remote_vault_with_compat(&old_dek, old_sync_policy, pending_rotation, rv) {
            Ok(remote_doc) => merge_vault_sync_documents(&local_doc, &remote_doc),
            Err(err) => {
                if err == "sync vault AEAD decryption failed" {
                    clear_stale_sync_dek_state(host);
                }
                zeroize_bytes(&mut old_dek);
                zeroize_bytes(&mut active_dek);
                return Err(err);
            }
        }
    } else {
        local_doc
    };

    let mut keyring_ver = old_keyring_ver;
    let mut sync_policy = old_sync_policy;
    if let Some(ref kr) = keyring_opt
        && kr.pending_dek_rotation
    {
        // Forward-secrecy key rotation after a lost key revocation (`docs/22` §5.3)
        let active_keys = match client.piv_list_keys(&access_token).await {
            Ok(keys) => keys,
            Err(err) => {
                zeroize_bytes(&mut old_dek);
                zeroize_bytes(&mut active_dek);
                return Err(err);
            }
        };
        let mut recipients = Vec::new();
        for k in active_keys.into_iter().filter(|k| k.status == "active") {
            if let Ok(pub_bytes) = kuku_proto::hex_decode_vec(&k.km_pubkey_hex)
                && let Some(slot) = PivSlot::parse_str(&k.key_mgmt_slot)
            {
                recipients.push((k.key_id, slot, pub_bytes));
            }
        }
        if !recipients.is_empty() || passphrase_opt.is_some() {
            let (new_dek, new_kr) =
                match rotate_sync_dek_for_remaining_slots(kr, &recipients, passphrase_opt, now) {
                    Ok(pair) => pair,
                    Err(err) => {
                        zeroize_bytes(&mut old_dek);
                        zeroize_bytes(&mut active_dek);
                        return Err(err);
                    }
                };
            let saved_kr = match client.sync_put_keyring(&access_token, &new_kr).await {
                Ok(saved) => saved,
                Err(err) => {
                    zeroize_bytes(&mut old_dek);
                    zeroize_bytes(&mut active_dek);
                    return Err(err);
                }
            };
            active_dek = new_dek;
            keyring_ver = saved_kr.keyring_version;
            sync_policy = saved_kr.sync_policy;
            keyring_opt = Some(saved_kr);
            rotated_dek = true;
        }
    }
    let _ = keyring_opt;

    // Optimistic lock upload with 409 Conflict CRDT retry loop.
    // Server persists the uploaded vault at `expected_rev + 1`, so AAD MUST bind `target_rev`.
    let mut final_rev = expected_rev;
    let upload_res: Result<(), String> = async {
        for attempt in 0..3 {
            let target_rev = expected_rev.saturating_add(1);
            let sealed = seal_sync_vault(
                &active_dek,
                keyring_ver,
                sync_policy,
                target_rev,
                &merged_doc,
                now,
            )?;
            match client
                .sync_put_vault(&access_token, expected_rev, &sealed)
                .await?
            {
                VaultPutResult::Updated(saved) => {
                    final_rev = saved.revision;
                    return Ok(());
                }
                VaultPutResult::Conflict(current) => {
                    if attempt == 2 {
                        return Err("云端同步并发冲突重试次数耗尽".into());
                    }
                    expected_rev = current.revision;
                    let (decrypt_dek, decrypt_policy) =
                        if rotated_dek && current.keyring_version < keyring_ver {
                            (&old_dek, old_sync_policy)
                        } else {
                            (&active_dek, sync_policy)
                        };
                    let remote_doc = match open_remote_vault_with_compat(
                        decrypt_dek,
                        decrypt_policy,
                        pending_rotation,
                        &current,
                    ) {
                        Ok(doc) => doc,
                        Err(err) => {
                            if err == "sync vault AEAD decryption failed" {
                                clear_stale_sync_dek_state(host);
                            }
                            return Err(err);
                        }
                    };
                    merged_doc = merge_vault_sync_documents(&merged_doc, &remote_doc);
                }
            }
        }
        Ok(())
    }
    .await;
    zeroize_bytes(&mut old_dek);
    if let Err(err) = upload_res {
        zeroize_bytes(&mut active_dek);
        return Err(err);
    }

    // Apply merged Plane B document to in-memory state (and writable portable vault.enc)
    let active_bookmarks: Vec<kuku_remote::SavedHostBookmark> = merged_doc
        .bookmarks
        .values()
        .filter(|item| item.deleted_at_ms.is_none())
        .map(|item| {
            let mut bm = item.bookmark.clone();
            if bm.updated_at_ms < item.updated_at_ms {
                bm.updated_at_ms = item.updated_at_ms;
            }
            kuku_remote::vault::backfill_saved_host_bookmark_peer_code(&mut bm);
            bm
        })
        .collect();
    let mut active_relays: Vec<kuku_proto::SelfHostedRelayNode> = merged_doc
        .self_hosted_relays
        .values()
        .filter(|item| item.deleted_at_ms.is_none())
        .map(|item| item.relay.clone())
        .collect();
    if let Some(ref legacy) = merged_doc.standby_self_hosted
        && let Ok(clean_ws) = kuku_proto::normalize_private_node_ws_url(&legacy.ws_url)
        && !active_relays
            .iter()
            .any(|n| n.ws_url.trim_end_matches('/') == clean_ws.trim_end_matches('/'))
    {
        active_relays.push(kuku_proto::SelfHostedRelayNode {
            id: format!("sh-{}", uuid::Uuid::new_v4().simple()),
            name: "Self-Hosted Relay".to_owned(),
            ws_url: clean_ws,
            access_token: legacy.access_token.clone(),
            server_pubkey_hex: legacy.server_pubkey_hex.clone(),
            connection_mode: legacy.connection_mode.clone(),
            link_mode: None,
            updated_at_ms: merged_doc.standby_updated_at_ms.max(now),
        });
    }

    let mut next_bm_ts = BTreeMap::new();
    let mut next_tombstones = BTreeMap::new();
    for (id, item) in &merged_doc.bookmarks {
        if let Some(del_ts) = item.deleted_at_ms {
            next_tombstones.insert(format!("bm:{id}"), del_ts);
        } else {
            next_bm_ts.insert(id.clone(), item.updated_at_ms);
        }
    }
    let mut next_relay_ts = BTreeMap::new();
    for (id, item) in &merged_doc.self_hosted_relays {
        if let Some(del_ts) = item.deleted_at_ms {
            next_tombstones.insert(format!("relay:{id}"), del_ts);
        } else {
            next_relay_ts.insert(id.clone(), item.updated_at_ms);
        }
    }
    let mut active_ssh_fallbacks: BTreeMap<String, kuku_remote::DeviceSshFallbackConfig> =
        BTreeMap::new();
    let mut next_ssh_ts = BTreeMap::new();
    for (did, item) in &merged_doc.ssh_fallbacks {
        if let Some(del_ts) = item.deleted_at_ms {
            next_tombstones.insert(format!("ssh:{did}"), del_ts);
        } else {
            let mut cfg = item.config.clone();
            cfg.device_id = did.clone();
            if cfg.updated_at_ms < item.updated_at_ms {
                cfg.updated_at_ms = item.updated_at_ms;
            }
            next_ssh_ts.insert(did.clone(), item.updated_at_ms);
            active_ssh_fallbacks.insert(did.clone(), cfg);
        }
    }

    host.access(&mut |state| {
        if let Ok(mut bms) = state.bookmarks.write() {
            *bms = active_bookmarks.clone();
        }
        if let Ok(mut relays) = state.self_hosted_relays.write() {
            *relays = active_relays.clone();
        }
        if let Ok(mut ssh_cfgs) = state.cloud_ssh_fallbacks.write() {
            for old in ssh_cfgs.values_mut() {
                old.zeroize_secrets();
            }
            *ssh_cfgs = active_ssh_fallbacks.clone();
        }
        crate::ssh_fallback::emit_ssh_fallbacks_updated(state);
        crate::ops::reconfigure_private_cloud_standby(state);
        if let Some(ref proxy) = merged_doc.network_proxy {
            if let Ok(mut p) = state.network_proxy.write() {
                *p = proxy.clone();
            }
            kuku_remote::system_proxy::set_user_proxy_override(proxy.clone());
            let os_snapshot = kuku_remote::system_proxy::detect_os_http_proxy_snapshot();
            let detected_system_proxy = crate::ops::format_detected_proxy_display(&os_snapshot);
            state.ui_port().emit_json(
                "kuku-network-proxy-updated",
                serde_json::json!({
                    "mode": proxy.mode,
                    "customUrl": proxy.custom_url,
                    "controlPlaneOnly": proxy.control_plane_only,
                    "bypassHosts": proxy.bypass_hosts,
                    "detectedSystemProxy": detected_system_proxy,
                }),
            );
        }

        if let Ok(mut ram) = state.piv.ram.write() {
            ram.set_sync_dek(active_dek);
            ram.sync_revision = final_rev;
            ram.keyring_version = keyring_ver;
            ram.sync_policy = sync_policy;
            ram.pending_dek_rotation = false;
            ram.bookmark_timestamps = next_bm_ts.clone();
            ram.relay_timestamps = next_relay_ts.clone();
            ram.ssh_fallback_timestamps = next_ssh_ts.clone();
            ram.deleted_tombstones = next_tombstones.clone();
            ram.standby_updated_at_ms = merged_doc.standby_updated_at_ms;
            ram.network_proxy_updated_at_ms = merged_doc.network_proxy_updated_at_ms;
            ram.last_sync_at_ms = now;
            ram.last_sync_error = None;
        }

        if is_portable_mode() {
            let _ = persist_portable_vault_if_writable(state);
        } else {
            let _ = save_saved_host_bookmarks(&state.data_dir, &active_bookmarks);
            let _ = save_self_hosted_relays(&state.data_dir, &active_relays);
            kuku_remote::clear_standby_self_hosted(&state.data_dir);
            if let Some(ref proxy) = merged_doc.network_proxy {
                let _ = kuku_remote::vault::save_network_proxy_settings(&state.data_dir, proxy);
            }
        }
        crate::ops::reconfigure_private_cloud_standby(state);
    });
    zeroize_bytes(&mut active_dek);

    Ok(PivSyncOutcome {
        prefs_fields_count: saved_prefs.fields.len(),
        bookmarks_count: active_bookmarks.len(),
        relays_count: active_relays.len(),
        revision: final_rev,
        keyring_version: keyring_ver,
        rotated_dek,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuku_remote::portable::{PORTABLE_DATA_SUBDIR, detect_portable_mode};

    #[test]
    fn piv_controller_locks_when_portable_vault_exists_and_zeroizes_on_lock() {
        let _lease_guard = crate::TEST_CLOUD_LEASE_LOCK.blocking_lock();
        let usb = std::env::temp_dir().join(format!(
            "kuku-piv-auth-test-{}-{}",
            std::process::id(),
            rand::rng().next_u64()
        ));
        let data_dir = usb.join(PORTABLE_DATA_SUBDIR);
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(
            usb.join(PORTABLE_CONFIG_FILE),
            PortableConfig::default().to_toml_string(),
        )
        .unwrap();
        std::fs::write(data_dir.join(PORTABLE_VAULT_FILE), b"KKV1dummy").unwrap();

        let resolved = detect_portable_mode(None, false, false, Some(&usb));
        assert_eq!(resolved.mode, PortableModeStatus::PortableWritable);

        let state = Arc::new(RemoteAppState::with_data_dir_headless_mcp(data_dir.clone()));
        {
            let mut ram = state.piv.ram.write().unwrap();
            ram.set_vmk([0xAA; 32]);
            ram.set_sync_dek([0xBB; 32]);
            ram.locked = false;
        }
        if let Ok(mut acc) = state.account.write() {
            acc.signed_in = true;
            acc.access_token = Some("ku_piv_secret".into());
            acc.trust_mode = "piv_portable".into();
        }

        lock_and_zeroize(&state, "key_removed");
        assert!(state.piv.is_locked());
        assert!(!state.account.read().unwrap().signed_in);
        assert!(state.account.read().unwrap().access_token.is_none());
        assert!(state.piv.ram.read().unwrap().vmk.is_none());
        assert!(state.piv.ram.read().unwrap().sync_dek.is_none());
        assert!(!data_dir.join("cloud_session.json").exists());

        let _ = std::fs::remove_dir_all(&usb);
    }

    #[test]
    fn lock_and_zeroize_clears_all_in_memory_stores_and_ram_metadata() {
        let _lease_guard = crate::TEST_CLOUD_LEASE_LOCK.blocking_lock();
        let dir = std::env::temp_dir().join(format!(
            "kuku-piv-zeroize-full-{}-{}",
            std::process::id(),
            rand::rng().next_u64()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = Arc::new(RemoteAppState::with_data_dir_headless_mcp(dir.clone()));

        {
            let mut relays = state.self_hosted_relays.write().unwrap();
            relays.push(kuku_proto::SelfHostedRelayNode {
                id: "sh-1".into(),
                name: "Office".into(),
                ws_url: "wss://relay.example.com".into(),
                access_token: Some("secret-relay-tok".into()),
                server_pubkey_hex: None,
                connection_mode: None,
                link_mode: None,
                updated_at_ms: 1000,
            });
        }
        {
            let mut standby = state.standby_sh_config.write().unwrap();
            *standby = Some(kuku_remote::StandbySelfHostedConfig {
                ws_url: "wss://standby.example.com".into(),
                room_id: "room-1".into(),
                access_token: Some("secret-standby".into()),
                ..Default::default()
            });
        }
        {
            let mut proxy = state.network_proxy.write().unwrap();
            *proxy = kuku_remote::system_proxy::NetworkProxySettings {
                mode: kuku_remote::system_proxy::NetworkProxyMode::Custom,
                custom_url: "http://user:pass@127.0.0.1:7890".into(),
                control_plane_only: true,
                bypass_hosts: "localhost".into(),
            };
        }
        {
            let mut prefs = state.ui_preferences.write().unwrap();
            prefs.theme = Some("midnight".into());
            prefs.language = Some("zh-CN".into());
            prefs.preferred_self_hosted_relay_id = Some("sh-1".into());
        }
        {
            let mut pending = state.pending_auth_sealed_pins.lock().unwrap();
            pending.insert("h1".into(), ("enc:v1:abc".into(), 99999));
        }
        record_bookmark_timestamp(&state, "h1", 5000);
        record_relay_timestamp(&state, "sh-1", 6000);
        set_sync_pref_field_in_ram(&state, "theme", serde_json::json!("midnight"));
        {
            let mut ram = state.piv.ram.write().unwrap();
            ram.set_vmk([0x11; 32]);
            ram.set_sync_dek([0x22; 32]);
            ram.cloud_base_url = Some("https://api.kukuvm.com".into());
            ram.vault_id = "vlt_1".into();
            ram.vault_keyslots.push(SyncKeyslotEntry {
                slot_id: "ks_1".into(),
                kind: kuku_proto::SyncKeyslotKind::PivEcdhP256,
                piv_key_id: Some("pivk_1".into()),
                piv_slot: Some("9D".into()),
                ephemeral_pub_hex: None,
                kdf_m_kib: None,
                kdf_t: None,
                kdf_p: None,
                kdf_salt_hex: None,
                wrapped_sync_dek: "enc:v1:00:00".into(),
            });
            ram.locked = false;
        }

        lock_and_zeroize(&state, "manual_lock");

        assert!(state.piv.is_locked());
        assert!(state.self_hosted_relays.read().unwrap().is_empty());
        assert!(state.standby_sh_config.read().unwrap().is_none());
        assert_eq!(
            *state.network_proxy.read().unwrap(),
            kuku_remote::system_proxy::NetworkProxySettings::default()
        );
        assert!(state.ui_preferences.read().unwrap().theme.is_none());
        assert!(state.pending_auth_sealed_pins.lock().unwrap().is_empty());
        let ram = state.piv.ram.read().unwrap();
        assert!(ram.vmk.is_none());
        assert!(ram.sync_dek.is_none());
        assert!(ram.vault_id.is_empty());
        assert!(ram.cloud_base_url.is_none());
        assert!(ram.vault_keyslots.is_empty());
        assert!(ram.bookmark_timestamps.is_empty());
        assert!(ram.relay_timestamps.is_empty());
        assert!(ram.prefs_v2.fields.is_empty());
        assert!(ram.deleted_tombstones.is_empty());
        drop(ram);

        // Verify tombstone + timestamp + prefs_v2 hydration helpers
        record_bookmark_timestamp(&state, "h2", 7777);
        assert_eq!(
            state.piv.ram.read().unwrap().bookmark_timestamps.get("h2").copied(),
            Some(7777)
        );
        record_bookmark_tombstone(&state, "h2");
        assert!(
            state
                .piv
                .ram
                .read()
                .unwrap()
                .deleted_tombstones
                .contains_key("bm:h2")
        );
        assert!(
            !state
                .piv
                .ram
                .read()
                .unwrap()
                .bookmark_timestamps
                .contains_key("h2")
        );

        let mut prefs_v2 = SyncPrefsV2Payload::default();
        set_pref_v2_field(&mut prefs_v2, "theme", serde_json::json!("light"), 10);
        set_pref_v2_field(&mut prefs_v2, "language", serde_json::json!("en-US"), 10);
        set_pref_v2_field(
            &mut prefs_v2,
            "keep_connection_on_stage_exit",
            serde_json::json!(false),
            10,
        );
        let mut view = crate::UiPreferencesView::default();
        crate::apply_prefs_v2_to_ui_prefs(&mut view, &prefs_v2);
        assert_eq!(view.theme.as_deref(), Some("light"));
        assert_eq!(view.language.as_deref(), Some("en-US"));
        assert!(!view.keep_connection_on_stage_exit);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
