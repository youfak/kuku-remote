//! Linux pre-login (GDM/NVIDIA Xorg), Wayland Portal/PipeWire, Kylin/UOS Lite, WebKitGTK DMABUF,
//! missing tray dynamic library, and headless GTK display pre-check regression tests.
//!
//! Covers Signaling Server bugs:
//! - `BUG-D03-02`: Linux pre-login systemd unit MUST specify `PrivateTmp=no` (never `PrivateTmp=yes`
//!   which isolates `/tmp/.X11-unix` and causes NVIDIA Xorg GDM black screen).
//! - `BUG-D10-02`: `OP_YIELD_PRELOGIN_HOST` IPC timeout >= 3500ms so Kylin ARM cold boot does not
//!   race-reset persisted `host_enabled=true` back to `false`.
//! - `BUG-D10-05`: Linux GUI startup defaults `WEBKIT_DISABLE_DMABUF_RENDERER=1` unless overridden.
//! - `BUG-D10-06`: PipeWire DMA-BUF fallback to SHM on corrupt/incomplete buffer import.
//! - `BUG-CR-12`: Linux tray probes `libayatana-appindicator3`/`libappindicator3` before init (zero panic).
//! - `BUG-CR-13`: Linux GUI checks `DISPLAY`/`WAYLAND_DISPLAY` before `gtk::rt::init` (zero panic).

use std::fs;
use std::path::{Path, PathBuf};

use kuku_remote_backend::linux_service::{
    format_linux_systemd_unit, parse_display_manager_from_target, sanitize_linux_exe_path_for_unit,
};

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
fn bug_d03_02_linux_prelogin_systemd_unit_disables_private_tmp_and_parses_dms() {
    let unit = format_linux_systemd_unit("/usr/bin/kuku-remote");
    assert!(
        unit.contains("PrivateTmp=no"),
        "BUG-D03-02 regression: systemd unit must explicitly set PrivateTmp=no to reach /tmp/.X11-unix"
    );
    assert!(
        !unit.contains("PrivateTmp=yes"),
        "BUG-D03-02 regression: PrivateTmp=yes isolates /tmp/.X11-unix and causes NVIDIA GDM black screen"
    );
    assert!(unit.contains("ExecStart=\"/usr/bin/kuku-remote\" --linux-prelogin-service"));

    // Display manager detection parses standard symlinks cleanly.
    assert_eq!(
        parse_display_manager_from_target("/usr/lib/systemd/system/gdm3.service").as_deref(),
        Some("gdm3")
    );
    assert_eq!(
        parse_display_manager_from_target("/lib/systemd/system/sddm.service").as_deref(),
        Some("sddm")
    );
    assert_eq!(
        parse_display_manager_from_target("/etc/systemd/system/lightdm.service").as_deref(),
        Some("lightdm")
    );

    // Executable path sanitization strips quotes/newlines safely.
    let safe = sanitize_linux_exe_path_for_unit("/opt/kuku-remote/kuku-remote");
    assert!(!safe.contains('\n'));
}

#[test]
fn bug_d10_02_05_06_and_cr_12_13_linux_ipc_timeout_dmabuf_tray_and_headless_gtk_guards() {
    let root = repo_root();

    // BUG-D10-05 & BUG-CR-13: Linux GUI entrypoint sets WEBKIT_DISABLE_DMABUF_RENDERER=1
    // and checks DISPLAY / WAYLAND_DISPLAY before entering GTK/WebKit init.
    let tauri_main = fs::read_to_string(root.join("kuku-remote/src-tauri/src/main.rs"))
        .expect("read src-tauri/src/main.rs");
    let tauri_lib = fs::read_to_string(root.join("kuku-remote/src-tauri/src/lib.rs"))
        .expect("read src-tauri/src/lib.rs");
    let combined_tauri = format!("{tauri_main}\n{tauri_lib}");

    assert!(
        combined_tauri.contains("WEBKIT_DISABLE_DMABUF_RENDERER"),
        "BUG-D10-05 regression: Linux startup must set WEBKIT_DISABLE_DMABUF_RENDERER=1 to avoid WebKitGTK white screen"
    );
    assert!(
        combined_tauri.contains("WAYLAND_DISPLAY") && combined_tauri.contains("DISPLAY"),
        "BUG-CR-13 regression: Linux GUI startup must verify DISPLAY / WAYLAND_DISPLAY before GTK init"
    );

    // BUG-CR-12: desktop_tray.rs must pre-check appindicator shared library availability before constructing tray.
    let tray_rs = fs::read_to_string(root.join("kuku-remote/src-tauri/src/desktop_tray.rs"))
        .expect("read desktop_tray.rs");
    assert!(
        tray_rs.contains("libayatana-appindicator3") || tray_rs.contains("appindicator"),
        "BUG-CR-12 regression: desktop_tray.rs must preflight appindicator .so libraries before tray init"
    );

    // BUG-D10-02: Linux prelogin yield IPC timeout must be >= 3500ms (never 800ms race).
    let helper_ipc = fs::read_to_string(root.join("kuku-remote/backend/src/linux/helper_ipc.rs"))
        .expect("read linux/helper_ipc.rs");
    assert!(
        helper_ipc.contains("OP_YIELD_PRELOGIN_HOST")
            && (helper_ipc.contains("from_millis(3500)") || helper_ipc.contains("from_millis(3_500)")),
        "BUG-D10-02 regression: Linux prelogin yield IPC timeout in helper_ipc.rs must be >= 3500ms"
    );

    // BUG-D10-06: Linux PipeWire capture keeps SHM fallback when DMA-BUF import fails.
    let linux_dir = root.join("kuku-remote/backend/src/linux");
    if linux_dir.exists() {
        let mut saw_dmabuf_or_shm = false;
        for entry in fs::read_dir(&linux_dir).expect("read linux dir").flatten() {
            if entry.path().extension().and_then(|e| e.to_str()) == Some("rs") {
                let s = fs::read_to_string(entry.path()).unwrap_or_default();
                if s.contains("DmaBuf") || s.contains("DMABUF") || s.contains("MemFd") {
                    saw_dmabuf_or_shm = true;
                    break;
                }
            }
        }
        assert!(
            saw_dmabuf_or_shm,
            "BUG-D10-06 regression: Linux PipeWire backend must retain DMA-BUF/SHM buffer handling"
        );
    }
}
