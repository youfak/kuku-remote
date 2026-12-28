use std::env;
use std::path::PathBuf;

fn main() {
    emit_native_build_version();
    emit_community_build_flag();
    configure_windows_win7_target();
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    }
}

fn emit_community_build_flag() {
    println!("cargo:rerun-if-env-changed=KUKU_COMMUNITY_BUILD");
    println!("cargo:rerun-if-env-changed=KUKU_OFFICIAL_RELEASE");
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"));
    let in_private_monorepo = manifest_dir.join("../oss-overlay").is_dir();
    let explicit_community = env::var("CARGO_FEATURE_COMMUNITY_BUILD").is_ok()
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

fn configure_windows_win7_target() {
    println!("cargo:rerun-if-env-changed=KUKU_WIN7_THUNKS_DIR");
    println!("cargo:rerun-if-env-changed=KUKU_WIN7_REQUIRE_THUNKS");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" {
        return;
    }
    if target_env != "msvc" {
        println!("cargo:rustc-link-arg-bin=kuku-remote-lite=-Wl,--stack,8388608");
        return;
    }

    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let arch_subdir = match arch.as_str() {
        "x86_64" => "x64",
        "x86" => "x86",
        other => panic!("Unsupported Windows target arch for kuku-remote-lite: {other}"),
    };

    let bin = "kuku-remote-lite";
    println!("cargo:rustc-link-arg-bin={bin}=/SUBSYSTEM:WINDOWS,6.1");
    println!("cargo:rustc-link-arg-bin={bin}=/STACK:8388608");

    // Embed Windows 7..11 compatibility + PerMonitorV2 DPI + asInvoker manifest.
    if let Ok(out_dir) = env::var("OUT_DIR") {
        let manifest_path = PathBuf::from(out_dir).join("kuku-remote-lite.manifest");
        let manifest_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="1.0.0.0" processorArchitecture="*" name="com.kukuvm.remote.lite" type="win32"/>
  <description>KuKu Remote Lite</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{35138b9a-5d96-4fbd-8e2d-a2440225f93a}"/>
      <supportedOS Id="{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}"/>
      <supportedOS Id="{1f676c76-80e1-4239-95bb-83d0f6d0da78}"/>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;
        if std::fs::write(&manifest_path, manifest_xml).is_ok() {
            println!("cargo:rustc-link-arg-bin={bin}=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg-bin={bin}=/MANIFESTINPUT:{}",
                manifest_path.display()
            );
        }
    }

    let require_thunks = matches!(
        env::var("KUKU_WIN7_REQUIRE_THUNKS").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes" | "YES")
    );
    let thunks_dir = resolve_win7_thunks_dir(arch_subdir);
    match thunks_dir {
        Some(dir) => {
            println!("cargo:rustc-link-search=native={}", dir.display());
            println!("cargo:rustc-link-lib=static=yy_thunks_win7");
            let ole32_path = dir.join("Ole32.Lib");
            if ole32_path.is_file() {
                // Ensure Ole32.Lib from YY-Thunks resolves before SDK combase/ole32.
                println!("cargo:rustc-link-arg-bin={bin}={}", ole32_path.display());
            } else {
                println!("cargo:rustc-link-lib=Ole32");
            }
        }
        None if require_thunks => {
            panic!(
                "KUKU_WIN7_REQUIRE_THUNKS=1 is set, but YY-Thunks ({arch_subdir}/yy_thunks_win7.lib) was not found. \
                 Set KUKU_WIN7_THUNKS_DIR or place yy_thunks_win7.lib + Ole32.Lib under ~/.kukuvm/win7-thunks/{arch_subdir}/."
            );
        }
        None => {
            println!(
                "cargo:warning=YY-Thunks not staged for {arch_subdir}; building without Win7 thunks (set KUKU_WIN7_THUNKS_DIR or run with ~/.kukuvm/win7-thunks/{arch_subdir})"
            );
        }
    }
}

fn resolve_win7_thunks_dir(arch_subdir: &str) -> Option<PathBuf> {
    if let Ok(explicit) = env::var("KUKU_WIN7_THUNKS_DIR") {
        let p = PathBuf::from(explicit);
        if p.join("yy_thunks_win7.lib").is_file() {
            return Some(p);
        }
        let nested = p.join(arch_subdir);
        if nested.join("yy_thunks_win7.lib").is_file() {
            return Some(nested);
        }
    }
    let home = env::var("HOME")
        .or_else(|_| env::var("USERPROFILE"))
        .ok()?;
    let default_dir = PathBuf::from(home)
        .join(".kukuvm")
        .join("win7-thunks")
        .join(arch_subdir);
    if default_dir.join("yy_thunks_win7.lib").is_file() {
        Some(default_dir)
    } else {
        None
    }
}
