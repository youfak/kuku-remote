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
