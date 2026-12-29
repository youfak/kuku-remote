//! Windows input injection (VMware scancode/UIPI), cursor/WDA_EXCLUDEFROMCAPTURE build gate,
//! privacy curtain black-screen safety, and UAC service pipe contract regression tests.
//!
//! Covers Signaling Server bugs:
//! - `BUG-D04-02`: Windows keyboard injection sends hardware scancodes (`KEYEVENTF_SCANCODE` /
//!   `KEYEVENTF_EXTENDEDKEY`) and routes through UIPI service bridge without trapping outer host focus.
//! - `BUG-D05-02`: `RtlGetVersion` detects real OS build (unaffected by manifest shim) and guards
//!   `WDA_EXCLUDEFROMCAPTURE (0x11)` to Windows 10 2004+ (`build >= 19041`) to prevent black rectangles.
//! - `BUG-D08-01`: Privacy curtain enforces `WDA_EXCLUDEFROMCAPTURE` verification (hiding curtain
//!   rather than blinding remote if verification fails) and never blinds Android hosts.
//! - `BUG-D08-02`: Windows UAC service named-pipe enforces ACL authorization & UIPI message routing.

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
fn bug_d04_02_d05_02_d08_01_and_d08_02_windows_input_cursor_privacy_and_uac_invariants() {
    let root = repo_root();
    let win_host = fs::read_to_string(root.join("kuku-remote/backend/src/desktop_host_windows.rs"))
        .expect("read desktop_host_windows.rs");
    let win_svc = fs::read_to_string(root.join("kuku-remote/backend/src/win_service.rs"))
        .expect("read win_service.rs");

    // BUG-D04-02: Hardware scancode injection for VMware/VirtualBox compatibility.
    assert!(
        win_host.contains("KEYEVENTF_SCANCODE") && win_host.contains("KEYEVENTF_EXTENDEDKEY"),
        "BUG-D04-02 regression: Windows keyboard injection must carry KEYEVENTF_SCANCODE / KEYEVENTF_EXTENDEDKEY"
    );

    // BUG-D05-02: Real Windows build detection via `RtlGetVersion` gating `WDA_EXCLUDEFROMCAPTURE`.
    assert!(
        win_host.contains("RtlGetVersion")
            && win_host.contains("WDA_EXCLUDEFROMCAPTURE")
            && win_host.contains("19041"),
        "BUG-D05-02 regression: WDA_EXCLUDEFROMCAPTURE must be gated on RtlGetVersion build >= 19041"
    );

    // BUG-D08-01: Privacy curtain verifies WDA_EXCLUDEFROMCAPTURE and hides curtain on verification failure
    // (never leaving a white/opaque curtain blinding the remote controller).
    assert!(
        win_host.contains("apply_privacy_curtain_dwm_peek_protection")
            && win_host.contains("WDA_EXCLUDEFROMCAPTURE verification failed"),
        "BUG-D08-01 regression: privacy curtain must verify WDA_EXCLUDEFROMCAPTURE and protect DWM peek"
    );

    // BUG-D08-02: UAC/prelogin named pipe uses explicit Windows security descriptor / ACLs.
    assert!(
        win_svc.contains("SECURITY_ATTRIBUTES") || win_svc.contains("ConvertStringSecurityDescriptorToSecurityDescriptorW"),
        "BUG-D08-02 regression: Windows service named pipe must enforce explicit ACL security descriptor"
    );
}

#[test]
fn fb_9840b0dc_service_ctl_rejection_frame_rdp_uac_helper_and_self_heal_regression() {
    use kuku_remote_backend::win_service::{
        UAC_PIPE_HEAL_COOLDOWN_MS, UAC_PIPE_HEAL_MAX_ATTEMPTS, UacPipeHealDecision,
        WIN_WTS_CONNECT_STATE_ACTIVE, WIN_WTS_CONNECT_STATE_CONNECTED,
        WIN_WTS_CONNECT_STATE_DISCONNECTED, decide_uac_pipe_self_heal,
        decode_service_ctl_response, encode_service_ctl_response,
        resolve_uac_helper_target_session, should_fallback_to_uac_after_service_core_ota_error,
    };

    // 1. Structured unauthorized rejection response roundtrip + Core OTA UAC fallback coupling.
    let raw = encode_service_ctl_response(false, "service_ctl_caller_unauthorized");
    assert!(raw.len() > 3);
    let hdr = [raw[0], raw[1], raw[2]];
    let body_len = u16::from_le_bytes([hdr[1], hdr[2]]) as usize;
    assert_eq!(body_len, raw.len() - 3);
    let err = decode_service_ctl_response(&hdr, &raw[3..])
        .expect_err("unauthorized rejection frame must decode to Err");
    assert_eq!(err, "service_ctl_caller_unauthorized");
    assert!(
        should_fallback_to_uac_after_service_core_ota_error(&err),
        "fb_9840b0dc regression: decoded service_ctl_caller_unauthorized must trigger UAC fallback"
    );

    // 2. RDP / Console target session resolution for `--uac-helper` (all 4 combinations).
    assert_eq!(
        resolve_uac_helper_target_session(Some(1), true, None),
        Some(1),
        "active physical console must host --uac-helper"
    );
    assert_eq!(
        resolve_uac_helper_target_session(Some(2), false, Some(1)),
        Some(1),
        "active logged-in RDP session must host --uac-helper when physical console is unauthenticated"
    );
    assert_eq!(
        resolve_uac_helper_target_session(Some(2), true, Some(1)),
        Some(2),
        "active physical console must take priority over RDP when both are active"
    );
    assert_eq!(
        resolve_uac_helper_target_session(Some(2), false, None),
        None,
        "no active console or RDP session must return None so --uac-helper is cleaned up"
    );

    // 3. `decide_uac_pipe_self_heal` session state, cooldown, and attempt cap boundaries.
    assert_eq!(
        decide_uac_pipe_self_heal(
            true,
            true,
            Some(WIN_WTS_CONNECT_STATE_DISCONNECTED),
            false,
            false,
            20_000,
            0,
            0
        ),
        UacPipeHealDecision::SkipSessionNotActive
    );
    assert_eq!(
        decide_uac_pipe_self_heal(
            true,
            true,
            Some(WIN_WTS_CONNECT_STATE_CONNECTED),
            false,
            false,
            20_000,
            0,
            0
        ),
        UacPipeHealDecision::SkipSessionNotActive
    );
    assert_eq!(
        decide_uac_pipe_self_heal(true, true, None, false, false, 20_000, 0, 0),
        UacPipeHealDecision::SkipSessionNotActive
    );
    assert_eq!(
        decide_uac_pipe_self_heal(
            true,
            true,
            Some(WIN_WTS_CONNECT_STATE_ACTIVE),
            false,
            false,
            20_000,
            0,
            0
        ),
        UacPipeHealDecision::HealRequired
    );
    assert_eq!(
        decide_uac_pipe_self_heal(
            true,
            true,
            Some(WIN_WTS_CONNECT_STATE_ACTIVE),
            false,
            false,
            20_000 + UAC_PIPE_HEAL_COOLDOWN_MS - 1,
            20_000,
            1
        ),
        UacPipeHealDecision::SkipCooldownOrExhausted
    );
    assert_eq!(
        decide_uac_pipe_self_heal(
            true,
            true,
            Some(WIN_WTS_CONNECT_STATE_ACTIVE),
            false,
            false,
            20_000 + UAC_PIPE_HEAL_COOLDOWN_MS,
            20_000,
            1
        ),
        UacPipeHealDecision::HealRequired
    );
    assert_eq!(
        decide_uac_pipe_self_heal(
            true,
            true,
            Some(WIN_WTS_CONNECT_STATE_ACTIVE),
            false,
            false,
            20_000 + UAC_PIPE_HEAL_COOLDOWN_MS * 5,
            20_000,
            UAC_PIPE_HEAL_MAX_ATTEMPTS
        ),
        UacPipeHealDecision::SkipCooldownOrExhausted
    );

    // 4. Source invariants in `win_service.rs` guarding against silent regressions.
    let win_svc = fs::read_to_string(repo_root().join("kuku-remote/backend/src/win_service.rs"))
        .expect("read win_service.rs");
    assert!(
        win_svc.contains("write_service_ctl_rejection_and_close")
            && win_svc.contains("encode_service_ctl_response(false, reason)"),
        "fb_9840b0dc regression: spawn_service_control_pipe_server must write framed rejection response before disconnecting"
    );
    assert!(
        win_svc.contains("find_active_logged_in_rdp_session_id")
            && win_svc.contains("resolve_uac_helper_target_session("),
        "fb_9840b0dc regression: service supervisor loop must resolve RDP/console target session for --uac-helper"
    );
    assert!(
        win_svc.contains("did not reach SERVICE_RUNNING within 4500ms"),
        "fb_9840b0dc regression: apply_windows_service_install_elevated_opt must not silently return Ok when service fails to start"
    );
}
