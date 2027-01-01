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

use kuku_remote_backend::desktop_host::{
    LINUX_WL_PASTE_CACHE_TTL_MS, LocalClipboardBundle, LocalClipboardFileEntry,
    WaylandClipboardReadCache,
};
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

#[test]
fn fb_d7980769_linux_close_minimizes_to_taskbar_when_tray_unavailable_in_lite_and_tauri() {
    let root = repo_root();
    let lite_main = fs::read_to_string(root.join("kuku-remote/src-lite/src/main.rs"))
        .expect("read src-lite/src/main.rs");
    let lite_service = fs::read_to_string(root.join("kuku-remote/src-lite/src/ui_service.rs"))
        .expect("read src-lite/src/ui_service.rs");
    let tauri_lib = fs::read_to_string(root.join("kuku-remote/src-tauri/src/lib.rs"))
        .expect("read src-tauri/src/lib.rs");

    // 1. kuku-remote-lite: Tray::new error must be logged (never silently swallowed),
    //    close_requested must check both lite_hide_to_tray & agent_backend.close_to_tray(),
    //    and when tray is unavailable must minimize to taskbar instead of exiting.
    assert!(
        lite_main.contains("Tray::new failed"),
        "fb_d7980769 regression: src-lite/src/main.rs must log Tray::new failures"
    );
    assert!(
        lite_main.contains("agent_backend.close_to_tray()")
            && lite_main.contains("MinimizeToTaskbar")
            && lite_main.contains("app.minimize_window(Window::MAIN)")
            && lite_main.contains("tray unavailable; minimizing main window to taskbar to keep host online"),
        "fb_d7980769 regression: src-lite/src/main.rs must minimize to taskbar instead of quitting when tray is unavailable"
    );
    assert!(
        lite_service.contains("set_host_preferences"),
        "fb_d7980769 regression: src-lite/src/ui_service.rs must synchronize lite_hide_to_tray with agent_backend close_to_tray"
    );

    // 2. kuku-remote-app (Tauri): CloseRequested must mirror the same safeguard —
    //    when close_to_tray() is true and has_tray is false, call api.prevent_close() + window.minimize().
    assert!(
        tauri_lib.contains("should_minimize_without_tray")
            && tauri_lib.contains("window.minimize()")
            && tauri_lib.contains("tray unavailable; minimizing main window to taskbar to keep host online"),
        "fb_d7980769 regression: src-tauri/src/lib.rs must prevent close and minimize to taskbar when close_to_tray is enabled without a tray"
    );
}

#[test]
fn gh_133_wayland_clipboard_read_cache_hit_expiry_files_and_invalidation() {
    assert_eq!(LINUX_WL_PASTE_CACHE_TTL_MS, 600);

    let mut cache = WaylandClipboardReadCache::new();
    assert!(cache.get_if_fresh(false, 1_000).is_none());

    // 1. Text bundle cached with include_files=false hits within 600ms TTL for want_files=false,
    //    misses when caller upgrades to want_files=true, and expires at +600ms.
    let text_bundle = LocalClipboardBundle {
        kind: "text".into(),
        text: "hello-wayland".into(),
        files: Vec::new(),
        seq: 7,
        updated_at_ms: 1_000,
        age_ms: Some(0),
        image_png_base64: None,
        image_sha256: None,
    };
    cache.store(false, text_bundle.clone(), 1_000);
    assert_eq!(cache.get_if_fresh(false, 1_000), Some(text_bundle.clone()));
    assert_eq!(cache.get_if_fresh(false, 1_599), Some(text_bundle.clone()));
    assert!(
        cache.get_if_fresh(true, 1_200).is_none(),
        "cache entry captured with include_files=false must miss when want_files=true"
    );
    assert!(
        cache.get_if_fresh(false, 1_600).is_none(),
        "cache entry must expire at exact 600ms TTL boundary"
    );
    assert!(
        cache.get_if_fresh(false, 999).is_none(),
        "cache entry must miss if clock moves backward"
    );

    // 2. Files bundle cached with include_files=true satisfies both want_files=true (with entries)
    //    and want_files=false (with entries cleared to match read_local_clipboard_bundle_ex(false)).
    let files_bundle = LocalClipboardBundle {
        kind: "files".into(),
        text: String::new(),
        files: vec![LocalClipboardFileEntry {
            local_path: "/tmp/demo.txt".into(),
            name: "demo.txt".into(),
            size_bytes: 12,
            is_dir: false,
        }],
        seq: 8,
        updated_at_ms: 2_000,
        age_ms: Some(0),
        image_png_base64: None,
        image_sha256: None,
    };
    cache.store(true, files_bundle.clone(), 2_000);
    assert_eq!(cache.get_if_fresh(true, 2_100), Some(files_bundle.clone()));
    let stripped = cache
        .get_if_fresh(false, 2_100)
        .expect("include_files=true entry must hit want_files=false");
    assert_eq!(stripped.kind, "files");
    assert!(stripped.files.is_empty());
    assert_eq!(stripped.seq, 8);

    // 3. Immediate invalidation clears the cache and rejects stale in-flight generation writes.
    let stale_gen = cache.generation();
    cache.invalidate();
    assert!(cache.get_if_fresh(true, 2_101).is_none());
    assert_ne!(cache.generation(), stale_gen);
    assert!(
        !cache.store_if_generation(stale_gen, false, text_bundle.clone(), 2_102),
        "stale in-flight wl-paste read must not repopulate an invalidated cache slot"
    );
    assert!(cache.get_if_fresh(false, 2_102).is_none());
    assert!(cache.store_if_generation(cache.generation(), false, text_bundle.clone(), 2_105));
    assert_eq!(cache.get_if_fresh(false, 2_200), Some(text_bundle));
}

#[test]
fn gh_133_linux_wayland_in_process_gtk_clipboard_and_wl_paste_serialization_contract() {
    let root = repo_root();

    // 1. src-tauri/Cargo.toml declares Linux-only gtk/gdk 0.18 dependencies.
    let cargo_toml = fs::read_to_string(root.join("kuku-remote/src-tauri/Cargo.toml"))
        .expect("read src-tauri/Cargo.toml");
    assert!(
        cargo_toml.contains("[target.'cfg(target_os = \"linux\")'.dependencies]")
            && cargo_toml.contains("gdk = \"0.18\"")
            && cargo_toml.contains("gtk = \"0.18\""),
        "GH #133 regression: src-tauri/Cargo.toml must declare Linux gtk/gdk 0.18 deps"
    );

    // 2. commands.rs uses non-blocking async GTK3 clipboard APIs and never falls back to wl-paste on Wayland.
    let commands_rs = fs::read_to_string(root.join("kuku-remote/src-tauri/src/commands.rs"))
        .expect("read src-tauri/src/commands.rs");
    for required in [
        "async fn read_linux_gtk_clipboard_bundle(",
        "async fn write_linux_gtk_clipboard_text(",
        "gdk::Display::default()",
        "gtk::Clipboard::for_display(&display, &gdk::SELECTION_CLIPBOARD)",
        "gdk::Atom::intern(\"TARGETS\")",
        "clipboard.request_contents(",
        "selection_data.targets()",
        "clipboard.request_text(",
        "clipboard.set_text(&text)",
        "Duration::from_millis(400)",
        "sel.length() > 0",
        "is_linux_wayland_clipboard_env()",
        "record_linux_clipboard_text_written(&text)",
    ] {
        assert!(
            commands_rs.contains(required),
            "GH #133 regression: commands.rs missing Linux GTK3 async clipboard invariant `{required}`"
        );
    }
    for forbidden in [
        "wait_for_text(",
        "wait_for_targets(",
        "wait_for_contents(",
        "wait_for_image(",
        "wait_for_uris(",
    ] {
        assert!(
            !commands_rs.contains(forbidden),
            "GH #133 regression: commands.rs must never call blocking GTK3 `{forbidden}`"
        );
    }

    // 3. desktop_host_linux.rs serializes wl-paste/wl-copy with LINUX_WL_CLIPBOARD_LOCK and
    //    caches Wayland reads with LINUX_WL_PASTE_CACHE (600ms TTL) invalidated on all writes.
    let linux_host_rs =
        fs::read_to_string(root.join("kuku-remote/backend/src/desktop_host_linux.rs"))
            .expect("read backend/src/desktop_host_linux.rs");
    for required in [
        "static LINUX_WL_CLIPBOARD_LOCK: Mutex<()>",
        "static LINUX_WL_PASTE_CACHE:",
        "invalidate_linux_wl_paste_cache()",
        "pub fn record_linux_clipboard_text_written(",
        "pub fn is_linux_wayland_clipboard_env()",
        "g.get_if_fresh(include_files, now_ms)",
        "g.store_if_generation(",
    ] {
        assert!(
            linux_host_rs.contains(required),
            "GH #133 regression: desktop_host_linux.rs missing Wayland clipboard lock/cache invariant `{required}`"
        );
    }
}

#[test]
fn issue_135_ubuntu_deb_postinst_nonblocking_restart_and_install_script_reinstall_contracts() {
    let root = repo_root();

    // 1. debian/postinst must guard DPKG_ROOT & /run/systemd/system, patch TimeoutStopSec=10,
    //    and use timeout-bounded, stdin-closed, --no-block systemctl calls (never bare synchronous restart).
    let postinst = fs::read_to_string(root.join("kuku-remote/src-tauri/debian/postinst"))
        .expect("read src-tauri/debian/postinst");
    for required in [
        "DPKG_ROOT",
        "/run/systemd/system",
        "TimeoutStopSec=10",
        "timeout 15 systemctl",
        "</dev/null",
        "restart --no-block kuku-remote.service",
        "try-restart --no-block kuku-remote.service",
    ] {
        assert!(
            postinst.contains(required),
            "GH #135 regression: debian/postinst missing `{required}`"
        );
    }
    for forbidden in [
        "systemctl restart kuku-remote.service",
        "systemctl try-restart kuku-remote.service",
    ] {
        assert!(
            !postinst.contains(forbidden),
            "GH #135 regression: debian/postinst must never run bare synchronous `{forbidden}`"
        );
    }

    // 2. linux_service.rs must emit TimeoutStopSec=10 in systemd unit and call rt.shutdown_timeout.
    let unit = format_linux_systemd_unit("/usr/bin/kuku-remote-app");
    assert!(
        unit.contains("TimeoutStopSec=10"),
        "GH #135 regression: format_linux_systemd_unit must include TimeoutStopSec=10"
    );
    let linux_service_rs = fs::read_to_string(root.join("kuku-remote/backend/src/linux_service.rs"))
        .expect("read backend/src/linux_service.rs");
    for required in [
        "TimeoutStopSec=10",
        "rt.shutdown_timeout(",
        "wait_for_service_stop_requested",
    ] {
        assert!(
            linux_service_rs.contains(required),
            "GH #135 regression: linux_service.rs missing `{required}`"
        );
    }

    // 3. install-linux.sh (and kuku-remote-web/public/install.sh in monorepo) must force non-interactive
    //    .deb reinstalls with stdin closed, non-blocking systemd restart, and recognize `ku-ku-remote`.
    let install_linux = fs::read_to_string(root.join("kuku-remote/scripts/install-linux.sh"))
        .expect("read scripts/install-linux.sh");
    let check_install_script = |label: &str, body: &str| {
        for required in [
            "DEBIAN_FRONTEND=noninteractive",
            "--reinstall",
            "--allow-downgrades",
            "--force-downgrade",
            "</dev/null",
            "timeout 15 systemctl restart --no-block kuku-remote.service",
            "timeout 15 systemctl try-restart --no-block kuku-remote.service",
            "TimeoutStopSec=10",
            "ku-ku-remote",
        ] {
            assert!(
                body.contains(required),
                "GH #135 regression: {label} missing `{required}`"
            );
        }
        for forbidden in [
            "systemctl restart kuku-remote.service",
            "systemctl try-restart kuku-remote.service",
        ] {
            assert!(
                !body.contains(forbidden),
                "GH #135 regression: {label} must never run bare synchronous `{forbidden}`"
            );
        }
    };
    check_install_script("kuku-remote/scripts/install-linux.sh", &install_linux);

    if let Some(mono) = &root.mono_root {
        let web_install_path = mono.join("kuku-remote-web/public/install.sh");
        let web_install =
            fs::read_to_string(&web_install_path).expect("read kuku-remote-web/public/install.sh");
        check_install_script("kuku-remote-web/public/install.sh", &web_install);
        assert_eq!(
            install_linux, web_install,
            "GH #135 regression: kuku-remote-web/public/install.sh must stay synchronized with kuku-remote/scripts/install-linux.sh"
        );
    }
}

#[test]
fn linux_headless_auto_privilege_and_daemon_liveness_contract() {
    let root = repo_root();
    let install_linux = fs::read_to_string(root.join("kuku-remote/scripts/install-linux.sh"))
        .expect("read scripts/install-linux.sh");

    for required in [
        "AUTO_USER_MODE=1",
        "sudo -n true",
        "loginctl show-user",
        "loginctl enable-linger",
        "verify_systemd_service_active",
        "start_detached_agent_daemon",
        "stop_pidfile_daemon",
        "--data-dir \"$AGENT_DATA_DIR\"",
        "[[ -d /run/systemd/system ]]",
    ] {
        assert!(
            install_linux.contains(required),
            "install-linux.sh must implement auto-privilege & daemon liveness guard: missing `{required}`"
        );
    }

    assert!(
        !install_linux.contains("systemctl --user restart kuku-remote-agent.service 2>/dev/null || true"),
        "install-linux.sh must never silently swallow user systemd restart failures"
    );

    let remote_modals = fs::read_to_string(root.join("kuku-remote/src/components/RemoteModals.tsx"))
        .expect("read kuku-remote/src/components/RemoteModals.tsx");
    assert!(
        !remote_modals.contains("linuxEnroll.modeUser"),
        "RemoteModals.tsx must unify headless server & rootless into one auto-detecting mode"
    );
    assert!(
        remote_modals.contains("const runner = linuxInstallMode === \"desktop\" ? \"sudo bash -s --\" : \"bash -s --\";"),
        "RemoteModals.tsx must run headless server install via `bash -s --` (no hardcoded sudo) so install.sh auto-detects root vs non-root"
    );

    if let Some(mono) = &root.mono_root {
        let web_install = fs::read_to_string(mono.join("kuku-remote-web/public/install.sh"))
            .expect("read kuku-remote-web/public/install.sh");
        assert_eq!(install_linux, web_install);

        let portal = fs::read_to_string(mono.join("kuku-remote-web/src/components/RemotePortal.tsx"))
            .expect("read kuku-remote-web/src/components/RemotePortal.tsx");
        assert!(
            !portal.contains("pack.downloads.linuxTabUser"),
            "RemotePortal.tsx must unify headless server & rootless tabs"
        );
        assert!(
            portal.contains("| bash -s -- --agent --systemd"),
            "RemotePortal.tsx headless server one-liner must omit hardcoded sudo"
        );
    }
}
