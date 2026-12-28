//! Device-bound session key persistence and RFC 9449 DPoP proof generation for `kuku-remote`.
//!
//! Protects persisted `cloud_session.json` Bearer credentials against cross-machine theft
//! while honoring:
//! - USB Portable Mode (`PortableReadOnlyRam` uses ephemeral in-memory keys with zero host trace);
//! - Windows Pre-Login `NT AUTHORITY\SYSTEM` Service (`KuKuRemoteService`) & Tauri/Lite shared data dir;
//! - Split OTA (`Track-1 UIBundle` vs `Track-2 CorePatch`) by anchoring build metadata strictly to
//!   [`kuku_proto::native_build_version`].

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::{Signer, SigningKey};
use kuku_proto::{
    HEADER_DEVICE_FP, HEADER_SESSION_BIND, HEADER_SESSION_DPOP, SessionKeyAlg,
    SessionKeyBindEnvelope,
    base64url_encode_nopad, canonical_session_bind_challenge_input, compute_release_build_tag_hex,
    compute_session_jkt, estimated_server_now_ms, hex_decode_vec, hex_encode, native_build_version,
    sign_ed25519_dpop,
};
use rand::RngCore;

pub const SESSION_POP_KEY_FILENAME: &str = "session_pop.key";
pub const SESSION_POP_JKT_FILENAME: &str = "session_pop.jkt";
pub const SESSION_HW_ATTEST_FILENAME: &str = "session_hw_attest.json";

#[derive(Debug, Clone, serde::Deserialize)]
struct StoredHwKeyAttest {
    #[serde(default)]
    jkt: String,
    #[serde(default)]
    certs_b64: Vec<String>,
}

#[derive(Clone)]
struct CachedSessionKey {
    seed: [u8; 32],
    pubkey_bytes: [u8; 32],
    jkt: String,
    source_dir: Option<PathBuf>,
}

static ACTIVE_SESSION_KEY: OnceLock<RwLock<Option<CachedSessionKey>>> = OnceLock::new();
static JTI_COUNTER: AtomicU64 = AtomicU64::new(1);

fn session_key_cell() -> &'static RwLock<Option<CachedSessionKey>> {
    ACTIVE_SESSION_KEY.get_or_init(|| RwLock::new(None))
}

fn generate_random_seed() -> [u8; 32] {
    let mut seed = [0u8; 32];
    rand::rng().fill_bytes(&mut seed);
    seed
}

fn build_cached_from_seed(seed: [u8; 32], source_dir: Option<PathBuf>) -> CachedSessionKey {
    let sk = SigningKey::from_bytes(&seed);
    let pubkey_bytes = sk.verifying_key().to_bytes();
    let jkt = compute_session_jkt(SessionKeyAlg::EdDsa, &pubkey_bytes);
    CachedSessionKey {
        seed,
        pubkey_bytes,
        jkt,
        source_dir,
    }
}

fn load_seed_from_file(path: &Path) -> Option<[u8; 32]> {
    let raw = fs::read_to_string(path).ok()?;
    let decoded = hex_decode_vec(raw.trim()).ok()?;
    if decoded.len() != 32 {
        return None;
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&decoded);
    Some(seed)
}

fn write_seed_atomic(path: &Path, seed: &[u8; 32]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("key.tmp");
    let hex = hex_encode(seed);
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(hex.as_bytes())?;
        f.flush()?;
        let _ = f.sync_all();
    }
    if let Err(rename_err) = fs::rename(&tmp, path) {
        // Fallback for FAT32/exFAT USB drives where rename over existing target may fail
        let _ = fs::remove_file(path);
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(&tmp);
            return Err(rename_err);
        }
    }
    Ok(())
}

/// Loads or lazily initializes the device-bound Ed25519 session key for `data_dir` (defaulting to
/// [`crate::portable::resolve_remote_data_dir`] when `None`).
///
/// In `PortableReadOnlyRam` mode, generates an in-memory ephemeral key without touching disk or
/// host OS credential stores (`docs/22` zero-host-trace invariant).
fn ensure_session_key(explicit_dir: Option<&Path>) -> CachedSessionKey {
    let read_only_ram = explicit_dir.is_none() && crate::portable::is_read_only_portable();
    let target_dir = if read_only_ram {
        None
    } else {
        Some(
            explicit_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(crate::portable::resolve_remote_data_dir),
        )
    };

    if let Ok(guard) = session_key_cell().read()
        && let Some(ref cached) = *guard
        && cached.source_dir == target_dir
    {
        return cached.clone();
    }

    let fresh = if let Some(ref dir) = target_dir {
        let key_path = dir.join(SESSION_POP_KEY_FILENAME);
        let seed = if let Some(existing) = load_seed_from_file(&key_path) {
            existing
        } else {
            let fresh_seed = generate_random_seed();
            let _ = write_seed_atomic(&key_path, &fresh_seed);
            // Re-read in case a sibling process (e.g. Tauri vs Lite or KuKuRemoteService) won the race
            load_seed_from_file(&key_path).unwrap_or(fresh_seed)
        };
        let cached = build_cached_from_seed(seed, Some(dir.clone()));
        sync_jkt_sidecar_file(dir, &cached.jkt);
        cached
    } else {
        build_cached_from_seed(generate_random_seed(), None)
    };

    if let Ok(mut guard) = session_key_cell().write() {
        if let Some(ref existing) = *guard
            && existing.source_dir == target_dir
        {
            return existing.clone();
        }
        *guard = Some(fresh.clone());
    }
    fresh
}

fn sync_jkt_sidecar_file(dir: &Path, jkt: &str) {
    let jkt_path = dir.join(SESSION_POP_JKT_FILENAME);
    if fs::read_to_string(&jkt_path)
        .ok()
        .is_some_and(|existing| existing.trim() == jkt)
    {
        return;
    }
    let _ = fs::create_dir_all(dir);
    let tmp = dir.join(format!("{SESSION_POP_JKT_FILENAME}.tmp.{}", std::process::id()));
    if fs::write(&tmp, jkt.as_bytes()).is_ok() {
        let _ = fs::rename(&tmp, &jkt_path);
    }
    let _ = fs::remove_file(&tmp);
}

fn load_hw_key_certs_for_jkt(source_dir: Option<&PathBuf>, expected_jkt: &str) -> Vec<String> {
    let Some(dir) = source_dir else {
        return Vec::new();
    };
    let mut candidates = vec![
        dir.join(SESSION_HW_ATTEST_FILENAME),
        dir.join("files").join(SESSION_HW_ATTEST_FILENAME),
    ];
    if dir.file_name().is_some_and(|n| n == "files")
        && let Some(parent) = dir.parent()
    {
        candidates.push(parent.join(SESSION_HW_ATTEST_FILENAME));
    }
    for path in candidates {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<StoredHwKeyAttest>(&raw) else {
            continue;
        };
        if parsed.jkt.trim() != expected_jkt.trim() {
            continue;
        }
        let certs: Vec<String> = parsed
            .certs_b64
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .take(8)
            .collect();
        if !certs.is_empty() {
            return certs;
        }
    }
    Vec::new()
}

/// Returns the active device session key's 32-char `jkt` thumbprint.
pub fn current_device_session_jkt() -> String {
    ensure_session_key(None).jkt
}

/// 用户显式绑定设备时只展示公钥。只读便携模式没有跨重启固定的身份。
pub fn relay_device_public_key_hex() -> Option<String> {
    if crate::portable::is_read_only_portable() {
        return None;
    }
    let key = ensure_session_key(None);
    let persisted = load_seed_from_file(&key.source_dir?.join(SESSION_POP_KEY_FILENAME))?;
    (persisted == key.seed).then(|| hex_encode(&key.pubkey_bytes))
}

pub(crate) fn is_bound_relay_key(token: &str) -> bool {
    token.strip_prefix("krb_").is_some_and(|suffix| {
        suffix.len() == 64 && suffix.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

// 不持有原始访问密钥。每次真正发出请求时独立生成 nonce（包括代理重试）。
pub(crate) struct RelayProof {
    prefix: String,
    token_hash: String,
}

impl RelayProof {
    pub(crate) fn prepare(method: &str, endpoint: &str, token: &str) -> Result<Option<Self>, &'static str> {
        use sha2::{Digest, Sha256};
        if !is_bound_relay_key(token) {
            return Ok(None);
        }
        if crate::portable::is_read_only_portable() {
            return Err("bound relay needs a persistent device key");
        }
        let url = reqwest::Url::parse(endpoint).map_err(|_| "invalid private relay URL")?;
        if !matches!(url.scheme(), "https" | "wss")
            || !url.username().is_empty() || url.password().is_some() || url.fragment().is_some()
            || !matches!(method, "GET" | "POST")
            || !(url.path().starts_with("/v1/relay/") || url.path().starts_with("/v1/relay-http/")
                || url.path().starts_with("/v1/self-hosted/") || url.path() == "/v1/rendezvous/whoami")
        {
            return Err("bound relay requires a trusted HTTPS/WSS endpoint");
        }
        let mut host = url.host_str().ok_or("missing private relay host")?.to_ascii_lowercase();
        if let Some(port) = url.port() {
            host.push_str(&format!(":{port}"));
        }
        let trusted = crate::cloud::is_trusted_local_self_hosted_authority(&format!("wss://{host}"))
            || (url.port().is_none() && crate::cloud::is_trusted_local_self_hosted_authority(&format!("wss://{host}:443")));
        if !trusted {
            return Err("untrusted bound relay endpoint");
        }
        let query = without_relay_token(url.query().unwrap_or_default());
        Ok(Some(Self {
            prefix: format!("kuku-device-v1\n{method}\n{host}\n{}\n{query}", url.path()),
            token_hash: hex_encode(&Sha256::digest(token.as_bytes())),
        }))
    }

    fn sign(&self, key: &CachedSessionKey, seconds: u64, nonce: &str) -> String {
        let input = format!("{}\n{seconds}\n{nonce}\n{}", self.prefix, self.token_hash);
        let signature = SigningKey::from_bytes(&key.seed).sign(input.as_bytes());
        format!("{seconds}.{nonce}.{}", hex_encode(&signature.to_bytes()))
    }

    pub(crate) fn value(&self) -> String {
        let mut nonce = [0_u8; 16];
        rand::rng().fill_bytes(&mut nonce);
        self.sign(&ensure_session_key(None), crate::cloud::now_epoch_ms() / 1000, &hex_encode(&nonce))
    }
}

pub(crate) fn without_relay_token(query: &str) -> String {
    query.split('&')
        .filter(|pair| pair.split('=').next() != Some("token"))
        .collect::<Vec<_>>().join("&")
}

/// 不在请求构造器中复用已签过的证明；普通共享密钥/krd_ 请求不加证明。
pub(crate) fn attach_relay_key(
    request: reqwest::RequestBuilder, token: &str, proof: Option<&RelayProof>,
) -> reqwest::RequestBuilder {
    let req = request.header("x-kuku-relay-key", token);
    if let Some(proof) = proof {
        req.header("x-kuku-device-proof", proof.value())
    } else {
        req
    }
}

/// Generates a compact unique `jti` token without heap-heavy formatting.
fn next_dpop_jti() -> String {
    let seq = JTI_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut rnd = [0u8; 6];
    rand::rng().fill_bytes(&mut rnd);
    let mut raw = [0u8; 10];
    raw[..4].copy_from_slice(&(seq as u32).to_le_bytes());
    raw[4..].copy_from_slice(&rnd);
    base64url_encode_nopad(&raw)
}

/// Signs a single-use RFC 9449-style DPoP proof using the calibrated server timestamp.
pub fn build_http_dpop_token(
    method: &str,
    path: &str,
    access_token: Option<&str>,
) -> String {
    let key = ensure_session_key(None);
    let iat_ms = estimated_server_now_ms();
    let jti = next_dpop_jti();
    sign_ed25519_dpop(&key.seed, method, path, iat_ms, &jti, access_token)
}

/// Signs a rolling `/v1/signal` keepalive re-authentication DPoP proof bound to `nonce` (`jti`)
/// and `device_id`. Returns `None` if `nonce` is empty or invalid for `jti` wire encoding.
pub fn build_signal_reauth_dpop(
    nonce: &str,
    device_id: &str,
    access_token: Option<&str>,
) -> Option<String> {
    let clean_nonce = nonce.trim();
    let clean_dev = device_id.trim();
    if clean_nonce.is_empty()
        || clean_nonce.len() > 64
        || clean_dev.is_empty()
        || !clean_nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let key = ensure_session_key(None);
    let iat_ms = estimated_server_now_ms();
    let target = format!("/v1/signal/reauth/{clean_dev}");
    Some(sign_ed25519_dpop(
        &key.seed,
        "HEARTBEAT",
        &target,
        iat_ms,
        clean_nonce,
        access_token,
    ))
}

/// Builds the session key registration envelope attached on authentication, refresh, QR creation,
/// App-SSO start, headless enrollment, and `/v1/signal` handshake.
pub fn build_session_bind_envelope(
    device_id: &str,
    challenge_nonce: Option<&str>,
) -> SessionKeyBindEnvelope {
    let key = ensure_session_key(None);
    // Anchor strictly to `native_build_version()` (NEVER `app_display_version()`), so Track-1
    // UIBundle hot updates never alter native release provenance (`docs/25` §3.2).
    let native_ver = native_build_version();
    let os = std::env::consts::OS.to_owned();
    let arch = std::env::consts::ARCH.to_owned();

    let (c_nonce, c_sig) = if let Some(n) = challenge_nonce.map(str::trim).filter(|s| !s.is_empty())
    {
        let input = canonical_session_bind_challenge_input(n, device_id, &native_ver, &os, &arch);
        let sk = SigningKey::from_bytes(&key.seed);
        let sig = sk.sign(input.as_bytes());
        (Some(n.to_owned()), Some(base64url_encode_nopad(&sig.to_bytes())))
    } else {
        (None, None)
    };

    let release_key_opt = kuku_proto::native_release_key().or_else(|| {
        option_env!("KUKU_DERIVED_RELEASE_KEY")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    let build_tag_hex = release_key_opt.map(|derived_key| {
        compute_release_build_tag_hex(&derived_key, &native_ver, &os, &arch, &key.jkt)
    });

    let hw_key_certs_b64 = load_hw_key_certs_for_jkt(key.source_dir.as_ref(), &key.jkt);

    SessionKeyBindEnvelope {
        alg: SessionKeyAlg::EdDsa,
        pubkey_b64url: base64url_encode_nopad(&key.pubkey_bytes),
        jkt: key.jkt,
        native_ver,
        os,
        arch,
        challenge_nonce: c_nonce,
        challenge_sig_b64url: c_sig,
        hw_key_certs_b64,
        build_tag_hex,
        hw_fp: Some(crate::hw_fingerprint::current_machine_hw_fp()),
        hw_summary: Some(crate::hw_fingerprint::current_machine_hw_summary()),
    }
}

/// Returns `(X-KuKu-DPoP, optional X-KuKu-Session-Bind, optional X-KuKu-Device-Fp)` headers for
/// WebSocket upgrades targeting Official Cloud (`/v1/signal`) or Cloud-minted Relay tickets
/// (`/v1/relay/{sid}?...token=<b64>.<64hex>`).
///
/// Returns an empty list for LAN direct (`/krp`), P2P, and customer self-hosted `kuku-relay`
/// (`/v1/self-hosted/*` or `key=` access-key relays) so offline/self-hosted flows stay 100% untouched.
pub fn ws_upgrade_session_headers(path_with_query: &str) -> Vec<(&'static str, String)> {
    let trimmed = path_with_query.trim();
    let (clean_path, query_opt) = match trimmed.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (trimmed, None),
    };

    if clean_path == "/v1/signal" {
        let dpop = build_http_dpop_token("GET", "/v1/signal", None);
        let mut out = vec![(HEADER_SESSION_DPOP, dpop)];
        if let Ok(bind) = build_session_bind_envelope("", None).encode_compact() {
            out.push((HEADER_SESSION_BIND, bind));
        }
        out.push((
            HEADER_DEVICE_FP,
            crate::hw_fingerprint::current_machine_hw_fp(),
        ));
        return out;
    }

    if clean_path.starts_with("/v1/relay/")
        && let Some(q) = query_opt
        && has_cloud_minted_relay_ticket(q)
    {
        let dpop = build_http_dpop_token("GET", clean_path, None);
        return vec![(HEADER_SESSION_DPOP, dpop)];
    }

    Vec::new()
}

fn has_cloud_minted_relay_ticket(query: &str) -> bool {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "token"
            && let Some((b64_part, hex_part)) = v.split_once('.')
            && !b64_part.is_empty()
            && hex_part.len() == 64
            && hex_part.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_device_proof_signs_exact_route_and_preserves_query_encoding() {
        use sha2::{Digest, Sha256};
        let token = format!("krb_{}", "a".repeat(64));
        crate::cloud::register_trusted_self_hosted_ws_urls(["wss://proof-test.invalid:8443"]);
        let target = format!(
            "wss://Proof-Test.invalid:8443/v1/relay/test?role=controller&token={token}&name=A%20B&foo=1"
        );
        let proof = RelayProof::prepare("GET", &target, &token).unwrap().unwrap();
        let key = build_cached_from_seed([7; 32], None);
        let stamp = 1_798_000_000;
        let nonce = "12".repeat(16);
        let header = proof.sign(&key, stamp, &nonce);
        let signature = header.strip_prefix(&format!("{stamp}.{nonce}.")).unwrap();
        assert_eq!(signature.len(), 128);
        let sig = ed25519_dalek::Signature::from_slice(&hex_decode_vec(signature).unwrap()).unwrap();
        let input = format!(
            "kuku-device-v1\nGET\nproof-test.invalid:8443\n/v1/relay/test\nrole=controller&name=A%20B&foo=1\n{stamp}\n{nonce}\n{}",
            hex_encode(&Sha256::digest(token.as_bytes()))
        );
        let vk = ed25519_dalek::VerifyingKey::from_bytes(&key.pubkey_bytes).unwrap();
        vk.verify_strict(input.as_bytes(), &sig).unwrap();
        assert!(vk.verify_strict(input.replace("GET", "POST").as_bytes(), &sig).is_err());
        assert!(!header.contains(&token));
    }

    #[test]
    fn relay_device_proof_is_opt_in_and_rejects_untrusted_or_plaintext_hosts() {
        let bound = format!("krb_{}", "b".repeat(64));
        let legacy = format!("krd_{}", "b".repeat(64));
        let url = "https://proof-default.invalid/v1/self-hosted/punch";
        for key in [&legacy[..], "test-shared-key", "krb_short"] {
            assert!(RelayProof::prepare("POST", url, key).unwrap().is_none());
        }
        assert!(RelayProof::prepare("POST", "https://never-trusted.invalid/v1/self-hosted/punch", &bound).is_err());
        crate::cloud::register_trusted_self_hosted_ws_urls(["wss://proof-default.invalid:443"]);
        let proof = RelayProof::prepare("POST", url, &bound).unwrap().unwrap();
        assert_eq!(proof.prefix, "kuku-device-v1\nPOST\nproof-default.invalid\n/v1/self-hosted/punch\n");
        for endpoint in [
            "http://proof-default.invalid/v1/self-hosted/punch",
            "ws://proof-default.invalid/v1/relay/link",
            "https://proof-default.invalid/admin/api/status",
            "https://proof-default.invalid:444/v1/self-hosted/punch",
        ] {
            assert!(RelayProof::prepare("POST", endpoint, &bound).is_err());
        }
    }

    #[test]
    fn session_key_persists_across_reloads_in_temp_dir() {
        let tmp = std::env::temp_dir().join(format!("kuku-spop-test-{}", uuid::Uuid::new_v4()));
        let k1 = ensure_session_key(Some(&tmp));
        assert_eq!(k1.jkt.len(), 32);
        assert!(tmp.join(SESSION_POP_KEY_FILENAME).is_file());

        // Clear cache and reload from disk to verify persistence across restarts / SYSTEM handoff
        if let Ok(mut g) = session_key_cell().write() {
            *g = None;
        }
        let k2 = ensure_session_key(Some(&tmp));
        assert_eq!(k1.jkt, k2.jkt);
        assert_eq!(k1.pubkey_bytes, k2.pubkey_bytes);
        assert_eq!(
            fs::read_to_string(tmp.join(SESSION_POP_JKT_FILENAME))
                .unwrap()
                .trim(),
            k1.jkt
        );

        let matching_attest = serde_json::json!({
            "jkt": k1.jkt,
            "package_name": "com.kukuvm.remote.full",
            "certs_b64": ["CERT_A", "CERT_B"]
        });
        assert_eq!(
            load_hw_key_certs_for_jkt(Some(&tmp), "wrong_jkt"),
            Vec::<String>::new()
        );
        fs::write(
            tmp.join(SESSION_HW_ATTEST_FILENAME),
            serde_json::to_vec(&matching_attest).unwrap(),
        )
        .unwrap();
        assert_eq!(
            load_hw_key_certs_for_jkt(Some(&tmp), &k1.jkt),
            vec!["CERT_A".to_owned(), "CERT_B".to_owned()]
        );
        assert_eq!(
            load_hw_key_certs_for_jkt(Some(&tmp), "wrong_jkt"),
            Vec::<String>::new()
        );
        let _ = fs::remove_dir_all(&tmp);

        // Verify Android `files/` subdirectory fallback (context.dataDir vs context.filesDir)
        let tmp_sub = std::env::temp_dir().join(format!("kuku-spop-sub-{}", uuid::Uuid::new_v4()));
        let files_sub = tmp_sub.join("files");
        fs::create_dir_all(&files_sub).unwrap();
        let sub_attest = serde_json::json!({
            "jkt": k1.jkt,
            "package_name": "com.kukuvm.remote.full",
            "certs_b64": ["SUB_CERT_1", "SUB_CERT_2"]
        });
        fs::write(
            files_sub.join(SESSION_HW_ATTEST_FILENAME),
            serde_json::to_vec(&sub_attest).unwrap(),
        )
        .unwrap();
        assert_eq!(
            load_hw_key_certs_for_jkt(Some(&tmp_sub), &k1.jkt),
            vec!["SUB_CERT_1".to_owned(), "SUB_CERT_2".to_owned()]
        );
        let _ = fs::remove_dir_all(&tmp_sub);
    }

    #[test]
    fn ws_upgrade_headers_skip_lan_and_self_hosted_relay() {
        assert!(ws_upgrade_session_headers("/krp").is_empty());
        assert!(ws_upgrade_session_headers("/v1/self-hosted/signal?key=mysecretkey").is_empty());
        assert!(ws_upgrade_session_headers("/v1/relay/room1?role=host&key=mysecretkey").is_empty());

        let sig_hdrs = ws_upgrade_session_headers("/v1/signal");
        assert_eq!(sig_hdrs.len(), 3);

        let fake_hmac = "a".repeat(64);
        let relay_path = format!("/v1/relay/sid123?role=controller&token=eyJzaWQiOiIxIn0.{fake_hmac}");
        let relay_hdrs = ws_upgrade_session_headers(&relay_path);
        assert_eq!(relay_hdrs.len(), 1);
        assert_eq!(relay_hdrs[0].0, HEADER_SESSION_DPOP);
    }

    #[test]
    fn signal_reauth_dpop_signs_and_rejects_invalid_nonces() {
        assert!(build_signal_reauth_dpop("", "dev-1", None).is_none());
        assert!(build_signal_reauth_dpop("bad.dot.nonce", "dev-1", None).is_none());
        assert!(build_signal_reauth_dpop("valid_nonce_123", "", None).is_none());

        let tok = build_signal_reauth_dpop("1797420000000_aabbccddeeff_0123456789", "dev-1", Some("tok_abc"))
            .expect("valid signal reauth dpop");
        let parsed = kuku_proto::verify_ed25519_dpop(
            &tok,
            "HEARTBEAT",
            "/v1/signal/reauth/dev-1",
            Some("tok_abc"),
            kuku_proto::estimated_server_now_ms(),
            kuku_proto::DEFAULT_DPOP_MAX_SKEW_MS,
        )
        .expect("verify signal reauth dpop");
        assert_eq!(parsed.jti, "1797420000000_aabbccddeeff_0123456789");
    }
}
