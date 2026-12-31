//! Two-Plane Encrypted Account & Settings Sync (`docs/22` §5):
//! - Plane A (`SyncPrefsV2Payload`): Field-level LWW-Map for non-sensitive preferences across all devices.
//! - Plane B (`EncryptedVaultSyncPayload`): Zero-knowledge ChaCha20-Poly1305 E2EE vault with
//!   CRDT/LWW tombstone merge on `409 Conflict` and `SyncKeyringPayload` (`piv_or_passphrase` / `hardware_only`).

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use kuku_proto::{
    EncryptedVaultSyncPayload, SelfHostedRelayNode, SyncKeyringPayload, SyncKeyslotEntry,
    SyncKeyslotKind, SyncPolicy, SyncPrefField, SyncPrefsV2Payload, hex_decode_vec, hex_encode,
};
use rand::RngCore;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[cfg(feature = "piv")]
use crate::piv::PivCardTransport;
#[cfg(feature = "piv")]
use crate::piv::envelope::unwrap_32_hex_key_piv_ecdh;
pub use crate::piv_software::{
    PivSlot, PortableVaultHeader, PortableVaultPayload, VAULT_MAGIC, build_passphrase_keyslot,
    build_piv_keyslot, open_portable_vault_with_vmk, parse_portable_vault_header,
    seal_portable_vault_bytes, sha256_hex_bytes, unwrap_32_key_argon2id, wrap_32_hex_key_piv_p256,
    wrap_32_key_argon2id,
};
use crate::piv_software::MAX_DECOMPRESSED_VAULT_BYTES;
use crate::ssh_fallback::DeviceSshFallbackConfig;
use crate::system_proxy::NetworkProxySettings;
use crate::vault::{SavedHostBookmark, ZeroizingBytes, ZeroizingVec};
use crate::{StandbySelfHostedConfig, zeroize_string};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncRecordMeta {
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct VaultSyncBookmarkItem {
    pub bookmark: SavedHostBookmark,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct VaultSyncRelayItem {
    pub relay: SelfHostedRelayNode,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct VaultSyncSshFallbackItem {
    pub config: DeviceSshFallbackConfig,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct VaultSyncDocument {
    pub schema_version: u32,
    #[serde(default)]
    pub bookmarks: BTreeMap<String, VaultSyncBookmarkItem>,
    #[serde(default)]
    pub self_hosted_relays: BTreeMap<String, VaultSyncRelayItem>,
    #[serde(default)]
    pub ssh_fallbacks: BTreeMap<String, VaultSyncSshFallbackItem>,
    #[serde(default)]
    pub standby_self_hosted: Option<StandbySelfHostedConfig>,
    #[serde(default)]
    pub standby_updated_at_ms: u64,
    #[serde(default)]
    pub network_proxy: Option<NetworkProxySettings>,
    #[serde(default)]
    pub network_proxy_updated_at_ms: u64,
    #[serde(default)]
    pub port_mapping_rules_json: Option<String>,
    #[serde(default)]
    pub port_mapping_updated_at_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
}

fn sync_policy_str(policy: SyncPolicy) -> &'static str {
    match policy {
        SyncPolicy::PivOrPassphrase => "piv_or_passphrase",
        SyncPolicy::HardwareOnly => "hardware_only",
    }
}

fn canonical_json_bytes<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_default()
}

fn scrub_bookmark_tombstone(item: &mut VaultSyncBookmarkItem) {
    if item.deleted_at_ms.is_some()
        && let Some(ref mut pin) = item.bookmark.security_pin
    {
        zeroize_string(pin);
        item.bookmark.security_pin = None;
    }
}

fn scrub_relay_tombstone(item: &mut VaultSyncRelayItem) {
    if item.deleted_at_ms.is_some()
        && let Some(ref mut tok) = item.relay.access_token
    {
        zeroize_string(tok);
        item.relay.access_token = None;
    }
}

fn scrub_ssh_fallback_tombstone(item: &mut VaultSyncSshFallbackItem) {
    if item.deleted_at_ms.is_some() {
        item.config.zeroize_secrets();
    }
}

/// Field-level LWW-Map merge for Plane A (`SyncPrefsV2Payload`), strictly commutative.
pub fn merge_prefs_v2(
    local: &SyncPrefsV2Payload,
    remote: &SyncPrefsV2Payload,
) -> SyncPrefsV2Payload {
    let mut merged = BTreeMap::new();
    for (k, v) in &local.fields {
        merged.insert(k.clone(), v.clone());
    }
    for (k, rv) in &remote.fields {
        match merged.get(k) {
            Some(lv) if lv.updated_at_ms > rv.updated_at_ms => {}
            Some(lv) if lv.updated_at_ms == rv.updated_at_ms && lv.rev > rv.rev => {}
            Some(lv)
                if lv.updated_at_ms == rv.updated_at_ms
                    && lv.rev == rv.rev
                    && canonical_json_bytes(&lv.value) >= canonical_json_bytes(&rv.value) => {}
            _ => {
                merged.insert(k.clone(), rv.clone());
            }
        }
    }
    let max_ts = merged
        .values()
        .map(|f| f.updated_at_ms)
        .max()
        .unwrap_or(local.updated_at_ms.max(remote.updated_at_ms));
    SyncPrefsV2Payload {
        version: local.version.max(remote.version).max(2),
        updated_at_ms: max_ts,
        fields: merged,
    }
}

pub fn set_pref_v2_field(
    prefs: &mut SyncPrefsV2Payload,
    key: &str,
    value: serde_json::Value,
    now_ms: u64,
) {
    let (next_rev, effective_ts) = prefs
        .fields
        .get(key)
        .map(|f| (f.rev.saturating_add(1), now_ms.max(f.updated_at_ms)))
        .unwrap_or((1, now_ms));
    prefs.fields.insert(
        key.to_owned(),
        SyncPrefField {
            value,
            updated_at_ms: effective_ts,
            rev: next_rev,
        },
    );
    prefs.version = prefs.version.max(2);
    prefs.updated_at_ms = prefs.updated_at_ms.max(effective_ts);
}

/// Per-record CRDT/LWW merge with `deleted_at_ms` tombstones for Plane B E2EE Vault (`409 Conflict` safe).
/// Strictly commutative (`merge(a, b) == merge(b, a)`) and scrubs secrets on tombstoned items.
pub fn merge_vault_sync_documents(
    local: &VaultSyncDocument,
    remote: &VaultSyncDocument,
) -> VaultSyncDocument {
    let mut out = VaultSyncDocument {
        schema_version: local.schema_version.max(remote.schema_version).max(1),
        ..Default::default()
    };

    let mut bm_map: HashMap<String, VaultSyncBookmarkItem> = HashMap::new();
    for (id, item) in &local.bookmarks {
        let mut clean = item.clone();
        scrub_bookmark_tombstone(&mut clean);
        bm_map.insert(id.clone(), clean);
    }
    for (id, r_raw) in &remote.bookmarks {
        let mut r_item = r_raw.clone();
        scrub_bookmark_tombstone(&mut r_item);
        let r_eff = r_item.updated_at_ms.max(r_item.deleted_at_ms.unwrap_or(0));
        let r_del = r_item.deleted_at_ms.is_some();
        let take_remote = match bm_map.get(id) {
            None => true,
            Some(l_item) => {
                let l_eff = l_item.updated_at_ms.max(l_item.deleted_at_ms.unwrap_or(0));
                let l_del = l_item.deleted_at_ms.is_some();
                if r_eff != l_eff {
                    r_eff > l_eff
                } else if r_del != l_del {
                    r_del
                } else {
                    canonical_json_bytes(&r_item) > canonical_json_bytes(l_item)
                }
            }
        };
        if take_remote {
            bm_map.insert(id.clone(), r_item);
        }
    }
    out.bookmarks = bm_map.into_iter().collect();

    let mut relay_map: HashMap<String, VaultSyncRelayItem> = HashMap::new();
    for (id, item) in &local.self_hosted_relays {
        let mut clean = item.clone();
        scrub_relay_tombstone(&mut clean);
        relay_map.insert(id.clone(), clean);
    }
    for (id, r_raw) in &remote.self_hosted_relays {
        let mut r_item = r_raw.clone();
        scrub_relay_tombstone(&mut r_item);
        let r_eff = r_item.updated_at_ms.max(r_item.deleted_at_ms.unwrap_or(0));
        let r_del = r_item.deleted_at_ms.is_some();
        let take_remote = match relay_map.get(id) {
            None => true,
            Some(l_item) => {
                let l_eff = l_item.updated_at_ms.max(l_item.deleted_at_ms.unwrap_or(0));
                let l_del = l_item.deleted_at_ms.is_some();
                if r_eff != l_eff {
                    r_eff > l_eff
                } else if r_del != l_del {
                    r_del
                } else {
                    canonical_json_bytes(&r_item) > canonical_json_bytes(l_item)
                }
            }
        };
        if take_remote {
            relay_map.insert(id.clone(), r_item);
        }
    }
    out.self_hosted_relays = relay_map.into_iter().collect();

    let mut ssh_map: HashMap<String, VaultSyncSshFallbackItem> = HashMap::new();
    for (id, item) in &local.ssh_fallbacks {
        let mut clean = item.clone();
        scrub_ssh_fallback_tombstone(&mut clean);
        ssh_map.insert(id.clone(), clean);
    }
    for (id, r_raw) in &remote.ssh_fallbacks {
        let mut r_item = r_raw.clone();
        scrub_ssh_fallback_tombstone(&mut r_item);
        let r_eff = r_item.updated_at_ms.max(r_item.deleted_at_ms.unwrap_or(0));
        let r_del = r_item.deleted_at_ms.is_some();
        let take_remote = match ssh_map.get(id) {
            None => true,
            Some(l_item) => {
                let l_eff = l_item.updated_at_ms.max(l_item.deleted_at_ms.unwrap_or(0));
                let l_del = l_item.deleted_at_ms.is_some();
                if r_eff != l_eff {
                    r_eff > l_eff
                } else if r_del != l_del {
                    r_del
                } else {
                    canonical_json_bytes(&r_item) > canonical_json_bytes(l_item)
                }
            }
        };
        if take_remote {
            ssh_map.insert(id.clone(), r_item);
        }
    }
    out.ssh_fallbacks = ssh_map.into_iter().collect();

    let take_remote_standby = if remote.standby_updated_at_ms != local.standby_updated_at_ms {
        remote.standby_updated_at_ms > local.standby_updated_at_ms
    } else {
        canonical_json_bytes(&remote.standby_self_hosted)
            > canonical_json_bytes(&local.standby_self_hosted)
    };
    if take_remote_standby {
        out.standby_self_hosted = remote.standby_self_hosted.clone();
        out.standby_updated_at_ms = remote.standby_updated_at_ms;
    } else {
        out.standby_self_hosted = local.standby_self_hosted.clone();
        out.standby_updated_at_ms = local.standby_updated_at_ms;
    }

    let take_remote_proxy =
        if remote.network_proxy_updated_at_ms != local.network_proxy_updated_at_ms {
            remote.network_proxy_updated_at_ms > local.network_proxy_updated_at_ms
        } else {
            canonical_json_bytes(&remote.network_proxy) > canonical_json_bytes(&local.network_proxy)
        };
    if take_remote_proxy {
        out.network_proxy = remote.network_proxy.clone();
        out.network_proxy_updated_at_ms = remote.network_proxy_updated_at_ms;
    } else {
        out.network_proxy = local.network_proxy.clone();
        out.network_proxy_updated_at_ms = local.network_proxy_updated_at_ms;
    }

    let take_remote_pm = if remote.port_mapping_updated_at_ms != local.port_mapping_updated_at_ms {
        remote.port_mapping_updated_at_ms > local.port_mapping_updated_at_ms
    } else {
        canonical_json_bytes(&remote.port_mapping_rules_json)
            > canonical_json_bytes(&local.port_mapping_rules_json)
    };
    if take_remote_pm {
        out.port_mapping_rules_json = remote.port_mapping_rules_json.clone();
        out.port_mapping_updated_at_ms = remote.port_mapping_updated_at_ms;
    } else {
        out.port_mapping_rules_json = local.port_mapping_rules_json.clone();
        out.port_mapping_updated_at_ms = local.port_mapping_updated_at_ms;
    }

    out.updated_at_ms = local.updated_at_ms.max(remote.updated_at_ms);
    out
}

fn sync_vault_aad(keyring_version: u32, sync_policy: SyncPolicy, revision: u64) -> String {
    format!(
        "kuku-sync-vault-v1|{keyring_version}|{}|{revision}",
        sync_policy_str(sync_policy)
    )
}

pub fn seal_sync_vault(
    sync_dek: &[u8; 32],
    keyring_version: u32,
    sync_policy: SyncPolicy,
    revision: u64,
    doc: &VaultSyncDocument,
    now_ms: u64,
) -> Result<EncryptedVaultSyncPayload, String> {
    let mut sanitized = doc.clone();
    for item in sanitized.bookmarks.values_mut() {
        scrub_bookmark_tombstone(item);
    }
    for item in sanitized.self_hosted_relays.values_mut() {
        scrub_relay_tombstone(item);
    }
    for item in sanitized.ssh_fallbacks.values_mut() {
        scrub_ssh_fallback_tombstone(item);
    }

    let json = ZeroizingVec::new(
        serde_json::to_vec(&sanitized)
            .map_err(|e| format!("serialize VaultSyncDocument failed: {e}"))?,
    );
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&json)
        .map_err(|e| format!("compress sync vault failed: {e}"))?;
    let compressed = ZeroizingVec::new(
        enc.finish()
            .map_err(|e| format!("finish sync vault compress failed: {e}"))?,
    );

    let mut nonce_bytes = [0u8; 12];
    rand::rng().fill_bytes(&mut nonce_bytes);
    let aad = sync_vault_aad(keyring_version, sync_policy, revision);
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, sync_dek)
        .map_err(|_| "invalid sync_dek".to_owned())?;
    let key = LessSafeKey::new(unbound);
    let mut buf = compressed;
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::from(aad.as_bytes()),
        &mut *buf,
    )
    .map_err(|_| "sync vault AEAD seal failed".to_owned())?;

    let mut wire = Vec::with_capacity(12 + buf.len());
    wire.extend_from_slice(&nonce_bytes);
    wire.extend_from_slice(&buf);
    let payload_sha256 = sha256_hex_bytes(&wire);
    let ciphertext_b64 = encode_base64_standard(&wire);

    Ok(EncryptedVaultSyncPayload {
        revision,
        keyring_version,
        ciphertext_b64,
        payload_sha256,
        updated_at_ms: now_ms,
    })
}

pub fn open_sync_vault(
    sync_dek: &[u8; 32],
    sync_policy: SyncPolicy,
    payload: &EncryptedVaultSyncPayload,
) -> Result<VaultSyncDocument, String> {
    if payload.ciphertext_b64.trim().is_empty() {
        return Ok(VaultSyncDocument::default());
    }
    let wire = decode_base64_standard(&payload.ciphertext_b64)?;
    if !payload.payload_sha256.trim().is_empty() {
        let actual_sha = hex_encode(&Sha256::digest(&wire));
        if actual_sha != payload.payload_sha256.trim().to_ascii_lowercase() {
            return Err("sync vault SHA-256 checksum mismatch".into());
        }
    }
    if wire.len() < 12 + 16 {
        return Err("sync vault ciphertext truncated".into());
    }
    let nonce_bytes: [u8; 12] = wire[..12].try_into().unwrap();
    let mut ct = ZeroizingVec::new(wire[12..].to_vec());
    let aad = sync_vault_aad(payload.keyring_version, sync_policy, payload.revision);
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, sync_dek)
        .map_err(|_| "invalid sync_dek".to_owned())?;
    let key = LessSafeKey::new(unbound);
    let compressed_len = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(aad.as_bytes()),
            &mut ct,
        )
        .map_err(|_| "sync vault AEAD decryption failed".to_owned())?
        .len();
    ct.truncate(compressed_len);

    let dec = ZlibDecoder::new(&ct[..]);
    let mut limited = dec.take((MAX_DECOMPRESSED_VAULT_BYTES as u64) + 1);
    let mut json = ZeroizingVec::new(Vec::new());
    limited
        .read_to_end(&mut json)
        .map_err(|e| format!("decompress sync vault failed: {e}"))?;
    if json.len() > MAX_DECOMPRESSED_VAULT_BYTES {
        return Err("decompressed sync vault exceeds 8 MiB safety cap".into());
    }
    serde_json::from_slice(&json).map_err(|e| format!("parse VaultSyncDocument failed: {e}"))
}

/// Opens a Plane B E2EE sync vault while maintaining one-shot backward compatibility for vaults
/// previously uploaded by older clients that sealed AAD with `expected_rev` (server `revision - 1`)
/// instead of the server-assigned `expected_rev + 1`.
///
/// Returns `(doc, healed_legacy_rev_offset)`. Strict `open_sync_vault` remains unchanged.
pub fn open_sync_vault_compat(
    sync_dek: &[u8; 32],
    sync_policy: SyncPolicy,
    payload: &EncryptedVaultSyncPayload,
) -> Result<(VaultSyncDocument, bool), String> {
    match open_sync_vault(sync_dek, sync_policy, payload) {
        Ok(doc) => Ok((doc, false)),
        Err(err) if err == "sync vault AEAD decryption failed" && payload.revision >= 1 => {
            let mut legacy = payload.clone();
            legacy.revision -= 1;
            match open_sync_vault(sync_dek, sync_policy, &legacy) {
                Ok(doc) => Ok((doc, true)),
                Err(_) => Err(err),
            }
        }
        Err(err) => Err(err),
    }
}

pub fn sync_dek_wrap_context(keyring_version: u32, sync_policy: SyncPolicy) -> String {
    format!(
        "kuku-sync-dek-v1|{keyring_version}|{}",
        sync_policy_str(sync_policy)
    )
}

#[cfg(feature = "piv")]
pub fn unwrap_sync_dek_with_piv(
    card: &mut dyn PivCardTransport,
    key_id: &str,
    default_km_slot: PivSlot,
    keyring: &SyncKeyringPayload,
) -> Result<[u8; 32], String> {
    let key_id_trimmed = key_id.trim();
    if key_id_trimmed.is_empty() {
        return Err("PIV key_id must not be empty".into());
    }
    let slot = keyring
        .keyslots
        .iter()
        .find(|ks| {
            ks.kind == SyncKeyslotKind::PivEcdhP256
                && ks.piv_key_id.as_deref() == Some(key_id_trimmed)
        })
        .ok_or_else(|| "云端密钥环中未找到当前安全密钥的 Keyslot".to_owned())?;
    let km_slot = slot
        .piv_slot
        .as_deref()
        .and_then(PivSlot::parse_str)
        .unwrap_or(default_km_slot);
    let epk_hex = slot
        .ephemeral_pub_hex
        .as_deref()
        .ok_or_else(|| "SyncKeyring slot missing ephemeral_pub_hex".to_owned())?;
    unwrap_32_hex_key_piv_ecdh(
        card,
        km_slot,
        &sync_dek_wrap_context(keyring.keyring_version, keyring.sync_policy),
        epk_hex,
        &slot.wrapped_sync_dek,
    )
}

pub fn unwrap_sync_dek_with_passphrase(
    passphrase: &str,
    keyring: &SyncKeyringPayload,
) -> Result<[u8; 32], String> {
    if keyring.sync_policy == SyncPolicy::HardwareOnly {
        return Err("当前账号已启用仅硬件安全密钥策略 (hardware_only)，禁止使用口令解封".into());
    }
    let slot = keyring
        .keyslots
        .iter()
        .find(|ks| ks.kind == SyncKeyslotKind::Argon2idPassphrase)
        .ok_or_else(|| "云端密钥环未配置同步恢复口令槽位".to_owned())?;
    let salt_hex = slot
        .kdf_salt_hex
        .as_deref()
        .ok_or_else(|| "passphrase slot missing kdf_salt_hex".to_owned())?;
    unwrap_32_key_argon2id(
        passphrase,
        &sync_dek_wrap_context(keyring.keyring_version, keyring.sync_policy),
        salt_hex,
        slot.kdf_m_kib.unwrap_or(65_536),
        slot.kdf_t.unwrap_or(3),
        slot.kdf_p.unwrap_or(1),
        &slot.wrapped_sync_dek,
    )
}

/// Builds a fresh `SyncKeyringPayload` (`piv_or_passphrase` by default) wrapping `sync_dek`.
pub fn build_sync_keyring(
    keyring_version: u32,
    sync_policy: SyncPolicy,
    sync_dek: &[u8; 32],
    piv_recipients: &[(String, PivSlot, Vec<u8>)], // (key_id, km_slot, sec1_pub)
    passphrase: Option<&str>,
    now_ms: u64,
) -> Result<SyncKeyringPayload, String> {
    let ctx = sync_dek_wrap_context(keyring_version, sync_policy);
    let mut keyslots: Vec<SyncKeyslotEntry> = Vec::new();
    for (idx, (kid, km_slot, pub_sec1)) in piv_recipients.iter().enumerate() {
        let slot_id = if idx == 0 {
            "ks_piv_primary".to_owned()
        } else {
            format!("ks_piv_{idx}")
        };
        keyslots.push(build_piv_keyslot(
            &slot_id,
            kid,
            *km_slot,
            pub_sec1,
            &ctx,
            sync_dek,
        )?);
    }
    if sync_policy == SyncPolicy::PivOrPassphrase
        && let Some(pw) = passphrase.map(str::trim).filter(|s| !s.is_empty())
    {
        keyslots.push(build_passphrase_keyslot(
            "ks_sync_passphrase",
            pw,
            &ctx,
            sync_dek,
        )?);
    }
    if keyslots.is_empty() {
        return Err("密钥环至少需要一个有效接收者槽位".into());
    }
    Ok(SyncKeyringPayload {
        keyring_version,
        sync_policy,
        pending_dek_rotation: false,
        keyslots,
        updated_at_ms: now_ms,
    })
}

/// Rotates `SyncDEK -> SyncDEK'` (`keyring_version + 1`) across remaining active PIV keys
/// (and optional passphrase when policy permits) after key revocation (`docs/22` §5.3).
pub fn rotate_sync_dek_for_remaining_slots(
    old_keyring: &SyncKeyringPayload,
    active_piv_recipients: &[(String, PivSlot, Vec<u8>)],
    new_passphrase_opt: Option<&str>,
    now_ms: u64,
) -> Result<([u8; 32], SyncKeyringPayload), String> {
    if old_keyring.keyring_version == u32::MAX {
        return Err("SyncKeyring version overflow (u32::MAX)".into());
    }
    let had_passphrase_slot = old_keyring
        .keyslots
        .iter()
        .any(|ks| ks.kind == SyncKeyslotKind::Argon2idPassphrase);
    let has_new_passphrase = new_passphrase_opt
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if old_keyring.sync_policy == SyncPolicy::PivOrPassphrase
        && had_passphrase_slot
        && !has_new_passphrase
    {
        return Err(
            "当前密钥环在 piv_or_passphrase 策略下存在恢复口令槽位，轮换 SyncDEK 必须提供恢复口令以免静默丢失口令槽位"
                .into(),
        );
    }

    let mut new_dek = ZeroizingBytes::<32>::zeroed();
    rand::rng().fill_bytes(&mut *new_dek);
    let next_ver = old_keyring.keyring_version.checked_add(1).unwrap_or(1).max(1);
    let keyring = build_sync_keyring(
        next_ver,
        old_keyring.sync_policy,
        &new_dek,
        active_piv_recipients,
        new_passphrase_opt,
        now_ms,
    )?;
    Ok((new_dek.into_inner(), keyring))
}

pub fn new_random_32() -> [u8; 32] {
    let mut k = [0u8; 32];
    rand::rng().fill_bytes(&mut k);
    k
}

pub fn encode_base64_standard(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn decode_base64_standard(input: &str) -> Result<Vec<u8>, String> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.is_empty() || !cleaned.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let total_chunks = cleaned.len() / 4;
    let mut out = Vec::with_capacity(total_chunks * 3);
    for (idx, chunk) in cleaned.as_chunks::<4>().0.iter().enumerate() {
        let is_last = idx + 1 == total_chunks;
        let a = val(chunk[0]).ok_or_else(|| "invalid base64 char".to_owned())?;
        let b = val(chunk[1]).ok_or_else(|| "invalid base64 char".to_owned())?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2]).ok_or_else(|| "invalid base64 char".to_owned())?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3]).ok_or_else(|| "invalid base64 char".to_owned())?;
                out.push((c << 6) | d);
            } else if !is_last {
                return Err("invalid mid-string base64 padding".into());
            }
        } else if !is_last || chunk[3] != b'=' {
            return Err("invalid base64 padding".into());
        }
    }
    Ok(out)
}

pub fn decode_32_hex(hex_str: &str) -> Result<[u8; 32], String> {
    let raw = ZeroizingVec::new(hex_decode_vec(hex_str.trim())?);
    if raw.len() != 32 {
        return Err("expected 32-byte hex key".into());
    }
    let mut out = ZeroizingBytes::<32>::zeroed();
    out.copy_from_slice(&raw);
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_sync_crdt_commutativity_aad_and_tombstone_scrub_work() {
        // Monotonic set_pref_v2_field & commutative merge_prefs_v2
        let mut p_a = SyncPrefsV2Payload::default();
        set_pref_v2_field(&mut p_a, "theme", serde_json::json!("dark"), 200);
        set_pref_v2_field(&mut p_a, "theme", serde_json::json!("midnight"), 150);
        assert_eq!(p_a.fields["theme"].updated_at_ms, 200);
        assert_eq!(p_a.fields["theme"].rev, 2);

        let mut p_b = SyncPrefsV2Payload::default();
        set_pref_v2_field(&mut p_b, "theme", serde_json::json!("light"), 200);
        set_pref_v2_field(&mut p_b, "theme", serde_json::json!("day"), 200);
        assert_eq!(merge_prefs_v2(&p_a, &p_b), merge_prefs_v2(&p_b, &p_a));

        // CRDT bookmark + relay tombstone merge: commutativity + secret scrubbing
        let mut d1 = VaultSyncDocument::default();
        d1.bookmarks.insert(
            "h1".into(),
            VaultSyncBookmarkItem {
                bookmark: SavedHostBookmark {
                    host_id: "h1".into(),
                    host_name: "Office".into(),
                    addr: "10.0.0.5:17580".into(),
                    security_pin: Some("9988".into()),
                    host_identity_pubkey_hex: None,
                    ..Default::default()
                },
                updated_at_ms: 100,
                deleted_at_ms: Some(250),
            },
        );
        d1.self_hosted_relays.insert(
            "r1".into(),
            VaultSyncRelayItem {
                relay: SelfHostedRelayNode {
                    id: "r1".into(),
                    name: "Home Relay".into(),
                    ws_url: "wss://relay.example/ws".into(),
                    access_token: Some("secret-relay-tok".into()),
                    ..Default::default()
                },
                updated_at_ms: 100,
                deleted_at_ms: Some(300),
            },
        );

        let mut d2 = VaultSyncDocument::default();
        d2.bookmarks.insert(
            "h1".into(),
            VaultSyncBookmarkItem {
                bookmark: SavedHostBookmark {
                    host_id: "h1".into(),
                    host_name: "Office".into(),
                    addr: "10.0.0.5:17580".into(),
                    security_pin: Some("9988".into()),
                    host_identity_pubkey_hex: None,
                    ..Default::default()
                },
                updated_at_ms: 250,
                deleted_at_ms: None,
            },
        );
        d2.self_hosted_relays.insert(
            "r1".into(),
            VaultSyncRelayItem {
                relay: SelfHostedRelayNode {
                    id: "r1".into(),
                    name: "Home Relay".into(),
                    ws_url: "wss://relay.example/ws".into(),
                    access_token: Some("secret-relay-tok".into()),
                    ..Default::default()
                },
                updated_at_ms: 300,
                deleted_at_ms: None,
            },
        );

        let m12 = merge_vault_sync_documents(&d1, &d2);
        let m21 = merge_vault_sync_documents(&d2, &d1);
        assert_eq!(m12, m21, "CRDT merge MUST be commutative");
        assert!(m12.bookmarks["h1"].deleted_at_ms.is_some());
        assert!(
            m12.bookmarks["h1"].bookmark.security_pin.is_none(),
            "tombstoned bookmark security_pin MUST be scrubbed"
        );
        assert!(m12.self_hosted_relays["r1"].deleted_at_ms.is_some());
        assert!(
            m12.self_hosted_relays["r1"].relay.access_token.is_none(),
            "tombstoned relay access_token MUST be scrubbed"
        );

        // Policy + revision binding in sync vault AAD
        let dek = new_random_32();
        let sealed = seal_sync_vault(&dek, 1, SyncPolicy::HardwareOnly, 7, &m12, 5000).unwrap();
        assert!(open_sync_vault(&dek, SyncPolicy::PivOrPassphrase, &sealed).is_err());
        let mut tampered_rev = sealed.clone();
        tampered_rev.revision = 8;
        assert!(open_sync_vault(&dek, SyncPolicy::HardwareOnly, &tampered_rev).is_err());
        assert_eq!(
            open_sync_vault(&dek, SyncPolicy::HardwareOnly, &sealed).unwrap(),
            m12
        );

        // Base64 rejects mid-string padding
        assert!(decode_base64_standard("YQ==YQ==").is_err());
        assert_eq!(decode_base64_standard(&encode_base64_standard(b"hello")).unwrap(), b"hello");

        // Argon2id passphrase trimming consistency
        let kr = build_sync_keyring(
            1,
            SyncPolicy::PivOrPassphrase,
            &dek,
            &[],
            Some("  TrimPass#2026  "),
            1000,
        )
        .unwrap();
        assert_eq!(unwrap_sync_dek_with_passphrase("TrimPass#2026", &kr).unwrap(), dek);
        assert_eq!(unwrap_sync_dek_with_passphrase("  TrimPass#2026  ", &kr).unwrap(), dek);

        // Rotation fails if PivOrPassphrase had passphrase slot and new_passphrase_opt is None
        assert!(rotate_sync_dek_for_remaining_slots(&kr, &[], None, 2000).is_err());
        let mut max_kr = kr.clone();
        max_kr.keyring_version = u32::MAX;
        assert!(
            rotate_sync_dek_for_remaining_slots(&max_kr, &[], Some("AnotherPass#1"), 2000).is_err()
        );
    }

    #[cfg(feature = "piv")]
    #[test]
    fn two_plane_lww_and_crdt_tombstone_merge_work_and_forward_secrecy_rotates() {
        use crate::piv::{MockPivCard, generate_p256_keypair, select_piv_applet, verify_pin};

        // Plane A LWW merge
        let mut p_local = SyncPrefsV2Payload::default();
        set_pref_v2_field(&mut p_local, "theme", serde_json::json!("dark"), 200);
        set_pref_v2_field(&mut p_local, "lang", serde_json::json!("zh"), 100);

        let mut p_remote = SyncPrefsV2Payload::default();
        set_pref_v2_field(&mut p_remote, "theme", serde_json::json!("light"), 150);
        set_pref_v2_field(&mut p_remote, "lang", serde_json::json!("en"), 300);

        let p_merged = merge_prefs_v2(&p_local, &p_remote);
        assert_eq!(p_merged.fields["theme"].value, serde_json::json!("dark"));
        assert_eq!(p_merged.fields["lang"].value, serde_json::json!("en"));

        // Plane B CRDT tombstone merge
        let mut d_local = VaultSyncDocument::default();
        d_local.bookmarks.insert(
            "h1".into(),
            VaultSyncBookmarkItem {
                bookmark: SavedHostBookmark {
                    host_id: "h1".into(),
                    host_name: "Office".into(),
                    addr: "10.0.0.5:17580".into(),
                    security_pin: Some("9988".into()),
                    host_identity_pubkey_hex: None,
                    ..Default::default()
                },
                updated_at_ms: 100,
                deleted_at_ms: Some(100), // deleted locally at 100
            },
        );
        let mut d_remote = VaultSyncDocument::default();
        d_remote.bookmarks.insert(
            "h2".into(),
            VaultSyncBookmarkItem {
                bookmark: SavedHostBookmark {
                    host_id: "h2".into(),
                    host_name: "Home Mac".into(),
                    addr: "10.0.0.9:17580".into(),
                    security_pin: Some("1122".into()),
                    host_identity_pubkey_hex: None,
                    ..Default::default()
                },
                updated_at_ms: 200,
                deleted_at_ms: None,
            },
        );
        let d_merged = merge_vault_sync_documents(&d_local, &d_remote);
        assert_eq!(d_merged.bookmarks["h1"].deleted_at_ms, Some(100));
        assert!(d_merged.bookmarks["h1"].bookmark.security_pin.is_none());
        assert_eq!(d_merged.bookmarks["h2"].bookmark.host_name, "Home Mac");

        // Keyring piv_or_passphrase + rotation forward secrecy
        let mut card_primary = MockPivCard::new("Primary", "111222");
        select_piv_applet(&mut card_primary).unwrap();
        verify_pin(&mut card_primary, "111222", 2, false).unwrap();
        let km1 = generate_p256_keypair(&mut card_primary, PivSlot::Slot9D).unwrap();

        let mut card_backup = MockPivCard::new("Backup", "333444");
        select_piv_applet(&mut card_backup).unwrap();
        verify_pin(&mut card_backup, "333444", 2, false).unwrap();
        let km2 = generate_p256_keypair(&mut card_backup, PivSlot::Slot9D).unwrap();

        let dek1 = new_random_32();
        let keyring1 = build_sync_keyring(
            1,
            SyncPolicy::PivOrPassphrase,
            &dek1,
            &[
                ("piv_1".into(), PivSlot::Slot9D, km1),
                ("piv_2".into(), PivSlot::Slot9D, km2.clone()),
            ],
            Some("PhoneSyncPass#1"),
            1000,
        )
        .unwrap();

        // Reject empty key_id
        assert!(unwrap_sync_dek_with_piv(&mut card_primary, "", PivSlot::Slot9D, &keyring1).is_err());

        assert_eq!(
            unwrap_sync_dek_with_piv(&mut card_primary, "piv_1", PivSlot::Slot9D, &keyring1)
                .unwrap(),
            dek1
        );
        assert_eq!(
            unwrap_sync_dek_with_passphrase("PhoneSyncPass#1", &keyring1).unwrap(),
            dek1
        );

        let sealed_v1 = seal_sync_vault(
            &dek1,
            keyring1.keyring_version,
            keyring1.sync_policy,
            1,
            &d_merged,
            1000,
        )
        .unwrap();
        let reopened_v1 = open_sync_vault(&dek1, keyring1.sync_policy, &sealed_v1).unwrap();
        assert_eq!(reopened_v1, d_merged);

        // Revoke piv_1 -> rotate to dek2 for piv_2 only
        let (dek2, keyring2) = rotate_sync_dek_for_remaining_slots(
            &keyring1,
            &[("piv_2".into(), PivSlot::Slot9D, km2)],
            Some("PhoneSyncPass#1"),
            2000,
        )
        .unwrap();
        assert_ne!(dek1, dek2);
        assert!(
            unwrap_sync_dek_with_piv(&mut card_primary, "piv_1", PivSlot::Slot9D, &keyring2)
                .is_err()
        );
        assert_eq!(
            unwrap_sync_dek_with_piv(&mut card_backup, "piv_2", PivSlot::Slot9D, &keyring2)
                .unwrap(),
            dek2
        );
    }

    #[test]
    fn ssh_fallbacks_crdt_merge_scrubs_tombstones_and_roundtrips_sealed_vault() {
        let mut local = VaultSyncDocument::default();
        let cfg_a = DeviceSshFallbackConfig {
            device_id: "dev-a".into(),
            enabled: true,
            auto_fallback: false,
            host: "10.0.0.1".into(),
            port: 22,
            username: "root".into(),
            auth_kind: Default::default(),
            password: Some("leaked-pw-must-be-scrubbed".into()),
            private_key_pem: Some("secret-pem".into()),
            private_key_passphrase: Some("secret-pass".into()),
            host_key_fingerprint_sha256: None,
            startup_command: None,
            updated_at_ms: 500,
        };
        local.ssh_fallbacks.insert(
            "dev-a".into(),
            VaultSyncSshFallbackItem {
                config: cfg_a,
                updated_at_ms: 500,
                deleted_at_ms: Some(500),
            },
        );
        let cfg_b_local = DeviceSshFallbackConfig {
            device_id: "dev-b".into(),
            enabled: true,
            auto_fallback: false,
            host: "10.0.0.2".into(),
            port: 2222,
            username: "ops".into(),
            auth_kind: Default::default(),
            password: Some("pw-v1".into()),
            private_key_pem: None,
            private_key_passphrase: None,
            host_key_fingerprint_sha256: None,
            startup_command: None,
            updated_at_ms: 100,
        };
        local.ssh_fallbacks.insert(
            "dev-b".into(),
            VaultSyncSshFallbackItem {
                config: cfg_b_local,
                updated_at_ms: 100,
                deleted_at_ms: None,
            },
        );

        let mut remote = VaultSyncDocument::default();
        let cfg_b_remote = DeviceSshFallbackConfig {
            device_id: "dev-b".into(),
            enabled: true,
            auto_fallback: false,
            host: "10.0.0.2".into(),
            port: 2222,
            username: "admin".into(),
            auth_kind: Default::default(),
            password: Some("pw-v2".into()),
            private_key_pem: None,
            private_key_passphrase: None,
            host_key_fingerprint_sha256: None,
            startup_command: None,
            updated_at_ms: 250,
        };
        remote.ssh_fallbacks.insert(
            "dev-b".into(),
            VaultSyncSshFallbackItem {
                config: cfg_b_remote,
                updated_at_ms: 250,
                deleted_at_ms: None,
            },
        );

        let m1 = merge_vault_sync_documents(&local, &remote);
        let m2 = merge_vault_sync_documents(&remote, &local);
        assert_eq!(m1, m2, "merge must be strictly commutative");
        assert!(m1.ssh_fallbacks["dev-a"].deleted_at_ms.is_some());
        assert!(m1.ssh_fallbacks["dev-a"].config.password.is_none());
        assert!(m1.ssh_fallbacks["dev-a"].config.private_key_pem.is_none());
        assert!(m1.ssh_fallbacks["dev-a"].config.private_key_passphrase.is_none());
        assert_eq!(m1.ssh_fallbacks["dev-b"].config.password.as_deref(), Some("pw-v2"));
        assert_eq!(m1.ssh_fallbacks["dev-b"].config.username, "admin");

        let dek = new_random_32();
        let sealed = seal_sync_vault(&dek, 1, SyncPolicy::PivOrPassphrase, 1, &m1, 300).unwrap();
        assert!(!sealed.ciphertext_b64.contains("pw-v2"));
        let reopened = open_sync_vault(&dek, SyncPolicy::PivOrPassphrase, &sealed).unwrap();
        assert_eq!(reopened, m1);
    }

    #[test]
    fn open_sync_vault_compat_heals_legacy_rev_minus_one_vault() {
        let mut doc = VaultSyncDocument {
            schema_version: 1,
            updated_at_ms: 42_000,
            ..Default::default()
        };
        doc.ssh_fallbacks.insert(
            "dev-legacy".into(),
            VaultSyncSshFallbackItem {
                config: DeviceSshFallbackConfig {
                    device_id: "dev-legacy".into(),
                    enabled: true,
                    auto_fallback: true,
                    host: "192.168.1.50".into(),
                    port: 22,
                    username: "root".into(),
                    auth_kind: crate::ssh_fallback::SshFallbackAuthKind::PrivateKey,
                    password: None,
                    private_key_pem: Some(
                        concat!(
                            "-----BEGIN OPENSSH ",
                            "PRIVATE KEY-----\nabc\n-----END OPENSSH ",
                            "PRIVATE KEY-----"
                        )
                        .into(),
                    ),
                    private_key_passphrase: None,
                    host_key_fingerprint_sha256: None,
                    startup_command: None,
                    updated_at_ms: 42_000,
                },
                updated_at_ms: 42_000,
                deleted_at_ms: None,
            },
        );

        let dek = new_random_32();
        // Legacy client sealed with expected_rev = 0, server persisted and returned revision = 1
        let mut server_payload =
            seal_sync_vault(&dek, 1, SyncPolicy::PivOrPassphrase, 0, &doc, 42_000).unwrap();
        server_payload.revision = 1;

        // Strict open_sync_vault MUST still reject mismatched revision AAD
        assert_eq!(
            open_sync_vault(&dek, SyncPolicy::PivOrPassphrase, &server_payload).unwrap_err(),
            "sync vault AEAD decryption failed"
        );

        // Compat helper heals rev - 1 and returns healed = true + exact document
        let (opened, healed) =
            open_sync_vault_compat(&dek, SyncPolicy::PivOrPassphrase, &server_payload).unwrap();
        assert!(healed);
        assert_eq!(opened, doc);

        // Canonical vault (sealed at rev = 2, server returns rev = 2) opens with healed = false
        let canonical =
            seal_sync_vault(&dek, 1, SyncPolicy::PivOrPassphrase, 2, &doc, 43_000).unwrap();
        let (opened_canon, healed_canon) =
            open_sync_vault_compat(&dek, SyncPolicy::PivOrPassphrase, &canonical).unwrap();
        assert!(!healed_canon);
        assert_eq!(opened_canon, doc);
    }

    #[test]
    fn open_sync_vault_compat_rejects_wrong_dek_tampered_ct_and_rev_plus_two() {
        let mut doc = VaultSyncDocument {
            schema_version: 1,
            updated_at_ms: 9_999,
            ..Default::default()
        };
        doc.bookmarks.insert(
            "host-1".into(),
            VaultSyncBookmarkItem {
                bookmark: SavedHostBookmark {
                    host_id: "host-1".into(),
                    host_name: "Lab".into(),
                    addr: "10.0.0.8:17580".into(),
                    security_pin: Some("1234".into()),
                    host_identity_pubkey_hex: None,
                    ..Default::default()
                },
                updated_at_ms: 9_999,
                deleted_at_ms: None,
            },
        );

        let dek = new_random_32();
        let wrong_dek = new_random_32();
        let sealed =
            seal_sync_vault(&dek, 1, SyncPolicy::PivOrPassphrase, 5, &doc, 9_999).unwrap();

        // Wrong DEK must fail
        assert!(open_sync_vault_compat(&wrong_dek, SyncPolicy::PivOrPassphrase, &sealed).is_err());

        // Wrong policy must fail
        assert!(open_sync_vault_compat(&dek, SyncPolicy::HardwareOnly, &sealed).is_err());

        // Tampered ciphertext (even with recomputed SHA-256) must fail AEAD
        let mut raw = decode_base64_standard(&sealed.ciphertext_b64).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x5A;
        let mut tampered_ct = sealed.clone();
        tampered_ct.ciphertext_b64 = encode_base64_standard(&raw);
        tampered_ct.payload_sha256 = sha256_hex_bytes(&raw);
        assert!(open_sync_vault_compat(&dek, SyncPolicy::PivOrPassphrase, &tampered_ct).is_err());

        // rev + 2 tampering must fail (only rev and legacy rev - 1 are accepted)
        let mut tampered_rev = sealed.clone();
        tampered_rev.revision = 7;
        assert!(open_sync_vault_compat(&dek, SyncPolicy::PivOrPassphrase, &tampered_rev).is_err());

        // rev - 1 tampering (server returning lower revision than sealed) must fail
        let mut downgraded_rev = sealed;
        downgraded_rev.revision = 4;
        assert!(open_sync_vault_compat(&dek, SyncPolicy::PivOrPassphrase, &downgraded_rev).is_err());
    }
}
