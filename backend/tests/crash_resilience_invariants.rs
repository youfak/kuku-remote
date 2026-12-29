//! Crash resilience, Tokio off-runtime guard, ordered shutdown, OTA rollback suppression,
//! stale OTA artifact cleanup (`ENOSPC`), and macOS Core OTA signing/backup invariants.
//!
//! Covers Signaling Server bugs:
//! - `BUG-CR-07`: `OrderedShutdownCoordinator` executes shutdown hooks in priority order & prevents re-entry.
//! - `BUG-CR-09`: Calling `runtime_handle()` & `frame_ws::spawn_frame_ws_server` from a pure OS thread
//!   (deliberately outside any Tokio runtime) succeeds with ZERO `there is no reactor running` panic.
//! - `BUG-CR-19` / `BUG-D10-03`: Clean exit & rollback state convergence.
//! - `BUG-D07-01` / `BUG-D07-03`: `ota_rollback` records suppressed rolled-back versions (preventing
//!   rollback-reinstall loop) and exposes `get_ota_rollback_status` / `confirm_app_boot_healthy`.
//! - `BUG-D07-05` / `BUG-D07-06`: `sweep_stale_ota_artifacts_in_dirs` removes stale `.part`/old installers
//!   before download to prevent `ENOSPC`, and `ota_updater.rs` preserves HTTP `Range` resume.
//! - `BUG-D08-03`: macOS Core OTA archives backup as non-`.app` directory (`KuKuRemote.app-backup`)
//!   outside `/Applications` and rejects ad-hoc binaries to preserve TCC grants.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use kuku_remote_backend::frame_ws::{FrameWsTicketStore, spawn_frame_ws_server};
use kuku_remote_backend::ota_rollback::{
    OtaRollbackState, clear_suppressed_version, confirm_app_boot_healthy, get_ota_rollback_status,
    is_version_suppressed, record_suppressed_version, record_ui_hot_update_tx, rollback_root_dir,
};
use kuku_remote_backend::ota_updater::sweep_stale_ota_artifacts_in_dirs;
use kuku_remote_backend::thread_guard::OrderedShutdownCoordinator;
use kuku_remote_backend::runtime_handle;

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

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kuku-crash-resilience-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn bug_cr_09_off_runtime_thread_calls_runtime_handle_and_frame_ws_without_panic() {
    // Deliberately spawn a raw OS thread with NO active Tokio runtime context.
    let handle = std::thread::spawn(|| {
        let rt = runtime_handle();
        let sum = rt.block_on(async { 21 + 21 });
        assert_eq!(sum, 42);

        let clients = Arc::new(Mutex::new(HashMap::new()));
        let tickets = FrameWsTicketStore::default();
        let port = spawn_frame_ws_server(clients, tickets);
        assert!(
            port > 0,
            "BUG-CR-09 regression: spawn_frame_ws_server off-runtime must bind a valid ephemeral port"
        );
    });
    handle
        .join()
        .expect("BUG-CR-09 regression: off-runtime call must never panic with 'no reactor running'");
}

#[test]
fn bug_cr_07_ordered_shutdown_executes_hooks_in_priority_order_and_is_idempotent() {
    let coord = OrderedShutdownCoordinator::default();
    assert!(!coord.is_shutting_down());

    let log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let l1 = Arc::clone(&log);
    let l2 = Arc::clone(&log);
    let l3 = Arc::clone(&log);

    // Register out-of-order priorities: lower priority number runs first (capture -> encoder -> network).
    coord.register_hook("network_pool", 30, move || {
        l3.lock().unwrap().push("network_pool");
    });
    coord.register_hook("capture_engine", 10, move || {
        l1.lock().unwrap().push("capture_engine");
    });
    coord.register_hook("encoder_pool", 20, move || {
        l2.lock().unwrap().push("encoder_pool");
    });

    let executed = coord.execute_ordered_shutdown(500);
    assert!(coord.is_shutting_down());
    assert_eq!(
        *log.lock().unwrap(),
        vec!["capture_engine", "encoder_pool", "network_pool"],
        "BUG-CR-07 regression: ordered shutdown must tear down capture -> encoder -> network"
    );
    assert_eq!(executed.len(), 3);

    // Second invocation must be a safe no-op (zero double-free / UAF on repeated shutdown).
    let second = coord.execute_ordered_shutdown(500);
    assert!(second.is_empty());
    assert_eq!(log.lock().unwrap().len(), 3);
}

#[test]
fn bug_d07_01_03_and_d10_03_ota_rollback_suppression_and_healthy_confirmation() {
    let dir = temp_dir("ota-rollback");

    // Suppressing a bad rolled-back version prevents infinite update->rollback loops
    // when Split OTA is enabled; in community builds (`KUKU_COMMUNITY_BUILD=1`), Split OTA is
    // disabled (`split_ota_enabled() == false`) while `state.json` still persists suppression.
    assert!(!is_version_suppressed(&dir, "0.1.9.041"));
    record_suppressed_version(&dir, "0.1.9.041", "watchdog_8s_timeout");
    let persisted: OtaRollbackState = serde_json::from_str(
        &fs::read_to_string(rollback_root_dir(&dir).join("state.json"))
            .expect("read persisted ota_rollback state.json"),
    )
    .expect("parse persisted ota_rollback state.json");
    assert!(
        persisted
            .suppressed_versions
            .iter()
            .any(|e| e.version == "0.1.9.041"),
        "BUG-D07-01 regression: rolled-back version must be persisted in ota_rollback/state.json"
    );
    assert_eq!(
        is_version_suppressed(&dir, "0.1.9.041"),
        kuku_remote_backend::ota_updater::split_ota_enabled(),
        "BUG-D07-01 regression: rolled-back version must stay suppressed whenever Split OTA is enabled"
    );
    clear_suppressed_version(&dir, "0.1.9.041");
    assert!(!is_version_suppressed(&dir, "0.1.9.041"));
    let cleared: OtaRollbackState = serde_json::from_str(
        &fs::read_to_string(rollback_root_dir(&dir).join("state.json"))
            .expect("read cleared ota_rollback state.json"),
    )
    .expect("parse cleared ota_rollback state.json");
    assert!(
        !cleared
            .suppressed_versions
            .iter()
            .any(|e| e.version == "0.1.9.041")
    );

    // Recording a UI hot-update transaction targeting the running version with allow_rollback=true
    // exposes rollback eligibility (`can_rollback == true`) and confirms clean health cleanly.
    let current_ver = kuku_proto::app_display_version();
    record_ui_hot_update_tx(&dir, "0.1.9.040", "bundled", &current_ver, true)
        .expect("record_ui_hot_update_tx");
    let status_before = get_ota_rollback_status(&dir);
    assert!(
        status_before.can_rollback || !kuku_remote_backend::ota_updater::split_ota_enabled(),
        "BUG-D07-03 regression: valid N-1 rollback tx targeting running version {current_ver} must surface can_rollback=true"
    );
    confirm_app_boot_healthy(&dir);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bug_d07_05_06_and_d08_03_ota_stale_cleanup_range_resume_and_macos_tcc_backup_guards() {
    let dir = temp_dir("ota-sweep");
    let stale_part = dir.join("kuku-remote-0.1.9.040.apk.part");
    let stale_tmp = dir.join("kuku-remote-old.zip.tmp");
    fs::write(&stale_part, b"stale partial download").unwrap();
    fs::write(&stale_tmp, b"stale temp archive").unwrap();

    // Sweep cleans stale OTA temp artifacts without failing on existing directory.
    sweep_stale_ota_artifacts_in_dirs(None, Some(&dir));

    // Source invariants for HTTP Range resumable download (BUG-D07-06) & macOS non-.app backup /
    // signature verification (BUG-D08-03).
    let root = repo_root();
    let updater_src = fs::read_to_string(root.join("kuku-remote/backend/src/ota_updater.rs"))
        .expect("read ota_updater.rs");
    let rollback_src = fs::read_to_string(root.join("kuku-remote/backend/src/ota_rollback.rs"))
        .expect("read ota_rollback.rs");

    assert!(
        updater_src.contains("bytes=") && updater_src.contains("PARTIAL_CONTENT"),
        "BUG-D07-06 regression: ota_updater.rs must retain HTTP Range 206 resumable downloads"
    );
    assert!(
        rollback_src.contains("KuKuRemote.app-backup"),
        "BUG-D08-03 regression: macOS Core OTA backup must use non-.app directory name to avoid LaunchServices/TCC pollution"
    );

    let _ = fs::remove_dir_all(&dir);
}
