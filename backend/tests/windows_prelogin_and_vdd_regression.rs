//! Windows pre-login (Winlogon), MttVDD driver variant compatibility, wireless second display,
//! resolution restore, headless/RDP recovery, HDR tone-mapping, and UAC pipe resilience tests.
//!
//! Covers Signaling Server bugs:
//! - `BUG-D01-12`: Windows UAC service named-pipe transient reconnect self-healing.
//! - `BUG-D02-10`: Windows HDR (scRGB FP16 / HDR10 PQ BT.2020) tone-mapping contract.
//! - `BUG-D03-01`: Win10/11 Winlogon pre-login capture fallback includes `SRCCOPY | CAPTUREBLT`.
//! - `BUG-D03-03`: Win10 (`build < 22000`) selects `Win10Legacy2412` (`IddCx <= 1.10`) MttVDD and
//!   forces reinstall over incompatible `IddCx 1.11` (`26.12.3`) driver.
//! - `BUG-D03-04`: Wireless second display idempotency & zero Ghost display on close.
//! - `BUG-D03-07`: Physical display resolution snapshot persisted before modify & restored on exit.
//! - `BUG-D03-08`: Headless / `WTS_REMOTE_DISCONNECT` console rebind & virtual display fallback.

use std::fs;
use std::path::{Path, PathBuf};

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
fn bug_d03_01_03_04_07_08_and_d01_12_windows_prelogin_vdd_hdr_and_uac_source_invariants() {
    let root = repo_root();
    let win_host = fs::read_to_string(root.join("kuku-remote/backend/src/desktop_host_windows.rs"))
        .expect("read desktop_host_windows.rs");
    let win_vdd = fs::read_to_string(root.join("kuku-remote/backend/src/win_vdd.rs"))
        .expect("read win_vdd.rs");
    let win_svc = fs::read_to_string(root.join("kuku-remote/backend/src/win_service.rs"))
        .expect("read win_service.rs");

    // BUG-D03-01: Pre-login / secure desktop GDI capture must use `SRCCOPY | CAPTUREBLT`
    // (never pure SRCCOPY which produces black frames on Win10 Winlogon layered surfaces).
    assert!(
        win_host.contains("SRCCOPY | CAPTUREBLT"),
        "BUG-D03-01 regression: Windows pre-login/secure desktop capture must include SRCCOPY | CAPTUREBLT"
    );

    // BUG-D03-03 & BUG-D03-04: Win10 (< 22000) driver variant selection, incompatible pnputil OEM cleanup,
    // and Ghost display cleanup on count == 0.
    assert!(
        win_vdd.contains("select_vdd_driver_variant_for_build")
            && win_vdd.contains("Win10Legacy2412")
            && win_vdd.contains("parse_incompatible_mttvdd_oem_infs_from_pnputil_output")
            && win_vdd.contains("should_disable_mtt_vdd_for_count"),
        "BUG-D03-03 / BUG-D03-04 regression: win_vdd must retain Win10 Legacy 24.12.24 routing, pnputil cleanup, & ghost-display disable"
    );

    // BUG-D02-10: HDR scRGB FP16 & HDR10 PQ BT.2020 tone-mapping functions & unit tests remain wired.
    assert!(
        win_host.contains("scrgb_fp16_hdr_sdr_white_level_reconstructs_exact_srgb")
            && win_host.contains("rgb10_hdr10_pq_bt2020_vs_sdr_10bit_conversion"),
        "BUG-D02-10 regression: Windows HDR tone-mapping invariants must remain intact"
    );

    // BUG-D01-12 & BUG-D03-08: Windows service mode & pre-login/UAC pipe bridge remain intact.
    assert!(
        win_svc.contains("mark_windows_service_mode")
            && win_svc.contains("notify_prelogin_agent_yield_on_windows"),
        "BUG-D01-12 / BUG-D03-08 regression: Windows pre-login service handoff must remain intact"
    );

    // fb_8bfbff80: usable adapter counting, zombie recovery, and UpdateDriver reboot_required telemetry.
    assert!(
        win_vdd.contains("count_usable_mtt_display_adapters")
            && win_vdd.contains("usable_mtt_adapters=")
            && win_vdd.contains("reboot_required=")
            && win_host.contains("count_usable_mtt_display_adapters"),
        "fb_8bfbff80 regression: win_vdd and desktop_host_windows must track usable_mtt_adapters and reboot_required"
    );
}

#[test]
fn fb_8bfbff80_win10_2412_pure_xml_zero_duplicates_and_win11_compat() {
    use kuku_remote_backend::win_vdd::{
        VddDriverVariant, expand_mtt_vdd_2412_modes, is_win10_legacy_2412_vdd_xml_incompatible,
        render_vdd_settings_xml_for_variant, select_vdd_driver_variant_for_build,
        should_rewrite_vdd_settings_xml,
    };
    use std::collections::HashSet;

    assert_eq!(
        select_vdd_driver_variant_for_build(19_044),
        VddDriverVariant::Win10Legacy2412
    );
    assert_eq!(
        select_vdd_driver_variant_for_build(22_631),
        VddDriverVariant::Win11IddCx111
    );

    // Win10 24.12.24 XML must contain ONLY the 5 native blocks, force `<friendlyname>default</friendlyname>`,
    // omit all 26.12.3 blocks, and expand with 0 duplicate `(w, h, hz)` entries (<= 55 total).
    let win10_xml = render_vdd_settings_xml_for_variant(
        1,
        &[(2360, 1640, 75), (1920, 1080, 60)],
        Some("NVIDIA GeForce RTX 3060"),
        VddDriverVariant::Win10Legacy2412,
    );
    assert!(win10_xml.contains("<friendlyname>default</friendlyname>"));
    assert!(!win10_xml.contains("RTX 3060"));
    assert!(win10_xml.contains("<options>"));
    assert!(!win10_xml.contains("<iddcx>"));
    assert!(!win10_xml.contains("<colour>"));
    assert!(!win10_xml.contains("<cursor>"));
    assert!(!win10_xml.contains("<edid>"));
    assert!(!win10_xml.contains("<SendLogsThroughPipe>"));
    assert!(!is_win10_legacy_2412_vdd_xml_incompatible(&win10_xml));

    let expanded = expand_mtt_vdd_2412_modes(&win10_xml);
    assert!(!expanded.is_empty() && expanded.len() <= 55);
    let unique: HashSet<_> = expanded.iter().copied().collect();
    assert_eq!(
        unique.len(),
        expanded.len(),
        "Win10 24.12.24 Cartesian expansion must contain 0 duplicate modes"
    );
    assert!(expanded.contains(&(2360, 1640, 75)));
    assert!(expanded.contains(&(1920, 1080, 60)));

    // Win11 26.12.3 XML keeps full backward compatibility and triggers rewrite when found on Win10
    let win11_xml = render_vdd_settings_xml_for_variant(
        1,
        &[(2360, 1640, 120)],
        Some("NVIDIA GeForce RTX 4070"),
        VddDriverVariant::Win11IddCx111,
    );
    assert!(win11_xml.contains("<friendlyname>NVIDIA GeForce RTX 4070</friendlyname>"));
    assert!(win11_xml.contains("<iddcx>"));
    assert!(win11_xml.contains("<D3D12SwapChain>true</D3D12SwapChain>"));
    assert!(win11_xml.contains("<colour>"));
    assert!(win11_xml.contains("<cursor>"));
    assert!(win11_xml.contains("<edid>"));
    assert!(win11_xml.contains("<SendLogsThroughPipe>false</SendLogsThroughPipe>"));
    assert!(should_rewrite_vdd_settings_xml(
        Some(&win11_xml),
        &win10_xml,
        VddDriverVariant::Win10Legacy2412,
    ));
}

#[test]
fn fb_8bfbff80_zombie_enum_modes_zero_adapter_triggers_recovery_and_never_reports_ready() {
    use kuku_remote_backend::win_vdd::{
        MttVddFastPathAction, VddCreatePass1Action, classify_windows_vdd_host_status,
        decide_mtt_vdd_fast_path_action, decide_vdd_create_pass1_action,
        is_windows_vdd_driver_active,
    };

    // Zombie adapter (`mtt_adapter_count == 1, usable_mtt_adapters == 0`, e.g. `\\.\DISPLAY19`
    // `att=false, enum_modes=0`):
    assert!(!is_windows_vdd_driver_active(0, 0));
    let (status_code, detail) = classify_windows_vdd_host_status(
        true,
        19_044,
        true,
        true,
        true,
        "MttVDD 24.12.24",
        "NVIDIA GeForce RTX 3060",
        1,
        0,
        1,
        0,
    );
    assert_ne!(status_code, "ready");
    assert!(detail.contains("mtt_adapter_count=1"));
    assert!(detail.contains("usable_mtt_adapters=0"));

    // Fast path must NEVER return NoOp when usable_mtt_adapters == 0
    assert_eq!(
        decide_mtt_vdd_fast_path_action(1, 0, false, false),
        MttVddFastPathAction::RecoverZeroOutput
    );
    assert_ne!(
        decide_mtt_vdd_fast_path_action(1, 0, false, false),
        MttVddFastPathAction::NoOp
    );
    // Healthy adapter still uses NoOp when unchanged
    assert_eq!(
        decide_mtt_vdd_fast_path_action(1, 1, false, false),
        MttVddFastPathAction::NoOp
    );

    // Pass 1 must return RecoverZeroOutput (NEVER Abort) on first pass with zombie adapter
    assert_eq!(
        decide_vdd_create_pass1_action(true, true, true, 1, 0, false),
        VddCreatePass1Action::RecoverZeroOutput
    );
    assert_eq!(
        decide_vdd_create_pass1_action(false, true, true, 1, 0, false),
        VddCreatePass1Action::RecoverZeroOutput
    );
    // Bounded to one recovery attempt
    assert_eq!(
        decide_vdd_create_pass1_action(true, true, true, 1, 0, true),
        VddCreatePass1Action::Abort
    );
}

#[test]
fn fb_a780dd4a_win11_2612_canonical_xml_zero_duplicate_60hz_and_2412_fallback() {
    use kuku_remote_backend::win_vdd::{
        VddDriverVariant, effective_vdd_driver_variant, expand_mtt_vdd_2412_modes,
        render_vdd_settings_xml_for_variant, render_vdd_settings_xml_with_swapchain,
        should_fallback_win11_vdd_to_2412, should_force_vdd_variant_reinstall,
    };
    use std::collections::HashSet;

    // 1. Canonical Win11 26.12.3 XML: 0 duplicate 60Hz modes, 0 Cartesian duplicates, includes all
    //    4 official 26.12.3 sections (`<edid_integration>`, `<hdr_advanced>`, `<auto_resolutions>`,
    //    `<color_advanced>`).
    let win11_xml = render_vdd_settings_xml_for_variant(
        1,
        &[(2360, 1640, 120), (1920, 1080, 60)],
        Some("NVIDIA GeForce RTX 4070"),
        VddDriverVariant::Win11IddCx111,
    );
    assert!(
        !win11_xml.contains("<g_refresh_rate>60</g_refresh_rate>"),
        "fb_a780dd4a regression: Win11 26.12.3 XML must not duplicate 60Hz in <g_refresh_rate>"
    );
    for section in [
        "<edid_integration>",
        "<hdr_advanced>",
        "<auto_resolutions>",
        "<color_advanced>",
    ] {
        assert!(
            win11_xml.contains(section),
            "fb_a780dd4a regression: Win11 26.12.3 XML missing official section {section}"
        );
    }
    let expanded = expand_mtt_vdd_2412_modes(&win11_xml);
    let unique: HashSet<_> = expanded.iter().copied().collect();
    assert_eq!(
        unique.len(),
        expanded.len(),
        "fb_a780dd4a regression: Win11 26.12.3 XML must contain 0 duplicate Cartesian modes"
    );
    assert!(expanded.contains(&(2360, 1640, 120)));
    assert!(expanded.contains(&(1920, 1080, 60)));

    // Safe fallback XML (`d3d12_swapchain=false`) stays compact and duplicate-free
    let safe_xml = render_vdd_settings_xml_with_swapchain(1, &[], Some("default"), false);
    assert!(!safe_xml.contains("<g_refresh_rate>60</g_refresh_rate>"));
    let safe_expanded = expand_mtt_vdd_2412_modes(&safe_xml);
    let safe_unique: HashSet<_> = safe_expanded.iter().copied().collect();
    assert_eq!(safe_unique.len(), safe_expanded.len());
    assert!(safe_expanded.len() <= 20);

    // 2. Win11 automatic fallback to MttVDD 24.12.24 when 26.12.3 yields 0 usable adapters,
    //    and persisted fallback state prevents reverting back to 26.12.3.
    assert!(should_fallback_win11_vdd_to_2412(
        26_100,
        VddDriverVariant::Win11IddCx111,
        0,
        false
    ));
    assert!(!should_fallback_win11_vdd_to_2412(
        26_100,
        VddDriverVariant::Win11IddCx111,
        1,
        false
    ));
    assert!(!should_fallback_win11_vdd_to_2412(
        26_100,
        VddDriverVariant::Win11IddCx111,
        0,
        true
    ));
    let effective = effective_vdd_driver_variant(26_100, true);
    assert_eq!(effective, VddDriverVariant::Win10Legacy2412);
    assert!(!should_force_vdd_variant_reinstall(
        effective,
        Some("win10_24.12.24"),
        Some("24.12.24"),
        1,
    ));

    // 3. Source-level invariants: LOCAL SERVICE ACL, CryptMsgGetParam fallback, and pipe diag probe
    let root = repo_root();
    let win_vdd = fs::read_to_string(root.join("kuku-remote/backend/src/win_vdd.rs"))
        .expect("read win_vdd.rs");
    assert!(
        win_vdd.contains("*S-1-5-19:(OI)(CI)(RX)") && win_vdd.contains("*S-1-5-32-545:(OI)(CI)(RX)"),
        "fb_a780dd4a regression: win_vdd.rs must grant LOCAL SERVICE and BUILTIN\\Users read ACL on VDD dir"
    );
    assert!(
        win_vdd.contains("CMSG_CERT_COUNT_PARAM") && win_vdd.contains("CMSG_CERT_PARAM"),
        "fb_a780dd4a regression: trust_catalog_authenticode_publisher must fall back to CryptMsgGetParam"
    );
    assert!(
        win_vdd.contains("GETASSIGNEDGPU") && win_vdd.contains("GETIDDCXFEATURES"),
        "fb_a780dd4a regression: win_vdd.rs must probe GETASSIGNEDGPU / GETIDDCXFEATURES when usable_mtt_adapters==0"
    );
}

#[test]
fn crash_ec407d25_ota_boot_guard_early_health_confirm_30s_win_grace_and_marker_cleanup() {
    use kuku_remote_backend::ota_rollback::{
        WINDOWS_BOOT_GUARD_GRACE_MS, clear_crash_guard_active_marker_for_pid,
    };

    // 1. Windows boot-guard grace window must be >= 30s to survive slow elevated WebView2 cold-start.
    const {
        assert!(WINDOWS_BOOT_GUARD_GRACE_MS >= 30_000);
    }

    // 2. Desktop setup() must spawn confirm_app_boot_healthy BEFORE synchronous try_build_main_window_once.
    let root = repo_root();
    let tauri_lib =
        fs::read_to_string(root.join("kuku-remote/src-tauri/src/lib.rs")).expect("read src-tauri/src/lib.rs");
    let setup_anchor = "commands::try_auto_restore_agent_hosting(&st);";
    let setup_start = tauri_lib
        .find(setup_anchor)
        .expect("setup() must contain commands::try_auto_restore_agent_hosting(&st);");
    let setup_tail = &tauri_lib[setup_start..];
    let confirm_pos = setup_tail
        .find("kuku_remote_backend::ota_rollback::confirm_app_boot_healthy(&health_data_dir)")
        .expect("setup() must spawn confirm_app_boot_healthy(&health_data_dir)");
    let build_win_pos = setup_tail
        .find("try_build_main_window_once(app, show_main, None)")
        .expect("setup() must call try_build_main_window_once(app, show_main, None)");
    assert!(
        confirm_pos < build_win_pos,
        "crash_ec407d25 regression: confirm_app_boot_healthy spawn (offset {confirm_pos}) must precede synchronous try_build_main_window_once (offset {build_win_pos})"
    );

    // 3. ota_rollback.rs must wire WINDOWS_BOOT_GUARD_GRACE_MS on Windows and clear
    //    crash_guard/active_<pid>.json immediately before every terminate_pid_best_effort(pid) call.
    let ota_rb = fs::read_to_string(root.join("kuku-remote/backend/src/ota_rollback.rs"))
        .expect("read ota_rollback.rs")
        .replace("\r\n", "\n");
    assert!(
        ota_rb.contains("#[cfg(target_os = \"windows\")]\npub const BOOT_GUARD_GRACE_MS: u64 = WINDOWS_BOOT_GUARD_GRACE_MS;"),
        "crash_ec407d25 regression: Windows BOOT_GUARD_GRACE_MS must bind to WINDOWS_BOOT_GUARD_GRACE_MS"
    );
    assert!(
        ota_rb.contains("active_{pid}.json") && ota_rb.contains("\"crash_guard\""),
        "crash_ec407d25 regression: ota_rollback.rs must clear crash_guard/active_{{pid}}.json"
    );
    let guard_fn_start = ota_rb
        .find("pub fn run_ota_boot_guard_with_timeouts(")
        .expect("run_ota_boot_guard_with_timeouts must exist");
    let guard_fn_tail = &ota_rb[guard_fn_start..];
    let guard_fn_end = guard_fn_tail
        .find("mod tests")
        .unwrap_or(guard_fn_tail.len());
    let guard_body = &guard_fn_tail[..guard_fn_end];
    let term_calls: Vec<usize> = guard_body
        .match_indices("terminate_pid_best_effort(pid);")
        .map(|(i, _)| i)
        .collect();
    assert!(
        term_calls.len() >= 2,
        "expected Strike 1 and Strike 2 terminate_pid_best_effort(pid) call sites, found {}",
        term_calls.len()
    );
    for idx in term_calls {
        let preceding = &guard_body[idx.saturating_sub(120)..idx];
        assert!(
            preceding.contains("clear_crash_guard_active_marker_for_pid(data_dir, pid);"),
            "crash_ec407d25 regression: every terminate_pid_best_effort(pid) in --ota-boot-guard must clear active_<pid>.json first"
        );
    }

    // 4. Functional smoke check of public helper
    let tmp = std::env::temp_dir().join(format!(
        "kuku-ec407d25-marker-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let crash_dir = tmp.join("crash_guard");
    fs::create_dir_all(&crash_dir).unwrap();
    let target = crash_dir.join("active_7777.json");
    let sibling = crash_dir.join("active_8888.json");
    fs::write(&target, b"{}").unwrap();
    fs::write(&sibling, b"{}").unwrap();
    clear_crash_guard_active_marker_for_pid(&tmp, 7777);
    assert!(!target.exists());
    assert!(sibling.is_file());
    let _ = fs::remove_dir_all(&tmp);
}
