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
    let root = repo_root();
    let bridge = fs::read_to_string(root.join("kuku-remote/backend/src/ios_bridge.m"))
        .expect("read ios_bridge.m");

    assert!(
        bridge.contains("dispatch_async(dispatch_get_main_queue()"),
        "BUG-CR-11 regression: ios_bridge.m should schedule UI updates asynchronously via dispatch_async(dispatch_get_main_queue(), ...)"
    );

    // 1. `viewSafeAreaInsetsDidChange` swizzle must defer `kuku_ios_sync_safe_area_css_vars_on_main`
    //    via `kuku_run_on_main_async` so `evaluateJavaScript:` never runs synchronously inside
    //    UIKit's safe-area / CoreAnimation layout pass.
    let safe_area_start = bridge
        .find("SEL selSafeArea = @selector(viewSafeAreaInsetsDidChange);")
        .expect("viewSafeAreaInsetsDidChange swizzle");
    let transition_start = bridge
        .find("SEL selTransition = @selector(viewWillTransitionToSize:withTransitionCoordinator:);")
        .expect("viewWillTransitionToSize swizzle");
    let safe_area_block = &bridge[safe_area_start..transition_start];
    assert!(
        safe_area_block.contains("kuku_run_on_main_async(")
            && safe_area_block.contains("kuku_ios_sync_safe_area_css_vars_on_main("),
        "BUG-CR-11 regression: viewSafeAreaInsetsDidChange swizzle must defer safe-area CSS sync via kuku_run_on_main_async"
    );

    // 2. `kuku_ios_configure_webview_full_bleed_on_main` must keep `[webView setNeedsLayout];`
    //    and MUST NOT force synchronous `[webView layoutIfNeeded];`.
    let full_bleed_start = bridge
        .find("static BOOL kuku_ios_configure_webview_full_bleed_on_main(void) {")
        .expect("kuku_ios_configure_webview_full_bleed_on_main");
    let sync_start = bridge
        .find("static void kuku_ios_schedule_webview_viewport_sync_on_main(BOOL dispatchResizeJs) {")
        .expect("kuku_ios_schedule_webview_viewport_sync_on_main");
    let full_bleed_body = &bridge[full_bleed_start..sync_start];
    assert!(
        full_bleed_body.contains("[webView setNeedsLayout];")
            && !full_bleed_body.contains("[webView layoutIfNeeded]"),
        "BUG-CR-11 regression: kuku_ios_configure_webview_full_bleed_on_main must not call synchronous [webView layoutIfNeeded]"
    );

    // 3. `kuku_ios_biometric_available` must execute `LAContext::canEvaluatePolicy:` directly
    //    off-main-thread without `kuku_run_on_main_bounded`.
    let bio_start = bridge
        .find("int kuku_ios_biometric_available(void) {")
        .expect("kuku_ios_biometric_available");
    let bio_end = bridge
        .find("int kuku_ios_authenticate_biometric(")
        .expect("kuku_ios_authenticate_biometric");
    let bio_body = &bridge[bio_start..bio_end];
    assert!(
        !bio_body.contains("kuku_run_on_main_bounded")
            && bio_body.contains("@autoreleasepool")
            && bio_body.contains("@try")
            && bio_body.contains("@catch"),
        "BUG-CR-11 regression: kuku_ios_biometric_available must run off-main-thread with @autoreleasepool/@try/@catch"
    );

    // 4. `src-tauri/src/lib.rs` must prevent `ControlFlow::ExitWithCode` on iOS both in
    //    `RunEvent::ExitRequested` (`api.prevent_exit()`) and `TauriUiPort::request_exit`.
    let lib_rs = fs::read_to_string(root.join("kuku-remote/src-tauri/src/lib.rs"))
        .expect("read src-tauri/src/lib.rs");
    let req_exit_start = lib_rs
        .find("fn request_exit(&self, code: i32) {")
        .expect("TauriUiPort::request_exit");
    let req_exit_end = lib_rs[req_exit_start..]
        .find("fn mark_quitting(&self)")
        .map(|off| req_exit_start + off)
        .expect("mark_quitting after request_exit");
    let req_exit_body = &lib_rs[req_exit_start..req_exit_end];
    assert!(
        req_exit_body.contains(r#"#[cfg(target_os = "ios")]"#)
            && req_exit_body.contains(r#"#[cfg(not(target_os = "ios"))]"#),
        "BUG-CR-11 regression: TauriUiPort::request_exit must block self.app.exit(code) on iOS"
    );

    // 保留 iOS 条件与分支相邻的断言，同时兼容 Windows 的 CRLF 检出。
    let lib_rs = lib_rs.replace("\r\n", "\n");
    let run_tail = lib_rs
        .find("app.run(|app_handle, event| {")
        .map(|idx| &lib_rs[idx..])
        .expect("app.run closure in lib.rs");
    assert!(
        run_tail.contains("#[cfg(target_os = \"ios\")]\n        if let tauri::RunEvent::ExitRequested { api, .. } = &event")
            && run_tail.contains("api.prevent_exit();"),
        "BUG-CR-11 regression: app.run must intercept RunEvent::ExitRequested with api.prevent_exit() on target_os = \"ios\""
    );

    // 5. `src-tauri/src/commands.rs`: `on_ios_pip_state_changed` must wrap its body in
    //    `catch_unwind` and dispatch `app.emit` via `tauri::async_runtime::spawn`, and
    //    `check_mobile_biometric` must be `async` using `spawn_blocking`.
    let commands_rs = fs::read_to_string(root.join("kuku-remote/src-tauri/src/commands.rs"))
        .expect("read src-tauri/src/commands.rs");
    let pip_cb_start = commands_rs
        .find("extern \"C\" fn on_ios_pip_state_changed(active: i32) {")
        .expect("on_ios_pip_state_changed");
    let pip_cb_end = commands_rs[pip_cb_start..]
        .find("fn extract_pkt_seq(")
        .map(|off| pip_cb_start + off)
        .expect("extract_pkt_seq after on_ios_pip_state_changed");
    let pip_cb_body = &commands_rs[pip_cb_start..pip_cb_end];
    assert!(
        pip_cb_body.contains("std::panic::catch_unwind")
            && pip_cb_body.contains("tauri::async_runtime::spawn(")
            && pip_cb_body.contains("app.emit(\"kuku-system-pip\""),
        "BUG-CR-11 regression: on_ios_pip_state_changed must guard FFI unwind with catch_unwind and dispatch app.emit asynchronously"
    );

    let bio_cmd_start = commands_rs
        .find("pub async fn check_mobile_biometric(app: AppHandle) -> bool {")
        .expect("check_mobile_biometric must be async fn");
    let bio_cmd_end = commands_rs[bio_cmd_start..]
        .find("pub async fn authenticate_mobile_biometric(")
        .map(|off| bio_cmd_start + off)
        .expect("authenticate_mobile_biometric after check_mobile_biometric");
    let bio_cmd_body = &commands_rs[bio_cmd_start..bio_cmd_end];
    assert!(
        bio_cmd_body.contains("spawn_blocking("),
        "BUG-CR-11 regression: check_mobile_biometric must run LAContext::canEvaluatePolicy off the iOS main thread via spawn_blocking"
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

#[test]
fn android_accessibility_touch_synthesizer_prevents_double_tap_and_hold_rapid_click_loop() {
    // Regression for fb_5cac575c (Android -> Android single tap producing 2+ clicks and
    // press-and-hold rapid-clicking):
    // 1. TAP_COALESCE_MS must cover standard >= 100ms human tap durations so single taps coalesce
    //    into one atomic `willContinue = false` stroke instead of splitting across Binder slices.
    // 2. HOLD_STATIONARY_SLICE_MS must avoid 28-40ms Binder continuation churn on stationary holds.
    // 3. `onCancelled` MUST NOT dispatch `dispatchTrackedRescueTap` (causes phantom double-taps
    //    after an already-accepted touch) and MUST suppress cancelled active holds until `UP`
    //    (`suppressedUntilUp = true`) instead of restarting `StrokeDescription` in a rapid-click loop.
    let synth_path = repo_root()
        .join("kuku-remote/plugins/tauri-plugin-kuku-android/src/agentMain/kotlin/com/kukuvm/remote/agent/AccessibilitySlotSynthesizer.kt");
    let src = fs::read_to_string(&synth_path).expect("read AccessibilitySlotSynthesizer.kt");

    assert!(
        src.contains("private const val TAP_COALESCE_MS = 110L"),
        "fb_5cac575c: TAP_COALESCE_MS must stay >= 100ms (110L) so normal taps coalesce atomically"
    );
    assert!(
        src.contains("private const val HOLD_STATIONARY_SLICE_MS = 100L"),
        "fb_5cac575c: HOLD_STATIONARY_SLICE_MS must stay >= 100ms to prevent Binder race cancels during long-press"
    );
    assert!(
        src.contains("var downDispatched: Boolean = false")
            && src.contains("var suppressedUntilUp: Boolean = false"),
        "fb_5cac575c: SlotState must track downDispatched and suppressedUntilUp"
    );

    let on_cancelled_start = src
        .find("override fun onCancelled(gestureDescription: GestureDescription?)")
        .expect("onCancelled callback");
    let after_on_cancelled = &src[on_cancelled_start..];
    let on_cancelled_end = after_on_cancelled
        .find("var skippedByEpoch = false")
        .expect("end of callback block");
    let on_cancelled_body = &after_on_cancelled[..on_cancelled_end];

    assert!(
        !on_cancelled_body.contains("dispatchTrackedRescueTap"),
        "fb_5cac575c: onCancelled MUST NEVER fire dispatchTrackedRescueTap on an already-accepted gesture"
    );
    assert!(
        on_cancelled_body.contains("s.suppressedUntilUp = true"),
        "fb_5cac575c: onCancelled must suppress cancelled held slots until UP instead of looping ACTION_DOWN"
    );
    assert!(
        src.contains("val isRejectedAtomicTap = meta.wasClosing")
            && src.contains("!meta.wasContinuation")
            && src.contains("!s.downDispatched"),
        "fb_5cac575c: rescue tap is only allowed when dispatchGesture synchronously returned false on an atomic non-continuation tap"
    );
}

#[test]
fn android_sleep_respect_and_legacy_webview_feedback_vh_fallback_invariants() {
    // Regression for fb_6b524e2c:
    // 1. Android MediaProjection service must release its screen wakelock immediately on
    //    ACTION_SCREEN_OFF and default requestSyncFrame(wakeIfScreenOff = false) so passive
    //    keyframe/static-screen ticks never keep waking a sleeping phone.
    // 2. Feedback modal CSS must include `vh` fallbacks before `dvh` for older Android WebViews
    //    (e.g. Xiaomi 8 MIUI / Chrome < 108) so height is never dropped under `overflow: hidden`.
    let mp_path = repo_root()
        .join("kuku-remote/plugins/tauri-plugin-kuku-android/src/agentMain/kotlin/com/kukuvm/remote/agent/KukuMediaProjectionService.kt");
    let mp_src = fs::read_to_string(&mp_path).expect("read KukuMediaProjectionService.kt");

    assert!(
        mp_src.contains("fun requestSyncFrame(wakeIfScreenOff: Boolean = false)"),
        "fb_6b524e2c: KukuMediaProjectionService.requestSyncFrame must default wakeIfScreenOff = false"
    );
    let screen_off_pos = mp_src
        .find("Intent.ACTION_SCREEN_OFF ->")
        .expect("ACTION_SCREEN_OFF branch");
    let screen_on_pos = mp_src[screen_off_pos..]
        .find("Intent.ACTION_SCREEN_ON")
        .expect("ACTION_SCREEN_ON branch");
    let screen_off_body = &mp_src[screen_off_pos..screen_off_pos + screen_on_pos];
    assert!(
        screen_off_body.contains("releaseSessionScreenWakeLock()"),
        "fb_6b524e2c: ACTION_SCREEN_OFF must immediately release session screen wakelock"
    );

    let ws_css = fs::read_to_string(repo_root().join("kuku-remote/src/workspace.css"))
        .expect("read workspace.css");
    assert!(
        ws_css.contains("height:min(92vh,640px); height:min(92dvh,640px);"),
        "fb_6b524e2c: .ku-feedback must provide vh fallback before dvh for older Android WebViews"
    );
}

#[test]
fn desktop_topbar_hud_toggle_controls_fps_and_locks_metric_widths() {
    // Regression for fb_96da09fc:
    // Clicking the topbar FPS/stats toggle must toggle BOTH FPS and speed (not speed alone),
    // and speed/FPS/RTT spans must reserve fixed tabular-nums widths so the floating topbar
    // never jitters horizontally as network speed fluctuates.
    let bar_src = fs::read_to_string(
        repo_root().join("kuku-remote/src/components/DesktopStageBar.tsx"),
    )
    .expect("read DesktopStageBar.tsx");
    assert!(
        bar_src.contains("{showHudStats && (")
            && bar_src.contains("className=\"kr-pro-hud-metric kr-pro-hud-fps\"")
            && bar_src.contains("{showHudStats && barLayout.showHudSpeed && ("),
        "fb_96da09fc: DesktopStageBar must gate both FPS and speed on showHudStats without unmounting speed on idle"
    );

    let styles_css = fs::read_to_string(repo_root().join("kuku-remote/src/styles.css"))
        .expect("read styles.css");
    assert!(
        styles_css.contains(".kr-pro-hud-fps")
            && styles_css.contains(".kr-pro-hud-speed")
            && styles_css.contains("min-width: 68px;"),
        "fb_96da09fc: styles.css must pin tabular-nums min-widths on topbar FPS/RTT/speed metrics"
    );
}

#[test]
fn issue_127_ios16_safe_area_webcontent_recovery_and_quality_rpc_contracts() {
    let root = repo_root();

    // 1. iOS bridge: native safeAreaInsets -> CSS vars on initial setup & viewport sync,
    //    plus Tauri-safe WKWebView WebContent termination recovery.
    let ios_bridge = fs::read_to_string(root.join("kuku-remote/backend/src/ios_bridge.m"))
        .expect("read ios_bridge.m");
    assert!(
        ios_bridge.contains("safeAreaInsets")
            && ios_bridge.contains("--kuku-safe-top")
            && ios_bridge.contains("--kuku-safe-right")
            && ios_bridge.contains("--kuku-safe-bottom")
            && ios_bridge.contains("--kuku-safe-left"),
        "Issue #127 regression: ios_bridge.m must inject all four --kuku-safe-* CSS vars from safeAreaInsets"
    );

    let full_bleed_start = ios_bridge
        .find("static BOOL kuku_ios_configure_webview_full_bleed_on_main(void) {")
        .expect("kuku_ios_configure_webview_full_bleed_on_main definition");
    let sync_start = ios_bridge
        .find("static void kuku_ios_schedule_webview_viewport_sync_on_main(BOOL dispatchResizeJs) {")
        .expect("kuku_ios_schedule_webview_viewport_sync_on_main definition");
    let reapply_start = ios_bridge
        .find("static void kuku_ios_reapply_display_state_on_main(void) {")
        .expect("kuku_ios_reapply_display_state_on_main definition");
    let full_bleed_body = &ios_bridge[full_bleed_start..sync_start];
    let sync_body = &ios_bridge[sync_start..reapply_start];
    assert!(
        full_bleed_body.contains("kuku_ios_sync_safe_area_css_vars_on_main(webView)")
            && full_bleed_body.contains("kuku_ios_install_webview_recovery_delegate_on_main(webView)"),
        "Issue #127 regression: kuku_ios_configure_webview_full_bleed_on_main must sync safe-area CSS vars and install WebContent recovery delegate"
    );
    assert!(
        sync_body.contains("kuku_ios_sync_safe_area_css_vars_on_main("),
        "Issue #127 regression: kuku_ios_schedule_webview_viewport_sync_on_main must re-inject safe-area CSS vars on every delayed orientation/viewport sync"
    );
    assert!(
        ios_bridge.contains("webViewWebContentProcessDidTerminate:")
            && ios_bridge.contains("kuku_ios_schedule_webcontent_recovery_on_main")
            && ios_bridge.contains("setNavigationDelegate:"),
        "Issue #127 regression: ios_bridge.m must handle webViewWebContentProcessDidTerminate: safely without breaking Tauri navigationDelegate"
    );

    // 2. CSS: landscape edge toolbar clears Dynamic Island, and .kr-kuku-sheet avoids nested blur.
    let styles_css = fs::read_to_string(root.join("kuku-remote/src/styles.css"))
        .expect("read styles.css");
    let landscape_edge_start = styles_css
        .find(".kr-stage-main.kr-landscape-mode .kr-kuku-edge-zones {")
        .expect("landscape edge zones rule");
    let landscape_edge_end = styles_css[landscape_edge_start..]
        .find('}')
        .expect("closing brace for landscape edge zones");
    let landscape_edge_body =
        &styles_css[landscape_edge_start..landscape_edge_start + landscape_edge_end];
    assert!(
        landscape_edge_body.contains(
            "left: calc(var(--kr-stage-safe-left, max(var(--kuku-safe-left, 0px), env(safe-area-inset-left, 0px))) + 6px);"
        ),
        "Issue #127 regression: .kr-stage-main.kr-landscape-mode .kr-kuku-edge-zones must offset past --kr-stage-safe-left + 6px to clear Dynamic Island"
    );

    for selector in [".kr-kuku-card-group {", ".kr-kuku-quick-tile {"] {
        let start = styles_css
            .find(selector)
            .unwrap_or_else(|| panic!("missing CSS selector {selector}"));
        let end = styles_css[start..].find('}').expect("closing brace");
        let block = &styles_css[start..start + end];
        assert!(
            !block.contains("backdrop-filter"),
            "Issue #127 regression: {selector} inside .kr-kuku-sheet must NOT nest backdrop-filter (causes iOS 16 WebKit GPUProcess freeze over live video)"
        );
    }

    // 3. App.tsx: unconditional lastAppliedStreamQualityRef dedup + 150ms trailing coalesce in handleApplyStreamQuality.
    let app_tsx =
        fs::read_to_string(root.join("kuku-remote/src/App.tsx")).expect("read App.tsx");
    let auto_sig_pos = app_tsx
        .find("const nextQualitySig = buildStreamQualitySignature(")
        .expect("auto-quality nextQualitySig");
    let send_quality_pos = app_tsx[auto_sig_pos..]
        .find("const sendQuality = () => {")
        .expect("auto-quality sendQuality");
    let auto_dedup_window = &app_tsx[auto_sig_pos..auto_sig_pos + send_quality_pos];
    assert!(
        auto_dedup_window.contains("lastAppliedStreamQualityRef.current?.hostId === activeHostId")
            && auto_dedup_window.contains("lastAppliedStreamQualityRef.current.sig === nextQualitySig")
            && !auto_dedup_window.contains("prevTrigger.activeTargetId !== nextTrigger.activeTargetId"),
        "Issue #127 regression: auto-quality useEffect must unconditionally deduplicate identical lastAppliedStreamQualityRef signatures"
    );

    let apply_start = app_tsx
        .find("const handleApplyStreamQuality = useCallback(")
        .expect("handleApplyStreamQuality");
    let toggle_yuv_pos = app_tsx[apply_start..]
        .find("const handleTogglePreferYuv444 = useCallback(")
        .expect("handleTogglePreferYuv444");
    let apply_body = &app_tsx[apply_start..apply_start + toggle_yuv_pos];
    assert!(
        apply_body.contains("streamQualityCoalesceTimerRef")
            && apply_body.contains("pendingStreamQualityRpcRef")
            && apply_body.contains("}, 150);")
            && app_tsx.contains("clearPendingStreamQualityCoalesce"),
        "Issue #127 regression: handleApplyStreamQuality must coalesce rapid taps with a 150ms trailing timer and clean up pending timers"
    );

    // 4. iOS 16 (< 17) WebKit GPUProcess deep protection (#127 follow-up):
    //    - ios_bridge.m & main.tsx/remote.ts mark `data-ios-legacy-backdrop="1"` on iOS < 17
    //    - styles.css disables backdrop-filter on live-stage overlays & sheets for iOS < 17
    //    - crispCanvas.ts caps 2D backing canvas to 2560x1440 on iOS < 17
    //    - h264Decoder.ts grants 4 in-flight HW decodes to iOS/iPadOS as well as Android
    assert!(
        ios_bridge.contains("operatingSystemVersion.majorVersion < 17")
            && ios_bridge.contains("r.dataset.iosLegacyBackdrop='1';"),
        "Issue #127 regression: ios_bridge.m must stamp data-ios-legacy-backdrop=1 on iOS < 17"
    );
    let remote_ts =
        fs::read_to_string(root.join("kuku-remote/src/api/remote.ts")).expect("read remote.ts");
    let main_tsx =
        fs::read_to_string(root.join("kuku-remote/src/main.tsx")).expect("read main.tsx");
    assert!(
        remote_ts.contains("export function isLegacyIosClient(")
            && main_tsx.contains("isLegacyIosClient()")
            && main_tsx.contains("iosLegacyBackdrop = \"1\""),
        "Issue #127 regression: remote.ts & main.tsx must eagerly set data-ios-legacy-backdrop=1 on iOS < 17"
    );
    assert!(
        styles_css.contains(":root[data-ios-legacy-backdrop=\"1\"] .kr-kuku-sheet")
            && styles_css.contains(":root[data-ios-legacy-backdrop=\"1\"] .kr-stage-main .kr-kuku-bottom-bar"),
        "Issue #127 regression: styles.css must disable backdrop-filter over live canvas on iOS < 17"
    );
    let crisp_ts = fs::read_to_string(root.join("kuku-remote/src/utils/crispCanvas.ts"))
        .expect("read crispCanvas.ts");
    assert!(
        crisp_ts.contains("private isIosLegacy: boolean;")
            && crisp_ts.contains("const maxEdge = this.isIosLegacy ? (legacy720 ? 1280 : 1920) : 4096;")
            && crisp_ts.contains("private lastIosLegacyVideoFrame: VideoFrame | null = null;"),
        "Issue #127 Round 19 regression: crispCanvas.ts must cap iOS < 17 2D backing canvas to 1920x1080 (1280x720 at <=720p) and defer 1-frame VideoFrame.close()"
    );
    let h264_ts = fs::read_to_string(root.join("kuku-remote/src/utils/h264Decoder.ts"))
        .expect("read h264Decoder.ts");
    assert!(
        h264_ts.contains("Android|iPhone|iPad|iPod")
            && h264_ts.contains("MOBILE_MAX_IN_FLIGHT_HW_DECODES")
            && h264_ts.contains("bypassSpsVuiRewrite")
            && h264_ts.contains("recentH264ErrorTimestamps"),
        "Issue #127 regression: h264Decoder.ts must allow 4 in-flight HW decodes on iOS/iPadOS, preserve raw SPS on legacy iOS, and escalate mid-session Decoder failures via 60s window"
    );

    // 5. Issue #127 / fb_7b04c0e6 real-device v0.1.9.055 follow-up:
    //    - ios_bridge.m syncs safe-area CSS vars on physical rotation (viewSafeAreaInsetsDidChange
    //      & viewWillTransitionToSize:withTransitionCoordinator: & UIDeviceOrientationDidChangeNotification)
    //    - styles.css must NOT hardcode a dark background onto light-theme .kr-kuku-sheet, and must
    //      disable backdrop-filter on .kr-stage-signal-popup
    //    - workspace.css must lock landscape right-rail icons against shrinking on click
    assert!(
        ios_bridge.contains("@selector(viewSafeAreaInsetsDidChange)")
            && ios_bridge.contains("@selector(viewWillTransitionToSize:withTransitionCoordinator:)")
            && ios_bridge.contains("UIDeviceOrientationDidChangeNotification"),
        "Issue #127 regression: ios_bridge.m must resync --kuku-safe-* on physical rotation and safeAreaInsets changes"
    );
    assert!(
        styles_css.contains(":root[data-ios-legacy-backdrop=\"1\"] .kr-stage-signal-popup")
            && !styles_css.contains(":root[data-ios-legacy-backdrop=\"1\"] .kr-kuku-sheet {\n  background: rgba(18, 20, 28, 0.96) !important;"),
        "Issue #127 regression: styles.css must keep .kr-kuku-sheet theme-aware (no forced black background in Light Theme) and strip blur from .kr-stage-signal-popup"
    );
    let workspace_css =
        fs::read_to_string(root.join("kuku-remote/src/workspace.css")).expect("read workspace.css");
    assert!(
        workspace_css.contains("width: 19px !important; height: 19px !important;")
            && workspace_css.contains(".kr-stage-main.kr-landscape-mode .kr-kuku-bottom-bar .kr-kuku-bar-btn:active"),
        "Issue #127 regression: workspace.css must lock landscape right-rail button icons against click shrinking"
    );
}

#[test]
fn pr_129_headless_file_transfer_and_plugin_transfer_only_contracts() {
    let root = repo_root();
    let sandbox_tsx = fs::read_to_string(
        root.join("kuku-remote/src/plugins/PluginIframeSandbox.tsx"),
    )
    .expect("read PluginIframeSandbox.tsx");
    assert!(
        sandbox_tsx.contains("transferOnly?: boolean;")
            && sandbox_tsx.contains("transferOnly: Boolean(params.transferOnly)")
            && sandbox_tsx.contains("hasAnyFsScope(permSet)"),
        "PR #129 + plugin transfer regression: PluginIframeSandbox must allow fs-scoped plugins to call devices.connect with transferOnly=true"
    );
    let app_tsx =
        fs::read_to_string(root.join("kuku-remote/src/App.tsx")).expect("read App.tsx");
    assert!(
        app_tsx.contains("if (transferOnly)")
            && app_tsx.contains("activateConnectedHost(view, targetId, \"none\")")
            && app_tsx.contains("markHostSessionChannel(view.host_id, \"transfer\")"),
        "PR #129 + plugin transfer regression: App.tsx onConnectDevice(transferOnly) must establish headless transfer-only KRP session without opening desktop stage"
    );
    let catalog_ts = fs::read_to_string(
        root.join("kuku-remote/src/plugins/officialCatalog.ts"),
    )
    .expect("read officialCatalog.ts");
    assert!(
        catalog_ts.contains("id: \"kuku.folder-mapping\"")
            && catalog_ts.contains("version: \"1.1.1\""),
        "PR #129 + plugin transfer regression: officialCatalog.ts must bump kuku.folder-mapping to 1.1.1"
    );
    let fm_js_path = root.join("kuku-plugins/plugins/kuku.folder-mapping/ui/app.js");
    if root.mono_root.is_some() || fm_js_path.exists() {
        let fm_js = fs::read_to_string(&fm_js_path).expect("read kuku.folder-mapping/ui/app.js");
        assert!(
            fm_js.contains("ensureTransferHostConnected")
                && fm_js.contains("devices.listInventory")
                && fm_js.contains("transferOnly: true"),
            "PR #129 + plugin transfer regression: kuku.folder-mapping must list connectable inventory devices and auto-connect transferOnly without opening desktop"
        );
    }
}

#[test]
fn pr_128_windows_default_lockapp_curtain_and_i18n_windows_path_contracts() {
    let root = repo_root();
    let win_rs = fs::read_to_string(root.join("kuku-remote/backend/src/desktop_host_windows.rs"))
        .expect("read desktop_host_windows.rs");
    assert!(
        win_rs.contains("fn probe_external_curtain(")
            && win_rs.contains("enum Session")
            && win_rs.contains("fn locked_session() -> Option<Session>")
            && win_rs.contains("LAST_CURTAIN_TAP")
            && win_rs.contains("fn decide_external_curtain_probe(")
            && win_rs.contains("lower.starts_with(\"neues \")"),
        "PR #128 regression: desktop_host_windows.rs must keep Default-desktop LockApp curtain probe, 18s coalesce, security matrix helper, and German 'neues ' exclusion"
    );

    let i18n_mjs =
        fs::read_to_string(root.join("kuku-remote/scripts/i18n.mjs")).expect("read i18n.mjs");
    assert!(
        i18n_mjs.contains("path.relative(SRC_DIR, file).replace(/\\\\/g, \"/\")"),
        "PR #128 regression: i18n.mjs must normalize Windows backslashes before checking startsWith(\"i18n/\")"
    );
}

#[test]
fn issue_127_ios16_v057_dynamic_island_specificity_and_fast_annexb_contracts() {
    let root = repo_root();

    // 1. styles.css: CSS rotated safe-area remapping must outrank (0,4,0) immersive-stage
    //    defaults via (0,6,0) selector, top-hud reveal tab adds +6px gutter, and mobile
    //    landscape pages include --kuku-safe-left / --kuku-safe-right.
    let styles_css =
        fs::read_to_string(root.join("kuku-remote/src/styles.css")).expect("read styles.css");
    assert!(
        styles_css.contains(
            ".kr-shell.kr-is-mobile.kr-mobile-immersive-stage .kr-stage-main:not(.kr-desktop-pro-stage).kr-css-rotated-90"
        ) && styles_css.contains(
            ".kr-shell.kr-is-mobile.kr-mobile-immersive-stage .kr-stage-main:not(.kr-desktop-pro-stage).kr-css-rotated-neg-90"
        ),
        "Issue #127 v0.1.9.057 regression: .kr-css-rotated-90 / -neg-90 must use (0,6,0) specificity so --kr-stage-safe-left is never overridden by (0,4,0) immersive-stage rule"
    );
    assert!(
        styles_css.contains(
            "left: calc(var(--kr-stage-safe-left, max(var(--kuku-safe-left, 0px), env(safe-area-inset-left, 0px))) + 6px);"
        ),
        "Issue #127 v0.1.9.057 regression: .kr-kuku-top-hud-reveal-tab must offset by + 6px past --kr-stage-safe-left"
    );
    assert!(
        styles_css.contains("padding-left: max(20px, var(--kuku-safe-left, 0px), env(safe-area-inset-left, 0px));")
            && styles_css.contains("max(12px, var(--kuku-safe-left, 0px), env(safe-area-inset-left, 0px))"),
        "Issue #127 v0.1.9.057 regression: .kr-dashboard & .kr-transfer-scroll must respect --kuku-safe-left in landscape"
    );

    // 2. touchKeymap.css & workspace.css: use --kuku-safe-left / --kr-stage-safe-left everywhere.
    let tkm_css = fs::read_to_string(root.join("kuku-remote/src/styles/touchKeymap.css"))
        .expect("read touchKeymap.css");
    assert!(
        tkm_css.contains(
            "left: max(12px, var(--kr-stage-safe-left, 0px), var(--kuku-safe-left, 0px), env(safe-area-inset-left, 0px));"
        ) && tkm_css.contains(
            "padding-left: max(var(--kr-stage-safe-left, 0px), var(--kuku-safe-left, 0px), env(safe-area-inset-left, 0px));"
        ),
        "Issue #127 v0.1.9.057 regression: touchKeymap.css must clear Dynamic Island via --kr-stage-safe-left and --kuku-safe-left"
    );
    let workspace_css =
        fs::read_to_string(root.join("kuku-remote/src/workspace.css")).expect("read workspace.css");
    assert!(
        workspace_css.contains("max(12px, var(--kuku-safe-left, 0px), env(safe-area-inset-left, 0px))"),
        "Issue #127 v0.1.9.057 regression: workspace.css .ku-plugins-page must clear Dynamic Island via --kuku-safe-left"
    );

    // 3. ios_bridge.m: boot swizzle inside full-bleed setup, 3-tap orientation resync (120/350/650ms),
    //    MAX(win, webView) safeAreaInsets, and Dynamic Island / FaceID landscape safety floor.
    let ios_bridge = fs::read_to_string(root.join("kuku-remote/backend/src/ios_bridge.m"))
        .expect("read ios_bridge.m");
    let full_bleed_start = ios_bridge
        .find("static BOOL kuku_ios_configure_webview_full_bleed_on_main(void) {")
        .expect("kuku_ios_configure_webview_full_bleed_on_main");
    let sync_start = ios_bridge
        .find("static void kuku_ios_schedule_webview_viewport_sync_on_main(BOOL dispatchResizeJs) {")
        .expect("kuku_ios_schedule_webview_viewport_sync_on_main");
    let full_bleed_body = &ios_bridge[full_bleed_start..sync_start];
    assert!(
        full_bleed_body.contains("kuku_ios_install_vc_swizzle_on_main(win.rootViewController)"),
        "Issue #127 v0.1.9.057 regression: kuku_ios_configure_webview_full_bleed_on_main must install VC swizzle at boot"
    );
    assert!(
        ios_bridge.contains("{ 120, 350, 650 }")
            && ios_bridge.contains("g_kuku_max_portrait_top_inset")
            && ios_bridge.contains("UIUserInterfaceIdiomPhone")
            && ios_bridge.contains("MAX(winInsets.left, wvInsets.left)"),
        "Issue #127 v0.1.9.057 regression: ios_bridge.m must schedule 120/350/650ms orientation resyncs, MAX win/webView insets, and enforce Dynamic Island landscape floor"
    );

    // 4. h264Decoder.ts: Round 19 (#127) keeps iOS < 17 WebKit strictly on prefer-hardware + avcC +
    //    native SPS (never toggling to no-preference or prefer-software/Annex-B), sets
    //    optimizeForLatency=false on iOS < 17 to avoid 15s GPUProcess IPC deadlocks, caps in-flight
    //    queue to 2, gates keyframes on decodeQueueSize, and enforces strict H.264 IDR (NAL 5) verification.
    let h264_ts = fs::read_to_string(root.join("kuku-remote/src/utils/h264Decoder.ts"))
        .expect("read h264Decoder.ts");
    assert!(
        h264_ts.contains("!this.legacyIosWebKit &&")
            && h264_ts.contains("resolveEffectiveMaxInFlightForPlatform")
            && !h264_ts.contains("keeping avcC + native SPS, toggling hwAccel")
            && h264_ts.contains("resetting decoder before IDR")
            && h264_ts.contains("without IDR NAL 5; downgrading to delta"),
        "Issue #127 Round 19 regression: h264Decoder.ts must keep iOS < 17 locked to prefer-hardware + avcC, never toggle no-preference, cap in-flight queue, guard IDR queue depth, and verify NAL 5"
    );
}

#[test]
fn issue_127_ios_webcontent_process_termination_diag_logging_contracts() {
    let root = repo_root();

    let ios_bridge = fs::read_to_string(root.join("kuku-remote/backend/src/ios_bridge.m"))
        .expect("read ios_bridge.m");
    let rec_start = ios_bridge
        .find("static void kuku_ios_schedule_webcontent_recovery_on_main(id terminatedWebView) {")
        .expect("kuku_ios_schedule_webcontent_recovery_on_main definition");
    let del_start = ios_bridge[rec_start..]
        .find("@interface KukuIosWebViewRecoveryDelegate")
        .expect("KukuIosWebViewRecoveryDelegate interface");
    let rec_body = &ios_bridge[rec_start..rec_start + del_start];
    assert!(
        ios_bridge.contains("extern void kuku_ios_record_webview_diag(const char *tag, const char *msg);")
            && rec_body.contains("kuku_ios_record_webview_diag(\"ios.webview\"")
            && rec_body.contains("webViewWebContentProcessDidTerminate"),
        "Issue #127 Round 16 regression: ios_bridge.m must log webViewWebContentProcessDidTerminate to kuku-diag.log via kuku_ios_record_webview_diag"
    );

    let backend_lib = fs::read_to_string(root.join("kuku-remote/backend/src/lib.rs"))
        .expect("read backend/src/lib.rs");
    let diag_start = backend_lib
        .find("pub unsafe extern \"C\" fn kuku_ios_record_webview_diag(")
        .expect("kuku_ios_record_webview_diag export in backend/src/lib.rs");
    let diag_tail = &backend_lib[diag_start..];
    assert!(
        backend_lib.contains("#[cfg(target_os = \"ios\")]")
            && diag_tail.contains("kuku_proto::record_diag(kuku_proto::DiagLevel::Warn"),
        "Issue #127 Round 16 regression: backend/src/lib.rs must export #[cfg(target_os = \"ios\")] kuku_ios_record_webview_diag calling kuku_proto::record_diag(Warn, ...)"
    );
}

#[test]
fn issue_131_view_only_mode_embedded_remote_cursor_contracts() {
    let root = repo_root();

    let app_tsx =
        fs::read_to_string(root.join("kuku-remote/src/App.tsx")).expect("read App.tsx");
    assert!(
        app_tsx.contains("const wantEmbeddedRemoteCursor = Boolean(")
            && app_tsx.contains("(relativeMouseLocked || viewOnlyMode)")
            && app_tsx.contains("remoteApi.setRemoteCursorCapture(hid, tid, true)")
            && app_tsx.contains("remoteApi.setRemoteCursorCapture(hid, tid, false)"),
        "Issue #131 regression: App.tsx must enable setRemoteCursorCapture(..., true) when View-Only mode is active on desktop stage and clean up with false"
    );

    let exit_start = app_tsx
        .find("const exitRelativeMouseLock = useCallback(")
        .expect("exitRelativeMouseLock definition");
    let enter_start = app_tsx[exit_start..]
        .find("const enterRelativeMouseLock = useCallback(")
        .expect("enterRelativeMouseLock definition");
    let exit_body = &app_tsx[exit_start..exit_start + enter_start];
    assert!(
        exit_body.contains("if (!viewOnlyModeRef.current)")
            && exit_body.contains("setRemoteCursorCapture(hid, tid, false)"),
        "Issue #131 regression: exitRelativeMouseLock must NOT disable setRemoteCursorCapture while viewOnlyModeRef.current is true"
    );

    let stage_tsx = fs::read_to_string(root.join("kuku-remote/src/components/RemoteStageView.tsx"))
        .expect("read RemoteStageView.tsx");
    let cursor_start = stage_tsx
        .find("const desktopCanvasCursor =")
        .expect("desktopCanvasCursor definition");
    let cursor_end = stage_tsx[cursor_start..]
        .find("const desktopRemoteCursorActive =")
        .expect("desktopRemoteCursorActive definition");
    let cursor_block = &stage_tsx[cursor_start..cursor_start + cursor_end];
    assert!(
        cursor_block.contains("viewOnlyMode && !isMobile")
            && cursor_block.contains("\"default\""),
        "Issue #131 regression: RemoteStageView.tsx must keep desktopCanvasCursor = \"default\" in desktop viewOnlyMode"
    );
}

#[test]
fn issue_136_android_zombie_virtual_display_watchdog_recreate_and_reauth_contracts() {
    let mp_path = repo_root().join(
        "kuku-remote/plugins/tauri-plugin-kuku-android/src/agentMain/kotlin/com/kukuvm/remote/agent/KukuMediaProjectionService.kt",
    );
    let src = fs::read_to_string(&mp_path).expect("read KukuMediaProjectionService.kt");

    // 1. State tracking & watchdog entrypoints
    for needle in [
        "private val zombieRecoveryInProgress = AtomicBoolean(false)",
        "private val vdRecreateAttempted = AtomicBoolean(false)",
        "private val rgbaFallbackPendingFirstFrame = AtomicBoolean(false)",
        "private val rgbaFramesSinceFallback = AtomicLong(0L)",
        "private fun cancelZombieDisplayWatchdog(",
        "private fun scheduleZombieDisplayWatchdog()",
        "private fun handleZombieProjectionDetected(reason: String)",
    ] {
        assert!(
            src.contains(needle),
            "Issue #136 regression: KukuMediaProjectionService.kt missing `{needle}`"
        );
    }

    // 2. scheduleZombieDisplayWatchdog: API 34+ single-use guard + false-positive guards
    let sched_start = src
        .find("private fun scheduleZombieDisplayWatchdog()")
        .expect("scheduleZombieDisplayWatchdog definition");
    let handle_start = src[sched_start..]
        .find("private fun handleZombieProjectionDetected(reason: String)")
        .map(|off| sched_start + off)
        .expect("handleZombieProjectionDetected definition");
    let sched_body = &src[sched_start..handle_start];
    assert!(
        sched_body.contains("Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE")
            && sched_body.contains("vdRecreateAttempted.compareAndSet(false, true)")
            && sched_body.contains("mp.createVirtualDisplay(")
            && sched_body.contains("handleZombieProjectionDetected(\"vd_recreate_failed\")")
            && sched_body.contains("handleZombieProjectionDetected(\"zero_layer_zombie_display\")"),
        "Issue #136 regression: scheduleZombieDisplayWatchdog must guard VirtualDisplay recreate strictly to API < UPSIDE_DOWN_CAKE (API <= 33) and escalate failures to handleZombieProjectionDetected"
    );
    assert!(
        sched_body.contains("isDisplayInteractiveAndOn()")
            && sched_body.contains("SensitiveAppPrivacyShield.isShieldActive()")
            && sched_body.contains("currentActiveSessionCount()")
            && sched_body.contains("rgbaFramesSinceFallback.get() > 0L"),
        "Issue #136 regression: scheduleZombieDisplayWatchdog must guard against screen-off, 0-session idle, privacy shield, and active RGBA frames false positives"
    );

    // 3. handleZombieProjectionDetected: idempotent teardown + controller notify + reauth notice + stopSelf
    let handle_end = src[handle_start..]
        .find("private fun dispatchEncodedAccessUnit(")
        .map(|off| handle_start + off)
        .expect("dispatchEncodedAccessUnit after handleZombieProjectionDetected");
    let handle_body = &src[handle_start..handle_end];
    assert!(
        handle_body.contains("zombieRecoveryInProgress.compareAndSet(false, true)")
            && handle_body.contains(
                "KukuAccessibilityService.triggerEmergencyDisconnect(\"media_projection_stopped\")"
            )
            && handle_body.contains("stopCaptureInternal()")
            && handle_body.contains("postReauthRequiredNotification()")
            && handle_body.contains("stopSelf()"),
        "Issue #136 regression: handleZombieProjectionDetected must be idempotent, trigger media_projection_stopped emergency disconnect, stop capture, post reauth notification, and stopSelf"
    );

    // 4. Prevent infinite stalled-H264 reset & DPI-wiggle loop during RGBA fallback / zombie recovery
    let wake_start = src
        .find("private val postWakeRecoverRunnable = Runnable {")
        .expect("postWakeRecoverRunnable");
    let bounds_start = src[wake_start..]
        .find("private fun reconfigureIfBoundsChanged()")
        .map(|off| wake_start + off)
        .expect("reconfigureIfBoundsChanged");
    let rot_start = src[bounds_start..]
        .find("private fun scheduleRotationChecks(")
        .map(|off| bounds_start + off)
        .expect("scheduleRotationChecks");
    let wake_body = &src[wake_start..bounds_start];
    let bounds_body = &src[bounds_start..rot_start];
    assert!(
        wake_body.contains("!zombieRecoveryInProgress.get() && !rgbaFallbackPendingFirstFrame.get()")
            && bounds_body.contains("!zombieRecoveryInProgress.get() && !rgbaFallbackPendingFirstFrame.get()"),
        "Issue #136 regression: postWakeRecoverRunnable & reconfigureIfBoundsChanged must not reset h264RuntimeStalled while RGBA fallback watchdog or zombie recovery is active"
    );

    let shape_start = src
        .find("private fun updateStreamShapeInternal(")
        .expect("updateStreamShapeInternal");
    let mode_start = src[shape_start..]
        .find("private fun setCaptureModeInternal(")
        .map(|off| shape_start + off)
        .expect("setCaptureModeInternal");
    let shape_body = &src[shape_start..mode_start];
    assert!(
        shape_body.contains("!zombieRecoveryInProgress.get() && !rgbaFallbackPendingFirstFrame.get()"),
        "Issue #136 regression: updateStreamShapeInternal must not reset h264RuntimeStalled while RGBA fallback watchdog or zombie recovery is active"
    );

    // 5. Watchdog cancellation on ACTION_SCREEN_OFF, 0 sessions, and real RGBA frames
    let screen_off_pos = src
        .find("Intent.ACTION_SCREEN_OFF ->")
        .expect("ACTION_SCREEN_OFF");
    let screen_on_pos = src[screen_off_pos..]
        .find("Intent.ACTION_SCREEN_ON")
        .map(|off| screen_off_pos + off)
        .expect("ACTION_SCREEN_ON");
    assert!(
        src[screen_off_pos..screen_on_pos].contains("cancelZombieDisplayWatchdog()"),
        "Issue #136 regression: ACTION_SCREEN_OFF must cancel zombie display watchdog"
    );

    let extract_start = src
        .find("private fun extractLatestFrame(")
        .expect("extractLatestFrame");
    let ensure_notif_start = src[extract_start..]
        .find("private fun ensureNotificationChannel()")
        .map(|off| extract_start + off)
        .expect("ensureNotificationChannel");
    let extract_body = &src[extract_start..ensure_notif_start];
    assert!(
        extract_body.contains("rgbaFramesSinceFallback.incrementAndGet()")
            && extract_body.contains("cancelZombieDisplayWatchdog()"),
        "Issue #136 regression: extractLatestFrame must increment rgbaFramesSinceFallback and cancel zombie watchdog once real frames flow"
    );

    assert!(
        src.contains("录屏授权已失效或被其他应用占用，请点击重新授权"),
        "Issue #136 regression: postReauthRequiredNotification must mention screen capture expiry or preemption by another app"
    );
}

#[test]
fn issue_137_macos_headless_fit_window_reconnect_and_modeset_contracts() {
    let root = repo_root();

    // 1. macos_capture.m:
    //    - `kuku_macos_force_virtual_display_mode` must return non-zero (`-3`) when `!matched`
    //      instead of unconditionally returning `0`.
    //    - `kuku_macos_update_virtual_display_hidpi` must NOT falsely succeed via `anyMatchingDpi`
    //      when the requested resolution never appeared, and must return `-3` when `!exactMatched`.
    let macos_m = fs::read_to_string(root.join("kuku-remote/backend/src/macos_capture.m"))
        .expect("read macos_capture.m");

    let upd_start = macos_m
        .find("int kuku_macos_update_virtual_display_hidpi(")
        .expect("kuku_macos_update_virtual_display_hidpi definition");
    let force_start = macos_m[upd_start..]
        .find("int kuku_macos_force_virtual_display_mode(")
        .map(|off| upd_start + off)
        .expect("kuku_macos_force_virtual_display_mode definition");
    let init_mode_start = macos_m[force_start..]
        .find("static void kuku_ensure_virtual_display_initial_mode(")
        .map(|off| force_start + off)
        .expect("kuku_ensure_virtual_display_initial_mode definition");

    let upd_body = &macos_m[upd_start..force_start];
    assert!(
        !upd_body.contains("anyMatchingDpi")
            && upd_body.contains("exactTargetReady")
            && upd_body.contains("return exactMatched ? 0 : -3;"),
        "Issue #137 regression: kuku_macos_update_virtual_display_hidpi must require exactTargetReady (never falsely succeed on anyMatchingDpi) and return -3 when !exactMatched"
    );

    let force_body = &macos_m[force_start..init_mode_start];
    assert!(
        force_body.contains("if (!matched) {\n        return -3;\n    }")
            && force_body.contains("kuku_macos_capture_notify_display_resized(displayId);"),
        "Issue #137 regression: kuku_macos_force_virtual_display_mode must return non-zero (-3) when !matched instead of unconditionally returning 0"
    );

    // 2. desktop_host_macos.rs:
    //    - Virtual display modeset fallback must validate live readback through
    //      `verify_virtual_display_modeset_actual(...)` and set `apply_res = Err(err_rc)` when
    //      the live mode still mismatches instead of silently returning `Ok(actual)`.
    //    - `ensure_headless_virtual_display_inner` must serialize on `MAC_AUTO_HEADLESS_LOCK`
    //      with poison recovery (`lock.lock().unwrap_or_else(|e| e.into_inner())`) instead of
    //      failing fast on `try_lock()` and leaking a synthetic `1440x900 is_virtual: false` monitor.
    let macos_rs = fs::read_to_string(root.join("kuku-remote/backend/src/desktop_host_macos.rs"))
        .expect("read desktop_host_macos.rs");

    assert!(
        macos_rs.contains("pub(crate) fn verify_virtual_display_modeset_actual("),
        "Issue #137 regression: desktop_host_macos.rs must expose pure helper verify_virtual_display_modeset_actual"
    );

    let force_call_start = macos_rs
        .find("let force_rc =\n                    kuku_macos_force_virtual_display_mode(")
        .expect("kuku_macos_force_virtual_display_mode fallback block in desktop_host_macos.rs");
    let force_call_end = macos_rs[force_call_start..]
        .find("} else if let Some(actual) = verified {")
        .map(|off| force_call_start + off)
        .expect("end of virtual display force-mode fallback block");
    let force_fallback_body = &macos_rs[force_call_start..force_call_end];
    assert!(
        force_fallback_body.contains("verify_virtual_display_modeset_actual(")
            && force_fallback_body.contains("apply_res = Err(err_rc);"),
        "Issue #137 regression: virtual display modeset fallback must verify live mode via verify_virtual_display_modeset_actual and set apply_res = Err(err_rc) on mismatch"
    );

    let spawn_start = macos_rs
        .find("fn ensure_headless_virtual_display_inner(allow_when_online_asleep: bool) -> bool {")
        .expect("ensure_headless_virtual_display_inner definition");
    let spawn_end = macos_rs[spawn_start..]
        .find("pub fn ensure_headless_virtual_display_if_needed() -> bool {")
        .map(|off| spawn_start + off)
        .expect("ensure_headless_virtual_display_if_needed after inner");
    let spawn_body = &macos_rs[spawn_start..spawn_end];
    assert!(
        spawn_body.contains("lock.lock().unwrap_or_else(|e| e.into_inner())")
            && !spawn_body.contains("try_lock()"),
        "Issue #137 regression: ensure_headless_virtual_display_inner must serialize concurrent spawns via MAC_AUTO_HEADLESS_LOCK.lock().unwrap_or_else(...) instead of try_lock()"
    );
}
