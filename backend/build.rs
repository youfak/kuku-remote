use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(mobile)");
    if matches!(
        env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("android" | "ios")
    ) {
        println!("cargo::rustc-cfg=mobile");
    }
    emit_native_build_version();
    let unlocked = emit_mobile_host_policy_flags();
    emit_community_build_flag(unlocked);
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => compile_macos_capture(),
        Ok("ios") => compile_ios_bridge(),
        _ => {}
    }
}

fn emit_mobile_host_policy_flags() -> bool {
    println!("cargo:rerun-if-env-changed=KUKU_UNLOCK_COMMUNITY_MOBILE_HOST");
    println!("cargo:rerun-if-env-changed=KUKU_CUSTOM_MOBILE_APP_ID");
    println!("cargo:rerun-if-env-changed=KUKU_OFFICIAL_RELEASE");
    println!("cargo:rerun-if-env-changed=KUKU_RELEASE_TAG_SEED");
    let feature_unlocked = env::var("CARGO_FEATURE_COMMUNITY_UNRESTRICTED_MOBILE_HOST").is_ok();
    let env_unlocked = matches!(
        env::var("KUKU_UNLOCK_COMMUNITY_MOBILE_HOST").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes" | "YES")
    );
    let unlocked = feature_unlocked || env_unlocked;
    if !unlocked {
        println!("cargo:rustc-env=KUKU_COMMUNITY_MOBILE_HOST_UNLOCKED=0");
        println!("cargo:rustc-env=KUKU_EXPECTED_CUSTOM_MOBILE_APP_ID=");
        return false;
    }

    let official_flag = matches!(
        env::var("KUKU_OFFICIAL_RELEASE").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes" | "YES")
    );
    let has_release_seed = env::var("KUKU_RELEASE_TAG_SEED")
        .ok()
        .is_some_and(|s| !s.trim().is_empty());
    if official_flag || has_release_seed {
        panic!(
            "SECURITY ERROR: KUKU_UNLOCK_COMMUNITY_MOBILE_HOST / community-unrestricted-mobile-host cannot be enabled in an official release build"
        );
    }

    let custom_id = env::var("KUKU_CUSTOM_MOBILE_APP_ID")
        .ok()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    if custom_id.is_empty() || !is_valid_custom_reverse_dns_app_id(&custom_id) {
        panic!(
            "KUKU_UNLOCK_COMMUNITY_MOBILE_HOST=1 requires KUKU_CUSTOM_MOBILE_APP_ID=<reverse.dns.id> (e.g. org.example.myremote) and must NOT use the official com.kukuvm prefix (got '{custom_id}')"
        );
    }

    println!("cargo:rustc-env=KUKU_COMMUNITY_MOBILE_HOST_UNLOCKED=1");
    println!("cargo:rustc-env=KUKU_EXPECTED_CUSTOM_MOBILE_APP_ID={custom_id}");
    true
}

fn is_valid_custom_reverse_dns_app_id(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "com.kukuvm" || lower.starts_with("com.kukuvm.") {
        return false;
    }
    let parts: Vec<&str> = lower.split('.').collect();
    if parts.len() < 3 {
        return false;
    }
    parts.iter().all(|seg| {
        let mut chars = seg.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        first.is_ascii_lowercase()
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    })
}

fn emit_community_build_flag(force_community: bool) {
    println!("cargo:rerun-if-env-changed=KUKU_COMMUNITY_BUILD");
    println!("cargo:rerun-if-env-changed=KUKU_OFFICIAL_RELEASE");
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"));
    let in_private_monorepo = manifest_dir.join("../oss-overlay").is_dir();
    let explicit_community = force_community
        || env::var("CARGO_FEATURE_COMMUNITY_BUILD").is_ok()
        || matches!(
            env::var("KUKU_COMMUNITY_BUILD").as_deref(),
            Ok("1" | "true" | "TRUE" | "yes" | "YES")
        );
    let explicit_official = matches!(
        env::var("KUKU_OFFICIAL_RELEASE").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes" | "YES")
    );
    let is_community = if explicit_community {
        true
    } else if explicit_official {
        false
    } else {
        !in_private_monorepo
    };
    println!(
        "cargo:rustc-env=KUKU_IS_COMMUNITY_BUILD={}",
        if is_community { "1" } else { "0" }
    );
}

fn emit_native_build_version() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"));
    let mut ver = None;
    for rel in ["../VERSION", "../../VERSION", "../../../VERSION"] {
        let cand = manifest_dir.join(rel);
        if cand.is_file() {
            println!("cargo:rerun-if-changed={}", cand.display());
            if let Ok(raw) = std::fs::read_to_string(&cand) {
                let clean = raw.trim().to_owned();
                if !clean.is_empty() {
                    ver = Some(clean);
                    break;
                }
            }
        }
    }
    let final_ver = ver.unwrap_or_else(|| {
        env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.8.0000".to_owned())
    });
    println!("cargo:rustc-env=KUKU_NATIVE_BUILD_VERSION={final_ver}");
    emit_derived_release_key(&final_ver);
}

fn emit_derived_release_key(final_ver: &str) {
    println!("cargo:rerun-if-env-changed=KUKU_RELEASE_TAG_SEED");
    println!("cargo:rerun-if-env-changed=KUKU_OFFICIAL_RELEASE");
    let explicit_official = matches!(
        env::var("KUKU_OFFICIAL_RELEASE").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes" | "YES")
    );
    let derived = env::var("KUKU_RELEASE_TAG_SEED")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|seed| {
            let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
            let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
            let msg = format!("kuku-rel-v1:{}:{}:{}", final_ver.trim(), os.trim(), arch.trim());
            hmac_sha256_hex_const(seed.as_bytes(), msg.as_bytes())
        })
        .unwrap_or_default();
    if explicit_official && derived.is_empty() {
        panic!("KUKU_OFFICIAL_RELEASE=1 requires non-empty KUKU_RELEASE_TAG_SEED");
    }
    println!("cargo:rustc-env=KUKU_DERIVED_RELEASE_KEY={derived}");
}

fn sha256_digest(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (st, add) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *st = st.wrapping_add(add);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn hmac_sha256_hex_const(secret: &[u8], message: &[u8]) -> String {
    let mut key_block = [0u8; 64];
    if secret.len() > 64 {
        key_block[..32].copy_from_slice(&sha256_digest(secret));
    } else {
        key_block[..secret.len()].copy_from_slice(secret);
    }
    let mut i_buf = Vec::with_capacity(64 + message.len());
    for &kb in &key_block {
        i_buf.push(kb ^ 0x36);
    }
    i_buf.extend_from_slice(message);
    let inner = sha256_digest(&i_buf);

    let mut o_buf = Vec::with_capacity(96);
    for &kb in &key_block {
        o_buf.push(kb ^ 0x5c);
    }
    o_buf.extend_from_slice(&inner);
    let outer = sha256_digest(&o_buf);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(64);
    for b in outer {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn compile_macos_capture() {
    println!("cargo:rerun-if-changed=src/macos_capture.m");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    let min_macos = env::var("MACOSX_DEPLOYMENT_TARGET")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "11.0".to_owned());
    let min_macos_flag = format!("-mmacosx-version-min={min_macos}");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let obj = out_dir.join("macos_capture.o");
    let lib = out_dir.join("libkuku_macos_capture.a");

    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x86_64",
        _ => "arm64",
    };

    let mod_cache = out_dir.join("clang-module-cache");
    let _ = std::fs::create_dir_all(&mod_cache);
    let mod_cache_flag = format!("-fmodules-cache-path={}", mod_cache.display());

    // `-fno-autolink` prevents `-fmodules` from embedding a hard `ScreenCaptureKit` link
    // option in `macos_capture.o` so weak-linking keeps macOS 11.0 Big Sur launchable.
    let status = Command::new("clang")
        .args([
            "-fobjc-arc",
            "-fmodules",
            "-fno-autolink",
            "-Wno-unguarded-availability-new",
            &mod_cache_flag,
            "-O2",
            "-arch",
            arch,
            &min_macos_flag,
            "-c",
            "src/macos_capture.m",
            "-o",
        ])
        .arg(&obj)
        .status()
        .expect("failed to invoke clang for macos_capture.m");
    assert!(status.success(), "clang failed compiling src/macos_capture.m");

    let ar_status = Command::new("ar")
        .args(["rcs"])
        .arg(&lib)
        .arg(&obj)
        .status()
        .expect("failed to invoke ar for libkuku_macos_capture.a");
    assert!(ar_status.success(), "ar failed creating libkuku_macos_capture.a");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=kuku_macos_capture");
    if let Ok(res_out) = Command::new("clang").arg("--print-resource-dir").output()
        && res_out.status.success()
    {
        let darwin_rt = PathBuf::from(String::from_utf8_lossy(&res_out.stdout).trim())
            .join("lib")
            .join("darwin");
        if darwin_rt.join("libclang_rt.osx.a").is_file() {
            println!("cargo:rustc-link-search=native={}", darwin_rt.display());
            println!("cargo:rustc-link-lib=static=clang_rt.osx");
        }
    }
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    println!("cargo:rustc-link-lib=framework=CoreAudio");
    println!("cargo:rustc-link-lib=framework=IOKit");
    println!("cargo:rustc-link-lib=framework=VideoToolbox");
    println!("cargo:rustc-link-lib=framework=CoreGraphics");
    println!("cargo:rustc-link-lib=framework=CoreMedia");
    println!("cargo:rustc-link-lib=framework=CoreVideo");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");
    println!("cargo:rustc-link-lib=framework=IOSurface");
    println!("cargo:rustc-link-lib=framework=QuartzCore");
    println!("cargo:rustc-link-lib=framework=ApplicationServices");
    println!("cargo:rustc-link-lib=framework=Carbon");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=Foundation");
}

fn compile_ios_bridge() {
    println!("cargo:rerun-if-changed=src/ios_bridge.m");
    println!("cargo:rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
    let min_ios = env::var("IPHONEOS_DEPLOYMENT_TARGET")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "14.0".to_owned());
    let min_ios_flag = format!("-miphoneos-version-min={min_ios}");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let obj = out_dir.join("ios_bridge.o");
    let lib = out_dir.join("libkuku_ios_bridge.a");

    let sdk_out = Command::new("xcrun")
        .args(["--sdk", "iphoneos", "--show-sdk-path"])
        .output()
        .expect("failed to locate iphoneos SDK via xcrun");
    let sdk_path = String::from_utf8_lossy(&sdk_out.stdout).trim().to_owned();

    let status = Command::new("xcrun")
        .args([
            "--sdk",
            "iphoneos",
            "clang",
            "-fobjc-arc",
            "-O2",
            "-arch",
            "arm64",
            &min_ios_flag,
            "-isysroot",
            &sdk_path,
            "-c",
            "src/ios_bridge.m",
            "-o",
        ])
        .arg(&obj)
        .status()
        .expect("failed to invoke clang for ios_bridge.m");
    assert!(status.success(), "clang failed compiling src/ios_bridge.m");

    let ar_status = Command::new("ar")
        .args(["rcs"])
        .arg(&lib)
        .arg(&obj)
        .status()
        .expect("failed to invoke ar for libkuku_ios_bridge.a");
    assert!(ar_status.success(), "ar failed creating libkuku_ios_bridge.a");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=kuku_ios_bridge");
    println!("cargo:rustc-link-lib=framework=ReplayKit");
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,AVKit");
    println!("cargo:rustc-link-lib=framework=LocalAuthentication");
    println!("cargo:rustc-link-lib=framework=AVFoundation");
    println!("cargo:rustc-link-lib=framework=UIKit");
    println!("cargo:rustc-link-lib=framework=CoreGraphics");
    println!("cargo:rustc-link-lib=framework=CoreMedia");
    println!("cargo:rustc-link-lib=framework=CoreVideo");
    println!("cargo:rustc-link-lib=framework=Foundation");
}
