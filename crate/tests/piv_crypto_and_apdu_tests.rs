//! Tier-0 Security Tests (Gap #2): Client-side software PIV keyslot/container cryptography
//! (`KKV1` `vault.enc`, `KKPB1` bootstrap envelope, P-256 ECDH wrap, Argon2id wrap, 8 MiB zlib
//! bomb rejection) AND ISO 7816-4 PIV APDU state machine with an in-memory `MockPivCard`
//! (`SW1=61` chunk reassembly, `SW1=6C` exact-Le retry, command chaining, 64-chunk/64KiB caps,
//! `PivTxGuard` cleanup on error, `63 Cx` / `69 83` PIN anti-lockout guard, and corporate slot
//! `9A/9D -> 82/83 -> 84/85` fallback).

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use kuku_remote::piv::apdu::{
    PivCardTransport, PivSlot, PivSlotPair, SlotOccupancy, build_compact_kuku_x509_cert,
    encode_tlv, find_enrolled_kuku_slot, inspect_slot_occupancy, probe_pin_retries,
    select_available_piv_slot_pair, transmit_apdu_chained, verify_pin,
};
use kuku_remote::piv::{
    MAX_BOOTSTRAP_BYTES, PivBootstrapSecretPayload, PortableVaultPayload, VAULT_MAGIC,
    build_passphrase_keyslot, open_portable_vault_with_vmk, parse_portable_vault_header,
    seal_piv_bootstrap_envelope, seal_portable_vault_bytes, unwrap_32_key_argon2id,
    wrap_32_hex_key_piv_p256, wrap_32_key_argon2id,
};

const MAX_DECOMPRESSED_VAULT_BYTES: usize = 8 * 1024 * 1024;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::SystemRandom;

// ============================================================================
// Part 1: `piv_software.rs` Cryptography & Container Security Boundaries
// ============================================================================

#[test]
fn argon2id_key_wrap_roundtrip_and_tamper_aad_rejection() {
    let dek = [0x42u8; 32];
    let ctx = "kuku-sync-dek-v1|usr_1";

    // Passphrase shorter than 6 characters MUST be rejected.
    assert!(wrap_32_key_argon2id("12345", ctx, &dek).is_err());

    let (m_kib, t, p, salt_hex, wrapped) =
        wrap_32_key_argon2id("CorrectHorseBattery!", ctx, &dek).expect("wrap argon2id");
    assert!(wrapped.starts_with("enc:v1:"));

    let recovered = unwrap_32_key_argon2id(
        "CorrectHorseBattery!",
        ctx,
        &salt_hex,
        m_kib,
        t,
        p,
        &wrapped,
    )
    .expect("unwrap argon2id");
    assert_eq!(recovered, dek);

    // Wrong passphrase fails.
    assert!(
        unwrap_32_key_argon2id("WrongPassphrase!", ctx, &salt_hex, m_kib, t, p, &wrapped).is_err()
    );
    // Wrong AAD / context_info fails.
    assert!(
        unwrap_32_key_argon2id(
            "CorrectHorseBattery!",
            "kuku-sync-dek-v1|usr_2",
            &salt_hex,
            m_kib,
            t,
            p,
            &wrapped,
        )
        .is_err()
    );
    // Flipping last hex char of Poly1305 tag fails.
    let mut tampered = wrapped.clone();
    let replacement = if tampered.ends_with('a') { 'b' } else { 'a' };
    tampered.pop();
    tampered.push(replacement);
    assert!(
        unwrap_32_key_argon2id(
            "CorrectHorseBattery!",
            ctx,
            &salt_hex,
            m_kib,
            t,
            p,
            &tampered,
        )
        .is_err()
    );
}

#[test]
fn piv_p256_ecdh_wrap_roundtrip_and_invalid_pubkey_rejection() {
    let dek = [0x99u8; 32];
    let ctx = "kuku-piv-dek-v1|pivk_test";

    // Reject wrong length and compressed (0x02) point.
    assert!(wrap_32_hex_key_piv_p256(&[0x04; 32], ctx, &dek).is_err());
    let mut compressed = [0x02u8; 65];
    compressed[0] = 0x02;
    assert!(wrap_32_hex_key_piv_p256(&compressed, ctx, &dek).is_err());

    // Generate a real P-256 keypair and verify ECDH unwrap recovers exact DEK.
    let rng = SystemRandom::new();
    let km_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
    let km_pub = km_priv.compute_public_key().unwrap();

    let (epk_pub_hex, wrapped) =
        wrap_32_hex_key_piv_p256(km_pub.as_ref(), ctx, &dek).expect("wrap p256");
    let epk_pub_bytes = kuku_proto::hex_decode_vec(&epk_pub_hex).unwrap();

    struct Len32;
    impl KeyType for Len32 {
        fn len(&self) -> usize {
            32
        }
    }

    let kek = agree_ephemeral(
        km_priv,
        &UnparsedPublicKey::new(&ECDH_P256, &epk_pub_bytes),
        |shared| {
            let prk = Salt::new(HKDF_SHA256, &epk_pub_bytes).extract(shared);
            let mut out = [0u8; 32];
            prk.expand(&[ctx.as_bytes()], Len32)
                .unwrap()
                .fill(&mut out)
                .unwrap();
            out
        },
    )
    .unwrap();

    let rest = wrapped.strip_prefix("enc:v1:").unwrap();
    let (nonce_hex, ct_hex) = rest.split_once(':').unwrap();
    let nonce: [u8; 12] = kuku_proto::hex_decode_vec(nonce_hex)
        .unwrap()
        .try_into()
        .unwrap();
    let mut ct = kuku_proto::hex_decode_vec(ct_hex).unwrap();
    let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &kek).unwrap());
    let plain = key
        .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(ctx.as_bytes()), &mut ct)
        .expect("ECDH unwrap must succeed");
    assert_eq!(plain, &dek);
}

#[test]
fn kkv1_portable_vault_roundtrip_aad_tamper_and_8mib_zlib_bomb_rejection() {
    let vmk = [0x77u8; 32];
    let slot = build_passphrase_keyslot("slot-1", "VaultPass#99", "kuku-vmk", &vmk).unwrap();
    let payload = PortableVaultPayload {
        cloud_base_url: Some("https://api.kukuvm.com".into()),
        sync_revision: 42,
        updated_at_ms: 1_700_000_000_000,
        ..Default::default()
    };

    let sealed = seal_portable_vault_bytes("vault-1", 7, vec![slot], &vmk, &payload).unwrap();
    let (hdr, body_start) = parse_portable_vault_header(&sealed).unwrap();
    assert_eq!(hdr.vault_id, "vault-1");
    assert_eq!(hdr.revision, 7);
    assert_eq!(hdr.keyslots.len(), 1);

    let opened = open_portable_vault_with_vmk(&vmk, &sealed, body_start).unwrap();
    assert_eq!(opened.cloud_base_url.as_deref(), Some("https://api.kukuvm.com"));
    assert_eq!(opened.sync_revision, 42);

    // Wrong magic and truncated header rejected.
    assert!(parse_portable_vault_header(b"BAD1\x02\x00\x00\x00{}").is_err());
    assert!(parse_portable_vault_header(b"KKV1\xff\x00\x00\x00{}").is_err());

    // Tampering with header bytes (covered by AEAD AAD) MUST fail authentication!
    let mut tampered_hdr = sealed.clone();
    // Flip a byte inside header JSON (revision digit or vault_id char) while keeping valid JSON length.
    let pos = tampered_hdr
        .windows(7)
        .position(|w| w == b"vault-1")
        .expect("vault-1 in header");
    tampered_hdr[pos + 6] = b'2';
    let (tampered_parsed, t_start) = parse_portable_vault_header(&tampered_hdr).unwrap();
    assert_eq!(tampered_parsed.vault_id, "vault-2");
    assert!(
        open_portable_vault_with_vmk(&vmk, &tampered_hdr, t_start).is_err(),
        "mutating header bytes covered by AEAD AAD must fail authentication"
    );

    // Zlib bomb: compress 9 MiB of zeros (compresses to ~9 KiB) and seal with valid VMK.
    // Opening MUST reject exceeding MAX_DECOMPRESSED_VAULT_BYTES (8 MiB) instead of OOMing.
    let bomb_plain = vec![b' '; MAX_DECOMPRESSED_VAULT_BYTES + 4096];
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&bomb_plain).unwrap();
    let bomb_compressed = enc.finish().unwrap();
    assert!(bomb_compressed.len() < 32_768, "bomb should compress tightly");

    let fake_hdr = br#"{"vault_id":"bomb","revision":1,"cipher":"chacha20-poly1305","keyslots":[]}"#;
    let mut prefix = Vec::new();
    prefix.extend_from_slice(VAULT_MAGIC);
    prefix.extend_from_slice(&(fake_hdr.len() as u32).to_le_bytes());
    prefix.extend_from_slice(fake_hdr);

    let nonce_bytes = [0x33u8; 12];
    let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &vmk).unwrap());
    let mut ct = bomb_compressed;
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::from(prefix.as_slice()),
        &mut ct,
    )
    .unwrap();
    let mut bomb_raw = prefix.clone();
    bomb_raw.extend_from_slice(&nonce_bytes);
    bomb_raw.extend_from_slice(&ct);

    let (_, bomb_body_start) = parse_portable_vault_header(&bomb_raw).unwrap();
    let bomb_err = open_portable_vault_with_vmk(&vmk, &bomb_raw, bomb_body_start)
        .expect_err("9 MiB zlib bomb must be rejected");
    assert!(
        bomb_err.contains("8 MiB"),
        "expected 8 MiB safety cap error, got: {bomb_err}"
    );
}

#[test]
fn kkpb1_bootstrap_envelope_respects_hardware_1536_byte_cap_and_validates_inputs() {
    let rng = SystemRandom::new();
    let km_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
    let km_pub = km_priv.compute_public_key().unwrap();

    let secret = PivBootstrapSecretPayload {
        cloud_base_url: "https://api.kukuvm.com".into(),
        fallback_cloud_urls: vec!["https://cloud2.kukuvm.com".into()],
        fallback_relay_ws_urls: vec!["wss://relay1.kukuvm.com/v1/relay".into()],
        sync_root_hint: "vault-root-1".into(),
        updated_at_ms: 1_700_000_000_000,
    };

    // Empty key_id rejected.
    assert!(seal_piv_bootstrap_envelope("  ", PivSlot::Slot9D, km_pub.as_ref(), &secret).is_err());

    let env_bytes =
        seal_piv_bootstrap_envelope("pivk_abc", PivSlot::Slot9D, km_pub.as_ref(), &secret)
            .expect("valid bootstrap envelope");
    assert!(env_bytes.len() <= MAX_BOOTSTRAP_BYTES);
    let parsed: serde_json::Value = serde_json::from_slice(&env_bytes).unwrap();
    assert_eq!(parsed["magic"], "KKPB1");
    assert_eq!(parsed["key_id"], "pivk_abc");
    assert_eq!(parsed["km_slot"], "9D");

    // Oversized payload exceeding 1536-byte hardware cap MUST fail cleanly.
    let huge_secret = PivBootstrapSecretPayload {
        cloud_base_url: "https://api.kukuvm.com".into(),
        fallback_cloud_urls: (0..40)
            .map(|i| format!("https://fallback-cloud-{i:02}.example.kukuvm.com/api"))
            .collect(),
        fallback_relay_ws_urls: Vec::new(),
        sync_root_hint: "huge".into(),
        updated_at_ms: 0,
    };
    let huge_err =
        seal_piv_bootstrap_envelope("pivk_abc", PivSlot::Slot9D, km_pub.as_ref(), &huge_secret)
            .expect_err("oversized bootstrap envelope must fail");
    assert!(huge_err.contains("1536"), "unexpected error: {huge_err}");
}

// ============================================================================
// Part 2: `piv/apdu.rs` ISO 7816-4 State Machine with In-Memory `MockPivCard`
// ============================================================================

struct ScriptedMockCard {
    responses: VecDeque<Result<Vec<u8>, String>>,
    sent_apdus: Vec<Vec<u8>>,
    tx_begins: usize,
    tx_ends: usize,
}

impl ScriptedMockCard {
    fn new(responses: Vec<Result<Vec<u8>, String>>) -> Self {
        Self {
            responses: responses.into(),
            sent_apdus: Vec::new(),
            tx_begins: 0,
            tx_ends: 0,
        }
    }
}

impl PivCardTransport for ScriptedMockCard {
    fn reader_name(&self) -> &str {
        "MockYubiKey 5C"
    }
    fn atr_hex(&self) -> String {
        "3bfd1300008131fe158073c021c057597562694b657940".into()
    }
    fn begin_transaction(&mut self) -> Result<(), String> {
        self.tx_begins += 1;
        Ok(())
    }
    fn end_transaction(&mut self) {
        self.tx_ends += 1;
    }
    fn transmit_apdu(&mut self, apdu: &[u8]) -> Result<Vec<u8>, String> {
        self.sent_apdus.push(apdu.to_vec());
        self.responses
            .pop_front()
            .unwrap_or_else(|| Err("unexpected extra APDU".into()))
    }
}

#[test]
fn apdu_chained_get_response_61xx_6cxx_command_chaining_caps_and_tx_guard() {
    // 1. Multi-chunk SW1=61 reassembly + SW1=6C exact-Le retry.
    let mut card = ScriptedMockCard::new(vec![
        Ok(vec![0x6C, 0x04]),                  // 6C 04 -> retry with Le=04
        Ok(vec![0xAA, 0xBB, 0x61, 0x02]),      // chunk 1 + 2 more bytes
        Ok(vec![0xCC, 0xDD, 0x90, 0x00]),      // final chunk
    ]);
    let out = transmit_apdu_chained(&mut card, 0x00, 0xCB, 0x3F, 0xFF, &[0x5C, 0x01], true)
        .expect("chained 6C + 61 reassembly");
    assert_eq!(out, vec![0xAA, 0xBB, 0xCC, 0xDD]);
    assert_eq!(card.sent_apdus.len(), 3);
    assert_eq!(*card.sent_apdus[1].last().unwrap(), 0x04, "6C must retry with exact Le");
    assert_eq!(card.sent_apdus[2], vec![0x00, 0xC0, 0x00, 0x00, 0x02]);
    assert_eq!(card.tx_begins, 1);
    assert_eq!(card.tx_ends, 1, "PivTxGuard must always end transaction on Ok");

    // 2. Command chaining (> 240 bytes) sets CLA | 0x10 on intermediate chunks.
    let big_cmd = vec![0x55u8; 300];
    let mut chain_card = ScriptedMockCard::new(vec![
        Ok(vec![0x90, 0x00]),
        Ok(vec![0xDE, 0xAD, 0x90, 0x00]),
    ]);
    let res = transmit_apdu_chained(&mut chain_card, 0x00, 0xDB, 0x3F, 0xFF, &big_cmd, true)
        .expect("command chaining");
    assert_eq!(res, vec![0xDE, 0xAD]);
    assert_eq!(chain_card.sent_apdus.len(), 2);
    assert_eq!(chain_card.sent_apdus[0][0], 0x10, "first chunk must set CLA|0x10");
    assert_eq!(chain_card.sent_apdus[1][0], 0x00, "last chunk must clear chaining bit");

    // 3. Exceeding 64 GET RESPONSE chunks MUST fail AND still release PivTxGuard!
    let mut infinite_61 = Vec::new();
    for _ in 0..70 {
        infinite_61.push(Ok(vec![0x01, 0x61, 0x01]));
    }
    let mut cap_card = ScriptedMockCard::new(infinite_61);
    let err = transmit_apdu_chained(&mut cap_card, 0x00, 0xCB, 0x3F, 0xFF, &[], true)
        .expect_err("must enforce 64-chunk cap");
    assert!(err.contains("64 chunk"), "unexpected error: {err}");
    assert_eq!(cap_card.tx_begins, 1);
    assert_eq!(cap_card.tx_ends, 1, "PivTxGuard must end transaction on error path too");
}

#[test]
fn pin_probe_and_anti_lockout_guard_protects_hardware_card() {
    // Probe status words: 63 C2 -> Some(2), 69 83 -> Some(0), 90 00 -> Some(3).
    let mut probe_card = ScriptedMockCard::new(vec![
        Ok(vec![0x63, 0xC2]),
        Ok(vec![0x69, 0x83]),
        Ok(vec![0x90, 0x00]),
    ]);
    assert_eq!(probe_pin_retries(&mut probe_card).unwrap(), Some(2));
    assert_eq!(probe_pin_retries(&mut probe_card).unwrap(), Some(0));
    assert_eq!(probe_pin_retries(&mut probe_card).unwrap(), Some(3));

    // When retries == 1 and guard_threshold == 1, verify_pin(force=false) MUST refuse
    // WITHOUT transmitting a VERIFY PIN APDU (only the single probe APDU is sent!).
    let mut guarded_card = ScriptedMockCard::new(vec![Ok(vec![0x63, 0xC1])]);
    let guard_err = verify_pin(&mut guarded_card, "123456", 1, false)
        .expect_err("anti-lockout guard must block automatic attempt at 1 retry");
    assert!(guard_err.contains("防锁卡"), "unexpected error: {guard_err}");
    assert_eq!(
        guarded_card.sent_apdus.len(),
        1,
        "must not send VERIFY PIN APDU when anti-lockout guard triggers"
    );

    // Locked card (69 83) also refuses without sending PIN.
    let mut locked_card = ScriptedMockCard::new(vec![Ok(vec![0x69, 0x83])]);
    let lock_err = verify_pin(&mut locked_card, "123456", 1, false).unwrap_err();
    assert!(lock_err.contains("PUK"), "unexpected error: {lock_err}");
    assert_eq!(locked_card.sent_apdus.len(), 1);

    // Invalid PIN lengths rejected before touching card at all.
    let mut untouched = ScriptedMockCard::new(vec![]);
    assert!(verify_pin(&mut untouched, "", 1, false).is_err());
    assert!(verify_pin(&mut untouched, "123456789", 1, false).is_err());
    assert!(untouched.sent_apdus.is_empty());

    // `force = true` bypasses probe and transmits padded 8-byte PIN APDU (padded with 0xFF).
    let mut forced_card = ScriptedMockCard::new(vec![Ok(vec![0x90, 0x00])]);
    assert_eq!(verify_pin(&mut forced_card, "123456", 1, true).unwrap(), 3);
    assert_eq!(forced_card.sent_apdus.len(), 1);
    assert_eq!(
        forced_card.sent_apdus[0],
        vec![0x00, 0x20, 0x00, 0x80, 0x08, b'1', b'2', b'3', b'4', b'5', b'6', 0xFF, 0xFF]
    );
}

struct ObjectStoreMockCard {
    objects: BTreeMap<[u8; 3], Vec<u8>>,
}

impl ObjectStoreMockCard {
    fn new() -> Self {
        Self {
            objects: BTreeMap::new(),
        }
    }

    fn put_cert_der(&mut self, slot: PivSlot, cert_der: &[u8]) {
        // Wrap cert DER into PIV cert container: 0x53 { 0x70 <cert>, 0x71 0x00 }
        let mut inner = encode_tlv(0x70, cert_der).unwrap();
        inner.extend_from_slice(&encode_tlv(0x71, &[0x00]).unwrap());
        let wrapped = encode_tlv(0x53, &inner).unwrap();
        self.objects.insert(slot.cert_object_id(), wrapped);
    }
}

impl PivCardTransport for ObjectStoreMockCard {
    fn reader_name(&self) -> &str {
        "MockSlotCard"
    }
    fn atr_hex(&self) -> String {
        "3b00".into()
    }
    fn transmit_apdu(&mut self, apdu: &[u8]) -> Result<Vec<u8>, String> {
        // GET DATA: 00 CB 3F FF Lc 5C 03 <oid0> <oid1> <oid2> [Le]
        if apdu.len() >= 10 && apdu[1] == 0xCB && apdu[5] == 0x5C && apdu[6] == 0x03 {
            let oid = [apdu[7], apdu[8], apdu[9]];
            if let Some(data) = self.objects.get(&oid) {
                let mut resp = data.clone();
                resp.extend_from_slice(&[0x90, 0x00]);
                return Ok(resp);
            }
            return Ok(vec![0x6A, 0x82]); // File/object not found
        }
        Ok(vec![0x6A, 0x82])
    }
}

#[test]
fn corporate_slot_fallback_9a9d_to_8283_to_8485_and_kuku_cert_discovery() {
    // 1. Empty card selects 9A/9D with skipped_corporate == false.
    let mut card = ObjectStoreMockCard::new();
    let (pair, skipped) = select_available_piv_slot_pair(&mut card).unwrap();
    assert_eq!(
        pair,
        PivSlotPair {
            auth_slot: PivSlot::Slot9A,
            km_slot: PivSlot::Slot9D,
        }
    );
    assert!(!skipped);

    // 2. Foreign corporate cert in 9A -> skips 9A/9D, selects 82/83 with skipped_corporate == true.
    let foreign_der = vec![0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x02];
    card.put_cert_der(PivSlot::Slot9A, &foreign_der);
    assert_eq!(
        inspect_slot_occupancy(&mut card, PivSlot::Slot9A).unwrap(),
        SlotOccupancy::ForeignCorporateCert
    );
    let (pair2, skipped2) = select_available_piv_slot_pair(&mut card).unwrap();
    assert_eq!(
        pair2,
        PivSlotPair {
            auth_slot: PivSlot::Slot82,
            km_slot: PivSlot::Slot83,
        }
    );
    assert!(skipped2);

    // 3. Foreign corporate cert in 83 (km_slot of second pair) -> skips 82/83, selects 84/85.
    card.put_cert_der(PivSlot::Slot83, &foreign_der);
    let (pair3, skipped3) = select_available_piv_slot_pair(&mut card).unwrap();
    assert_eq!(
        pair3,
        PivSlotPair {
            auth_slot: PivSlot::Slot84,
            km_slot: PivSlot::Slot85,
        }
    );
    assert!(skipped3);

    // 4. All three pairs occupied by corporate certs -> MUST return Err (never overwrite!).
    card.put_cert_der(PivSlot::Slot84, &foreign_der);
    assert!(select_available_piv_slot_pair(&mut card).is_err());

    // 5. KuKu-managed cert enrolled in 82 (with km_slot=83) is accurately discovered by find_enrolled_kuku_slot.
    let mut enrolled_card = ObjectStoreMockCard::new();
    enrolled_card.put_cert_der(PivSlot::Slot9A, &foreign_der);
    let mut fake_pub = vec![0x04u8];
    fake_pub.extend_from_slice(&[0x22u8; 64]);
    let kuku_cert = build_compact_kuku_x509_cert(
        "https://api.kukuvm.com",
        "pivk_corp_slot82",
        "usr_corp",
        PivSlot::Slot83,
        &fake_pub,
        &[0x01, 0x02],
    )
    .unwrap();
    enrolled_card.put_cert_der(PivSlot::Slot82, &kuku_cert);

    let (found_pair, found_cert) = find_enrolled_kuku_slot(&mut enrolled_card)
        .unwrap()
        .expect("should find KuKu cert in slot 82");
    assert_eq!(found_pair.auth_slot, PivSlot::Slot82);
    assert_eq!(found_pair.km_slot, PivSlot::Slot83);
    assert_eq!(found_cert.key_id, "pivk_corp_slot82");
    assert_eq!(found_cert.cloud_url, "https://api.kukuvm.com");
}
