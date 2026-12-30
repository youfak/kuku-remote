//! Unconditional mobile platform and official-package self-account-only policy helpers.
//!
//! Shared across all build flavors (`full`, `role-controller`, `role-agent`) so controller-only
//! builds can enforce package integrity and display policy metadata without compiling `agent_host`.

use std::fs;
use std::path::Path;

pub fn is_mobile_platform(os_platform: &str) -> bool {
    matches!(
        os_platform.trim().to_ascii_lowercase().as_str(),
        "android" | "ios" | "ohos" | "harmonyos"
    )
}

fn is_official_kukuvm_app_id(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower == "com.kukuvm" || lower.starts_with("com.kukuvm.")
}

fn runtime_app_id_matches_custom_prefix(actual_app_id: &str, expected_prefix: &str) -> bool {
    let actual = actual_app_id.trim().to_ascii_lowercase();
    let expected = expected_prefix.trim().to_ascii_lowercase();
    if actual.is_empty() || expected.is_empty() || is_official_kukuvm_app_id(&expected) {
        return false;
    }
    if is_official_kukuvm_app_id(&actual) {
        return false;
    }
    actual == expected || actual.starts_with(&format!("{expected}."))
}

fn read_android_proc_cmdline_package() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        if let Ok(bytes) = fs::read("/proc/self/cmdline") {
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            if let Ok(raw) = std::str::from_utf8(&bytes[..end]) {
                let pkg = raw.split(':').next().unwrap_or("").trim();
                if !pkg.is_empty() {
                    return Some(pkg.to_owned());
                }
            }
        }
    }
    None
}

pub(crate) fn detect_runtime_mobile_app_id(data_dir: &Path) -> Option<String> {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn kuku_ios_main_bundle_id(out_buf: *mut std::ffi::c_char, cap: usize) -> usize;
        }
        let mut buf = [0u8; 256];
        let n =
            unsafe { kuku_ios_main_bundle_id(buf.as_mut_ptr() as *mut std::ffi::c_char, buf.len()) };
        if n > 0
            && n < buf.len()
            && let Ok(s) = std::str::from_utf8(&buf[..n])
        {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }

    if let Some(pkg) = read_android_proc_cmdline_package() {
        return Some(pkg);
    }

    let attest_path = data_dir.join("session_hw_attest.json");
    if let Ok(raw) = fs::read_to_string(&attest_path)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(pkg) = val
            .get("package_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(pkg.to_owned());
    }

    let parts: Vec<String> = data_dir
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(str::to_owned))
        .collect();
    for seg in parts {
        if seg.contains('.') && !seg.starts_with('.') {
            if is_official_kukuvm_app_id(&seg) {
                return Some(seg);
            }
            if seg
                .split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            {
                return Some(seg);
            }
        }
    }
    None
}

pub(crate) fn evaluate_mobile_self_account_only(
    os_platform: &str,
    unlocked_flag: bool,
    expected_custom_prefix: &str,
    runtime_app_id: Option<&str>,
) -> bool {
    if !is_mobile_platform(os_platform) {
        return false;
    }
    if !unlocked_flag {
        return true;
    }
    let Some(actual) = runtime_app_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    !runtime_app_id_matches_custom_prefix(actual, expected_custom_prefix)
}

pub fn is_mobile_self_account_only_for_platform(os_platform: &str, data_dir: &Path) -> bool {
    if !is_mobile_platform(os_platform) {
        return false;
    }
    let unlocked = cfg!(feature = "community-unrestricted-mobile-host")
        || option_env!("KUKU_COMMUNITY_MOBILE_HOST_UNLOCKED") == Some("1");
    let expected = option_env!("KUKU_EXPECTED_CUSTOM_MOBILE_APP_ID").unwrap_or("");
    let runtime_pkg = detect_runtime_mobile_app_id(data_dir);
    evaluate_mobile_self_account_only(os_platform, unlocked, expected, runtime_pkg.as_deref())
}

pub fn is_mobile_self_account_only_enforced(data_dir: &Path) -> bool {
    is_mobile_self_account_only_for_platform(crate::current_os_label(), data_dir)
}

/// Returns the exact official mobile package/bundle identifier enforced before in-place
/// update execution.
///
/// iOS intentionally returns `None`: official KuKu Remote iOS builds are distributed as
/// unsigned `.ipa` packages that users MUST self-sign with personal Apple IDs / sideload
/// tools (AltStore, SideStore, Sideloadly, 爱思助手, Feather, ESign, etc.), which
/// legitimately rewrite `CFBundleIdentifier` (e.g. `com.kukuvm.remote.<TEAM_ID>` or a
/// custom reverse-DNS ID). Moreover, iOS never performs in-place Split OTA or binary
/// replacement (it only opens Safari), while self-compiled community iOS builds remain
/// gated by `is_community_build()`.
#[cfg(any(feature = "cloud", test))]
pub(crate) fn expected_official_mobile_app_id(
    os_platform: &str,
    apk_flavor: kuku_proto::AndroidApkFlavor,
) -> Option<&'static str> {
    match os_platform.trim().to_ascii_lowercase().as_str() {
        "ohos" | "harmonyos" => Some("com.kukuvm.remote.hm"),
        "android" => Some(apk_flavor.application_id()),
        _ => None,
    }
}

#[cfg(any(feature = "cloud", test))]
pub(crate) fn is_exact_official_mobile_runtime_package(
    os_platform: &str,
    apk_flavor: kuku_proto::AndroidApkFlavor,
    data_dir: &Path,
) -> bool {
    let Some(expected) = expected_official_mobile_app_id(os_platform, apk_flavor) else {
        return true;
    };
    match detect_runtime_mobile_app_id(data_dir) {
        Some(actual) => actual.trim() == expected,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuku_proto::AndroidApkFlavor;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kuku-mob-pol-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn mobile_platform_classification_truth_table() {
        for mob in ["android", "Android", " ios ", "OHOS", "harmonyos", "HarmonyOS"] {
            assert!(is_mobile_platform(mob), "{mob} should be mobile");
        }
        for desk in ["windows", "macos", "linux", "freebsd", ""] {
            assert!(!is_mobile_platform(desk), "{desk} should not be mobile");
        }
    }

    #[test]
    fn evaluate_mobile_self_account_only_complete_truth_table() {
        // Desktop platforms are never restricted regardless of unlocked flag or package id.
        for desk in ["windows", "macos", "linux"] {
            assert!(!evaluate_mobile_self_account_only(desk, false, "", None));
            assert!(!evaluate_mobile_self_account_only(
                desk,
                false,
                "",
                Some("com.kukuvm.remote")
            ));
        }

        // Mobile without unlocked flag is ALWAYS self-account-only, even with custom package.
        assert!(evaluate_mobile_self_account_only(
            "android",
            false,
            "com.acme.remote",
            Some("com.acme.remote")
        ));

        // Unlocked mobile WITHOUT runtime_app_id fails closed (stays restricted).
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "com.acme.remote",
            None
        ));
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "com.acme.remote",
            Some("   ")
        ));

        // Official com.kukuvm.* packages CANNOT be unlocked even if expected_custom_prefix is
        // `com.kukuvm.remote` OR a broad ancestor prefix like `com`!
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "com.kukuvm.remote",
            Some("com.kukuvm.remote")
        ));
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "com",
            Some("com.kukuvm.remote")
        ));
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "com.acme.remote",
            Some("com.kukuvm.remote.agent")
        ));

        // Legitimate community custom package matching exact prefix or sub-prefix IS unlocked.
        assert!(!evaluate_mobile_self_account_only(
            "android",
            true,
            "com.acme.remote",
            Some("com.acme.remote")
        ));
        assert!(!evaluate_mobile_self_account_only(
            "ohos",
            true,
            "com.acme.remote",
            Some("com.acme.remote.agent")
        ));

        // Lookalike prefix without dot boundary MUST remain restricted!
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "com.acme.remote",
            Some("com.acme.remoteevil")
        ));
    }

    #[test]
    fn expected_official_mobile_app_id_android_ohos_and_ios_exemption() {
        assert_eq!(
            expected_official_mobile_app_id("android", AndroidApkFlavor::Full),
            Some(AndroidApkFlavor::Full.application_id())
        );
        assert_eq!(
            expected_official_mobile_app_id("android", AndroidApkFlavor::Controller),
            Some(AndroidApkFlavor::Controller.application_id())
        );
        assert_eq!(
            expected_official_mobile_app_id("android", AndroidApkFlavor::Agent),
            Some(AndroidApkFlavor::Agent.application_id())
        );
        assert_eq!(
            expected_official_mobile_app_id("ohos", AndroidApkFlavor::Full),
            Some("com.kukuvm.remote.hm")
        );
        assert_eq!(
            expected_official_mobile_app_id("harmonyos", AndroidApkFlavor::Full),
            Some("com.kukuvm.remote.hm")
        );
        // iOS intentionally returns None because sideloaded IPAs rewrite CFBundleIdentifier.
        assert_eq!(
            expected_official_mobile_app_id("ios", AndroidApkFlavor::Full),
            None
        );
        assert_eq!(
            expected_official_mobile_app_id("windows", AndroidApkFlavor::Full),
            None
        );
    }

    #[test]
    fn detect_runtime_mobile_app_id_prefers_attest_file_then_path_segment() {
        let base = tmp_dir("detect");

        // 1. From session_hw_attest.json
        fs::write(
            base.join("session_hw_attest.json"),
            r#"{"package_name":"com.kukuvm.remote.agent"}"#,
        )
        .unwrap();
        assert_eq!(
            detect_runtime_mobile_app_id(&base).as_deref(),
            Some("com.kukuvm.remote.agent")
        );
        assert!(is_exact_official_mobile_runtime_package(
            "android",
            AndroidApkFlavor::Agent,
            &base
        ));
        assert!(!is_exact_official_mobile_runtime_package(
            "android",
            AndroidApkFlavor::Full,
            &base
        ));
        // iOS always returns true regardless of package_name
        assert!(is_exact_official_mobile_runtime_package(
            "ios",
            AndroidApkFlavor::Full,
            &base
        ));

        // 2. Fallback to reverse-DNS path segment when attest file is absent
        let nested = base.join("data").join("com.custom.pkg").join("files");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(
            detect_runtime_mobile_app_id(&nested).as_deref(),
            Some("com.custom.pkg")
        );
        assert!(!is_exact_official_mobile_runtime_package(
            "android",
            AndroidApkFlavor::Full,
            &nested
        ));

        let _ = fs::remove_dir_all(&base);
    }
}
