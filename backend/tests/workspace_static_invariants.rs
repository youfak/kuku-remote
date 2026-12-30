//! Workspace-wide static regression invariants for Signaling Server cloud feedback & crash telemetry.
//!
//! Locks anti-regression guardrails across:
//! - `BUG-CR-01`: Windows `CoInitializeEx(..., COINIT_MULTITHREADED)` forbidden on UI/main thread
//! - `BUG-CR-03` / `BUG-CR-16`: No panicking `.lock().unwrap()` inside `Drop` impls & FFI unwind guards
//! - `BUG-CR-08` / `BUG-D13-03`: 100% of `reqwest::Client::builder()` calls in `kuku-remote` must
//!   explicitly configure pure-Rust `webpki-roots` TLS (`tls_backend_preconfigured`)
//! - `BUG-CR-11`: `ios_bridge.m` must never call `dispatch_sync(dispatch_get_main_queue(), ...)` or
//!   nested `CFRunLoopRunInMode(` on `tao`'s main thread
//! - `BUG-CR-15`: No hardcoded `-C target-feature=+avx2` or `-C target-cpu=native` in x86_64 builds
//! - `BUG-CR-18`: `macos_capture.m` high-risk capture & pasteboard ObjC helpers must carry `@autoreleasepool`
//!   and `@try ... @catch` firewalls
//! - `BUG-D05-01`: `tauri.conf.json` & `src-tauri/src/lib.rs` must disable `DCompPresenter` / MPO overlays
//! - `BUG-D06-01`: `macos_capture.m` `NSJSONSerialization` boolean fields must use `@YES`/`@NO`
//! - `BUG-D07-02` / `BUG-D01-06`: Official release scripts enforce `KUKU_RELEASE_TAG_SEED` and
//!   `kuku-relay` Linux release builds keep static musl compatibility

use std::fs;
use std::path::{Path, PathBuf};

struct RepoRoot {
    remote_dir: PathBuf,
    mono_root: Option<PathBuf>,
}

impl RepoRoot {
    fn base_dir(&self) -> &Path {
        self.mono_root.as_deref().unwrap_or(&self.remote_dir)
    }

    fn is_monorepo(&self) -> bool {
        self.mono_root.is_some()
    }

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
        .expect("kuku-remote dir")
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

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if path.is_dir() {
            if matches!(
                name_str.as_ref(),
                "target" | "node_modules" | ".git" | "tests" | "gen" | "dist"
            ) {
                continue;
            }
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn strip_line_comment(line: &str) -> &str {
    line.split("//").next().unwrap_or("")
}

#[test]
fn bug_cr_08_and_d13_03_all_reqwest_clients_use_preconfigured_rustls() {
    let root = repo_root();
    let mut rs_files = Vec::new();
    collect_rs_files(&root.join("kuku-remote"), &mut rs_files);
    assert!(
        !rs_files.is_empty(),
        "expected kuku-remote Rust source files to exist"
    );

    let mut violations = Vec::new();
    let mut builder_count = 0usize;

    for path in &rs_files {
        let content = fs::read_to_string(path).expect("read .rs file");
        let lines: Vec<&str> = content.lines().collect();
        for (idx, line) in lines.iter().enumerate() {
            let code = strip_line_comment(line);
            if code.contains("reqwest::Client::new()") || code.contains("reqwest::get(") {
                violations.push(format!(
                    "{}:{} forbids bare reqwest::Client::new()/reqwest::get()",
                    path.strip_prefix(root.base_dir()).unwrap_or(path).display(),
                    idx + 1
                ));
            }
            if code.contains("reqwest::Client::builder()") {
                builder_count += 1;
                let end = (idx + 32).min(lines.len());
                let window = lines[idx..end].join("\n");
                let has_preconfigured_tls = window.contains("tls_backend_preconfigured")
                    || window.contains("use_preconfigured_tls");
                if !has_preconfigured_tls {
                    violations.push(format!(
                        "{}:{} constructs reqwest::Client::builder() without tls_backend_preconfigured(...)",
                        path.strip_prefix(root.base_dir()).unwrap_or(path).display(),
                        idx + 1
                    ));
                }
            }
        }
    }

    assert!(
        builder_count >= 10,
        "expected at least 10 reqwest::Client::builder() call sites in kuku-remote, found {builder_count}"
    );
    assert!(
        violations.is_empty(),
        "BUG-CR-08 / BUG-D13-03 Android rustls-platform-verifier panic guard failed:\n{}",
        violations.join("\n")
    );
}

#[test]
fn bug_cr_01_windows_com_mta_never_called_on_tauri_main_thread_setup() {
    let root = repo_root();
    for rel in [
        "kuku-remote/src-tauri/src/main.rs",
        "kuku-remote/src-tauri/src/lib.rs",
    ] {
        let path = root.join(rel);
        let content = fs::read_to_string(&path).expect("read tauri entrypoint");
        for (idx, line) in content.lines().enumerate() {
            let code = strip_line_comment(line);
            assert!(
                !code.contains("COINIT_MULTITHREADED") && !code.contains("CoInitializeEx("),
                "BUG-CR-01 regression: {}:{} must never call CoInitializeEx/COINIT_MULTITHREADED on UI/STA main thread",
                rel,
                idx + 1
            );
        }
    }
}

#[test]
fn bug_cr_15_no_hardcoded_avx2_or_native_target_cpu_in_build_configs() {
    let root = repo_root();
    let candidate_paths = [
        "Cargo.toml",
        ".cargo/config.toml",
        ".github/workflows/release.yml",
        "shared/kuku-gfx/Cargo.toml",
        "kuku-remote/crate/Cargo.toml",
        "kuku-remote/backend/Cargo.toml",
        "kuku-remote/src-tauri/Cargo.toml",
        "kuku-remote/src-lite/Cargo.toml",
    ];
    for rel in candidate_paths {
        let path = root.join(rel);
        if !path.exists() {
            continue;
        }
        let content = fs::read_to_string(&path).expect("read config");
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                continue;
            }
            assert!(
                !trimmed.contains("target-feature=+avx2") && !trimmed.contains("target-cpu=native"),
                "BUG-CR-15 regression: {}:{} hardcodes non-portable x86_64 SIMD flag: {}",
                rel,
                idx + 1,
                trimmed
            );
        }
    }
}

#[test]
fn bug_cr_16_drop_impls_never_panic_on_poisoned_locks() {
    let root = repo_root();
    let mut rs_files = Vec::new();
    collect_rs_files(&root.join("kuku-remote/crate/src"), &mut rs_files);
    collect_rs_files(&root.join("kuku-remote/backend/src"), &mut rs_files);

    let mut violations = Vec::new();
    for path in &rs_files {
        let content = fs::read_to_string(path).expect("read .rs");
        let bytes = content.as_bytes();
        let mut search_from = 0usize;
        while let Some(pos) = content[search_from..].find("impl") {
            let abs = search_from + pos;
            search_from = abs + 4;
            let header_end = content[abs..].find('{').map(|i| abs + i);
            let Some(brace_start) = header_end else {
                break;
            };
            let header = &content[abs..brace_start];
            if !header.contains("Drop for ") || header.contains('\n') && header.len() > 200 {
                continue;
            }
            let mut depth = 0i32;
            let mut brace_end = brace_start;
            for (offset, &b) in bytes[brace_start..].iter().enumerate() {
                if b == b'{' {
                    depth += 1;
                } else if b == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        brace_end = brace_start + offset + 1;
                        break;
                    }
                }
            }
            let body = &content[brace_start..brace_end];
            if body.contains(".lock().unwrap()")
                || body.contains(".read().unwrap()")
                || body.contains(".write().unwrap()")
            {
                let line_no = content[..abs].lines().count() + 1;
                violations.push(format!(
                    "{}:{} Drop impl calls .lock()/.read()/.write().unwrap() (cannot unwind safely)",
                    path.strip_prefix(root.base_dir()).unwrap_or(path).display(),
                    line_no
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "BUG-CR-16 panic-in-Drop guard failed:\n{}",
        violations.join("\n")
    );
}

#[test]
fn bug_d06_01_macos_objc_json_serialization_uses_explicit_bool_literals() {
    let path = repo_root().join("kuku-remote/backend/src/macos_capture.m");
    let content = fs::read_to_string(&path).expect("read macos_capture.m");

    assert!(
        content.contains(r#"@"has_files": (hasFiles || paths.count > 0) ? @YES : @NO"#),
        "BUG-D06-01 regression: macOS clipboard payload must box `has_files` as `? @YES : @NO`, never C integer `@(a || b)`"
    );

    // Ensure no NSJSONSerialization payload nearby uses `@(... || ...)` or `@(... && ...)` integer boxing.
    let lines: Vec<&str> = content.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        if line.contains("NSJSONSerialization dataWithJSONObject:") {
            let start = idx.saturating_sub(15);
            for (rel_idx, prev) in lines[start..idx].iter().enumerate() {
                let code = strip_line_comment(prev);
                assert!(
                    !(code.contains("@(") && (code.contains("||") || code.contains("&&"))),
                    "BUG-D06-01 regression at macos_capture.m:{}: C boolean expression boxed with `@(...)` produces JSON integer instead of JSON boolean: {}",
                    start + rel_idx + 1,
                    prev.trim()
                );
            }
        }
    }
}

#[test]
fn bug_cr_18_macos_capture_high_risk_objc_paths_carry_try_catch_and_autoreleasepool() {
    let path = repo_root().join("kuku-remote/backend/src/macos_capture.m");
    let content = fs::read_to_string(&path).expect("read macos_capture.m");

    let try_count = content.matches("@try").count();
    let catch_count = content.matches("@catch").count();
    let arp_count = content.matches("@autoreleasepool").count();

    assert!(
        try_count >= 10 && catch_count >= 10,
        "BUG-CR-18 regression: macos_capture.m must retain ObjC @try/@catch exception firewalls (found @try={try_count}, @catch={catch_count})"
    );
    assert!(
        arp_count >= 30,
        "BUG-CR-18 regression: macos_capture.m must retain @autoreleasepool blocks on exported C entrypoints (found {arp_count})"
    );
}

#[test]
fn issue_122_macos_ac_power_helper_releases_corefoundation_refs() {
    let path = repo_root().join("kuku-remote/backend/src/macos_capture.m");
    let content = fs::read_to_string(&path).expect("read macos_capture.m");

    let start = content
        .find("int kuku_macos_is_on_ac_power(void)")
        .expect("Issue #122 regression: kuku_macos_is_on_ac_power missing from macos_capture.m");
    let tail = &content[start..];
    let body_end = tail
        .find("\n}\n")
        .or_else(|| tail.find("\n}"))
        .map(|i| i + 2)
        .expect("kuku_macos_is_on_ac_power closing brace");
    let body = &tail[..body_end];

    assert!(
        body.contains("IOPSCopyPowerSourcesInfo()")
            && body.contains("IOPSCopyPowerSourcesList(info)")
            && body.contains("IOPSGetProvidingPowerSourceType(info)")
            && body.contains("kIOPMACPowerKey"),
        "Issue #122 regression: kuku_macos_is_on_ac_power must inspect IOKit providing power source type against kIOPMACPowerKey"
    );
    assert!(
        body.matches("CFRelease(info)").count() >= 2
            && body.matches("CFRelease(list)").count() >= 2,
        "Issue #122 regression: kuku_macos_is_on_ac_power must release both CoreFoundation `list` and `info` across early-return and normal paths"
    );
}

#[test]
fn bug_cr_11_ios_bridge_forbids_main_queue_dispatch_sync_and_nested_runloop() {
    let path = repo_root().join("kuku-remote/backend/src/ios_bridge.m");
    let content = fs::read_to_string(&path).expect("read ios_bridge.m");

    let mut in_block_comment = false;
    for (idx, line) in content.lines().enumerate() {
        let mut s = line.trim();
        if in_block_comment {
            if let Some(pos) = s.find("*/") {
                in_block_comment = false;
                s = &s[pos + 2..];
            } else {
                continue;
            }
        }
        if let Some(pos) = s.find("/*") {
            if !s[pos + 2..].contains("*/") {
                in_block_comment = true;
            }
            s = &s[..pos];
        }
        let code = strip_line_comment(s);
        assert!(
            !code.contains("dispatch_sync(dispatch_get_main_queue()"),
            "BUG-CR-11 regression: ios_bridge.m:{} calls dispatch_sync(dispatch_get_main_queue()) which deadlocks/reenters tao AppState",
            idx + 1
        );
        assert!(
            !code.contains("CFRunLoopRunInMode("),
            "BUG-CR-11 regression: ios_bridge.m:{} spins nested CFRunLoopRunInMode on tao main thread",
            idx + 1
        );
        assert!(
            !code.contains("[webView layoutIfNeeded]"),
            "BUG-CR-11 regression: ios_bridge.m:{} calls synchronous [webView layoutIfNeeded] which can re-enter tao AppState",
            idx + 1
        );
    }

    let crash_path = repo_root().join("shared/kuku-proto/src/crash.rs");
    if crash_path.exists() {
        let crash_rs = fs::read_to_string(&crash_path).expect("read shared/kuku-proto/src/crash.rs");
        assert!(
            crash_rs.contains("pub fn write_panic_record_preserving_first(")
                && crash_rs.contains(".create_new(true)")
                && crash_rs.contains("write_panic_record_preserving_first(&panic_path, &rec)"),
            "BUG-CR-11 regression: shared/kuku-proto/src/crash.rs must preserve the first panic via create_new(true) so secondary panics never clobber root-cause backtraces"
        );
    }
}

#[test]
fn bug_d05_01_windows_webview2_disables_dcomp_presenter_and_mpo_overlays() {
    let root = repo_root();
    let tauri_conf =
        fs::read_to_string(root.join("kuku-remote/src-tauri/tauri.conf.json")).expect("read conf");
    assert!(
        tauri_conf.contains("DCompPresenter")
            && tauri_conf.contains("--disable-direct-composition-video-overlays"),
        "BUG-D05-01 regression: tauri.conf.json must disable DCompPresenter and direct composition video overlays"
    );

    let tauri_lib =
        fs::read_to_string(root.join("kuku-remote/src-tauri/src/lib.rs")).expect("read lib.rs");
    assert!(
        tauri_lib.contains("DCompPresenter")
            && tauri_lib.contains("--disable-direct-composition-video-overlays"),
        "BUG-D05-01 regression: src-tauri/src/lib.rs must programmatically inject DCompPresenter disable flag on all WebView2 windows"
    );
}

#[test]
fn bug_d07_02_and_d01_06_release_gates_require_official_seed_and_portable_relay_glibc() {
    let root = repo_root();
    if root.is_monorepo() {
        let hybrid_script = fs::read_to_string(root.join("scripts/release-hybrid-94.sh"))
            .expect("read hybrid script");
        assert!(
            hybrid_script.contains("KUKU_RELEASE_TAG_SEED")
                && hybrid_script.contains("KUKU_OFFICIAL_RELEASE"),
            "BUG-D07-02 regression: scripts/release-hybrid-94.sh must enforce KUKU_RELEASE_TAG_SEED + KUKU_OFFICIAL_RELEASE"
        );

        let oss_script = fs::read_to_string(root.join("scripts/release-oss-gh-pipeline.sh"))
            .expect("read oss release script");
        assert!(
            oss_script.contains("KUKU_RELEASE_TAG_SEED"),
            "BUG-D07-02 regression: scripts/release-oss-gh-pipeline.sh must check KUKU_RELEASE_TAG_SEED"
        );
    }

    let remote_workflow_rel = if root.is_monorepo() {
        "kuku-remote/oss-overlay/.github/workflows/release.yml"
    } else {
        ".github/workflows/release.yml"
    };
    let remote_workflow = fs::read_to_string(root.join(remote_workflow_rel))
        .expect("read kuku-remote release workflow");
    assert!(
        remote_workflow.contains("KUKU_RELEASE_TAG_SEED")
            && remote_workflow.contains("KUKU_OFFICIAL_RELEASE"),
        "BUG-D07-02 regression: {remote_workflow_rel} must enforce KUKU_RELEASE_TAG_SEED + KUKU_OFFICIAL_RELEASE"
    );

    let workflow = fs::read_to_string(root.join(".github/workflows/release.yml"))
        .expect("read release workflow");
    assert!(
        workflow.contains("musl"),
        "BUG-D01-06 regression: .github/workflows/release.yml must build portable Linux binaries with musl (no GLIBC 2.39 requirement)"
    );
}
