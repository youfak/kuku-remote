//! Mobile (iOS / iPadOS / Android) & macOS platform contract regression tests.
//!
//! Covers:
//! - `BUG-D03-06`: iOS main app & `KukuReplayKitBroadcast` extension share exact App Group ID
//! - `BUG-D11-01`: iPadOS `UIDeviceFamily` `[1, 2]` + `UIViewControllerBasedStatusBarAppearance`
//! - `BUG-D11-03`: Android WebView enables `setAcceptThirdPartyCookies(webView, true)` for
//!   Cloudflare Turnstile verification & refresh
//! - `BUG-CR-11`: iOS bridge uses async main-queue dispatch and never blocks tao AppState
//! - `Issue #122`: macOS keep-awake "Only when plugged in (AC power)" cross-layer contract

use std::fs;
use std::path::{Path, PathBuf};

use kuku_remote_backend::keep_awake::{effective_keep_awake_active, KeepAwakeStatus};

struct RepoRoot {
    remote_dir: PathBuf,
    mono_root: Option<PathBuf>,
}

impl RepoRoot {
    fn join(&self, rel: &str) -> PathBuf {
        if let Some(mono) = &self.mono_root {
            let candidate = mono.join(rel);
            if candidate.exists() {
                return candidate;
            }
        }
        if rel == "kuku-remote" {
            return self.remote_dir.clone();
        }
        let stripped = rel.strip_prefix("kuku-remote/").unwrap_or(rel);
        self.remote_dir.join(stripped)
    }
}

fn repo_root() -> RepoRoot {
    let remote_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("kuku-remote root")
        .to_path_buf();
    let mono_root = remote_dir.parent().and_then(|p| {
        if p.join("kuku-remote/backend/Cargo.toml").is_file() && p.join("shared").is_dir() {
            Some(p.to_path_buf())
        } else {
            None
        }
    });
    RepoRoot {
        remote_dir,
        mono_root,
    }
}

#[test]
fn bug_d03_06_ios_replaykit_and_host_app_group_id_strictly_match() {
    let root = repo_root();
    let expected_group = "group.com.kukuvm.remote";

    let files = [
        "kuku-remote/plugins/tauri-plugin-kuku-ios/CSources/include/kuku_ios_ring.h",
        "kuku-remote/plugins/tauri-plugin-kuku-ios/Sources/KukuIosPlugin.swift",
        "kuku-remote/plugins/tauri-plugin-kuku-ios/Sources/KukuReplayKitBroadcastExtension.swift",
        "kuku-remote/backend/src/ios_bridge.m",
        "scripts/package-ios-ipa.sh",
    ];

    for rel in files {
        let content = fs::read_to_string(root.join(rel))
            .unwrap_or_else(|e| panic!("failed to read {rel}: {e}"));
        assert!(
            content.contains(expected_group),
            "BUG-D03-06 regression: {rel} must reference unified App Group ID `{expected_group}`"
        );
    }
}

#[test]
fn bug_d11_01_ipados_device_family_and_status_bar_fullscreen_contract() {
    let script = fs::read_to_string(repo_root().join("scripts/package-ios-ipa.sh"))
        .expect("read package-ios-ipa.sh");

    assert!(
        script.contains("Add :UIDeviceFamily:0 integer 1")
            && script.contains("Add :UIDeviceFamily:1 integer 2"),
        "BUG-D11-01 regression: iOS/iPadOS package script must declare UIDeviceFamily [1, 2] so iPadOS runs native full-screen layout instead of iPhone letterbox"
    );
    assert!(
        script.contains("UIViewControllerBasedStatusBarAppearance bool true"),
        "BUG-D11-01 regression: iOS Info.plist must enable UIViewControllerBasedStatusBarAppearance=true for iOS 17.6+ fullscreen status bar control"
    );
    assert!(
        script.contains("KukuReplayKitBroadcastHandler"),
        "BUG-D03-06 regression: iOS package script must embed KukuReplayKitBroadcast.appex"
    );
}

#[test]
fn bug_d11_03_android_webview_enables_third_party_cookies_for_turnstile() {
    let script = fs::read_to_string(repo_root().join("scripts/ci_setup_android_flavors.py"))
        .expect("read ci_setup_android_flavors.py");

    assert!(
        script.contains("setAcceptThirdPartyCookies(webView, true)"),
        "BUG-D11-03 regression: Android WebView setup must call setAcceptThirdPartyCookies(webView, true) so Cloudflare Turnstile challenge loads and refreshes"
    );
}

#[test]
fn bug_cr_11_ios_bridge_uses_async_main_dispatch_without_reentrant_runloop() {
    let bridge = fs::read_to_string(repo_root().join("kuku-remote/backend/src/ios_bridge.m"))
        .expect("read ios_bridge.m");

    assert!(
        bridge.contains("dispatch_async(dispatch_get_main_queue()"),
        "BUG-CR-11 regression: ios_bridge.m should schedule UI updates asynchronously via dispatch_async(dispatch_get_main_queue(), ...)"
    );
}

#[test]
fn issue_122_macos_ac_only_keep_awake_cross_layer_contract() {
    // 1. Runtime decision truth table: enabled x only_on_ac_power x power state
    assert!(!effective_keep_awake_active(false, false, Some(true)));
    assert!(!effective_keep_awake_active(false, true, Some(true)));
    assert!(effective_keep_awake_active(true, false, Some(false)));
    assert!(effective_keep_awake_active(true, true, Some(true)));
    assert!(
        !effective_keep_awake_active(true, true, Some(false)),
        "Issue #122 regression: AC-only keep-awake must pause on battery power"
    );
    assert!(
        effective_keep_awake_active(true, true, None),
        "Issue #122 regression: desktop Macs / platforms without battery info must fail-open to active"
    );

    // 2. Wire/IPC status serialization contract (zero ABI break on existing KeepAwakeStatus consumers)
    let status = KeepAwakeStatus {
        supported: true,
        enabled: true,
        active: false,
        prevent_lid_sleep: false,
        lid_sleep_supported: true,
        only_on_ac_power: true,
        on_ac_power: Some(false),
        paused_on_battery: true,
        platform: "macos".to_string(),
        method: "caffeinate".to_string(),
        detail: "paused on battery".to_string(),
    };
    let encoded = serde_json::to_string(&status).expect("serialize KeepAwakeStatus");
    let decoded: KeepAwakeStatus =
        serde_json::from_str(&encoded).expect("deserialize KeepAwakeStatus");
    assert_eq!(decoded, status);
    assert!(encoded.contains("\"only_on_ac_power\":true"));
    assert!(encoded.contains("\"on_ac_power\":false"));
    assert!(encoded.contains("\"paused_on_battery\":true"));

    // 3. Cross-layer source invariants: Rust backend + Tauri IPC/tray + TS frontend + all 10 locales
    let root = repo_root();
    let keep_awake_rs =
        fs::read_to_string(root.join("kuku-remote/backend/src/keep_awake.rs")).expect("read keep_awake.rs");
    assert!(
        keep_awake_rs.contains("kuku-keepawake-ac-mon")
            && keep_awake_rs.contains("only_on_ac_power"),
        "Issue #122 regression: keep_awake.rs must maintain AC monitor thread `kuku-keepawake-ac-mon` and `only_on_ac_power` preference"
    );

    let commands_rs =
        fs::read_to_string(root.join("kuku-remote/src-tauri/src/commands.rs")).expect("read commands.rs");
    assert!(
        commands_rs.contains("only_on_ac_power: Option<bool>"),
        "Issue #122 regression: Tauri `set_keep_awake_preferences` must accept optional `only_on_ac_power: Option<bool>` for backward-compatible IPC ABI"
    );

    let tray_rs = fs::read_to_string(root.join("kuku-remote/src-tauri/src/desktop_tray.rs"))
        .expect("read desktop_tray.rs");
    assert!(
        tray_rs.contains("is_keep_awake_enabled()")
            && !tray_rs.contains("is_keep_awake_forced()")
            && tray_rs.contains("set_status_change_callback")
            && tray_rs.contains("\"keep-awake-updated\""),
        "Issue #122 regression: desktop_tray.rs must read user preference via `is_keep_awake_enabled()` (not forced state) and subscribe to AC/battery `set_status_change_callback`"
    );

    for (rel, needle) in [
        ("kuku-remote/src/types/remote.ts", "only_on_ac_power"),
        ("kuku-remote/src/api/remote.ts", "onlyOnAcPower"),
        ("kuku-remote/src/components/SettingsCenterView.tsx", "only_on_ac_power"),
    ] {
        let content = fs::read_to_string(root.join(rel))
            .unwrap_or_else(|e| panic!("failed to read {rel}: {e}"));
        assert!(
            content.contains(needle),
            "Issue #122 regression: {rel} must wire `{needle}`"
        );
    }

    let locales_dir = root.join("kuku-remote/src/i18n/locales");
    let mut locale_count = 0usize;
    for entry in fs::read_dir(&locales_dir).expect("read locales dir").flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        locale_count += 1;
        let json_txt = fs::read_to_string(&path).expect("read locale json");
        assert!(
            json_txt.contains("\"onlyOnAcTitle\"")
                && json_txt.contains("\"onlyOnAcDesc\"")
                && json_txt.contains("\"statusPausedOnBattery\"")
                && json_txt.contains("\"pausedOnBatteryHint\"")
                && json_txt.contains("\"onlyOnAcOnToast\"")
                && json_txt.contains("\"onlyOnAcOffToast\""),
            "Issue #122 regression: locale {} missing keepAwake AC-only i18n keys",
            path.display()
        );
    }
    assert_eq!(
        locale_count, 10,
        "Issue #122 regression: expected 10 locale files under kuku-remote/src/i18n/locales"
    );
}
