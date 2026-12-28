//! Contract-pinning tests for `kuku-remote-backend` public types, IPC ABI compatibility,
//! `PortMappingCoordinator` local-only bind & CRUD persistence, and bookmark endpoint merging
//! (Plan §4.1, §4.2 & Step R6 `session_orchestrator` safety guardrails).

use kuku_proto::{KUKU_REMOTE_IPC_ABI, TransportPathKind};
use kuku_remote::client::DirectNetwork;
use kuku_remote::vault::{SavedHostEndpoint, SavedHostEndpointScope, merge_bookmark_endpoints};
use kuku_remote_backend::port_mapping::{
    PortMappingCoordinator, PortMappingMode, PortMappingRuntimeStatus, PortMappingUpsertInput,
};

#[test]
fn pin_backend_ipc_abi_and_ui_badge_json_contracts() {
    assert_eq!(KUKU_REMOTE_IPC_ABI, 23);

    // Frontend UI badge & status JSON strings must remain invariant across session_orchestrator refactor
    assert_eq!(
        serde_json::to_string(&DirectNetwork::Lan).unwrap(),
        "\"lan\""
    );
    assert_eq!(
        serde_json::to_string(&DirectNetwork::RoutedLan).unwrap(),
        "\"routed_lan\""
    );
    assert_eq!(
        serde_json::to_string(&DirectNetwork::Wan).unwrap(),
        "\"wan\""
    );
    assert_eq!(
        serde_json::to_string(&DirectNetwork::Overlay).unwrap(),
        "\"overlay\""
    );
    assert_eq!(
        serde_json::to_string(&DirectNetwork::Other).unwrap(),
        "\"other\""
    );
    assert_eq!(
        serde_json::to_string(&TransportPathKind::DirectP2p).unwrap(),
        "\"direct_p2p\""
    );
    assert_eq!(
        serde_json::to_string(&TransportPathKind::OfficialRelay).unwrap(),
        "\"official_relay\""
    );
    assert_eq!(
        serde_json::to_string(&TransportPathKind::SelfHostedRelay).unwrap(),
        "\"self_hosted_relay\""
    );

    // PortMappingMode & PortMappingRuntimeStatus wire contracts
    assert_eq!(PortMappingMode::Tcp.as_str(), "tcp");
    assert_eq!(PortMappingMode::Socks5.as_str(), "socks5");
    assert_eq!(
        serde_json::to_string(&PortMappingRuntimeStatus::WaitingConnection).unwrap(),
        "\"waiting_connection\""
    );
    assert_eq!(
        serde_json::to_string(&PortMappingRuntimeStatus::Active).unwrap(),
        "\"active\""
    );
}

#[test]
fn pin_port_mapping_coordinator_loopback_guard_and_persistence() {
    let dir = std::env::temp_dir().join(format!(
        "kuku_backend_pm_pin_{}_{}",
        std::process::id(),
        rand::random::<u32>()
    ));
    let _ = std::fs::create_dir_all(&dir);

    let coord = PortMappingCoordinator::load(&dir);

    // Non-loopback bind_ip MUST be rejected at validation time
    let bad_bind = coord.upsert_rule(PortMappingUpsertInput {
        rule_id: None,
        device_id: "dev-host-1".into(),
        name: "Unsafe Public Bind".into(),
        mode: PortMappingMode::Tcp,
        bind_ip: "0.0.0.0".into(),
        local_port: 15432,
        target_host: "127.0.0.1".into(),
        target_port: 5432,
        enabled: true,
        auto_start: true,
        max_streams: Some(16),
        preset_tag: None,
    });
    assert!(
        bad_bind.is_err(),
        "PortMappingCoordinator must strictly reject 0.0.0.0 bind_ip"
    );

    // Valid TCP (-L) and SOCKS5 (-D) rules on loopback succeed & persist across reload
    let tcp_rule = coord
        .upsert_rule(PortMappingUpsertInput {
            rule_id: None,
            device_id: "dev-host-1".into(),
            name: "Postgres Tunnel".into(),
            mode: PortMappingMode::Tcp,
            bind_ip: "127.0.0.1".into(),
            local_port: 15432,
            target_host: "127.0.0.1".into(),
            target_port: 5432,
            enabled: true,
            auto_start: true,
            max_streams: Some(32),
            preset_tag: Some("db".into()),
        })
        .expect("valid loopback TCP rule");
    let socks_rule = coord
        .upsert_rule(PortMappingUpsertInput {
            rule_id: None,
            device_id: "dev-host-1".into(),
            name: "Local SOCKS5".into(),
            mode: PortMappingMode::Socks5,
            bind_ip: "::1".into(),
            local_port: 11080,
            target_host: String::new(),
            target_port: 0,
            enabled: true,
            auto_start: false,
            max_streams: Some(64),
            preset_tag: None,
        })
        .expect("valid loopback ::1 SOCKS5 rule");

    // Reload from disk verifies persistence & clean deletion
    let reloaded = PortMappingCoordinator::load(&dir);
    let device_ids = reloaded.list_device_ids_with_rules();
    assert_eq!(device_ids, vec!["dev-host-1".to_owned()]);
    assert_eq!(
        reloaded.get_rule_device_id(&tcp_rule.rule_id).as_deref(),
        Some("dev-host-1")
    );
    assert_eq!(
        reloaded.get_rule_device_id(&socks_rule.rule_id).as_deref(),
        Some("dev-host-1")
    );

    let toggled = reloaded
        .toggle_rule(&tcp_rule.rule_id, false)
        .expect("toggle rule off");
    assert!(!toggled.enabled);

    assert_eq!(
        reloaded
            .delete_rule(&tcp_rule.rule_id)
            .expect("delete tcp rule")
            .as_deref(),
        Some("dev-host-1")
    );
    assert_eq!(
        reloaded
            .delete_rule(&socks_rule.rule_id)
            .expect("delete socks rule")
            .as_deref(),
        Some("dev-host-1")
    );
    assert!(reloaded.list_device_ids_with_rules().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pin_bookmark_endpoint_merge_dedup_scope_and_cap() {
    let existing = vec![SavedHostEndpoint {
        addr: "192.168.1.10:17582".into(),
        scope: SavedHostEndpointScope::LocalLan,
        last_ok_ms: 1000,
    }];
    let extras = vec![
        "100.64.2.5:17582".into(),
        "26.74.1.9:17582".into(),
        "[fd7a:115c:a1e0::5]:17582".into(),
        // Must be filtered out (ephemeral WAN UDP & relay URLs never persisted as TCP bookmarks)
        "udp://203.0.113.5:55555".into(),
        "wss://relay.kukuvm.com/v1/relay/abc".into(),
        "192.168.1.10:17582".into(), // duplicate
    ];

    let merged = merge_bookmark_endpoints(&existing, "192.168.1.10:17582", &extras, 2000);
    assert!(merged.len() <= 12);
    assert!(merged
        .iter()
        .any(|e| e.addr == "192.168.1.10:17582" && e.scope == SavedHostEndpointScope::LocalLan && e.last_ok_ms == 2000));
    assert!(merged
        .iter()
        .any(|e| e.addr == "100.64.2.5:17582" && e.scope == SavedHostEndpointScope::OverlayMesh));
    assert!(merged
        .iter()
        .any(|e| e.addr == "26.74.1.9:17582" && e.scope == SavedHostEndpointScope::OverlayMesh));
    assert!(merged
        .iter()
        .any(|e| e.addr == "[fd7a:115c:a1e0::5]:17582" && e.scope == SavedHostEndpointScope::OverlayMesh));
    assert!(
        !merged.iter().any(|e| e.addr.contains("203.0.113.5")),
        "ephemeral public WAN udp:// address must never be persisted in bookmarks"
    );
    assert!(
        !merged.iter().any(|e| e.addr.contains("relay.kukuvm.com")),
        "relay URL must never be persisted as a direct bookmark endpoint"
    );
}
