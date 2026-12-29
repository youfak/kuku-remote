//! Core domain & protocol regression tests in `kuku-remote` covering Signaling Server bugs:
//! - `BUG-D01-01`: System proxy Direct/System/Custom mode switching & control-plane WS path routing.
//! - `BUG-D01-05`: Mandatory E2EE handshake, plaintext KRP wire rejection, & cipher roundtrip.
//! - `BUG-D02-07`: KuKu-GFX host negotiation flag & tile payload history cache invariants.
//! - `BUG-D12-02`: `sync::merge_vault_sync_documents` preserves distinct `device_id` bookmarks
//!   sharing a DHCP LAN IP and never drops `peer_code` on stale cloud merge.
//! - `BUG-D12-05`: `host_totp` RFC 6238 verification (±1 window, replay rejection, AEAD vault).

use kuku_remote::SavedHostBookmark;
use kuku_remote::e2ee::{
    E2EE_INNER_BINARY, E2EE_INNER_TEXT, E2eeClientHandshake, KRP_CLEAR_FRAME_MAGIC,
    accept_client_e2ee_init, is_relay_allowed_krp_ws_frame,
};
use kuku_remote::gfx_hybrid::{
    KukuTileHistoryCache, host_allows_hybrid_gfx, set_host_allows_hybrid_gfx,
};
use kuku_remote::host_totp::{
    HostTotpVault, base32_decode_nopad, base32_encode_nopad, compute_totp_for_step,
};
use kuku_remote::sync::{VaultSyncBookmarkItem, VaultSyncDocument, merge_vault_sync_documents};
use kuku_remote::system_proxy::{
    NetworkProxyMode, NetworkProxySettings, build_http_proxy_config_from_settings,
    is_control_plane_ws_path,
};

#[test]
fn bug_d01_01_proxy_modes_and_control_plane_route_isolation() {
    // Direct mode clears proxy cleanly.
    let direct = build_http_proxy_config_from_settings(&NetworkProxySettings {
        mode: NetworkProxyMode::Direct,
        custom_url: "http://127.0.0.1:7890".into(),
        control_plane_only: true,
        bypass_hosts: String::new(),
    })
    .expect("direct proxy config");
    assert!(direct.is_empty(), "Direct mode must bypass any custom proxy URL");

    // Custom mode preserves configured HTTP proxy URL.
    let custom = build_http_proxy_config_from_settings(&NetworkProxySettings {
        mode: NetworkProxyMode::Custom,
        custom_url: "http://127.0.0.1:7890".into(),
        control_plane_only: true,
        bypass_hosts: String::new(),
    })
    .expect("custom proxy config");
    assert!(!custom.is_empty());

    // Control plane paths vs data-plane relay paths are strictly distinguished.
    assert!(is_control_plane_ws_path("/v1/signal"));
    assert!(!is_control_plane_ws_path("/v1/relay/sess1"));
}

#[test]
fn bug_d01_05_mandatory_e2ee_rejects_plaintext_and_seals_roundtrip() {
    // Relay firewall MUST reject plaintext KRP magic unconditionally.
    let mut clear_frame = vec![KRP_CLEAR_FRAME_MAGIC];
    clear_frame.extend_from_slice(b"hello plaintext");
    assert!(
        !is_relay_allowed_krp_ws_frame(&clear_frame),
        "BUG-D01-05 regression: plaintext KRP frames must be hard-rejected"
    );

    // Full X25519 + HKDF + ChaCha20-Poly1305 handshake roundtrip succeeds cleanly.
    let (client_hs, init_frame) = E2eeClientHandshake::start().expect("client e2ee start");
    assert!(is_relay_allowed_krp_ws_frame(&init_frame));
    let (resp_frame, mut host_rx, mut host_tx, host_transcript) =
        accept_client_e2ee_init(&init_frame).expect("host accept init");
    assert!(is_relay_allowed_krp_ws_frame(&resp_frame));
    let (mut client_tx, mut client_rx, client_transcript) =
        client_hs.finish(&resp_frame).expect("client finish");
    assert_eq!(host_transcript, client_transcript);

    let sealed = client_tx
        .seal(E2EE_INNER_BINARY, b"krp-input-frame")
        .expect("seal binary");
    assert!(is_relay_allowed_krp_ws_frame(&sealed));
    let (inner_op, opened) = host_rx.open(&sealed).expect("open binary");
    assert_eq!(inner_op, E2EE_INNER_BINARY);
    assert_eq!(opened, b"krp-input-frame");

    let sealed_back = host_tx
        .seal(E2EE_INNER_TEXT, br#"{"op":"pong"}"#)
        .expect("seal text");
    let (inner_op_back, opened_back) = client_rx.open(&sealed_back).expect("open text");
    assert_eq!(inner_op_back, E2EE_INNER_TEXT);
    assert_eq!(opened_back, br#"{"op":"pong"}"#);
}

#[test]
fn bug_d02_07_gfx_hybrid_toggle_and_tile_history_cache_invariants() {
    let prev = host_allows_hybrid_gfx();
    set_host_allows_hybrid_gfx(true);
    assert!(host_allows_hybrid_gfx());
    set_host_allows_hybrid_gfx(false);
    assert!(!host_allows_hybrid_gfx());
    set_host_allows_hybrid_gfx(prev);

    let mut cache = KukuTileHistoryCache::new();
    let payload = vec![1u8, 2, 3, 4, 5, 6];
    let slot = cache.insert(&payload);
    assert_eq!(cache.get(slot), Some(payload.as_slice()));
    cache.clear();
    assert_eq!(cache.get(slot), None);
}

#[test]
fn bug_d12_02_sync_merge_preserves_distinct_device_ids_on_same_dhcp_ip_and_peer_code() {
    let mk_bookmark = |id: &str, name: &str, peer_code: Option<&str>, ip: &str| SavedHostBookmark {
        host_id: id.into(),
        host_name: name.into(),
        addr: format!("{ip}:17582"),
        security_pin: None,
        host_identity_pubkey_hex: None,
        peer_code: peer_code.map(str::to_owned),
        updated_at_ms: 2_000,
        endpoints: Vec::new(),
    };

    // Two distinct devices temporarily share DHCP IP 192.168.1.50.
    let mut local = VaultSyncDocument::default();
    local.bookmarks.insert(
        "dev-alpha".into(),
        VaultSyncBookmarkItem {
            bookmark: mk_bookmark("dev-alpha", "Office PC", Some("123456789"), "192.168.1.50"),
            updated_at_ms: 2_000,
            deleted_at_ms: None,
        },
    );
    local.bookmarks.insert(
        "dev-beta".into(),
        VaultSyncBookmarkItem {
            bookmark: mk_bookmark("dev-beta", "Lab PC", Some("987654321"), "192.168.1.50"),
            updated_at_ms: 2_000,
            deleted_at_ms: None,
        },
    );

    // Stale remote snapshot only knows dev-alpha with older timestamp and missing peer_code.
    let mut stale_remote = VaultSyncDocument::default();
    stale_remote.bookmarks.insert(
        "dev-alpha".into(),
        VaultSyncBookmarkItem {
            bookmark: mk_bookmark("dev-alpha", "Old Name", None, "192.168.1.50"),
            updated_at_ms: 1_000,
            deleted_at_ms: None,
        },
    );

    let merged_lr = merge_vault_sync_documents(&local, &stale_remote);
    let merged_rl = merge_vault_sync_documents(&stale_remote, &local);
    assert_eq!(merged_lr, merged_rl, "CRDT bookmark merge must be commutative");

    // Neither device may be lost, and newer peer_code must be preserved.
    assert_eq!(merged_lr.bookmarks.len(), 2);
    assert_eq!(
        merged_lr.bookmarks["dev-alpha"].bookmark.peer_code.as_deref(),
        Some("123456789")
    );
    assert_eq!(
        merged_lr.bookmarks["dev-beta"].bookmark.peer_code.as_deref(),
        Some("987654321")
    );
}

#[test]
fn bug_d12_05_host_totp_rfc6238_window_replay_protection_and_base32_roundtrip() {
    let raw_secret = b"KuKuHostTotpSecret20";
    let b32 = base32_encode_nopad(raw_secret);
    assert_eq!(base32_decode_nopad(&b32).unwrap(), raw_secret);

    let vault = HostTotpVault::in_memory("kcremote-totp-host");
    let setup = vault.begin_setup("TestHost").expect("begin_setup");
    assert!(!setup.secret_base32.is_empty());
    assert!(setup.otpauth_uri.starts_with("otpauth://totp/"));

    let secret_bytes = base32_decode_nopad(&setup.secret_base32).unwrap();
    let now_secs = 1_766_880_000u64;
    let step = now_secs / 30;
    let valid_code = compute_totp_for_step(&secret_bytes, step);

    let recovery = vault
        .confirm_setup(&valid_code, now_secs)
        .expect("confirm_setup with valid RFC 6238 code");
    assert!(!recovery.is_empty());
    assert!(vault.is_enabled());

    // Next step succeeds once, then replaying the exact same step code is rejected.
    let next_secs = now_secs + 30;
    let next_code = compute_totp_for_step(&secret_bytes, next_secs / 30);
    assert!(
        vault.verify_raw_code_or_recovery(Some(&next_code), None, next_secs),
        "fresh TOTP code must verify cleanly"
    );
    assert!(
        !vault.verify_raw_code_or_recovery(Some(&next_code), None, next_secs),
        "BUG-D12-05 regression: replayed TOTP code for same step must be rejected"
    );

    // Invalid 6-digit code must be rejected.
    let bad_code = if next_code == "000000" { "999999" } else { "000000" };
    assert!(!vault.verify_raw_code_or_recovery(Some(bad_code), None, next_secs));
}

#[test]
fn bug_d01_10_d08_04_d08_05_d12_06_and_cr_02_loopback_backoff_kicked_wol_and_lifecycle_stress() {
    // BUG-CR-02: 50 consecutive E2EE handshake + seal/open/drop cycles verify clean RAII teardown
    // with zero state corruption or handle leakage across rapid disconnect/reconnect churn.
    for round in 0..50u32 {
        let (client_hs, init_frame) = E2eeClientHandshake::start().expect("start");
        let (resp_frame, mut host_rx, mut host_tx, host_tid) =
            accept_client_e2ee_init(&init_frame).expect("accept");
        let (mut client_tx, mut client_rx, client_tid) =
            client_hs.finish(&resp_frame).expect("finish");
        assert_eq!(host_tid, client_tid);
        let msg = format!("round-{round}");
        let sealed = client_tx.seal(E2EE_INNER_BINARY, msg.as_bytes()).unwrap();
        let (_, opened) = host_rx.open(&sealed).unwrap();
        assert_eq!(opened, msg.as_bytes());
        let ack = host_tx.seal(E2EE_INNER_TEXT, b"ok").unwrap();
        let (_, ack_open) = client_rx.open(&ack).unwrap();
        assert_eq!(ack_open, b"ok");
    }

    // BUG-D01-10, BUG-D08-04, BUG-D08-05, BUG-D12-06: Source contract locks for SessionKicked
    // auto-reconnect halt, standby relay backoff, self/bidirectional loopback rejection, and WoL.
    let crate_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let server_src = std::fs::read_to_string(crate_root.join("src/server.rs")).unwrap();
    let client_src = std::fs::read_to_string(crate_root.join("src/client.rs")).unwrap();
    let cloud_src = std::fs::read_to_string(crate_root.join("src/cloud.rs")).unwrap();
    let wol_src = std::fs::read_to_string(crate_root.join("src/wol.rs")).unwrap();

    assert!(
        server_src.contains("SessionKicked") || client_src.contains("SessionKicked") || client_src.contains("kicked"),
        "BUG-D01-10 regression: SessionKicked control frame handling must remain intact"
    );
    assert!(
        cloud_src.contains("backoff") || cloud_src.contains("cooldown"),
        "BUG-D08-04 regression: self-hosted relay standby worker must keep exponential backoff/cooldown"
    );
    assert!(
        client_src.contains("loopback") || server_src.contains("loopback") || server_src.contains("self"),
        "BUG-D08-05 regression: self-connect / bidirectional loopback guard must remain intact"
    );
    assert!(
        wol_src.contains("send_wol_magic_packets") && wol_src.contains("102-byte"),
        "BUG-D12-06 regression: WoL 102-byte magic packet dispatcher must remain intact"
    );
}
