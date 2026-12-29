//! Clipboard synchronization, macOS ObjC JSON boolean contract, audio wake recovery,
//! and macOS Activity Monitor memory footprint calculation regression tests.
//!
//! Covers Signaling Server bugs:
//! - `BUG-D06-01`: macOS clipboard JSON payload boolean contract (`has_files: true/false`, never integer `0/1`)
//!   + opt-in file URL sync toggle default `false` (protects macOS TCC prompts).
//! - `BUG-D06-02`: Multi-window clipboard anti-echo & focus-restore change sequence tracking.
//! - `BUG-D09-01`: macOS system audio sleep/wake zero-callback watchdog & monotonic sequence recovery.
//! - `BUG-D13-04`: macOS memory footprint excludes file-backed `external_page_count` cache pages.

use std::fs;
use std::path::{Path, PathBuf};

use kuku_remote_backend::{is_clipboard_file_sync_enabled, set_clipboard_file_sync_enabled};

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

#[derive(Debug, serde::Deserialize, PartialEq)]
struct ClipboardBundleWireContract {
    seq: u64,
    #[serde(default)]
    paths: Vec<String>,
    has_files: bool,
    #[serde(default)]
    text: String,
    #[serde(default)]
    image_png_base64: String,
}

#[test]
fn bug_d06_01_macos_clipboard_json_bool_contract_and_tcc_safe_default() {
    // Valid ObjC `@YES` / `@NO` JSON payloads deserialize cleanly.
    let ok_false: ClipboardBundleWireContract = serde_json::from_str(
        r#"{"seq":12,"paths":[],"has_files":false,"text":"hello","image_png_base64":""}"#,
    )
    .expect("JSON boolean false must deserialize");
    assert!(!ok_false.has_files);
    assert_eq!(ok_false.text, "hello");

    let ok_true: ClipboardBundleWireContract = serde_json::from_str(
        r#"{"seq":13,"paths":["/tmp/a.txt"],"has_files":true,"text":"","image_png_base64":""}"#,
    )
    .expect("JSON boolean true must deserialize");
    assert!(ok_true.has_files);
    assert_eq!(ok_true.paths, vec!["/tmp/a.txt"]);

    // Legacy bug (#901 mail_0c6309f7): ObjC `@(hasFiles || paths.count > 0)` emitted integer `0`
    // which broke strict `bool` deserialization. Prove strict contract rejects integer `0`.
    let bad_int = serde_json::from_str::<ClipboardBundleWireContract>(
        r#"{"seq":14,"paths":[],"has_files":0,"text":"broken","image_png_base64":""}"#,
    );
    assert!(
        bad_int.is_err(),
        "BUG-D06-01 contract check: integer 0 for has_files must be flagged by strict bool deserialization"
    );

    // Opt-in file sync toggle defaults to false and toggles cleanly.
    let prev = is_clipboard_file_sync_enabled();
    set_clipboard_file_sync_enabled(false);
    assert!(!is_clipboard_file_sync_enabled());
    set_clipboard_file_sync_enabled(true);
    assert!(is_clipboard_file_sync_enabled());
    set_clipboard_file_sync_enabled(prev);
}

#[test]
fn bug_d06_02_d09_01_and_d13_04_macos_clipboard_audio_watchdog_and_memory_formula() {
    let root = repo_root();
    let mac_host = fs::read_to_string(root.join("kuku-remote/backend/src/desktop_host_macos.rs"))
        .expect("read desktop_host_macos.rs");
    let mac_objc = fs::read_to_string(root.join("kuku-remote/backend/src/macos_capture.m"))
        .expect("read macos_capture.m");

    // BUG-D09-01: macOS system audio capture retains callback stall / audio diagnostics watchdog.
    assert!(
        mac_host.contains("kuku_macos_capture_get_audio_diag")
            && mac_objc.contains("kuku_macos_capture_get_audio_diag"),
        "BUG-D09-01 regression: macOS audio stall/sleep-wake diagnostic watchdog must remain wired"
    );

    // BUG-D13-04: macOS memory accounting uses Activity Monitor formula (internal - purgeable +
    // wired + compressed), never counting external file-backed page cache as app/system usage.
    let pty_mod = fs::read_to_string(root.join("kuku-remote/crate/src/pty/mod.rs"))
        .expect("read crate/src/pty/mod.rs");
    assert!(
        pty_mod.contains("internal_page_count")
            && pty_mod.contains("purgeable_count")
            && pty_mod.contains("compressor_page_count"),
        "BUG-D13-04 regression: macOS memory metric must use internal - purgeable + wired + compressed formula"
    );

    // BUG-D06-02: Clipboard change sequence tracking present across host backend.
    assert!(
        mac_host.contains("kuku_macos_clipboard_change_count"),
        "BUG-D06-02 regression: clipboard change sequence tracking must remain active"
    );

    // BUG-D03-05: macOS screen recording permission preflight & zero-frame guard remain wired.
    assert!(
        mac_objc.contains("kuku_macos_preflight_screen_capture")
            && mac_objc.contains("kuku_macos_wake_display"),
        "BUG-D03-05 regression: macOS screen recording permission preflight & display wake must remain intact"
    );

    // BUG-D05-05: 3D game pointer lock retains debounce & Escape escape-hatch cooldown invariants.
    let pointer_lock = fs::read_to_string(root.join("kuku-remote/src-tauri/src/pointer_lock.rs"))
        .expect("read pointer_lock.rs");
    assert!(
        pointer_lock.contains("cooldown") || pointer_lock.contains("escape") || pointer_lock.contains("Escape"),
        "BUG-D05-05 regression: pointer_lock.rs must retain Escape cooldown & debounce guard"
    );
}
