//! Fictional demo fixtures for `kuku-remote-lite` README screenshot & GIF generation.
//!
//! All accounts, device IDs, hostnames, addresses, and relay URLs in this module are invented
//! sample data used strictly when the `readme-demo` Cargo feature is active.

use kuku_proto::{
    DiagnosticLogSnapshot, EntitlementPolicy, LanDiscoveryBeacon, MeshNodeSummary,
    OfficialRelayNodeCert, RemoteNodeKind, RemoteTargetSummary, SelfHostedRelayNode,
    TargetCapabilities, TrustedControllerEntry, app_display_version,
};
#[cfg(feature = "cloud")]
use kuku_remote::AppUpdateCheckView;
use kuku_remote::{DiscoveredPeer, SavedHostBookmark};
use kuku_remote_backend::autostart::MacosPreloginStatus;
use kuku_remote_backend::desktop_host::DesktopPermissionStatus;
use kuku_remote_backend::ops::{self, NetworkProxySettingsView, PrivateCloudStatusView};
use kuku_remote_backend::{AccountSessionView, AgentHostStatusView};

use crate::state::{ConnectMode, DeviceFilter, Lang, LiteAppState};

pub const DEMO_SELF_DEVICE_ID: &str = "731664208";
pub const DEMO_SELF_NAME: &str = "Alex's Mac Studio";
pub const DEMO_USER_ID: &str = "usr_demo_alex";
pub const DEMO_CLOUD_URL: &str = "https://control-remote.example.com";
pub const DEMO_DYNAMIC_CODE: &str = "731942";
pub const DEMO_WORKSTATION_ID: &str = "482913075";
pub const DEMO_MACBOOK_ID: &str = "615402398";
pub const DEMO_DATA_DIR_DISPLAY: &str = "/Users/alex/Library/Application Support/KuKuRemote";

pub fn demo_policy() -> EntitlementPolicy {
    EntitlementPolicy {
        plan_id: "pro".to_owned(),
        badge_label: "Pro".to_owned(),
        max_bound_nodes: 50,
        max_concurrent_streams: 9,
        ..EntitlementPolicy::pioneer_free()
    }
}

pub fn demo_account() -> AccountSessionView {
    AccountSessionView {
        signed_in: true,
        email: Some("alex.chen@example.com".to_owned()),
        display_name: Some("Alex Chen".to_owned()),
        avatar: Some("preset:astral-cat".to_owned()),
        client_prefs_json: None,
        cloud_url: Some(DEMO_CLOUD_URL.to_owned()),
        device_id: DEMO_SELF_DEVICE_ID.to_owned(),
        access_token: None,
        refresh_token: None,
        lease: None,
        policy: demo_policy(),
        cloud_online: true,
        cloud_error: None,
        trust_mode: "trusted".to_owned(),
        temp_idle_timeout_mins: 30,
    }
}

pub fn demo_host_status(now_ms: u64) -> AgentHostStatusView {
    AgentHostStatusView {
        supported: true,
        host_id: DEMO_SELF_DEVICE_ID.to_owned(),
        host_name: DEMO_SELF_NAME.to_owned(),
        listening: true,
        shield_paused: false,
        krp_port: 19850,
        hosting_remembered: true,
        remember_hosting_state: true,
        launch_at_login: true,
        close_to_tray: false,
        silent_autostart: false,
        headless_virtual_display: false,
        linux_prefer_drm_capture: false,
        linux_close_portal_on_idle: true,
        active_controllers: Vec::new(),
        requires_pin: true,
        has_static_pin: true,
        has_custom_password: true,
        dynamic_token_enabled: true,
        dynamic_token: Some(DEMO_DYNAMIC_CODE.to_owned()),
        dynamic_token_expires_at_ms: now_ms + 25 * 60_000,
        manual_approval_enabled: false,
        require_verify_for_same_account: false,
        self_hosted_security_enforced: false,
        pending_approval: None,
        restricted_settings_likely: false,
        harmony_os_compat: false,
        harmony_os_version: None,
        screen_capture_granted: true,
        input_control_granted: true,
        bound_account_user_id: Some(DEMO_USER_ID.to_owned()),
        blackout_enabled: false,
        emergency_revoked_count: 0,
        last_disconnect_reason: None,
        input_events_received: 0,
        launched_packages: Vec::new(),
        allow_remote_terminal: true,
        allow_guest_power_control: false,
        filesystem_scope: "full_filesystem".to_owned(),
        all_files_access_granted: true,
        mcp_allowed: true,
        mcp_allow_terminal_exec: true,
        mcp_allow_file_read: true,
        mcp_allow_file_write: false,
        mcp_allow_screen_capture: true,
        mcp_allow_gui_input: false,
        active_pty_sessions: 0,
        host_identity_pubkey_hex: Some(
            "4c1f9e7a2b3d6e8f0a1b2c3d4e5f60718293a4b5c6d7e8f9a0b1c2d3e4f5a6b7".to_owned(),
        ),
        trusted_controller_count: 2,
        lan_only_mode: false,
        lan_allow_overlay_mesh: true,
        guard_banner_mode: "lan_silent".to_owned(),
        mobile_guard_overlay_mode: "expanded".to_owned(),
        allow_mic_uplink: false,
        mic_uplink_supported: true,
        mic_uplink_active: false,
        mic_uplink_muted_by_host: false,
        mic_uplink_controller_name: None,
        local_lan_ips: vec!["192.168.1.24".to_owned()],
        allow_port_mapping: true,
        port_mapping_scope: "loopback_and_lan".to_owned(),
        active_port_mapping_streams: 0,
        custom_p2p_port: 0,
        external_wan_host: None,
        external_wan_port: 0,
        enable_local_upnp: true,
        upnp_mapped_addr: None,
        wol_enabled: false,
        wol_selected_macs: Vec::new(),
        wol_broadcast_addrs: Vec::new(),
        wol_bios_confirmed: false,
        wol_verified_at_ms: 0,
        wol_verified_macs: Vec::new(),
        wol_verified_os_ready: false,
        require_piv_hardware_controller: false,
        agent_only_mode_enabled: false,
        mobile_self_account_only: false,
        mobile_antifraud_acked: false,
        mobile_antifraud_required: false,
        observed_client_country: None,
        host_totp_enabled: false,
        host_totp_mode: kuku_proto::HostTotpMode::Off,
        host_totp_pending_setup: false,
        host_totp_recovery_codes_remaining: 0,
        require_totp_for_trusted: false,
        require_totp_even_with_piv: false,
        require_totp_for_same_account: false,
        allow_host_hybrid_gfx: true,
        sensitive_app_privacy_shield: true,
    }
}

pub fn demo_trusted_controllers(now_ms: u64) -> Vec<TrustedControllerEntry> {
    let day = 86_400_000u64;
    vec![
        TrustedControllerEntry {
            controller_id: DEMO_MACBOOK_ID.to_owned(),
            pubkey_hex: "8a91c4e2d3f05b7a112233445566778899aabbccddeeff001122334455667788"
                .to_owned(),
            pubkey_fingerprint: "SHA256:k9mP2vR7qX4nB1zL8tW3cH".to_owned(),
            display_name: "Alex's MacBook Pro".to_owned(),
            platform: "macOS 15".to_owned(),
            allowed_scopes: vec![
                "desktop_view".to_owned(),
                "desktop_control".to_owned(),
                "terminal_exec".to_owned(),
            ],
            created_at_ms: now_ms.saturating_sub(14 * day),
            last_used_at_ms: now_ms.saturating_sub(1_800_000),
            expires_at_ms: now_ms + 90 * day,
        },
        TrustedControllerEntry {
            controller_id: "358106742".to_owned(),
            pubkey_hex: "5d3e1a9f4c2b807166554433221100ffeeddccbbaa99887766554433221100aa"
                .to_owned(),
            pubkey_fingerprint: "SHA256:r3wN8yF5uJ2sK6dQ0pM4eV".to_owned(),
            display_name: "Pixel 9 Pro".to_owned(),
            platform: "Android 15".to_owned(),
            allowed_scopes: vec!["desktop_view".to_owned(), "desktop_control".to_owned()],
            created_at_ms: now_ms.saturating_sub(7 * day),
            last_used_at_ms: now_ms.saturating_sub(2 * 3_600_000),
            expires_at_ms: now_ms + 90 * day,
        },
    ]
}

pub fn demo_mesh_nodes(now_ms: u64) -> Vec<MeshNodeSummary> {
    let hour = 3_600_000u64;
    let day = 24 * hour;

    let win_target = RemoteTargetSummary {
        id: "display-0".to_owned(),
        name: "Display 1 (Primary)".to_owned(),
        status: "running".to_owned(),
        resolution: (1920, 1080),
        refresh_rate: 60,
        android_api: None,
        capabilities: TargetCapabilities::for_desktop_host(
            RemoteNodeKind::WindowsDesktop,
            2,
            144,
        ),
        battery_percent: None,
    };

    let mac_target = RemoteTargetSummary {
        id: "display-0".to_owned(),
        name: "Built-in Retina Display".to_owned(),
        status: "running".to_owned(),
        resolution: (3024, 1964),
        refresh_rate: 120,
        android_api: None,
        capabilities: TargetCapabilities::for_desktop_host(
            RemoteNodeKind::MacOsDesktop,
            1,
            120,
        ),
        battery_percent: None,
    };

    vec![
        MeshNodeSummary {
            device_id: DEMO_WORKSTATION_ID.to_owned(),
            user_id: DEMO_USER_ID.to_owned(),
            display_name: "Alex-Workstation".to_owned(),
            os_platform: "Windows 11".to_owned(),
            node_kind: RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: None,
            online: true,
            krp_port: 19850,
            lan_addrs: vec!["192.168.1.24".to_owned()],
            wan_addrs: vec!["203.0.113.24".to_owned()],
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: false,
            targets: vec![win_target],
            last_seen_ms: now_ms,
            ext: Default::default(),
        },
        MeshNodeSummary {
            device_id: DEMO_MACBOOK_ID.to_owned(),
            user_id: DEMO_USER_ID.to_owned(),
            display_name: "Alex's MacBook Pro".to_owned(),
            os_platform: "macOS 15".to_owned(),
            node_kind: RemoteNodeKind::MacOsDesktop,
            apk_flavor: None,
            public_key_hex: None,
            online: true,
            krp_port: 19850,
            lan_addrs: vec!["192.168.1.36".to_owned()],
            wan_addrs: Vec::new(),
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: false,
            targets: vec![mac_target],
            last_seen_ms: now_ms,
            ext: Default::default(),
        },
        MeshNodeSummary {
            device_id: "907318264".to_owned(),
            user_id: DEMO_USER_ID.to_owned(),
            display_name: "build-server-01".to_owned(),
            os_platform: "Ubuntu 24.04".to_owned(),
            node_kind: RemoteNodeKind::LinuxServer,
            apk_flavor: None,
            public_key_hex: None,
            online: true,
            krp_port: 0,
            lan_addrs: vec!["192.168.1.50".to_owned()],
            wan_addrs: Vec::new(),
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: false,
            targets: Vec::new(),
            last_seen_ms: now_ms,
            ext: Default::default(),
        },
        MeshNodeSummary {
            device_id: "358106742".to_owned(),
            user_id: DEMO_USER_ID.to_owned(),
            display_name: "Pixel 9 Pro".to_owned(),
            os_platform: "Android 15".to_owned(),
            node_kind: RemoteNodeKind::AndroidDevice,
            apk_flavor: None,
            public_key_hex: None,
            online: false,
            krp_port: 0,
            lan_addrs: Vec::new(),
            wan_addrs: Vec::new(),
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: false,
            targets: Vec::new(),
            last_seen_ms: now_ms.saturating_sub(2 * hour + 120_000),
            ext: Default::default(),
        },
        MeshNodeSummary {
            device_id: "174602983".to_owned(),
            user_id: DEMO_USER_ID.to_owned(),
            display_name: "Living-Room-PC".to_owned(),
            os_platform: "Windows 10".to_owned(),
            node_kind: RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: None,
            online: false,
            krp_port: 0,
            lan_addrs: vec!["192.168.1.18".to_owned()],
            wan_addrs: Vec::new(),
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: false,
            targets: Vec::new(),
            last_seen_ms: now_ms.saturating_sub(3 * day + 2 * hour),
            ext: Default::default(),
        },
    ]
}

pub fn demo_lan_peers() -> Vec<DiscoveredPeer> {
    vec![DiscoveredPeer {
        addr: "192.168.1.36:19850".to_owned(),
        beacon: LanDiscoveryBeacon {
            protocol_version: 1,
            host_id: DEMO_MACBOOK_ID.to_owned(),
            host_name: "Alex's MacBook Pro".to_owned(),
            platform: "macOS 15".to_owned(),
            krp_port: 19850,
            requires_pin: false,
            target_count: 1,
            running_count: 1,
            account_id_hint: None,
            candidate_addrs: Vec::new(),
        },
    }]
}

pub fn demo_self_hosted_relays(now_ms: u64) -> Vec<SelfHostedRelayNode> {
    vec![
        SelfHostedRelayNode {
            id: "relay-home-nas".to_owned(),
            name: "Home NAS Relay".to_owned(),
            ws_url: "wss://relay.example.net:8443".to_owned(),
            access_token: Some("demo-token".to_owned()),
            server_pubkey_hex: None,
            connection_mode: Some("auto".to_owned()),
            link_mode: Some("auto".to_owned()),
            updated_at_ms: now_ms,
        },
        SelfHostedRelayNode {
            id: "relay-tokyo-vps".to_owned(),
            name: "Tokyo VPS".to_owned(),
            ws_url: "wss://tokyo.example.net:8443".to_owned(),
            access_token: Some("demo-token".to_owned()),
            server_pubkey_hex: None,
            connection_mode: Some("relay_only".to_owned()),
            link_mode: Some("https_stream".to_owned()),
            updated_at_ms: now_ms,
        },
    ]
}

pub fn demo_official_relays(now_ms: u64) -> Vec<OfficialRelayNodeCert> {
    let day = 86_400_000u64;
    let mk = |id: &str, name: &str, region: &str, url: &str| OfficialRelayNodeCert {
        node_id: id.to_owned(),
        display_name: name.to_owned(),
        region: region.to_owned(),
        ws_url: url.to_owned(),
        node_pubkey_hex: "00".repeat(32),
        issued_at_ms: now_ms.saturating_sub(day),
        expires_at_ms: now_ms + 30 * day,
        signature_hex: "00".repeat(64),
    };
    vec![
        mk(
            "official-tyo-01",
            "Tokyo Edge 01",
            "JP-TYO",
            "wss://relay-tyo.example.net",
        ),
        mk(
            "official-sgp-01",
            "Singapore Edge 01",
            "SG-SIN",
            "wss://relay-sgp.example.net",
        ),
        mk(
            "official-fra-01",
            "Frankfurt Edge 01",
            "DE-FRA",
            "wss://relay-fra.example.net",
        ),
    ]
}

pub fn demo_permissions() -> DesktopPermissionStatus {
    DesktopPermissionStatus {
        supported: true,
        platform: kuku_remote_backend::current_os_label().to_owned(),
        screen_capture_granted: true,
        input_control_granted: true,
        is_elevated: true,
        service_bridge_ready: false,
        firewall_ready: true,
        virtual_display_ready: true,
        session_type: None,
        permission_hint: None,
        capture_backend: None,
        input_backend: None,
        wayland_restore_token_saved: None,
        portal_session_active: None,
        macos_bundle_path: None,
        macos_app_translocated: false,
        macos_outside_applications: false,
    }
}

#[cfg(feature = "cloud")]
pub fn demo_update_check() -> AppUpdateCheckView {
    let ver = app_display_version();
    let slot = ops::current_update_platform_slot().to_owned();
    AppUpdateCheckView {
        current_version: ver.clone(),
        latest_version: ver,
        has_update: false,
        product: "kuku-remote".to_owned(),
        platform_slot: slot,
        file_name: "KuKu-Remote-Lite.dmg".to_owned(),
        file_size_bytes: 18_420_000,
        sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
        download_url: "https://downloads.example.com/kuku-remote-lite".to_owned(),
        download_mirrors: Vec::new(),
        published_at: "2026-12-14T10:00:00Z".to_owned(),
        update_mode: "none".to_owned(),
        is_major_baseline_update: false,
        native_version: app_display_version(),
        active_ui_version: None,
        authority_pubkey_hex: String::new(),
        ota_ui_bundle: None,
        ota_core_patch: None,
        target_changelog: None,
    }
}

pub fn demo_diag_snapshot() -> DiagnosticLogSnapshot {
    let ver = app_display_version();
    let lines = [
        format!("2026-12-14T10:21:08Z INFO  [lite.boot] kuku-remote-lite v{ver} initialized (pure-CPU cpui)"),
        "2026-12-14T10:21:08Z INFO  [lite.perm] platform=macos screen=true input=true elevated=true".to_owned(),
        "2026-12-14T10:21:08Z INFO  [agent.host] KRP listener bound on 0.0.0.0:19850 (E2EE X25519+ChaCha20)".to_owned(),
        "2026-12-14T10:21:09Z INFO  [net.lan] discovered 1 LAN host: Alex's MacBook Pro (192.168.1.36:19850)".to_owned(),
        "2026-12-14T10:21:09Z INFO  [cloud.mesh] synced 5 account devices (3 online, 2 offline)".to_owned(),
        "2026-12-14T10:21:10Z INFO  [relay.pool] 2 self-hosted + 3 official relays verified".to_owned(),
        "2026-12-14T10:24:02Z INFO  [lite.remote] ready for LAN / Direct P2P / Relay connections".to_owned(),
    ];
    DiagnosticLogSnapshot {
        log_text: lines.join("\n"),
        total_lines: lines.len(),
        warn_error_count: 0,
        log_file_path: format!("{DEMO_DATA_DIR_DISPLAY}/logs/kuku-diag.log"),
        adb_pull_hint: None,
    }
}

pub fn apply_demo_fixtures(state: &mut LiteAppState, lang: Lang, krp_port: u16) {
    let now_ms = kuku_remote::now_epoch_ms();
    state.demo_active = true;
    state.demo_krp_port = Some(krp_port);
    state.lang = lang;
    state.dark_mode = false;
    state.connect_mode = ConnectMode::Direct;
    state.device_filter = DeviceFilter::All;
    state.device_search_input.clear();
    state.direct_addr_input.clear();
    state.direct_pin_input.clear();
    state.peer_code_input.clear();

    state.account = demo_account();
    state.email_input = "alex.chen@example.com".to_owned();
    state.display_name_input = "Alex Chen".to_owned();

    let host_status = demo_host_status(now_ms);
    state.device_name_input = host_status.host_name.clone();
    state.apply_host_status(host_status);
    state.trusted_controllers = demo_trusted_controllers(now_ms);

    state.mesh_nodes = demo_mesh_nodes(now_ms);
    state.lan_peers = demo_lan_peers();
    state.bookmarks = Vec::<SavedHostBookmark>::new();

    state.self_hosted_relays = demo_self_hosted_relays(now_ms);
    state.official_relays = demo_official_relays(now_ms);
    state.private_cloud = PrivateCloudStatusView {
        enabled: false,
        ws_url: String::new(),
        has_key: false,
        peer_code: "731 664 208".to_owned(),
        device_id: DEMO_SELF_DEVICE_ID.to_owned(),
        connection_state: "disabled".to_owned(),
        ..Default::default()
    };
    state.proxy_settings = NetworkProxySettingsView {
        mode: kuku_remote::system_proxy::NetworkProxyMode::System,
        custom_url: String::new(),
        control_plane_only: false,
        bypass_hosts: "localhost,127.0.0.1,192.168.0.0/16".to_owned(),
        detected_system_proxy: None,
    };
    state.proxy_mode_choice = 0;
    state.proxy_custom_url_input.clear();
    state.proxy_control_only_toggle = false;
    state.proxy_bypass_input = state.proxy_settings.bypass_hosts.clone();
    state.proxy_test_result = None;

    state.permissions = Some(demo_permissions());
    if cfg!(target_os = "macos") {
        state.macos_prelogin = Some(MacosPreloginStatus {
            supported: true,
            service_installed: true,
            filevault_active: false,
            authrestart_supported: false,
        });
    }
    #[cfg(feature = "cloud")]
    {
        state.update_check = Some(demo_update_check());
    }
    state.update_progress = None;
    state.diag_warn_only = false;
    state.diag_snapshot = Some(demo_diag_snapshot());

    state.lite_hide_to_tray = false;
    state.launch_at_login_toggle = true;
    state.silent_autostart_toggle = false;
    state.remember_hosting_toggle = true;
}
