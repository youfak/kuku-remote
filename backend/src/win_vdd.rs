//! Automatic On-Demand Windows Virtual Display Driver (`MttVDD` / `Virtual-Display-Driver`)
//! Fetcher, SHA-256 Verifier, SetupAPI Silent Installer, and `MTTVirtualDisplayPipe` Controller.
//!
//! Design Invariants:
//! 1. **Zero Manual Driver Setup**: When a remote controller requests a Wireless Secondary Display
//!    (`CreateVirtualDisplay`) on a Windows 10/11 host that has no Indirect Display Driver (IDD)
//!    installed yet, KuKu Remote automatically pulls the official MIT-licensed, SignPath-signed
//!    `Virtual-Display-Driver` (`26.12.3`, ~189 KB) from `downloads.kukuvm.com` (with automatic
//!    GitHub Release fallback), verifies its pinned SHA-256 digest before extracting a single byte,
//!    pre-trusts the SignPath Authenticode leaf certificate in `LocalMachine\TrustedPublisher`,
//!    provisions a single `Root\MttVDD` PnP device node via native Win32 `SetupAPI` + `newdev.dll`,
//!    and dynamically hotplugs/unplugs virtual monitors via `\\.\pipe\MTTVirtualDisplayPipe`.
//! 2. **WOW64 / Windows ARM64 Safe**: Queries `IsWow64Process2` at runtime so an x64 client running
//!    under emulation on Windows 11 ARM64 (e.g. Snapdragon X or Apple Silicon Parallels/VMware VM)
//!    automatically installs the native `NTARM64` UMDF driver package instead of `NTamd64`.
//! 3. **Zero Idle Phantom Display**: Configures `<monitors><count>0</count></monitors>` at rest and
//!    sends `SETDISPLAYCOUNT 0` (`UTF-16LE`) when all virtual displays are closed so `IddCx`
//!    cleanly unplugs the virtual monitor and migrates windows back to the primary physical screen.

#[cfg(any(target_os = "windows", test))]
use std::io::Read;
#[cfg(any(target_os = "windows", test))]
use std::path::Path;
#[cfg(target_os = "windows")]
use std::path::PathBuf;

pub const VDD_RELEASE_VERSION: &str = "26.12.3";
pub const VDD_WIN10_RELEASE_VERSION: &str = "24.12.24";

#[cfg(any(target_os = "windows", test))]
pub const VDD_X64_ZIP_NAME: &str = "VirtualDisplayDriver-x64.Driver.Only.zip";
#[cfg(any(target_os = "windows", test))]
pub const VDD_X64_SHA256: &str =
    "9238068c6288e05445381e7bfb111d71e1a554d44f5f9293d5156d181c83c066";

#[cfg(any(target_os = "windows", test))]
pub const VDD_ARM64_ZIP_NAME: &str = "VirtualDisplayDriver-ARM64.Driver.Only.zip";
#[cfg(any(target_os = "windows", test))]
pub const VDD_ARM64_SHA256: &str =
    "7cab01391c58219fd37d04d01114a1f9b55241c321b3b0b074ffbaa3868c2274";

#[cfg(any(target_os = "windows", test))]
pub const VDD_WIN10_X64_ZIP_NAME: &str = "VirtualDisplayDriver-x64.Win10.Driver.Only.zip";
#[cfg(any(target_os = "windows", test))]
pub const VDD_WIN10_X64_SHA256: &str =
    "f93e7ce3d640c83c419b1b72d2c83b2d8e34d83e8b7ba11f3328a40d2da82fa4";

#[cfg(any(target_os = "windows", test))]
pub const VDD_WIN10_ARM64_ZIP_NAME: &str = "VirtualDisplayDriver-ARM64.Win10.Driver.Only.zip";
#[cfg(any(target_os = "windows", test))]
pub const VDD_WIN10_ARM64_SHA256: &str =
    "1d3744e474c7513b24b465b5d10fb39bacb8023b6252f9e90921dcb8ab8a0c99";

/// Offline-bundled MIT-licensed, SignPath-signed `Virtual-Display-Driver` (`MttVDD`) driver-only
/// archives (`26.12.3` for Windows 11 `IddCx 1.11` and `24.12.24` for Windows 10 `IddCx 1.10`),
/// compiled ONLY into Windows binaries and unit tests so non-Windows binaries remain zero-overhead
/// while offline / intranet / headless Windows machines never fail waiting for internet downloads.
#[cfg(any(target_os = "windows", test))]
const BUNDLED_VDD_X64_ZIP: &[u8] =
    include_bytes!("../../src-tauri/windows/vdd/VirtualDisplayDriver-x64.Driver.Only.zip");
#[cfg(any(target_os = "windows", test))]
const BUNDLED_VDD_ARM64_ZIP: &[u8] =
    include_bytes!("../../src-tauri/windows/vdd/VirtualDisplayDriver-ARM64.Driver.Only.zip");
#[cfg(any(target_os = "windows", test))]
const EMBEDDED_VDD_WIN10_X64_ZIP: &[u8] =
    include_bytes!("../../src-tauri/windows/vdd/VirtualDisplayDriver-x64.Win10.Driver.Only.zip");
#[cfg(any(target_os = "windows", test))]
const EMBEDDED_VDD_WIN10_ARM64_ZIP: &[u8] =
    include_bytes!("../../src-tauri/windows/vdd/VirtualDisplayDriver-ARM64.Win10.Driver.Only.zip");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VddDriverVariant {
    /// MttVDD `24.12.24` (`IddCx 1.10` / `UmdfExtensions = IddCx0102`) for Windows 10 (`1..22000`).
    Win10Legacy2412,
    /// MttVDD `26.12.3` (`IddCx 1.11`) for Windows 11 (`>= 22000` or unknown `0`).
    Win11IddCx111,
}

impl VddDriverVariant {
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Win10Legacy2412 => "win10_24.12.24",
            Self::Win11IddCx111 => "win11_26.12.3",
        }
    }

    pub const fn release_version(self) -> &'static str {
        match self {
            Self::Win10Legacy2412 => VDD_WIN10_RELEASE_VERSION,
            Self::Win11IddCx111 => VDD_RELEASE_VERSION,
        }
    }
}

/// Selects the compatible `MttVDD` driver build for the host Windows OS build number:
/// - Windows 10 (`1..22000`, e.g. 19041–19045 / LTSC 2021) -> `Win10Legacy2412` (`24.12.24`)
/// - Windows 11 (`>= 22000`) or unknown (`0`) -> `Win11IddCx111` (`26.12.3`)
pub const fn select_vdd_driver_variant_for_build(os_build: u32) -> VddDriverVariant {
    if is_windows_10_build(os_build) {
        VddDriverVariant::Win10Legacy2412
    } else {
        VddDriverVariant::Win11IddCx111
    }
}

/// Resolves the effective `MttVDD` driver variant for the host, honoring a persisted or in-session
/// Win11-to-`24.12.24` fallback flag so subsequent restarts and XML syncs remain on `24.12.24`
/// instead of reverting back to a failing `26.12.3` driver (`fb_a780dd4a`).
pub const fn effective_vdd_driver_variant(
    os_build: u32,
    win11_fallback_to_2412: bool,
) -> VddDriverVariant {
    if is_windows_10_build(os_build) || win11_fallback_to_2412 {
        VddDriverVariant::Win10Legacy2412
    } else {
        VddDriverVariant::Win11IddCx111
    }
}

/// Returns `true` when a Windows 11 host (`os_build == 0 || os_build >= 22000`) running
/// `MttVDD 26.12.3` (`Win11IddCx111`) still reports `0` usable display adapters after
/// safe-XML (`d3d12=false`) + PnP bounce recovery and should automatically purge `26.12.3`
/// and fall back to the offline-bundled `MttVDD 24.12.24` (`Win10Legacy2412`) (`fb_a780dd4a`).
pub fn should_fallback_win11_vdd_to_2412(
    os_build: u32,
    active_variant: VddDriverVariant,
    usable_mtt_adapters: u32,
    already_fell_back_to_2412: bool,
) -> bool {
    !is_windows_10_build(os_build)
        && active_variant == VddDriverVariant::Win11IddCx111
        && usable_mtt_adapters == 0
        && !already_fell_back_to_2412
}

/// Decodes a diagnostic response returned by `\\.\pipe\MTTVirtualDisplayPipe` (UTF-16LE or UTF-8),
/// stripping NUL padding and control characters and capping length for safe telemetry logging.
#[cfg(any(target_os = "windows", test))]
pub fn decode_mtt_pipe_response(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let looks_utf16le = bytes.len() >= 2
        && bytes.len().is_multiple_of(2)
        && bytes.iter().skip(1).step_by(2).any(|&hi| hi == 0);
    let raw = if looks_utf16le {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).into_owned()
    };
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch == '\r' || ch == '\n' || ch == '\t' { ' ' } else { ch })
        .filter(|ch| !ch.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.len() <= 256 {
        trimmed.to_owned()
    } else {
        trimmed.chars().take(256).collect()
    }
}

#[cfg(any(target_os = "windows", test))]
pub fn bundled_vdd_archive_bytes_for_variant(
    arch: WindowsDriverArch,
    variant: VddDriverVariant,
) -> &'static [u8] {
    match (variant, arch) {
        (VddDriverVariant::Win10Legacy2412, WindowsDriverArch::X64) => EMBEDDED_VDD_WIN10_X64_ZIP,
        (VddDriverVariant::Win10Legacy2412, WindowsDriverArch::Arm64) => {
            EMBEDDED_VDD_WIN10_ARM64_ZIP
        }
        (VddDriverVariant::Win11IddCx111, WindowsDriverArch::X64) => BUNDLED_VDD_X64_ZIP,
        (VddDriverVariant::Win11IddCx111, WindowsDriverArch::Arm64) => BUNDLED_VDD_ARM64_ZIP,
    }
}

#[cfg(any(target_os = "windows", test))]
pub fn bundled_vdd_archive_bytes(arch: WindowsDriverArch) -> &'static [u8] {
    bundled_vdd_archive_bytes_for_variant(arch, VddDriverVariant::Win11IddCx111)
}

#[cfg(target_os = "windows")]
pub const KUKU_VDD_ROOT_DIR: &str = r"C:\ProgramData\KuKuRemote\vdd";
#[cfg(target_os = "windows")]
pub const KUKU_HEADLESS_VDD_FLAG_PATH: &str = r"C:\ProgramData\KuKuRemote\headless_vdd.flag";
#[cfg(target_os = "windows")]
const MTT_VDD_PIPE_PATH: &str = r"\\.\pipe\MTTVirtualDisplayPipe";
#[cfg(target_os = "windows")]
const MTT_VDD_REG_SUBKEY: &str = r"SOFTWARE\MikeTheTech\VirtualDisplayDriver";
#[cfg(target_os = "windows")]
const MTT_VDD_WUDF_SERVICE_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\WUDF\Services\MttVDD";
#[cfg(target_os = "windows")]
const MTT_VDD_HWID: &str = r"Root\MttVDD";

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsDriverArch {
    X64,
    Arm64,
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone)]
pub struct VddArchiveSpec {
    pub variant: VddDriverVariant,
    pub version: &'static str,
    pub variant_slug: &'static str,
    pub arch_slug: &'static str,
    pub zip_name: &'static str,
    pub sha256_hex: &'static str,
    pub mirror_urls: [String; 2],
}

#[cfg(any(target_os = "windows", test))]
pub fn vdd_archive_spec_for_variant(
    arch: WindowsDriverArch,
    variant: VddDriverVariant,
) -> VddArchiveSpec {
    let version = variant.release_version();
    let variant_slug = variant.slug();
    let (arch_slug, zip_name, upstream_zip_name, sha256_hex) = match (variant, arch) {
        (VddDriverVariant::Win10Legacy2412, WindowsDriverArch::X64) => (
            "x64",
            VDD_WIN10_X64_ZIP_NAME,
            VDD_X64_ZIP_NAME,
            VDD_WIN10_X64_SHA256,
        ),
        (VddDriverVariant::Win10Legacy2412, WindowsDriverArch::Arm64) => (
            "arm64",
            VDD_WIN10_ARM64_ZIP_NAME,
            VDD_ARM64_ZIP_NAME,
            VDD_WIN10_ARM64_SHA256,
        ),
        (VddDriverVariant::Win11IddCx111, WindowsDriverArch::X64) => (
            "x64",
            VDD_X64_ZIP_NAME,
            VDD_X64_ZIP_NAME,
            VDD_X64_SHA256,
        ),
        (VddDriverVariant::Win11IddCx111, WindowsDriverArch::Arm64) => (
            "arm64",
            VDD_ARM64_ZIP_NAME,
            VDD_ARM64_ZIP_NAME,
            VDD_ARM64_SHA256,
        ),
    };
    VddArchiveSpec {
        variant,
        version,
        variant_slug,
        arch_slug,
        zip_name,
        sha256_hex,
        mirror_urls: [
            format!("https://downloads.kukuvm.com/drivers/vdd/{version}/{zip_name}"),
            format!(
                "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/{version}/{upstream_zip_name}"
            ),
        ],
    }
}

#[cfg(any(target_os = "windows", test))]
pub fn vdd_archive_spec(arch: WindowsDriverArch) -> VddArchiveSpec {
    vdd_archive_spec_for_variant(arch, VddDriverVariant::Win11IddCx111)
}

/// Encodes a command for `\\.\pipe\MTTVirtualDisplayPipe` in NUL-terminated `UTF-16LE` (`wchar_t`),
/// matching `MttVDD.dll`'s `ReadFile` + `wcsncmp` / `swscanf` wire contract (max 254 bytes).
#[cfg(any(target_os = "windows", test))]
pub fn encode_mtt_pipe_command_utf16le(cmd: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity((cmd.len() + 1) * 2);
    for unit in cmd.encode_utf16() {
        if out.len() + 4 > 254 {
            break;
        }
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Escapes XML special characters inside `<gpu><friendlyname>...</friendlyname></gpu>`.
fn escape_xml_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Selects the active primary DWM output's hardware GPU adapter (when output topology is
/// available) or falls back to `"default"` on ambiguous multi-GPU topologies so `MttVDD` avoids
/// pinning a mismatched discrete GPU that triggers cross-adapter DWM copies and `dwm.exe` memory
/// growth.
/// Each candidate tuple is
/// `(vendor_id, device_id, dedicated_video_memory_bytes, flags, has_primary_dwm_output, has_attached_output, description)`.
#[cfg(any(target_os = "windows", test))]
pub fn select_preferred_gpu_for_dwm_candidates(
    candidates: &[(u32, u32, u64, u32, bool, bool, String)],
) -> String {
    const SOFTWARE_ADAPTER_FLAG: u32 = 2;
    const VIRTUAL_PATTERNS: &[&str] = &[
        "basic display",
        "basic render",
        "virtual",
        "indirect",
        "mttvdd",
        "parsec",
        "sudovda",
        "zako",
        "idd",
        "usb mobile",
        "usb display",
        "mirror",
        "remote display",
        "hyper-v",
        "headless",
        "dummy",
    ];

    let mut hw_adapters: Vec<(bool, bool, &str)> = Vec::new();
    for (vendor_id, device_id, _vram, flags, is_primary, is_attached, desc) in candidates {
        let trimmed = desc.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip DXGI software/WARP rasterizers & Microsoft Basic Render Driver (`0x1414:0x008c`)
        if (flags & SOFTWARE_ADAPTER_FLAG) != 0 || (*vendor_id == 0x1414 && *device_id == 0x008c) {
            continue;
        }
        if *vendor_id == 0 {
            continue;
        }
        let low = trimmed.to_ascii_lowercase();
        if VIRTUAL_PATTERNS.iter().any(|pat| low.contains(pat)) {
            continue;
        }
        hw_adapters.push((*is_primary, *is_attached, trimmed));
    }

    if let Some((_, _, primary_name)) = hw_adapters.iter().find(|(is_primary, _, _)| *is_primary) {
        return (*primary_name).to_owned();
    }
    let attached: Vec<&str> = hw_adapters
        .iter()
        .filter(|(_, is_attached, _)| *is_attached)
        .map(|(_, _, name)| *name)
        .collect();
    if attached.len() == 1 {
        return attached[0].to_owned();
    }
    if hw_adapters.len() == 1 && attached.is_empty() {
        return hw_adapters[0].2.to_owned();
    }
    "default".to_owned()
}

/// Legacy 5-tuple helper preserved for callers/tests without DXGI output topology; delegates to
/// [`select_preferred_gpu_for_dwm_candidates`] so multi-GPU hosts default to `"default"` instead of
/// blindly pinning a discrete GPU across adapters.
#[cfg(any(target_os = "windows", test))]
pub fn select_preferred_gpu_friendly_name_from_candidates(
    candidates: &[(u32, u32, u64, u32, String)],
) -> String {
    let expanded: Vec<(u32, u32, u64, u32, bool, bool, String)> = candidates
        .iter()
        .map(|(v, d, mem, f, desc)| (*v, *d, *mem, *f, false, false, desc.clone()))
        .collect();
    select_preferred_gpu_for_dwm_candidates(&expanded)
}

/// Returns `true` when Windows should default to D3D12 SwapChain (`MttVDD 26.12.3` on Windows 11,
/// `build >= 22000`, or unknown `0`). Windows 10 (`build < 22000`) directly uses D3D11 SwapChain
/// with `MttVDD 24.12.24` instead of probing D3D12 first and falling back.
pub const fn should_enable_d3d12_swapchain_for_build(os_build: u32) -> bool {
    os_build == 0 || os_build >= 22_000
}

/// Returns `true` when a Windows 10 host needs an automatic forced downgrade/reinstall from
/// an incompatible `MttVDD 26.12.3` driver to `Win10Legacy2412` (`24.12.24`).
///
/// - Never forces a reinstall on Windows 11 (`Win11IddCx111`).
/// - Never loops once `driver_variant` or `version` already matches `Win10Legacy2412`.
/// - Never clobbers a working external user-installed driver (`mtt_adapter_count > 0` with no
///   KuKu-managed record).
pub fn should_force_vdd_variant_reinstall(
    target_variant: VddDriverVariant,
    recorded_variant: Option<&str>,
    recorded_version: Option<&str>,
    mtt_adapter_count: u32,
) -> bool {
    if target_variant != VddDriverVariant::Win10Legacy2412 {
        return false;
    }
    let variant_matches = recorded_variant
        .map(str::trim)
        .is_some_and(|v| v.eq_ignore_ascii_case(target_variant.slug()))
        || recorded_version
            .map(str::trim)
            .is_some_and(|v| v.eq_ignore_ascii_case(target_variant.release_version()));
    if variant_matches {
        return false;
    }
    let has_kuku_record = recorded_variant.is_some_and(|v| !v.trim().is_empty())
        || recorded_version.is_some_and(|v| !v.trim().is_empty());
    has_kuku_record || mtt_adapter_count == 0
}

/// Parses `pnputil /enum-drivers` stdout (locale-independent across English, Chinese, and other
/// Windows display languages) and returns every published `oemXX.inf` belonging to `mttvdd.inf`
/// whose driver version is incompatible with Windows 10 (`major >= 12`, e.g. `26.12.3.103`, or
/// unparseable), leaving `24.12.24` (`11.30.4.434` / `11.34.52.718`) intact.
#[cfg(any(target_os = "windows", test))]
pub fn parse_incompatible_mttvdd_oem_infs_from_pnputil_output(output: &str) -> Vec<String> {
    fn parse_four_part_version(token: &str) -> Option<(u32, u32, u32, u32)> {
        let mut parts = token.trim().split('.');
        let a = parts.next()?.parse::<u32>().ok()?;
        let b = parts.next()?.parse::<u32>().ok()?;
        let c = parts.next()?.parse::<u32>().ok()?;
        let d = parts.next()?.parse::<u32>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some((a, b, c, d))
    }

    fn is_oem_inf_name(token: &str) -> bool {
        let low = token.to_ascii_lowercase();
        let Some(rest) = low.strip_prefix("oem") else {
            return false;
        };
        let Some(digits) = rest.strip_suffix(".inf") else {
            return false;
        };
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    }

    let mut result = Vec::new();
    let normalized = output.replace("\r\n", "\n");
    for block in normalized.split("\n\n") {
        let mut oem_inf: Option<String> = None;
        let mut is_mttvdd = false;
        let mut parsed_version: Option<(u32, u32, u32, u32)> = None;

        for line in block.lines() {
            let rhs = line
                .split_once(':')
                .or_else(|| line.split_once('：'))
                .map(|(_, v)| v.trim())
                .unwrap_or_else(|| line.trim());
            if rhs.is_empty() {
                continue;
            }
            if rhs.eq_ignore_ascii_case("mttvdd.inf") {
                is_mttvdd = true;
            }
            for tok in rhs.split_whitespace() {
                if oem_inf.is_none() && is_oem_inf_name(tok) {
                    oem_inf = Some(tok.to_ascii_lowercase());
                }
                if parsed_version.is_none()
                    && let Some(ver) = parse_four_part_version(tok)
                {
                    parsed_version = Some(ver);
                }
            }
        }

        if is_mttvdd
            && let Some(oem) = oem_inf
            && parsed_version.is_none_or(|(major, _, _, _)| major >= 12)
            && !result.contains(&oem)
        {
            result.push(oem);
        }
    }
    result
}

/// Resolves a driver file inside `dir` case-insensitively (e.g. matching lowercase `mttvdd.cat`
/// from MttVDD `24.12.24` archives alongside `MttVDD.cat`).
#[cfg(any(target_os = "windows", test))]
pub fn find_vdd_file_case_insensitive(dir: &Path, expected_name: &str) -> Option<std::path::PathBuf> {
    let direct = dir.join(expected_name);
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(expected_name))
        {
            return Some(p);
        }
    }
    None
}

/// Returns `true` when `os_build` identifies Windows 10 (`1..22000`), where `MttVDD 26.12.3`
/// may answer `MTTVirtualDisplayPipe` while `IddCx` rejects virtual adapter initialization
/// (`0` outputs exposed by `EnumDisplayDevicesW`).
pub const fn is_windows_10_build(os_build: u32) -> bool {
    os_build > 0 && os_build < 22_000
}

#[cfg(any(target_os = "windows", test))]
pub fn is_competing_remote_app_vdd_name(ad_name: &str) -> bool {
    let low = ad_name.to_ascii_lowercase();
    low.contains("uu remote")
        || low.contains("uuremote")
        || low.contains("uu_vdd")
        || low.contains("uuvdd")
        || low.contains("uu display")
        || low.contains("netease")
        || low.contains("gameviewer")
        || low.contains("todesk")
        || low.contains("sunlogin")
        || low.contains("oray")
        || low.contains("anydesk")
        || low.contains("rustdesk")
}

#[cfg(any(target_os = "windows", test))]
pub fn is_generic_non_mtt_idd_name(ad_name: &str) -> bool {
    let low = ad_name.to_ascii_lowercase();
    low.contains("parsec")
        || low.contains("sudovda")
        || low.contains("zako")
        || low.contains("usb mobile")
        || low.contains("usb display")
        || low.contains("usbmmidd")
        || low.contains("iddsampledriver")
}

#[cfg(any(target_os = "windows", test))]
pub fn is_indirect_or_virtual_adapter_name_str(ad_name: &str) -> bool {
    let low = ad_name.to_ascii_lowercase();
    const SUBSTRINGS: &[&str] = &[
        "virtual",
        "indirect",
        "usb mobile",
        "usb display",
        "iddcx",
        "idd",
        "mttvdd",
        "parsec",
        "sudovda",
        "zako",
        "kuku",
        "headless",
        "dummy",
        "mirror",
        "hyper-v",
        "remote display",
        "basic display",
    ];
    SUBSTRINGS.iter().any(|pat| low.contains(pat))
}

#[cfg(any(target_os = "windows", test))]
pub fn is_mtt_vdd_adapter_name(dev_str: &str, dev_id: &str) -> bool {
    let low_str = dev_str.to_ascii_lowercase();
    let low_id = dev_id.to_ascii_lowercase();
    if is_competing_remote_app_vdd_name(&low_str)
        || is_competing_remote_app_vdd_name(&low_id)
        || is_generic_non_mtt_idd_name(&low_str)
        || is_generic_non_mtt_idd_name(&low_id)
    {
        return false;
    }
    low_str.contains("mttvdd")
        || low_str.contains("virtual display driver")
        || low_id.contains("mttvdd")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MttVddFastPathAction {
    /// Pipe is live, >= 1 usable MttVDD adapter is exposed by GDI, and on-disk XML/count match.
    NoOp,
    /// Pipe is live, >= 1 usable MttVDD adapter is exposed by GDI, and on-disk XML changed.
    ReloadDriver,
    /// Pipe is live, >= 1 usable MttVDD adapter is exposed by GDI, and only requested count changed.
    SetDisplayCount,
    /// Pipe is live, but `mtt_adapter_count == 0` or `usable_mtt_adapters == 0` (e.g. zombie
    /// `att=false, enum_modes=0`) -> must never no-op; run zero-output recovery.
    RecoverZeroOutput,
}

pub const fn decide_mtt_vdd_fast_path_action(
    mtt_adapter_count: u32,
    usable_mtt_adapters: u32,
    xml_changed: bool,
    count_changed: bool,
) -> MttVddFastPathAction {
    if mtt_adapter_count == 0 || usable_mtt_adapters == 0 {
        MttVddFastPathAction::RecoverZeroOutput
    } else if xml_changed {
        MttVddFastPathAction::ReloadDriver
    } else if count_changed {
        MttVddFastPathAction::SetDisplayCount
    } else {
        MttVddFastPathAction::NoOp
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VddCreatePass1Action {
    Abort,
    ProvisionMtt,
    RecoverZeroOutput,
}

pub const fn decide_vdd_create_pass1_action(
    allow_auto_install: bool,
    provisioned_mtt: bool,
    attempted_provision_mtt: bool,
    mtt_adapter_count: u32,
    usable_mtt_adapters: u32,
    attempted_zero_output_recovery: bool,
) -> VddCreatePass1Action {
    if provisioned_mtt
        && (mtt_adapter_count == 0 || usable_mtt_adapters == 0)
        && !attempted_zero_output_recovery
    {
        return VddCreatePass1Action::RecoverZeroOutput;
    }
    if !allow_auto_install || provisioned_mtt || attempted_provision_mtt {
        return VddCreatePass1Action::Abort;
    }
    VddCreatePass1Action::ProvisionMtt
}

pub const fn is_windows_vdd_driver_active(virt_cnt: u32, usable_mtt_adapters: u32) -> bool {
    virt_cnt > 0 || usable_mtt_adapters > 0
}

#[allow(clippy::too_many_arguments)]
pub fn classify_windows_vdd_host_status(
    os_compatible: bool,
    os_build: u32,
    iddcx_present: bool,
    pipe_reachable: bool,
    any_driver: bool,
    driver_name: &str,
    preferred_gpu: &str,
    real_phys_cnt: u32,
    virt_cnt: u32,
    mtt_adapter_count: u32,
    usable_mtt_adapters: u32,
) -> (String, String) {
    if !os_compatible {
        (
            "os_too_old".to_owned(),
            format!(
                "Windows build {os_build} / IddCx.dll={iddcx_present} does not meet IddCx0102 minimum (Win10 1809+ build 17763)"
            ),
        )
    } else if is_windows_vdd_driver_active(virt_cnt, usable_mtt_adapters) {
        let swapchain_label = if should_enable_d3d12_swapchain_for_build(os_build) {
            "D3D12 SwapChain"
        } else {
            "D3D11 SwapChain"
        };
        (
            "ready".to_owned(),
            format!(
                "{swapchain_label} · GPU: {preferred_gpu} · {real_phys_cnt} physical / {virt_cnt} virtual"
            ),
        )
    } else if pipe_reachable {
        let target_variant = select_vdd_driver_variant_for_build(os_build);
        let output_diag = if mtt_adapter_count > 0 {
            format!(
                "0 usable display outputs (mtt_adapter_count={mtt_adapter_count}, usable_mtt_adapters=0, enum_modes=0)"
            )
        } else {
            "0 initialized display outputs".to_owned()
        };
        let detail = if is_windows_10_build(os_build) {
            format!(
                "Driver pipe ({driver_name}) is alive with {output_diag}; Windows 10 build {os_build} compatibility / IddCx adapter init failed for MttVDD {} (driver_variant={}, GPU: {preferred_gpu})",
                target_variant.release_version(),
                target_variant.slug(),
            )
        } else {
            format!(
                "Driver pipe ({driver_name}) is alive with {output_diag} (driver_variant={}, GPU: {preferred_gpu}); recovery will run automatically when needed",
                target_variant.slug(),
            )
        };
        ("driver_disabled".to_owned(), detail)
    } else if any_driver {
        (
            "driver_disabled".to_owned(),
            format!(
                "Driver registered ({driver_name}) but inactive; will wake automatically when needed"
            ),
        )
    } else {
        let target_variant = select_vdd_driver_variant_for_build(os_build);
        (
            "driver_missing".to_owned(),
            format!(
                "Offline-bundled MttVDD {} ({}) ready to install (GPU: {preferred_gpu})",
                target_variant.release_version(),
                target_variant.slug(),
            ),
        )
    }
}

pub fn parse_vdd_xml_d3d12_swapchain(xml: &str) -> Option<bool> {
    let (_, after_open) = xml.split_once("<D3D12SwapChain>")?;
    let (raw, _) = after_open.split_once("</D3D12SwapChain>")?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

pub fn format_vdd_xml_summary(xml_opt: Option<&str>) -> String {
    let Some(xml) = xml_opt else {
        return "count=none d3d12=none".to_owned();
    };
    let count_s = parse_vdd_xml_monitor_count(xml)
        .map(|c| c.to_string())
        .unwrap_or_else(|| "unknown".to_owned());
    let d3d12_s = parse_vdd_xml_d3d12_swapchain(xml)
        .map(|b| b.to_string())
        .unwrap_or_else(|| {
            if xml.contains("<options>") && !xml.contains("<iddcx>") {
                "legacy2412".to_owned()
            } else {
                "unknown".to_owned()
            }
        });
    format!("count={count_s} d3d12={d3d12_s}")
}

/// Returns `true` when requesting `desired_count == 0` on a KuKu-managed `MttVDD` installation,
/// which must disable the `Root\MttVDD` PnP device node (`DICS_DISABLE`) rather than sending
/// `SETDISPLAYCOUNT 0` (since `MttVDD.dll` treats `count=0` as invalid and coerces `0 -> 1`).
#[cfg(any(target_os = "windows", test))]
pub fn should_disable_mtt_vdd_for_count(desired_count: u32, kuku_managed: bool) -> bool {
    desired_count == 0 && kuku_managed
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MttVddXmlSyncOutcome {
    pub xml_changed: bool,
    pub count_changed: bool,
}

pub fn parse_vdd_xml_monitor_count(xml: &str) -> Option<u32> {
    let (_, after_open) = xml.split_once("<count>")?;
    let (raw, _) = after_open.split_once("</count>")?;
    raw.trim().parse::<u32>().ok()
}

/// Clamps `vdd_settings.xml` `<count>` to `1..=4` so `MttVDD.dll` never logs
/// `"Loading singular monitor (Monitor Count is not valid)"` when re-enabled.
pub fn effective_vdd_xml_monitor_count(desired_count: u32) -> u32 {
    desired_count.clamp(1, 4)
}

/// Simulates `MttVDD.dll 24.12.24` `LoadSettings` mode expansion (no deduplication):
/// for every `<resolution>` `(w, h, res_hz)`, emits `(w, h, res_hz)` followed by
/// `(w, h, g_hz)` for each `<g_refresh_rate>` in `<global>`.
pub fn expand_mtt_vdd_2412_modes(xml: &str) -> Vec<(u32, u32, u32)> {
    fn extract_tag_u32(block: &str, tag: &str) -> Option<u32> {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let (_, rest) = block.split_once(&open)?;
        let (val, _) = rest.split_once(&close)?;
        val.trim().parse::<u32>().ok()
    }

    let mut global_rates = Vec::new();
    let mut scan = xml;
    while let Some((_, after)) = scan.split_once("<g_refresh_rate>") {
        let Some((val, tail)) = after.split_once("</g_refresh_rate>") else {
            break;
        };
        if let Ok(hz) = val.trim().parse::<u32>() {
            global_rates.push(hz);
        }
        scan = tail;
    }

    let mut expanded = Vec::new();
    let mut res_scan = xml;
    while let Some((_, after)) = res_scan.split_once("<resolution>") {
        let Some((inside, tail)) = after.split_once("</resolution>") else {
            break;
        };
        if let (Some(w), Some(h), Some(hz)) = (
            extract_tag_u32(inside, "width"),
            extract_tag_u32(inside, "height"),
            extract_tag_u32(inside, "refresh_rate"),
        ) {
            expanded.push((w, h, hz));
            for &g_hz in &global_rates {
                expanded.push((w, h, g_hz));
            }
        }
        res_scan = tail;
    }
    expanded
}

/// Returns `true` when an on-disk `vdd_settings.xml` contains `MttVDD 26.12.3`-only schema blocks
/// (`<iddcx>`, `<colour>`, `<cursor>`, `<edid>`, standalone `<logging>` container), a non-`default`
/// GPU binding, or duplicate/overflowing `(w, h, hz)` modes under `MttVDD 24.12.24`'s
/// non-deduplicating Cartesian product loader.
pub fn is_win10_legacy_2412_vdd_xml_incompatible(xml: &str) -> bool {
    const WIN10_2412_MAX_EXPANDED_MODES: usize = 55;

    for forbidden in [
        "<iddcx>",
        "<D3D12SwapChain>",
        "<colour>",
        "<cursor>",
        "<edid>",
        "<edid_integration>",
        "<hdr_advanced>",
        "<auto_resolutions>",
        "<color_advanced>",
        "<SendLogsThroughPipe>",
    ] {
        if xml.contains(forbidden) {
            return true;
        }
    }

    // Detect standalone 26.12.3 `<logging>` container outside `<options>...</options>`
    let without_options = if let Some((before, after_open)) = xml.split_once("<options>") {
        if let Some((_, after_close)) = after_open.split_once("</options>") {
            format!("{before}{after_close}")
        } else {
            before.to_owned()
        }
    } else {
        xml.to_owned()
    };
    if without_options.contains("<logging>") {
        return true;
    }

    // Win10 24.12.24 must bind `<friendlyname>default</friendlyname>`
    let Some((_, after_gpu)) = xml.split_once("<friendlyname>") else {
        return true;
    };
    let Some((gpu_val, _)) = after_gpu.split_once("</friendlyname>") else {
        return true;
    };
    if !gpu_val.trim().eq_ignore_ascii_case("default") {
        return true;
    }

    let expanded = expand_mtt_vdd_2412_modes(xml);
    if expanded.is_empty() || expanded.len() > WIN10_2412_MAX_EXPANDED_MODES {
        return true;
    }
    let mut seen = std::collections::HashSet::with_capacity(expanded.len());
    for mode in expanded {
        if !seen.insert(mode) {
            return true;
        }
    }
    false
}

/// Returns `true` when on-disk `vdd_settings.xml` must be rewritten (missing, byte-different,
/// or incompatible with `Win10Legacy2412` schema/deduplication invariants).
pub fn should_rewrite_vdd_settings_xml(
    old_xml: Option<&str>,
    new_xml: &str,
    variant: VddDriverVariant,
) -> bool {
    let Some(existing) = old_xml else {
        return true;
    };
    if variant == VddDriverVariant::Win10Legacy2412
        && is_win10_legacy_2412_vdd_xml_incompatible(existing)
    {
        return true;
    }
    existing != new_xml
}

/// Renders a pure, duplicate-free `vdd_settings.xml` matching `MttVDD 24.12.24`'s exact 5-block
/// native schema (`<monitors>`, `<gpu><friendlyname>default</friendlyname></gpu>`, `<global>`,
/// `<resolutions>`, `<options>`). Every `<resolution>` uses `<refresh_rate>30</refresh_rate>`
/// while `<global>` holds disjoint rates (`60, 90, 120, 144` + custom rate when within budget),
/// guaranteeing 0 Cartesian duplicates and total expanded modes `<= 55`.
fn render_win10_legacy_2412_vdd_settings_xml(
    count: u32,
    custom_modes: &[(u32, u32, u32)],
) -> String {
    const WIN10_2412_MAX_EXPANDED_MODES: usize = 55;
    const WIN10_2412_PER_RES_RATE: u32 = 30;

    let clamped_count = effective_vdd_xml_monitor_count(count);
    let mut global_rates: Vec<u32> = vec![60, 90, 120, 144];
    let mut resolutions: Vec<(u32, u32)> = vec![
        (1280, 720),
        (1366, 768),
        (1600, 900),
        (1920, 1080),
        (1920, 1200),
        (2560, 1440),
        (2560, 1600),
        (3840, 2160),
    ];

    // Prioritize most recently requested custom modes while enforcing strict `<= 55` total
    // expanded modes (`resolutions.len() * (1 + global_rates.len())`) and 0 duplicates.
    for &(w, h, hz) in custom_modes.iter().rev() {
        let cw = w.clamp(800, 7680);
        let ch = h.clamp(600, 4320);
        let chz = hz.clamp(24, 240);
        let need_res = !resolutions.contains(&(cw, ch));
        let need_hz = chz != WIN10_2412_PER_RES_RATE && !global_rates.contains(&chz);
        let next_res_len = resolutions.len() + usize::from(need_res);
        let next_rate_len = 1 + global_rates.len() + usize::from(need_hz);
        if next_res_len * next_rate_len <= WIN10_2412_MAX_EXPANDED_MODES {
            if need_res {
                resolutions.push((cw, ch));
            }
            if need_hz {
                global_rates.push(chz);
            }
        } else if need_res
            && next_res_len * (1 + global_rates.len()) <= WIN10_2412_MAX_EXPANDED_MODES
        {
            resolutions.push((cw, ch));
        }
    }
    global_rates.sort_unstable();

    let mut global_xml = String::new();
    for r in global_rates {
        global_xml.push_str(&format!("        <g_refresh_rate>{r}</g_refresh_rate>\n"));
    }

    let mut res_xml = String::new();
    for (w, h) in resolutions {
        res_xml.push_str(&format!(
            "        <resolution>\n            <width>{w}</width>\n            <height>{h}</height>\n            <refresh_rate>{WIN10_2412_PER_RES_RATE}</refresh_rate>\n        </resolution>\n"
        ));
    }

    format!(
        "<?xml version='1.0' encoding='utf-8'?>\n\
<vdd_settings>\n\
    <monitors>\n\
        <count>{clamped_count}</count>\n\
    </monitors>\n\
    <gpu>\n\
        <friendlyname>default</friendlyname>\n\
    </gpu>\n\
    <global>\n\
{global_xml}    </global>\n\
    <resolutions>\n\
{res_xml}    </resolutions>\n\
    <options>\n\
        <CustomEdid>false</CustomEdid>\n\
        <PreventSpoof>false</PreventSpoof>\n\
        <EdidCeaOverride>false</EdidCeaOverride>\n\
        <HardwareCursor>true</HardwareCursor>\n\
        <SDR10bit>false</SDR10bit>\n\
        <HDRPlus>false</HDRPlus>\n\
        <logging>false</logging>\n\
        <debuglogging>false</debuglogging>\n\
    </options>\n\
</vdd_settings>\n"
    )
}

/// Renders the variant-appropriate `vdd_settings.xml`:
/// - `VddDriverVariant::Win10Legacy2412` (`24.12.24`): pure 5-block native schema with
///   `<friendlyname>default</friendlyname>`, disjoint per-resolution `30Hz` + `<global>` rates,
///   0 Cartesian duplicates, and `<= 55` total modes.
/// - `VddDriverVariant::Win11IddCx111` (`26.12.3`): full `26.12.3` schema with D3D12 SwapChain.
pub fn render_vdd_settings_xml_for_variant(
    count: u32,
    custom_modes: &[(u32, u32, u32)],
    gpu_friendly_name: Option<&str>,
    variant: VddDriverVariant,
) -> String {
    match variant {
        VddDriverVariant::Win10Legacy2412 => {
            render_win10_legacy_2412_vdd_settings_xml(count, custom_modes)
        }
        VddDriverVariant::Win11IddCx111 => {
            render_vdd_settings_xml_with_swapchain(count, custom_modes, gpu_friendly_name, true)
        }
    }
}

/// Renders a clean `vdd_settings.xml` containing `<monitors><count>{count}</count></monitors>`,
/// high-refresh `<global>` rates, standard 16:9 / 16:10 presets, D3D12 SwapChain on Windows 11
/// (`MttVDD 26.12.3`) or pure 5-block duplicate-free XML on Windows 10 (`MttVDD 24.12.24`),
/// primary DWM GPU binding (`default` on Win10 or when ambiguous), and any extra custom
/// `(w, h, hz)` mode requested by the remote tablet / desktop controller.
pub fn render_vdd_settings_xml(
    count: u32,
    custom_modes: &[(u32, u32, u32)],
    gpu_friendly_name: Option<&str>,
) -> String {
    #[cfg(target_os = "windows")]
    let variant = imp::current_target_vdd_variant();
    #[cfg(not(target_os = "windows"))]
    let variant = VddDriverVariant::Win11IddCx111;
    render_vdd_settings_xml_for_variant(count, custom_modes, gpu_friendly_name, variant)
}

pub fn render_vdd_settings_xml_with_swapchain(
    count: u32,
    custom_modes: &[(u32, u32, u32)],
    gpu_friendly_name: Option<&str>,
    d3d12_swapchain: bool,
) -> String {
    const WIN11_PER_RES_BASE_HZ: u32 = 60;

    let clamped_count = effective_vdd_xml_monitor_count(count);
    let gpu_name = gpu_friendly_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(escape_xml_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_owned());

    // Keep `<resolution>` base rate (`60Hz`) strictly disjoint from `<global>` `<g_refresh_rate>`
    // so `MttVDD 26.12.3` never expands duplicate `60Hz` modes or 120+ bloated mode entries
    // (`fb_a780dd4a`). Safe-fallback mode (`d3d12_swapchain == false`) uses an ultra-compact preset
    // set matching the official `26.12.3` minimal config.
    let mut global_rates: Vec<u32> = if d3d12_swapchain {
        vec![90, 120, 144]
    } else {
        vec![90, 120]
    };
    let mut resolutions: Vec<(u32, u32)> = if d3d12_swapchain {
        vec![
            (1280, 720),
            (1366, 768),
            (1600, 900),
            (1920, 1080),
            (1920, 1200),
            (2048, 1280),
            (2160, 1440),
            (2560, 1440),
            (2560, 1600),
            (2880, 1800),
            (3440, 1440),
            (3840, 2160),
        ]
    } else {
        vec![
            (1280, 720),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
        ]
    };

    for &(w, h, hz) in custom_modes {
        let cw = w.clamp(800, 7680);
        let ch = h.clamp(600, 4320);
        let chz = hz.clamp(24, 240);
        if !resolutions.contains(&(cw, ch)) {
            resolutions.push((cw, ch));
        }
        if chz != WIN11_PER_RES_BASE_HZ && !global_rates.contains(&chz) {
            global_rates.push(chz);
        }
    }
    global_rates.sort_unstable();

    let mut global_xml = String::new();
    for r in global_rates {
        global_xml.push_str(&format!("        <g_refresh_rate>{r}</g_refresh_rate>\n"));
    }

    let mut res_xml = String::new();
    for (w, h) in resolutions {
        res_xml.push_str(&format!(
            "        <resolution>\n            <width>{w}</width>\n            <height>{h}</height>\n            <refresh_rate>{WIN11_PER_RES_BASE_HZ}</refresh_rate>\n        </resolution>\n"
        ));
    }

    let legacy_options_xml = if d3d12_swapchain {
        ""
    } else {
        "    <options>\n\
        <CustomEdid>false</CustomEdid>\n\
        <PreventSpoof>false</PreventSpoof>\n\
        <EdidCeaOverride>false</EdidCeaOverride>\n\
        <HardwareCursor>true</HardwareCursor>\n\
        <SDR10bit>false</SDR10bit>\n\
        <HDRPlus>false</HDRPlus>\n\
        <logging>false</logging>\n\
        <debuglogging>false</debuglogging>\n\
    </options>\n"
    };

    format!(
        "<?xml version='1.0' encoding='utf-8'?>\n\
<vdd_settings>\n\
    <monitors>\n\
        <count>{clamped_count}</count>\n\
    </monitors>\n\
    <gpu>\n\
        <friendlyname>{gpu_name}</friendlyname>\n\
    </gpu>\n\
    <global>\n\
{global_xml}    </global>\n\
    <resolutions>\n\
{res_xml}    </resolutions>\n\
    <logging>\n\
        <SendLogsThroughPipe>false</SendLogsThroughPipe>\n\
        <logging>false</logging>\n\
        <debuglogging>false</debuglogging>\n\
    </logging>\n\
    <colour>\n\
        <SDR10bit>false</SDR10bit>\n\
        <HDRPlus>false</HDRPlus>\n\
        <ColourFormat>RGB</ColourFormat>\n\
    </colour>\n\
    <cursor>\n\
        <HardwareCursor>true</HardwareCursor>\n\
        <CursorMaxX>128</CursorMaxX>\n\
        <CursorMaxY>128</CursorMaxY>\n\
        <AlphaCursorSupport>true</AlphaCursorSupport>\n\
        <XorCursorSupportLevel>2</XorCursorSupportLevel>\n\
    </cursor>\n\
    <edid>\n\
        <CustomEdid>false</CustomEdid>\n\
        <CustomDisplayId>false</CustomDisplayId>\n\
        <PreventSpoof>false</PreventSpoof>\n\
        <EdidCeaOverride>false</EdidCeaOverride>\n\
    </edid>\n\
    <iddcx>\n\
        <D3D12SwapChain>{d3d12_swapchain}</D3D12SwapChain>\n\
        <VirtualI2c>false</VirtualI2c>\n\
        <StaticDesktopReencodeFrameCount>0</StaticDesktopReencodeFrameCount>\n\
    </iddcx>\n\
    <edid_integration>\n\
        <enabled>false</enabled>\n\
        <auto_configure_from_edid>false</auto_configure_from_edid>\n\
        <edid_profile_path>EDID/monitor_profile.xml</edid_profile_path>\n\
        <override_manual_settings>false</override_manual_settings>\n\
        <fallback_on_error>true</fallback_on_error>\n\
    </edid_integration>\n\
    <hdr_advanced>\n\
        <hdr10_static_metadata>\n\
            <enabled>false</enabled>\n\
            <max_display_mastering_luminance>1000.0</max_display_mastering_luminance>\n\
            <min_display_mastering_luminance>0.05</min_display_mastering_luminance>\n\
            <max_content_light_level>1000</max_content_light_level>\n\
            <max_frame_avg_light_level>400</max_frame_avg_light_level>\n\
        </hdr10_static_metadata>\n\
        <color_primaries>\n\
            <enabled>false</enabled>\n\
            <red_x>0.640</red_x>\n\
            <red_y>0.330</red_y>\n\
            <green_x>0.300</green_x>\n\
            <green_y>0.600</green_y>\n\
            <blue_x>0.150</blue_x>\n\
            <blue_y>0.060</blue_y>\n\
            <white_x>0.3127</white_x>\n\
            <white_y>0.3290</white_y>\n\
        </color_primaries>\n\
        <color_space>\n\
            <enabled>false</enabled>\n\
            <gamma_correction>2.2</gamma_correction>\n\
            <primary_color_space>sRGB</primary_color_space>\n\
            <enable_matrix_transform>false</enable_matrix_transform>\n\
        </color_space>\n\
    </hdr_advanced>\n\
    <auto_resolutions>\n\
        <enabled>false</enabled>\n\
        <source_priority>manual</source_priority>\n\
        <edid_mode_filtering>\n\
            <min_refresh_rate>24</min_refresh_rate>\n\
            <max_refresh_rate>240</max_refresh_rate>\n\
            <exclude_fractional_rates>false</exclude_fractional_rates>\n\
            <min_resolution_width>640</min_resolution_width>\n\
            <min_resolution_height>480</min_resolution_height>\n\
            <max_resolution_width>7680</max_resolution_width>\n\
            <max_resolution_height>4320</max_resolution_height>\n\
        </edid_mode_filtering>\n\
        <preferred_mode>\n\
            <use_edid_preferred>false</use_edid_preferred>\n\
            <fallback_width>1920</fallback_width>\n\
            <fallback_height>1080</fallback_height>\n\
            <fallback_refresh>60</fallback_refresh>\n\
        </preferred_mode>\n\
    </auto_resolutions>\n\
    <color_advanced>\n\
        <bit_depth_management>\n\
            <auto_select_from_color_space>false</auto_select_from_color_space>\n\
            <force_bit_depth>8</force_bit_depth>\n\
            <fp16_surface_support>true</fp16_surface_support>\n\
        </bit_depth_management>\n\
        <color_format_extended>\n\
            <sdr_white_level>80.0</sdr_white_level>\n\
        </color_format_extended>\n\
    </color_advanced>\n\
{legacy_options_xml}</vdd_settings>\n"
    )
}

/// Gently ensures a custom `(width, height, refresh_rate)` mode exists inside an existing
/// user-managed `vdd_settings.xml` without overwriting the user's other settings.
/// Returns `Some(updated_xml)` if a new `<resolution>` entry was injected, or `None` if already present.
#[cfg(any(target_os = "windows", test))]
pub fn inject_custom_mode_into_existing_vdd_xml(
    existing_xml: &str,
    width: u32,
    height: u32,
    refresh_rate: u32,
) -> Option<String> {
    let w_tag = format!("<width>{width}</width>");
    let h_tag = format!("<height>{height}</height>");
    for block in existing_xml.split("<resolution>") {
        if let Some((inside, _)) = block.split_once("</resolution>")
            && inside.contains(&w_tag)
            && inside.contains(&h_tag)
        {
            return None;
        }
    }
    let close_pos = existing_xml.find("</resolutions>")?;
    let snippet = format!(
        "        <resolution>\n            <width>{width}</width>\n            <height>{height}</height>\n            <refresh_rate>{refresh_rate}</refresh_rate>\n        </resolution>\n    "
    );
    let mut updated = String::with_capacity(existing_xml.len() + snippet.len());
    updated.push_str(&existing_xml[..close_pos]);
    updated.push_str(&snippet);
    updated.push_str(&existing_xml[close_pos..]);
    Some(updated)
}

#[cfg(any(target_os = "windows", test))]
fn compute_sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    kuku_proto::hex_encode(&digest)
}

#[cfg(any(target_os = "windows", test))]
fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Pure-Rust SHA-256-verified ZIP extractor (`Store` + `DEFLATE` via `flate2`) restricted strictly
/// to the 4 expected `Virtual-Display-Driver` files (`MttVDD.cat`, `MttVDD.dll`, `MttVDD.inf`,
/// `vdd_settings.xml`), requiring zero external `zip` crate or PowerShell subprocesses.
#[cfg(any(target_os = "windows", test))]
pub fn extract_vdd_driver_zip_verified(
    zip_bytes: &[u8],
    expected_sha256_opt: Option<&str>,
    dest_dir: &Path,
) -> Result<(), String> {
    const MAX_ARCHIVE_BYTES: usize = 8 * 1024 * 1024;
    const MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;
    const EOCD_SIG: u32 = 0x0605_4B50;
    const CEN_SIG: u32 = 0x0201_4B50;
    const LOC_SIG: u32 = 0x0403_4B50;

    if zip_bytes.len() < 22 || zip_bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(format!(
            "invalid VDD archive size ({} bytes)",
            zip_bytes.len()
        ));
    }

    if let Some(expected) = expected_sha256_opt {
        let actual = compute_sha256_hex(zip_bytes);
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(format!(
                "VDD archive SHA-256 verification failed (expected {}, got {actual})",
                expected.trim()
            ));
        }
    }

    // Locate End of Central Directory (EOCD) record from tail
    let min_eocd_off = zip_bytes.len().saturating_sub(65_557);
    let mut eocd_off = None;
    let mut cursor = zip_bytes.len() - 22;
    loop {
        let sig = u32::from_le_bytes([
            zip_bytes[cursor],
            zip_bytes[cursor + 1],
            zip_bytes[cursor + 2],
            zip_bytes[cursor + 3],
        ]);
        if sig == EOCD_SIG {
            let comment_len =
                u16::from_le_bytes([zip_bytes[cursor + 20], zip_bytes[cursor + 21]]) as usize;
            if cursor + 22 + comment_len == zip_bytes.len() {
                eocd_off = Some(cursor);
                break;
            }
        }
        if cursor <= min_eocd_off {
            break;
        }
        cursor -= 1;
    }
    let eocd = eocd_off.ok_or_else(|| "corrupt VDD ZIP archive (EOCD not found)".to_owned())?;
    let entry_count = u16::from_le_bytes([zip_bytes[eocd + 10], zip_bytes[eocd + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        zip_bytes[eocd + 12],
        zip_bytes[eocd + 13],
        zip_bytes[eocd + 14],
        zip_bytes[eocd + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        zip_bytes[eocd + 16],
        zip_bytes[eocd + 17],
        zip_bytes[eocd + 18],
        zip_bytes[eocd + 19],
    ]) as usize;

    if cd_offset.saturating_add(cd_size) > eocd || entry_count > 32 {
        return Err("corrupt VDD ZIP central directory bounds".to_owned());
    }

    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("failed to create VDD driver directory {}: {e}", dest_dir.display()))?;

    let mut pos = cd_offset;
    let mut found_inf = false;
    let mut found_cat = false;
    let mut found_dll = false;

    for _ in 0..entry_count {
        if pos + 46 > cd_offset + cd_size {
            return Err("truncated VDD ZIP central directory entry".to_owned());
        }
        let sig = u32::from_le_bytes([
            zip_bytes[pos],
            zip_bytes[pos + 1],
            zip_bytes[pos + 2],
            zip_bytes[pos + 3],
        ]);
        if sig != CEN_SIG {
            return Err("invalid VDD ZIP central directory signature".to_owned());
        }
        let method = u16::from_le_bytes([zip_bytes[pos + 10], zip_bytes[pos + 11]]);
        let expected_crc = u32::from_le_bytes([
            zip_bytes[pos + 16],
            zip_bytes[pos + 17],
            zip_bytes[pos + 18],
            zip_bytes[pos + 19],
        ]);
        let comp_size = u32::from_le_bytes([
            zip_bytes[pos + 20],
            zip_bytes[pos + 21],
            zip_bytes[pos + 22],
            zip_bytes[pos + 23],
        ]) as usize;
        let uncomp_size = u32::from_le_bytes([
            zip_bytes[pos + 24],
            zip_bytes[pos + 25],
            zip_bytes[pos + 26],
            zip_bytes[pos + 27],
        ]) as usize;
        let name_len = u16::from_le_bytes([zip_bytes[pos + 28], zip_bytes[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([zip_bytes[pos + 30], zip_bytes[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([zip_bytes[pos + 32], zip_bytes[pos + 33]]) as usize;
        let loc_offset = u32::from_le_bytes([
            zip_bytes[pos + 42],
            zip_bytes[pos + 43],
            zip_bytes[pos + 44],
            zip_bytes[pos + 45],
        ]) as usize;

        let entry_end = pos + 46 + name_len + extra_len + comment_len;
        if entry_end > cd_offset + cd_size {
            return Err("VDD ZIP entry name overflows central directory".to_owned());
        }
        let raw_name = std::str::from_utf8(&zip_bytes[pos + 46..pos + 46 + name_len])
            .map_err(|_| "non-UTF8 filename in VDD ZIP".to_owned())?;
        pos = entry_end;

        let base_name = raw_name.rsplit(['/', '\\']).next().unwrap_or("");
        let canonical_name = if base_name.eq_ignore_ascii_case("MttVDD.inf") {
            found_inf = true;
            "MttVDD.inf"
        } else if base_name.eq_ignore_ascii_case("MttVDD.cat") {
            found_cat = true;
            "MttVDD.cat"
        } else if base_name.eq_ignore_ascii_case("MttVDD.dll") {
            found_dll = true;
            "MttVDD.dll"
        } else if base_name.eq_ignore_ascii_case("vdd_settings.xml") {
            "vdd_settings.xml"
        } else {
            continue;
        };

        if uncomp_size == 0 || uncomp_size > MAX_ENTRY_BYTES {
            return Err(format!("invalid uncompressed size for {canonical_name}"));
        }
        if loc_offset + 30 > cd_offset {
            return Err(format!("invalid local header offset for {canonical_name}"));
        }
        let loc_sig = u32::from_le_bytes([
            zip_bytes[loc_offset],
            zip_bytes[loc_offset + 1],
            zip_bytes[loc_offset + 2],
            zip_bytes[loc_offset + 3],
        ]);
        if loc_sig != LOC_SIG {
            return Err(format!("invalid local header signature for {canonical_name}"));
        }
        let loc_name_len =
            u16::from_le_bytes([zip_bytes[loc_offset + 26], zip_bytes[loc_offset + 27]]) as usize;
        let loc_extra_len =
            u16::from_le_bytes([zip_bytes[loc_offset + 28], zip_bytes[loc_offset + 29]]) as usize;
        let data_start = loc_offset + 30 + loc_name_len + loc_extra_len;
        let data_end = data_start.saturating_add(comp_size);
        if data_end > cd_offset {
            return Err(format!("compressed payload out of bounds for {canonical_name}"));
        }
        let comp_slice = &zip_bytes[data_start..data_end];

        let decoded = match method {
            0 => comp_slice.to_vec(),
            8 => {
                let mut decoder = flate2::read::DeflateDecoder::new(comp_slice);
                let mut out = Vec::with_capacity(uncomp_size);
                (&mut decoder)
                    .take((MAX_ENTRY_BYTES + 1) as u64)
                    .read_to_end(&mut out)
                    .map_err(|e| format!("DEFLATE decode failed for {canonical_name}: {e}"))?;
                out
            }
            other => {
                return Err(format!(
                    "unsupported ZIP compression method {other} for {canonical_name}"
                ));
            }
        };

        if decoded.len() != uncomp_size {
            return Err(format!(
                "size mismatch extracting {canonical_name} (expected {uncomp_size}, got {})",
                decoded.len()
            ));
        }
        let actual_crc = crc32_ieee(&decoded);
        if actual_crc != expected_crc {
            return Err(format!(
                "CRC-32 mismatch extracting {canonical_name} (expected {expected_crc:#010x}, got {actual_crc:#010x})"
            ));
        }

        let target_path = dest_dir.join(canonical_name);
        let tmp_path = dest_dir.join(format!("{canonical_name}.tmp"));
        std::fs::write(&tmp_path, &decoded)
            .map_err(|e| format!("failed writing {}: {e}", tmp_path.display()))?;
        if std::fs::rename(&tmp_path, &target_path).is_err() {
            std::fs::write(&target_path, &decoded)
                .map_err(|e| format!("failed finalizing {}: {e}", target_path.display()))?;
            let _ = std::fs::remove_file(&tmp_path);
        }
    }

    if !found_inf || !found_cat || !found_dll {
        return Err(
            "VDD archive missing required MttVDD.inf / MttVDD.cat / MttVDD.dll files".to_owned(),
        );
    }
    Ok(())
}

// ============================================================================
// Windows Native Provisioning, Certificate Trust, SetupAPI & Pipe IPC
// ============================================================================

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    static VDD_PROVISION_LOCK: Mutex<()> = Mutex::new(());
    static WIN11_VDD_FALLBACK_TO_2412: AtomicBool = AtomicBool::new(false);
    static VDD_DIR_ACL_APPLIED: AtomicBool = AtomicBool::new(false);

    #[derive(serde::Serialize, serde::Deserialize, Default)]
    struct KukuManagedVddState {
        kuku_managed: bool,
        version: String,
        #[serde(default)]
        driver_variant: String,
        #[serde(default)]
        fallback_to_2412: bool,
        arch: String,
        custom_modes: Vec<(u32, u32, u32)>,
    }

    fn is_win11_fallback_to_2412_active() -> bool {
        if WIN11_VDD_FALLBACK_TO_2412.load(Ordering::Relaxed) {
            return true;
        }
        if load_kuku_managed_state().is_some_and(|s| s.fallback_to_2412) {
            WIN11_VDD_FALLBACK_TO_2412.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub(super) fn current_target_vdd_variant() -> VddDriverVariant {
        effective_vdd_driver_variant(
            detect_windows_os_build(),
            is_win11_fallback_to_2412_active(),
        )
    }

    /// Grants locale-independent Read+Traverse (`(OI)(CI)(RX)`) ACLs to `NT AUTHORITY\LOCAL SERVICE`
    /// (`*S-1-5-19`, the security principal hosting `WUDFHost.exe` / `MttVDD.dll`) and `BUILTIN\Users`
    /// (`*S-1-5-32-545`) on `C:\ProgramData\KuKuRemote\vdd` so built-in `Administrator` or hardened
    /// ProgramData ACLs never prevent `MttVDD.dll` from reading `vdd_settings.xml` (`fb_a780dd4a`).
    fn ensure_vdd_dir_local_service_read_acl(dir: &Path) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let dir_str = dir.to_string_lossy();
        match std::process::Command::new("icacls")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                dir_str.as_ref(),
                "/grant",
                "*S-1-5-19:(OI)(CI)(RX)",
                "/grant",
                "*S-1-5-32-545:(OI)(CI)(RX)",
                "/T",
                "/C",
                "/Q",
            ])
            .output()
        {
            Ok(out) if out.status.success() => {
                VDD_DIR_ACL_APPLIED.store(true, Ordering::Relaxed);
            }
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "win.vdd",
                    &format!(
                        "ensure_vdd_dir_local_service_read_acl icacls exit={:?} path={} out={} err={}",
                        out.status.code(),
                        dir.display(),
                        stdout.trim(),
                        stderr.trim()
                    ),
                );
            }
            Err(e) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "win.vdd",
                    &format!(
                        "ensure_vdd_dir_local_service_read_acl icacls spawn failed path={}: {e}",
                        dir.display()
                    ),
                );
            }
        }
    }

    fn mark_kuku_managed_vdd_installed(spec: &VddArchiveSpec) {
        let mut st = load_kuku_managed_state().unwrap_or_default();
        st.kuku_managed = true;
        st.version = spec.version.to_owned();
        st.driver_variant = spec.variant_slug.to_owned();
        st.arch = spec.arch_slug.to_owned();
        save_kuku_managed_state(&st);
    }

    #[repr(C)]
    struct SpDevInfoData {
        cb_size: u32,
        class_guid: windows::core::GUID,
        dev_inst: u32,
        reserved: usize,
    }

    #[repr(C)]
    struct SpClassInstallHeader {
        cb_size: u32,
        install_function: u32,
    }

    #[repr(C)]
    struct SpPropChangeParams {
        class_install_header: SpClassInstallHeader,
        state_change: u32,
        scope: u32,
        hw_profile: u32,
    }

    #[repr(C)]
    struct CertContextRaw {
        dw_cert_encoding_type: u32,
        pb_cert_encoded: *mut u8,
        cb_cert_encoded: u32,
        p_cert_info: *mut c_void,
        h_cert_store: *mut c_void,
    }

    const INVALID_HANDLE_ISIZE: isize = -1;
    const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
    const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;
    const OPEN_EXISTING_DISP: u32 = 3;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const ERROR_IO_PENDING: u32 = 997;
    const WAIT_OBJECT_0: u32 = 0;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    struct WinHandle(*mut c_void);

    impl Drop for WinHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && (self.0 as isize) != INVALID_HANDLE_ISIZE {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    const HKEY_LOCAL_MACHINE_RAW: *mut c_void = 0x8000_0002usize as *mut c_void;
    const KEY_QUERY_VALUE_RIGHT: u32 = 0x0001;
    const KEY_SET_VALUE_RIGHT: u32 = 0x0002;
    const KEY_WOW64_64KEY_FLAG: u32 = 0x0100;
    const REG_SZ_TYPE: u32 = 1;

    const DICD_GENERATE_ID: u32 = 0x0000_0001;
    const DIGCF_ALLCLASSES: u32 = 0x0000_0004;
    const SPDRP_HARDWAREID: u32 = 0x0000_0001;
    const DIF_PROPERTYCHANGE: u32 = 0x0000_0012;
    const DIF_REGISTERDEVICE: u32 = 0x0000_0019;
    const DICS_ENABLE: u32 = 0x0000_0001;
    const DICS_DISABLE: u32 = 0x0000_0002;
    const DICS_FLAG_GLOBAL: u32 = 0x0000_0001;

    const INSTALLFLAG_FORCE: u32 = 0x0000_0001;
    const INSTALLFLAG_NONINTERACTIVE: u32 = 0x0000_0004;

    const CERT_QUERY_OBJECT_FILE: u32 = 1;
    const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED: u32 = 1 << 8;
    const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED: u32 = 1 << 10;
    const CERT_QUERY_CONTENT_FLAG_ALL: u32 = 0x3FFE;
    const CERT_QUERY_FORMAT_FLAG_ALL: u32 = 0x000E;
    const X509_ASN_ENCODING: u32 = 0x0000_0001;
    const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
    const CMSG_CERT_COUNT_PARAM: u32 = 11;
    const CMSG_CERT_PARAM: u32 = 12;
    const CERT_STORE_PROV_SYSTEM_W: *const c_void = 10usize as *const c_void;
    const CERT_SYSTEM_STORE_LOCAL_MACHINE: u32 = 0x0002_0000;
    const CERT_STORE_ADD_REPLACE_EXISTING: u32 = 3;
    const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;
    const CERT_NAME_ISSUER_FLAG: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(
            h_module: *mut c_void,
            lp_proc_name: *const std::ffi::c_char,
        ) -> *const c_void;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut c_void,
        ) -> *mut c_void;
        fn WriteFile(
            h_file: *mut c_void,
            lp_buffer: *const c_void,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn ReadFile(
            h_file: *mut c_void,
            lp_buffer: *mut c_void,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn GetLastError() -> u32;
        fn CreateEventW(
            lp_event_attributes: *mut c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
        fn GetOverlappedResult(
            h_file: *mut c_void,
            lp_overlapped: *mut Overlapped,
            lp_number_of_bytes_transferred: *mut u32,
            b_wait: i32,
        ) -> i32;
        fn CancelIoEx(h_file: *mut c_void, lp_overlapped: *mut Overlapped) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            hkey: *mut c_void,
            sub_key: *const u16,
            options: u32,
            sam_desired: u32,
            phk_result: *mut *mut c_void,
        ) -> i32;
        fn RegCreateKeyExW(
            hkey: *mut c_void,
            lp_sub_key: *const u16,
            reserved: u32,
            lp_class: *const u16,
            dw_options: u32,
            sam_desired: u32,
            lp_security_attributes: *const c_void,
            phk_result: *mut *mut c_void,
            lpdw_disposition: *mut u32,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: *mut c_void,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            hkey: *mut c_void,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegCloseKey(hkey: *mut c_void) -> i32;
    }

    #[link(name = "setupapi")]
    unsafe extern "system" {
        fn SetupDiGetINFClassW(
            inf_name: *const u16,
            class_guid: *mut windows::core::GUID,
            class_name: *mut u16,
            class_name_size: u32,
            required_size: *mut u32,
        ) -> i32;
        fn SetupDiGetClassDevsW(
            class_guid: *const windows::core::GUID,
            enumerator: *const u16,
            hwnd_parent: *mut c_void,
            flags: u32,
        ) -> *mut c_void;
        fn SetupDiEnumDeviceInfo(
            device_info_set: *mut c_void,
            member_index: u32,
            device_info_data: *mut SpDevInfoData,
        ) -> i32;
        fn SetupDiGetDeviceRegistryPropertyW(
            device_info_set: *mut c_void,
            device_info_data: *mut SpDevInfoData,
            property: u32,
            property_reg_data_type: *mut u32,
            property_buffer: *mut u8,
            property_buffer_size: u32,
            required_size: *mut u32,
        ) -> i32;
        fn SetupDiCreateDeviceInfoList(
            class_guid: *const windows::core::GUID,
            hwnd_parent: *mut c_void,
        ) -> *mut c_void;
        fn SetupDiCreateDeviceInfoW(
            device_info_set: *mut c_void,
            device_name: *const u16,
            class_guid: *const windows::core::GUID,
            device_description: *const u16,
            hwnd_parent: *mut c_void,
            creation_flags: u32,
            device_info_data: *mut SpDevInfoData,
        ) -> i32;
        fn SetupDiSetDeviceRegistryPropertyW(
            device_info_set: *mut c_void,
            device_info_data: *mut SpDevInfoData,
            property: u32,
            property_buffer: *const u8,
            property_buffer_size: u32,
        ) -> i32;
        fn SetupDiSetClassInstallParamsW(
            device_info_set: *mut c_void,
            device_info_data: *mut SpDevInfoData,
            class_install_params: *const SpClassInstallHeader,
            class_install_params_size: u32,
        ) -> i32;
        fn SetupDiCallClassInstaller(
            install_function: u32,
            device_info_set: *mut c_void,
            device_info_data: *mut SpDevInfoData,
        ) -> i32;
        fn SetupDiDestroyDeviceInfoList(device_info_set: *mut c_void) -> i32;
    }

    #[link(name = "newdev")]
    unsafe extern "system" {
        fn UpdateDriverForPlugAndPlayDevicesW(
            hwnd_parent: *mut c_void,
            hardware_id: *const u16,
            full_inf_path: *const u16,
            install_flags: u32,
            b_reboot_required: *mut i32,
        ) -> i32;
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptQueryObject(
            dw_object_type: u32,
            pv_object: *const c_void,
            dw_expected_content_type_flags: u32,
            dw_expected_format_type_flags: u32,
            dw_flags: u32,
            pdw_msg_and_cert_encoding_type: *mut u32,
            pdw_content_type: *mut u32,
            pdw_format_type: *mut u32,
            ph_cert_store: *mut *mut c_void,
            ph_msg: *mut *mut c_void,
            ppv_context: *mut *const c_void,
        ) -> i32;
        fn CertEnumCertificatesInStore(
            h_cert_store: *mut c_void,
            p_prev_cert_context: *const CertContextRaw,
        ) -> *const CertContextRaw;
        fn CertFreeCertificateContext(p_cert_context: *const CertContextRaw) -> i32;
        fn CertGetNameStringW(
            p_cert_context: *const CertContextRaw,
            dw_type: u32,
            dw_flags: u32,
            pv_type_para: *mut c_void,
            psz_name_string: *mut u16,
            cch_name_string: u32,
        ) -> u32;
        fn CertOpenStore(
            lpsz_store_provider: *const c_void,
            dw_encoding_type: u32,
            h_crypt_prov: usize,
            dw_flags: u32,
            pv_para: *const c_void,
        ) -> *mut c_void;
        fn CertAddCertificateContextToStore(
            h_cert_store: *mut c_void,
            p_cert_context: *const CertContextRaw,
            dw_add_disposition: u32,
            pp_store_context: *mut *const CertContextRaw,
        ) -> i32;
        fn CertCloseStore(h_cert_store: *mut c_void, dw_flags: u32) -> i32;
        fn CryptMsgClose(h_crypt_msg: *mut c_void) -> i32;
        fn CryptMsgGetParam(
            h_crypt_msg: *mut c_void,
            dw_param_type: u32,
            dw_index: u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
        fn CertCreateCertificateContext(
            dw_cert_encoding_type: u32,
            pb_cert_encoded: *const u8,
            cb_cert_encoded: u32,
        ) -> *const CertContextRaw;
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn detect_windows_native_driver_arch() -> WindowsDriverArch {
        type IsWow64Process2Fn =
            unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16) -> i32;
        const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;

        unsafe {
            let k32 = GetModuleHandleW(wide_z("kernel32.dll").as_ptr());
            if !k32.is_null() {
                let proc = GetProcAddress(k32, c"IsWow64Process2".as_ptr());
                if !proc.is_null() {
                    let f: IsWow64Process2Fn = std::mem::transmute(proc);
                    let mut proc_machine: u16 = 0;
                    let mut native_machine: u16 = 0;
                    if f(GetCurrentProcess(), &mut proc_machine, &mut native_machine) != 0
                        && native_machine == IMAGE_FILE_MACHINE_ARM64
                    {
                        return WindowsDriverArch::Arm64;
                    }
                }
            }
        }
        if cfg!(target_arch = "aarch64") {
            WindowsDriverArch::Arm64
        } else {
            WindowsDriverArch::X64
        }
    }

    pub fn is_mtt_vdd_pipe_reachable() -> bool {
        let pipe_w = wide_z(MTT_VDD_PIPE_PATH);
        unsafe {
            if WaitNamedPipeW(pipe_w.as_ptr(), 40) != 0 {
                return true;
            }
            let h = CreateFileW(
                pipe_w.as_ptr(),
                GENERIC_READ_ACCESS | GENERIC_WRITE_ACCESS,
                0,
                ptr::null_mut(),
                OPEN_EXISTING_DISP,
                0,
                ptr::null_mut(),
            );
            if !h.is_null() && (h as isize) != INVALID_HANDLE_ISIZE {
                let _ = CloseHandle(h);
                return true;
            }
            // `ERROR_PIPE_BUSY (231)` proves the named pipe exists in the kernel namespace.
            GetLastError() == 231
        }
    }

    pub fn is_mtt_vdd_wudf_registered() -> bool {
        if is_mtt_vdd_pipe_reachable() {
            return true;
        }
        unsafe {
            let sub = wide_z(MTT_VDD_WUDF_SERVICE_SUBKEY);
            let mut hkey: *mut c_void = ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE_RAW,
                sub.as_ptr(),
                0,
                KEY_QUERY_VALUE_RIGHT | KEY_WOW64_64KEY_FLAG,
                &mut hkey,
            ) == 0
                && !hkey.is_null()
            {
                let _ = RegCloseKey(hkey);
                return true;
            }
        }
        false
    }

    fn send_mtt_vdd_pipe_command(cmd: &str) -> bool {
        let pipe_w = wide_z(MTT_VDD_PIPE_PATH);
        let payload = encode_mtt_pipe_command_utf16le(cmd);

        for attempt in 0..24u8 {
            if attempt > 0 {
                unsafe {
                    let _ = WaitNamedPipeW(pipe_w.as_ptr(), 120);
                }
                std::thread::sleep(std::time::Duration::from_millis(55));
            }
            unsafe {
                let h_raw = CreateFileW(
                    pipe_w.as_ptr(),
                    GENERIC_READ_ACCESS | GENERIC_WRITE_ACCESS,
                    0,
                    ptr::null_mut(),
                    OPEN_EXISTING_DISP,
                    FILE_FLAG_OVERLAPPED,
                    ptr::null_mut(),
                );
                if h_raw.is_null() || (h_raw as isize) == INVALID_HANDLE_ISIZE {
                    continue;
                }
                let h = WinHandle(h_raw);

                let write_ev_raw = CreateEventW(ptr::null_mut(), 1, 0, ptr::null());
                if write_ev_raw.is_null() {
                    continue;
                }
                let write_ev = WinHandle(write_ev_raw);

                let mut ov_write: Overlapped = zeroed();
                ov_write.h_event = write_ev.0;
                let mut written: u32 = 0;
                let write_ok = if WriteFile(
                    h.0,
                    payload.as_ptr().cast(),
                    payload.len() as u32,
                    &mut written,
                    (&raw mut ov_write).cast(),
                ) != 0
                {
                    written as usize == payload.len()
                } else if GetLastError() == ERROR_IO_PENDING {
                    if WaitForSingleObject(write_ev.0, 3_000) == WAIT_OBJECT_0 {
                        let mut xfer: u32 = 0;
                        GetOverlappedResult(h.0, &raw mut ov_write, &mut xfer, 0) != 0
                            && xfer as usize == payload.len()
                    } else {
                        let _ = CancelIoEx(h.0, ptr::null_mut());
                        let mut xfer: u32 = 0;
                        let _ = GetOverlappedResult(h.0, &raw mut ov_write, &mut xfer, 1);
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "win.vdd",
                            &format!(
                                "MttVDD pipe write timed out after 3000ms for cmd={cmd}"
                            ),
                        );
                        return false;
                    }
                } else {
                    false
                };

                if !write_ok {
                    continue;
                }

                // `MttVDD.dll` executes the command synchronously before calling
                // `DisconnectNamedPipe(hPipe)`. Bounded overlapped `ReadFile` acts as a clean
                // completion barrier while guaranteeing a stalled `WUDFHost.exe` pipe never
                // hangs `VDD_PROVISION_LOCK` indefinitely.
                let read_ev_raw = CreateEventW(ptr::null_mut(), 1, 0, ptr::null());
                if read_ev_raw.is_null() {
                    return false;
                }
                let read_ev = WinHandle(read_ev_raw);

                let mut ov_read: Overlapped = zeroed();
                ov_read.h_event = read_ev.0;
                let mut drain = [0u8; 256];
                let mut n_read: u32 = 0;
                if ReadFile(
                    h.0,
                    drain.as_mut_ptr().cast(),
                    drain.len() as u32,
                    &mut n_read,
                    (&raw mut ov_read).cast(),
                ) != 0
                {
                    return true;
                }
                let err = GetLastError();
                if err != ERROR_IO_PENDING {
                    // `DisconnectNamedPipe` completes `ReadFile` with `ERROR_BROKEN_PIPE` /
                    // `ERROR_PIPE_NOT_CONNECTED` or 0 bytes.
                    return true;
                }
                if WaitForSingleObject(read_ev.0, 8_000) == WAIT_OBJECT_0 {
                    let mut xfer: u32 = 0;
                    let _ = GetOverlappedResult(h.0, &raw mut ov_read, &mut xfer, 0);
                    return true;
                }
                let _ = CancelIoEx(h.0, ptr::null_mut());
                let mut xfer: u32 = 0;
                let _ = GetOverlappedResult(h.0, &raw mut ov_read, &mut xfer, 1);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "win.vdd",
                    &format!("MttVDD pipe drain timed out after 8000ms for cmd={cmd}"),
                );
                return false;
            }
        }
        false
    }

    /// Sends a single bounded overlapped diagnostic command (e.g. `GETASSIGNEDGPU` or
    /// `GETIDDCXFEATURES`) over `\\.\pipe\MTTVirtualDisplayPipe` without retrying or blocking,
    /// returning the decoded response string if the pipe answered within `timeout_ms`.
    fn query_mtt_vdd_pipe_diagnostic(cmd: &str, timeout_ms: u32) -> Option<String> {
        let pipe_w = wide_z(MTT_VDD_PIPE_PATH);
        let payload = encode_mtt_pipe_command_utf16le(cmd);
        unsafe {
            let h_raw = CreateFileW(
                pipe_w.as_ptr(),
                GENERIC_READ_ACCESS | GENERIC_WRITE_ACCESS,
                0,
                ptr::null_mut(),
                OPEN_EXISTING_DISP,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            );
            if h_raw.is_null() || (h_raw as isize) == INVALID_HANDLE_ISIZE {
                return None;
            }
            let h = WinHandle(h_raw);

            let write_ev_raw = CreateEventW(ptr::null_mut(), 1, 0, ptr::null());
            if write_ev_raw.is_null() {
                return None;
            }
            let write_ev = WinHandle(write_ev_raw);

            let mut ov_write: Overlapped = zeroed();
            ov_write.h_event = write_ev.0;
            let mut written: u32 = 0;
            let write_ok = if WriteFile(
                h.0,
                payload.as_ptr().cast(),
                payload.len() as u32,
                &mut written,
                (&raw mut ov_write).cast(),
            ) != 0
            {
                written as usize == payload.len()
            } else if GetLastError() == ERROR_IO_PENDING {
                if WaitForSingleObject(write_ev.0, timeout_ms) == WAIT_OBJECT_0 {
                    let mut xfer: u32 = 0;
                    GetOverlappedResult(h.0, &raw mut ov_write, &mut xfer, 0) != 0
                        && xfer as usize == payload.len()
                } else {
                    let _ = CancelIoEx(h.0, ptr::null_mut());
                    let mut xfer: u32 = 0;
                    let _ = GetOverlappedResult(h.0, &raw mut ov_write, &mut xfer, 1);
                    false
                }
            } else {
                false
            };
            if !write_ok {
                return None;
            }

            let read_ev_raw = CreateEventW(ptr::null_mut(), 1, 0, ptr::null());
            if read_ev_raw.is_null() {
                return None;
            }
            let read_ev = WinHandle(read_ev_raw);

            let mut ov_read: Overlapped = zeroed();
            ov_read.h_event = read_ev.0;
            let mut buf = [0u8; 1024];
            let mut n_read: u32 = 0;
            let got_bytes = if ReadFile(
                h.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut n_read,
                (&raw mut ov_read).cast(),
            ) != 0
            {
                n_read as usize
            } else if GetLastError() == ERROR_IO_PENDING {
                if WaitForSingleObject(read_ev.0, timeout_ms) == WAIT_OBJECT_0 {
                    let mut xfer: u32 = 0;
                    if GetOverlappedResult(h.0, &raw mut ov_read, &mut xfer, 0) != 0 {
                        xfer as usize
                    } else {
                        0
                    }
                } else {
                    let _ = CancelIoEx(h.0, ptr::null_mut());
                    let mut xfer: u32 = 0;
                    let _ = GetOverlappedResult(h.0, &raw mut ov_read, &mut xfer, 1);
                    0
                }
            } else {
                0
            };
            let decoded = decode_mtt_pipe_response(&buf[..got_bytes.min(buf.len())]);
            Some(decoded)
        }
    }

    fn probe_and_log_mtt_vdd_pipe_diagnostics(context: &str) {
        if !is_mtt_vdd_pipe_reachable() {
            return;
        }
        let assigned_gpu = query_mtt_vdd_pipe_diagnostic("GETASSIGNEDGPU", 500)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "<empty>".to_owned());
        let iddcx_features = query_mtt_vdd_pipe_diagnostic("GETIDDCXFEATURES", 500)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "<empty>".to_owned());
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "win.vdd",
            &format!(
                "pipe_diag context={context} assigned_gpu=\"{assigned_gpu}\" iddcx_features=\"{iddcx_features}\""
            ),
        );
    }

    fn read_hklm_vdd_path() -> Option<PathBuf> {
        unsafe {
            let sub = wide_z(MTT_VDD_REG_SUBKEY);
            let mut hkey: *mut c_void = ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE_RAW,
                sub.as_ptr(),
                0,
                KEY_QUERY_VALUE_RIGHT | KEY_WOW64_64KEY_FLAG,
                &mut hkey,
            ) != 0
                || hkey.is_null()
            {
                return None;
            }
            let val_name = wide_z("VDDPATH");
            let mut dtype: u32 = 0;
            let mut buf = [0u16; 520];
            let mut cb = (buf.len() * 2) as u32;
            let rc = RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                ptr::null_mut(),
                &mut dtype,
                buf.as_mut_ptr().cast(),
                &mut cb,
            );
            let _ = RegCloseKey(hkey);
            if rc != 0 || (dtype != REG_SZ_TYPE && dtype != 2) || cb < 2 {
                return None;
            }
            let units = (cb as usize / 2).min(buf.len());
            let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
            let s = String::from_utf16_lossy(&buf[..end]).trim().to_owned();
            if s.is_empty() {
                None
            } else {
                Some(PathBuf::from(s))
            }
        }
    }

    fn write_hklm_vdd_path(dir: &Path) -> bool {
        unsafe {
            let sub = wide_z(MTT_VDD_REG_SUBKEY);
            let mut hkey: *mut c_void = ptr::null_mut();
            let mut disp: u32 = 0;
            if RegCreateKeyExW(
                HKEY_LOCAL_MACHINE_RAW,
                sub.as_ptr(),
                0,
                ptr::null(),
                0,
                KEY_SET_VALUE_RIGHT | KEY_QUERY_VALUE_RIGHT | KEY_WOW64_64KEY_FLAG,
                ptr::null(),
                &mut hkey,
                &mut disp,
            ) != 0
                || hkey.is_null()
            {
                return false;
            }
            let val_name = wide_z("VDDPATH");
            let val_w = wide_z(&dir.to_string_lossy());
            let rc = RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ_TYPE,
                val_w.as_ptr().cast(),
                (val_w.len() * 2) as u32,
            );
            let _ = RegCloseKey(hkey);
            rc == 0
        }
    }

    fn kuku_managed_marker_path() -> PathBuf {
        PathBuf::from(KUKU_VDD_ROOT_DIR).join("kuku_managed_vdd.json")
    }

    fn load_kuku_managed_state() -> Option<KukuManagedVddState> {
        let raw = std::fs::read_to_string(kuku_managed_marker_path()).ok()?;
        serde_json::from_str(&raw).ok()
    }

    fn save_kuku_managed_state(st: &KukuManagedVddState) {
        let root = PathBuf::from(KUKU_VDD_ROOT_DIR);
        let _ = std::fs::create_dir_all(&root);
        if let Ok(bytes) = serde_json::to_vec_pretty(st) {
            let _ = std::fs::write(kuku_managed_marker_path(), bytes);
        }
    }

    pub fn detect_preferred_windows_gpu_friendly_name() -> String {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let mut candidates: Vec<(u32, u32, u64, u32, bool, bool, String)> = Vec::new();
        unsafe {
            if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
                for idx in 0..16u32 {
                    let Ok(adapter) = factory.EnumAdapters1(idx) else {
                        break;
                    };
                    if let Ok(desc) = adapter.GetDesc1() {
                        let end = desc
                            .Description
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(desc.Description.len());
                        let name = String::from_utf16_lossy(&desc.Description[..end]);
                        let mut has_primary_dwm_output = false;
                        let mut has_attached_output = false;
                        let mut out_idx = 0u32;
                        while let Ok(output) = adapter.EnumOutputs(out_idx) {
                            out_idx += 1;
                            if let Ok(odesc) = output.GetDesc()
                                && odesc.AttachedToDesktop.as_bool()
                            {
                                has_attached_output = true;
                                if odesc.DesktopCoordinates.left == 0
                                    && odesc.DesktopCoordinates.top == 0
                                {
                                    has_primary_dwm_output = true;
                                }
                            }
                        }
                        candidates.push((
                            desc.VendorId,
                            desc.DeviceId,
                            desc.DedicatedVideoMemory as u64,
                            desc.Flags,
                            has_primary_dwm_output,
                            has_attached_output,
                            name,
                        ));
                    }
                }
            }
        }
        select_preferred_gpu_for_dwm_candidates(&candidates)
    }

    pub fn detect_windows_os_build() -> u32 {
        unsafe {
            let sub = wide_z(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
            let mut hkey: *mut c_void = ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE_RAW,
                sub.as_ptr(),
                0,
                KEY_QUERY_VALUE_RIGHT | KEY_WOW64_64KEY_FLAG,
                &mut hkey,
            ) != 0
                || hkey.is_null()
            {
                return 0;
            }
            let val_name = wide_z("CurrentBuildNumber");
            let mut dtype: u32 = 0;
            let mut buf = [0u16; 64];
            let mut cb = (buf.len() * 2) as u32;
            let rc = RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                ptr::null_mut(),
                &mut dtype,
                buf.as_mut_ptr().cast(),
                &mut cb,
            );
            let _ = RegCloseKey(hkey);
            if rc != 0 || cb < 2 {
                return 0;
            }
            let units = (cb as usize / 2).min(buf.len());
            let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
            String::from_utf16_lossy(&buf[..end])
                .trim()
                .parse::<u32>()
                .unwrap_or(0)
        }
    }

    pub fn is_windows_iddcx_present() -> bool {
        Path::new(r"C:\Windows\System32\drivers\UMDF\IddCx.dll").is_file()
    }

    pub fn read_headless_vdd_flag() -> bool {
        match std::fs::read_to_string(KUKU_HEADLESS_VDD_FLAG_PATH) {
            Ok(raw) => !matches!(raw.trim(), "0" | "false" | "off"),
            Err(_) => true, // Default ON: auto-create virtual display when host has 0 physical displays
        }
    }

    pub fn write_headless_vdd_flag(enabled: bool) {
        let p = Path::new(KUKU_HEADLESS_VDD_FLAG_PATH);
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(p, if enabled { b"1" } else { b"0" });
    }

    pub struct WindowsVddEnvProbe {
        pub os_build: u32,
        pub driver_variant: VddDriverVariant,
        pub os_compatible: bool,
        pub iddcx_present: bool,
        pub wudf_registered: bool,
        pub pipe_reachable: bool,
        pub kuku_managed: bool,
        pub preferred_gpu: String,
    }

    pub fn probe_windows_vdd_environment() -> WindowsVddEnvProbe {
        let os_build = detect_windows_os_build();
        let driver_variant = current_target_vdd_variant();
        let iddcx_present = is_windows_iddcx_present();
        // `IddCx0102` requires Windows 10 1809+ (build >= 17763) and `IddCx.dll`.
        let os_compatible = (os_build == 0 || os_build >= 17_763) && iddcx_present;
        let pipe_reachable = is_mtt_vdd_pipe_reachable();
        let wudf_registered = pipe_reachable || is_mtt_vdd_wudf_registered();
        let kuku_managed = is_kuku_managed_mtt_vdd();
        let preferred_gpu = detect_preferred_windows_gpu_friendly_name();
        WindowsVddEnvProbe {
            os_build,
            driver_variant,
            os_compatible,
            iddcx_present,
            wudf_registered,
            pipe_reachable,
            kuku_managed,
            preferred_gpu,
        }
    }

    pub fn is_kuku_managed_mtt_vdd() -> bool {
        load_kuku_managed_state().is_some_and(|s| s.kuku_managed)
    }

    /// Checks whether a GDI display device exposes at least one valid display mode via
    /// `EnumDisplaySettingsExW(..., 0, ...)`.
    fn display_device_has_any_valid_mode(dev_name_w: *const u16) -> bool {
        use windows::Win32::Graphics::Gdi::{
            DEVMODEW, ENUM_DISPLAY_SETTINGS_FLAGS, ENUM_DISPLAY_SETTINGS_MODE,
            EnumDisplaySettingsExW,
        };
        const EDS_ROTATEDMODE_FLAG: u32 = 0x0000_0004;
        unsafe {
            let mut dm_rot = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if EnumDisplaySettingsExW(
                windows::core::PCWSTR(dev_name_w),
                ENUM_DISPLAY_SETTINGS_MODE(0),
                &mut dm_rot,
                ENUM_DISPLAY_SETTINGS_FLAGS(EDS_ROTATEDMODE_FLAG),
            )
            .as_bool()
                && dm_rot.dmPelsWidth > 0
                && dm_rot.dmPelsHeight > 0
            {
                return true;
            }
            let mut dm_plain = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            EnumDisplaySettingsExW(
                windows::core::PCWSTR(dev_name_w),
                ENUM_DISPLAY_SETTINGS_MODE(0),
                &mut dm_plain,
                ENUM_DISPLAY_SETTINGS_FLAGS(0),
            )
            .as_bool()
                && dm_plain.dmPelsWidth > 0
                && dm_plain.dmPelsHeight > 0
        }
    }

    /// Returns `(total_mtt_adapters, usable_mtt_adapters)` currently exposed by
    /// `EnumDisplayDevicesW` for `MttVDD` (`Virtual Display Driver`), excluding mirroring drivers
    /// and third-party IDDs. An adapter counts as usable only when it is attached to desktop
    /// (`DISPLAY_DEVICE_ATTACHED_TO_DESKTOP`) or `EnumDisplaySettingsExW(..., 0, ...)` returns at
    /// least one valid mode (filtering out `att=false, enum_modes=0` zombie outputs).
    fn count_mtt_display_adapter_counts() -> (u32, u32) {
        use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
        const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
        const DISPLAY_DEVICE_MIRRORING_DRIVER: u32 = 0x0000_0008;
        const WIN_ENUM_DISPLAY_DEVICES_CAP: u32 = 64;

        let mut total = 0u32;
        let mut usable = 0u32;
        unsafe {
            for dev_idx in 0..WIN_ENUM_DISPLAY_DEVICES_CAP {
                let mut dd = DISPLAY_DEVICEW {
                    cb: size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                if !EnumDisplayDevicesW(windows::core::PCWSTR::null(), dev_idx, &mut dd, 0)
                    .as_bool()
                {
                    break;
                }
                if (dd.StateFlags.0 & DISPLAY_DEVICE_MIRRORING_DRIVER) != 0 {
                    continue;
                }
                let dev_name_end = dd
                    .DeviceName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(dd.DeviceName.len());
                if dev_name_end == 0 {
                    continue;
                }
                let str_end = dd
                    .DeviceString
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(dd.DeviceString.len());
                let id_end = dd
                    .DeviceID
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(dd.DeviceID.len());
                let dev_str = String::from_utf16_lossy(&dd.DeviceString[..str_end]);
                let dev_id = String::from_utf16_lossy(&dd.DeviceID[..id_end]);
                if is_mtt_vdd_adapter_name(&dev_str, &dev_id) {
                    total = total.saturating_add(1);
                    let attached = (dd.StateFlags.0 & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) != 0;
                    if attached || display_device_has_any_valid_mode(dd.DeviceName.as_ptr()) {
                        usable = usable.saturating_add(1);
                    }
                }
            }
        }
        (total, usable)
    }

    /// Counts display adapters currently exposed by `EnumDisplayDevicesW` that belong to
    /// `MttVDD` (`Virtual Display Driver`), excluding mirroring drivers and third-party IDDs.
    pub fn count_mtt_display_adapters() -> u32 {
        count_mtt_display_adapter_counts().0
    }

    /// Counts usable `MttVDD` display adapters (attached to desktop or exposing >= 1 valid mode via
    /// `EnumDisplaySettingsExW`), excluding `att=false, enum_modes=0` zombie outputs.
    pub fn count_usable_mtt_display_adapters() -> u32 {
        count_mtt_display_adapter_counts().1
    }

    fn read_active_vdd_settings_xml_raw() -> Option<String> {
        let reg_path = read_hklm_vdd_path().map(|d| d.join("vdd_settings.xml"));
        let kuku_path = PathBuf::from(KUKU_VDD_ROOT_DIR).join("vdd_settings.xml");
        let legacy_path = PathBuf::from(r"C:\VirtualDisplayDriver\vdd_settings.xml");
        for cand in [reg_path, Some(kuku_path), Some(legacy_path)]
            .into_iter()
            .flatten()
        {
            if cand.is_file()
                && let Ok(raw) = std::fs::read_to_string(&cand)
            {
                return Some(raw);
            }
        }
        None
    }

    pub fn current_vdd_xml_diag_summary() -> String {
        let raw = read_active_vdd_settings_xml_raw();
        format_vdd_xml_summary(raw.as_deref())
    }

    pub fn format_vdd_env_telemetry_fields() -> String {
        let os_build = detect_windows_os_build();
        let variant_slug = current_target_vdd_variant().slug();
        let iddcx_present = is_windows_iddcx_present();
        let pipe_reachable = is_mtt_vdd_pipe_reachable();
        let (mtt_adapter_count, usable_mtt_adapters) = count_mtt_display_adapter_counts();
        let xml_summary = current_vdd_xml_diag_summary();
        format!(
            "os_build={os_build} driver_variant={variant_slug} iddcx_present={iddcx_present} pipe_reachable={pipe_reachable} mtt_adapter_count={mtt_adapter_count} usable_mtt_adapters={usable_mtt_adapters} xml=({xml_summary})"
        )
    }

    /// Writes a conservative fallback `vdd_settings.xml` (`<friendlyname>default</friendlyname>`,
    /// pure 5-block duplicate-free XML on Win10 `24.12.24` or `<D3D12SwapChain>false</D3D12SwapChain>`
    /// on Win11 `26.12.3`) while preserving the requested monitor count and custom modes, used to
    /// recover hosts where `MttVDD` initializes its pipe with 0 usable display outputs.
    fn write_safe_fallback_vdd_settings_on_disk(
        count: u32,
        mode_opt: Option<(u32, u32, u32)>,
    ) -> bool {
        let kuku_root = PathBuf::from(KUKU_VDD_ROOT_DIR);
        let _ = std::fs::create_dir_all(&kuku_root);
        let _ = write_hklm_vdd_path(&kuku_root);

        let mut st = load_kuku_managed_state().unwrap_or_else(|| KukuManagedVddState {
            kuku_managed: true,
            version: String::new(),
            driver_variant: String::new(),
            fallback_to_2412: is_win11_fallback_to_2412_active(),
            arch: match detect_windows_native_driver_arch() {
                WindowsDriverArch::X64 => "x64".to_owned(),
                WindowsDriverArch::Arm64 => "arm64".to_owned(),
            },
            custom_modes: Vec::new(),
        });
        st.kuku_managed = true;
        if let Some((w, h, hz)) = mode_opt
            && !st.custom_modes.contains(&(w, h, hz))
        {
            if st.custom_modes.len() >= 12 {
                st.custom_modes.remove(0);
            }
            st.custom_modes.push((w, h, hz));
        }
        save_kuku_managed_state(&st);

        let xml_path = kuku_root.join("vdd_settings.xml");
        let desired_xml_count = effective_vdd_xml_monitor_count(count);
        let variant = current_target_vdd_variant();
        let fallback_xml = match variant {
            VddDriverVariant::Win10Legacy2412 => render_vdd_settings_xml_for_variant(
                desired_xml_count,
                &st.custom_modes,
                Some("default"),
                VddDriverVariant::Win10Legacy2412,
            ),
            VddDriverVariant::Win11IddCx111 => render_vdd_settings_xml_with_swapchain(
                desired_xml_count,
                &st.custom_modes,
                Some("default"),
                false,
            ),
        };
        let wrote = std::fs::write(&xml_path, fallback_xml).is_ok();
        ensure_vdd_dir_local_service_read_acl(&kuku_root);
        wrote
    }

    /// Ensures `vdd_settings.xml` reflects the requested `count` and custom `(width, height, hz)`.
    /// Returns `(xml_changed, count_changed)` so callers avoid redundant `MttVDD.dll` restarts when
    /// the on-disk XML or monitor `<count>` already matches the desired state.
    pub fn sync_mtt_vdd_settings_on_disk(
        count: u32,
        mode_opt: Option<(u32, u32, u32)>,
        mark_kuku_managed_if_fresh: bool,
    ) -> MttVddXmlSyncOutcome {
        let kuku_root = PathBuf::from(KUKU_VDD_ROOT_DIR);
        let existing_reg_dir = read_hklm_vdd_path();
        let legacy_user_xml = PathBuf::from(r"C:\VirtualDisplayDriver\vdd_settings.xml");

        let mut managed_opt = load_kuku_managed_state();
        let user_owns_external = managed_opt.is_none()
            && ((existing_reg_dir
                .as_ref()
                .is_some_and(|d| d != &kuku_root && d.join("vdd_settings.xml").is_file()))
                || legacy_user_xml.is_file());

        if user_owns_external {
            let ext_xml_path = existing_reg_dir
                .filter(|d| d.join("vdd_settings.xml").is_file())
                .map(|d| d.join("vdd_settings.xml"))
                .unwrap_or(legacy_user_xml);
            if let Some((w, h, hz)) = mode_opt
                && let Ok(existing_raw) = std::fs::read_to_string(&ext_xml_path)
                && let Some(updated) = inject_custom_mode_into_existing_vdd_xml(&existing_raw, w, h, hz)
            {
                return MttVddXmlSyncOutcome {
                    xml_changed: std::fs::write(&ext_xml_path, updated).is_ok(),
                    count_changed: false,
                };
            }
            return MttVddXmlSyncOutcome {
                xml_changed: false,
                count_changed: false,
            };
        }

        if managed_opt.is_none() && !mark_kuku_managed_if_fresh {
            return MttVddXmlSyncOutcome {
                xml_changed: false,
                count_changed: false,
            };
        }

        let _ = std::fs::create_dir_all(&kuku_root);
        let _ = write_hklm_vdd_path(&kuku_root);

        let mut st = managed_opt.take().unwrap_or_else(|| KukuManagedVddState {
            kuku_managed: true,
            version: String::new(),
            driver_variant: String::new(),
            fallback_to_2412: is_win11_fallback_to_2412_active(),
            arch: match detect_windows_native_driver_arch() {
                WindowsDriverArch::X64 => "x64".to_owned(),
                WindowsDriverArch::Arm64 => "arm64".to_owned(),
            },
            custom_modes: Vec::new(),
        });
        st.kuku_managed = true;
        if let Some((w, h, hz)) = mode_opt
            && !st.custom_modes.contains(&(w, h, hz))
        {
            if st.custom_modes.len() >= 12 {
                st.custom_modes.remove(0);
            }
            st.custom_modes.push((w, h, hz));
        }
        save_kuku_managed_state(&st);

        let xml_path = kuku_root.join("vdd_settings.xml");
        let variant = current_target_vdd_variant();
        let gpu_name = if variant == VddDriverVariant::Win10Legacy2412 {
            "default".to_owned()
        } else {
            detect_preferred_windows_gpu_friendly_name()
        };
        let desired_xml_count = effective_vdd_xml_monitor_count(count);
        let old_xml = std::fs::read_to_string(&xml_path).ok();
        let old_count = old_xml.as_deref().and_then(parse_vdd_xml_monitor_count);
        let count_changed = old_count != Some(desired_xml_count);
        let new_xml = render_vdd_settings_xml_for_variant(
            desired_xml_count,
            &st.custom_modes,
            Some(&gpu_name),
            variant,
        );
        if !should_rewrite_vdd_settings_xml(old_xml.as_deref(), &new_xml, variant) {
            if !VDD_DIR_ACL_APPLIED.load(Ordering::Relaxed) {
                ensure_vdd_dir_local_service_read_acl(&kuku_root);
            }
            return MttVddXmlSyncOutcome {
                xml_changed: false,
                count_changed: false,
            };
        }
        let xml_changed = std::fs::write(&xml_path, new_xml).is_ok();
        ensure_vdd_dir_local_service_read_acl(&kuku_root);
        MttVddXmlSyncOutcome {
            xml_changed,
            count_changed: xml_changed && count_changed,
        }
    }

    fn cert_simple_name(ctx: *const CertContextRaw, flags: u32) -> String {
        let mut buf = [0u16; 256];
        let n = unsafe {
            CertGetNameStringW(
                ctx,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                flags,
                ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        };
        if n <= 1 {
            return String::new();
        }
        let len = (n as usize - 1).min(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    /// Pre-trusts the SignPath Authenticode publisher certificate (and intermediate GlobalSign CA)
    /// embedded inside `MttVDD.cat` so Windows SetupAPI never blocks silent unattended installation
    /// on an interactive "Would you like to install this device software?" prompt.
    /// Never modifies `LocalMachine\Root` (GlobalSign Code Signing Root R45 is natively trusted by Windows).
    fn trust_catalog_authenticode_publisher(cat_path: &Path) {
        unsafe fn add_cert_to_machine_stores(
            cur: *const CertContextRaw,
            h_pub_store: *mut c_void,
            h_ca_store: *mut c_void,
            pub_added: &mut u32,
            ca_added: &mut u32,
            add_err: &mut u32,
        ) {
            let subject = cert_simple_name(cur, 0);
            let issuer = cert_simple_name(cur, CERT_NAME_ISSUER_FLAG);
            if subject.is_empty() || subject.eq_ignore_ascii_case(&issuer) {
                // Skip self-issued Root CA (already in Microsoft Trusted Root Program).
                return;
            }
            let sub_low = subject.to_ascii_lowercase();
            if sub_low.contains("codesigning ca") || sub_low.contains("code signing ca") {
                if !h_ca_store.is_null() {
                    if unsafe {
                        CertAddCertificateContextToStore(
                            h_ca_store,
                            cur,
                            CERT_STORE_ADD_REPLACE_EXISTING,
                            ptr::null_mut(),
                        )
                    } != 0
                    {
                        *ca_added += 1;
                    } else if *add_err == 0 {
                        *add_err = unsafe { GetLastError() };
                    }
                }
            } else if !h_pub_store.is_null() {
                if unsafe {
                    CertAddCertificateContextToStore(
                        h_pub_store,
                        cur,
                        CERT_STORE_ADD_REPLACE_EXISTING,
                        ptr::null_mut(),
                    )
                } != 0
                {
                    *pub_added += 1;
                } else if *add_err == 0 {
                    *add_err = unsafe { GetLastError() };
                }
            }
        }

        let cat_w = wide_z(&cat_path.to_string_lossy());
        unsafe {
            let mut enc_type: u32 = 0;
            let mut content_type: u32 = 0;
            let mut format_type: u32 = 0;
            let mut h_cat_store: *mut c_void = ptr::null_mut();
            let mut h_msg: *mut c_void = ptr::null_mut();

            // Prefer explicit PKCS#7 SignedData query first so `.cat` catalogs populate `h_msg`
            // reliably; fall back to `CERT_QUERY_CONTENT_FLAG_ALL` if needed (`fb_a780dd4a`).
            let mut ok = CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                cat_w.as_ptr().cast(),
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED | CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_ALL,
                0,
                &mut enc_type,
                &mut content_type,
                &mut format_type,
                &mut h_cat_store,
                &mut h_msg,
                ptr::null_mut(),
            );
            if ok == 0 || (h_cat_store.is_null() && h_msg.is_null()) {
                if !h_cat_store.is_null() {
                    let _ = CertCloseStore(h_cat_store, 0);
                    h_cat_store = ptr::null_mut();
                }
                if !h_msg.is_null() {
                    let _ = CryptMsgClose(h_msg);
                    h_msg = ptr::null_mut();
                }
                ok = CryptQueryObject(
                    CERT_QUERY_OBJECT_FILE,
                    cat_w.as_ptr().cast(),
                    CERT_QUERY_CONTENT_FLAG_ALL,
                    CERT_QUERY_FORMAT_FLAG_ALL,
                    0,
                    &mut enc_type,
                    &mut content_type,
                    &mut format_type,
                    &mut h_cat_store,
                    &mut h_msg,
                    ptr::null_mut(),
                );
            }
            if ok == 0 || (h_cat_store.is_null() && h_msg.is_null()) {
                let err = GetLastError();
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "win.vdd",
                    &format!(
                        "trust_catalog CryptQueryObject failed path={} err={err:#010x}",
                        cat_path.display()
                    ),
                );
                if !h_cat_store.is_null() {
                    let _ = CertCloseStore(h_cat_store, 0);
                }
                if !h_msg.is_null() {
                    let _ = CryptMsgClose(h_msg);
                }
                return;
            }

            let pub_name = wide_z("TrustedPublisher");
            let ca_name = wide_z("CA");
            let h_pub_store = CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                0,
                0,
                CERT_SYSTEM_STORE_LOCAL_MACHINE,
                pub_name.as_ptr().cast(),
            );
            let pub_store_err = if h_pub_store.is_null() { GetLastError() } else { 0 };
            let h_ca_store = CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                0,
                0,
                CERT_SYSTEM_STORE_LOCAL_MACHINE,
                ca_name.as_ptr().cast(),
            );
            let ca_store_err = if h_ca_store.is_null() { GetLastError() } else { 0 };

            let mut pub_added: u32 = 0;
            let mut ca_added: u32 = 0;
            let mut add_err: u32 = 0;
            let mut store_certs_seen: u32 = 0;
            let mut msg_certs_seen: u32 = 0;

            if !h_cat_store.is_null() {
                let mut cur: *const CertContextRaw = ptr::null();
                loop {
                    cur = CertEnumCertificatesInStore(h_cat_store, cur);
                    if cur.is_null() {
                        break;
                    }
                    store_certs_seen += 1;
                    add_cert_to_machine_stores(
                        cur,
                        h_pub_store,
                        h_ca_store,
                        &mut pub_added,
                        &mut ca_added,
                        &mut add_err,
                    );
                }
                let _ = CertFreeCertificateContext(cur);
            }

            // Fallback: on Win11 `CryptQueryObject` can return an empty `h_cat_store` for `.cat`
            // catalogs while the embedded SignPath/GlobalSign certs are exposed via `h_msg`
            // (`CMSG_CERT_COUNT_PARAM` / `CMSG_CERT_PARAM`) (`fb_a780dd4a`).
            if (store_certs_seen == 0 || (pub_added == 0 && ca_added == 0)) && !h_msg.is_null() {
                let mut cert_count: u32 = 0;
                let mut cb_count: u32 = size_of::<u32>() as u32;
                if CryptMsgGetParam(
                    h_msg,
                    CMSG_CERT_COUNT_PARAM,
                    0,
                    (&raw mut cert_count).cast(),
                    &mut cb_count,
                ) != 0
                {
                    for idx in 0..cert_count {
                        let mut cb_cert: u32 = 0;
                        if CryptMsgGetParam(
                            h_msg,
                            CMSG_CERT_PARAM,
                            idx,
                            ptr::null_mut(),
                            &mut cb_cert,
                        ) == 0
                            || cb_cert == 0
                        {
                            continue;
                        }
                        let mut raw_cert = vec![0u8; cb_cert as usize];
                        if CryptMsgGetParam(
                            h_msg,
                            CMSG_CERT_PARAM,
                            idx,
                            raw_cert.as_mut_ptr().cast(),
                            &mut cb_cert,
                        ) == 0
                        {
                            continue;
                        }
                        let ctx = CertCreateCertificateContext(
                            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                            raw_cert.as_ptr(),
                            cb_cert,
                        );
                        if !ctx.is_null() {
                            msg_certs_seen += 1;
                            add_cert_to_machine_stores(
                                ctx,
                                h_pub_store,
                                h_ca_store,
                                &mut pub_added,
                                &mut ca_added,
                                &mut add_err,
                            );
                            let _ = CertFreeCertificateContext(ctx);
                        }
                    }
                }
            }

            if !h_pub_store.is_null() {
                let _ = CertCloseStore(h_pub_store, 0);
            }
            if !h_ca_store.is_null() {
                let _ = CertCloseStore(h_ca_store, 0);
            }
            if !h_cat_store.is_null() {
                let _ = CertCloseStore(h_cat_store, 0);
            }
            if !h_msg.is_null() {
                let _ = CryptMsgClose(h_msg);
            }
            kuku_proto::record_diag(
                if pub_added > 0 && add_err == 0 && pub_store_err == 0 {
                    kuku_proto::DiagLevel::Info
                } else {
                    kuku_proto::DiagLevel::Warn
                },
                "win.vdd",
                &format!(
                    "trust_catalog content_type={content_type} store_certs={store_certs_seen} msg_certs={msg_certs_seen} pub_added={pub_added} ca_added={ca_added} pub_store_err={pub_store_err:#010x} ca_store_err={ca_store_err:#010x} add_err={add_err:#010x}"
                ),
            );
        }
    }

    fn device_matches_hwid(
        dev_set: *mut c_void,
        dev_data: &mut SpDevInfoData,
        target_hwid_lower: &str,
    ) -> bool {
        let mut reg_type: u32 = 0;
        let mut buf = [0u16; 512];
        let mut req_bytes: u32 = 0;
        let ok = unsafe {
            SetupDiGetDeviceRegistryPropertyW(
                dev_set,
                dev_data,
                SPDRP_HARDWAREID,
                &mut reg_type,
                buf.as_mut_ptr().cast(),
                (buf.len() * 2) as u32,
                &mut req_bytes,
            )
        };
        if ok == 0 {
            return false;
        }
        let units = ((req_bytes as usize) / 2).min(buf.len());
        for part in buf[..units].split(|&c| c == 0) {
            if part.is_empty() {
                continue;
            }
            let s = String::from_utf16_lossy(part).to_ascii_lowercase();
            if s == target_hwid_lower || s == "mttvdd" {
                return true;
            }
        }
        false
    }

    /// Applies `DIF_PROPERTYCHANGE` (`DICS_ENABLE` or `DICS_DISABLE`) to every existing
    /// `Root\MttVDD` PnP device node; returns `Ok(true)` if at least one node existed and succeeded,
    /// `Ok(false)` if no `Root\MttVDD` node exists, or `Err` if existing nodes failed to transition.
    fn set_existing_mttvdd_device_state(state_change: u32) -> Result<bool, String> {
        unsafe {
            let dev_set =
                SetupDiGetClassDevsW(ptr::null(), ptr::null(), ptr::null_mut(), DIGCF_ALLCLASSES);
            if dev_set.is_null() || (dev_set as isize) == INVALID_HANDLE_ISIZE {
                return Err(format!(
                    "SetupDiGetClassDevsW failed (err={})",
                    GetLastError()
                ));
            }
            let mut found = false;
            let mut ok_count: u32 = 0;
            let mut last_err: u32 = 0;
            let mut idx: u32 = 0;
            loop {
                let mut dev_data = SpDevInfoData {
                    cb_size: size_of::<SpDevInfoData>() as u32,
                    class_guid: zeroed(),
                    dev_inst: 0,
                    reserved: 0,
                };
                if SetupDiEnumDeviceInfo(dev_set, idx, &mut dev_data) == 0 {
                    break;
                }
                idx += 1;
                if !device_matches_hwid(dev_set, &mut dev_data, r"root\mttvdd") {
                    continue;
                }
                found = true;
                let prop = SpPropChangeParams {
                    class_install_header: SpClassInstallHeader {
                        cb_size: size_of::<SpClassInstallHeader>() as u32,
                        install_function: DIF_PROPERTYCHANGE,
                    },
                    state_change,
                    scope: DICS_FLAG_GLOBAL,
                    hw_profile: 0,
                };
                if SetupDiSetClassInstallParamsW(
                    dev_set,
                    &mut dev_data,
                    &prop.class_install_header,
                    size_of::<SpPropChangeParams>() as u32,
                ) == 0
                {
                    last_err = GetLastError();
                    continue;
                }
                if SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, dev_set, &mut dev_data) != 0 {
                    ok_count += 1;
                } else {
                    last_err = GetLastError();
                }
            }
            let _ = SetupDiDestroyDeviceInfoList(dev_set);
            if found {
                kuku_proto::record_diag(
                    if ok_count > 0 {
                        kuku_proto::DiagLevel::Info
                    } else {
                        kuku_proto::DiagLevel::Warn
                    },
                    "win.vdd",
                    &format!(
                        "set_mttvdd_state state_change={state_change} found={found} ok_count={ok_count} last_err={last_err:#010x}"
                    ),
                );
            }
            if found && ok_count == 0 {
                return Err(format!(
                    "SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, state={state_change}) failed (err={last_err:#010x})"
                ));
            }
            Ok(found)
        }
    }

    /// Enables any existing `Root\MttVDD` PnP device node (preventing duplicate root-enumerated
    /// phantom adapters); returns `Ok(true)` if an existing node was found and enabled, `Ok(false)`
    /// if no `Root\MttVDD` node exists yet.
    fn enable_existing_mttvdd_device_node() -> Result<bool, String> {
        set_existing_mttvdd_device_state(DICS_ENABLE)
    }

    /// Disables every existing `Root\MttVDD` PnP device node (`DICS_DISABLE`), cleanly unplugging
    /// all `MttVDD` virtual monitors without uninstalling the driver or needing `SETDISPLAYCOUNT 0`.
    fn disable_existing_mttvdd_device_node() -> Result<bool, String> {
        set_existing_mttvdd_device_state(DICS_DISABLE)
    }

    fn wait_for_mtt_vdd_pipe_stopped(max_wait_ms: u64) -> bool {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(max_wait_ms);
        loop {
            if !is_mtt_vdd_pipe_reachable() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    fn create_root_mttvdd_device_node(inf_path: &Path) -> Result<(), String> {
        let inf_w = wide_z(&inf_path.to_string_lossy());
        unsafe {
            let mut class_guid: windows::core::GUID = zeroed();
            let mut class_name = [0u16; 64];
            let mut req_sz: u32 = 0;
            if SetupDiGetINFClassW(
                inf_w.as_ptr(),
                &mut class_guid,
                class_name.as_mut_ptr(),
                class_name.len() as u32,
                &mut req_sz,
            ) == 0
            {
                return Err(format!(
                    "SetupDiGetINFClassW failed for {} (err={})",
                    inf_path.display(),
                    GetLastError()
                ));
            }
            let dev_set = SetupDiCreateDeviceInfoList(&class_guid, ptr::null_mut());
            if dev_set.is_null() || (dev_set as isize) == INVALID_HANDLE_ISIZE {
                return Err(format!(
                    "SetupDiCreateDeviceInfoList failed (err={})",
                    GetLastError()
                ));
            }
            let mut dev_data = SpDevInfoData {
                cb_size: size_of::<SpDevInfoData>() as u32,
                class_guid: zeroed(),
                dev_inst: 0,
                reserved: 0,
            };
            if SetupDiCreateDeviceInfoW(
                dev_set,
                class_name.as_ptr(),
                &class_guid,
                ptr::null(),
                ptr::null_mut(),
                DICD_GENERATE_ID,
                &mut dev_data,
            ) == 0
            {
                let err = GetLastError();
                let _ = SetupDiDestroyDeviceInfoList(dev_set);
                return Err(format!("SetupDiCreateDeviceInfoW failed (err={err})"));
            }

            // REG_MULTI_SZ requires double NUL terminator (`Root\MttVDD\0\0`).
            let mut hwid_multi: Vec<u16> = MTT_VDD_HWID.encode_utf16().collect();
            hwid_multi.push(0);
            hwid_multi.push(0);

            if SetupDiSetDeviceRegistryPropertyW(
                dev_set,
                &mut dev_data,
                SPDRP_HARDWAREID,
                hwid_multi.as_ptr().cast(),
                (hwid_multi.len() * 2) as u32,
            ) == 0
            {
                let err = GetLastError();
                let _ = SetupDiDestroyDeviceInfoList(dev_set);
                return Err(format!(
                    "SetupDiSetDeviceRegistryPropertyW(SPDRP_HARDWAREID) failed (err={err})"
                ));
            }

            if SetupDiCallClassInstaller(DIF_REGISTERDEVICE, dev_set, &mut dev_data) == 0 {
                let err = GetLastError();
                let _ = SetupDiDestroyDeviceInfoList(dev_set);
                return Err(format!(
                    "SetupDiCallClassInstaller(DIF_REGISTERDEVICE) failed (err={err})"
                ));
            }
            let _ = SetupDiDestroyDeviceInfoList(dev_set);
            Ok(())
        }
    }

    /// Removes `MttVDD 26.12.3` (`major >= 12`) driver packages from the Windows Driver Store so
    /// Windows PnP does not reject or roll back a downgrade/fallback to `MttVDD 24.12.24`
    /// (`11.30.4.434` / `11.34.52.718`).
    fn purge_2612_mttvdd_driver_packages() -> Vec<String> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let Ok(out) = std::process::Command::new("pnputil")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/enum-drivers", "/class", "Display"])
            .output()
        else {
            return Vec::new();
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        let oems = parse_incompatible_mttvdd_oem_infs_from_pnputil_output(&stdout);
        let mut removed = Vec::new();
        for oem in &oems {
            let ok = std::process::Command::new("pnputil")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["/delete-driver", oem.as_str(), "/uninstall", "/force"])
                .output()
                .is_ok_and(|o| o.status.success());
            kuku_proto::record_diag(
                if ok {
                    kuku_proto::DiagLevel::Info
                } else {
                    kuku_proto::DiagLevel::Warn
                },
                "win.vdd",
                &format!("vdd_downgrade pnputil_delete_driver oem={oem} ok={ok}"),
            );
            if ok {
                removed.push(oem.clone());
            }
        }
        removed
    }

    fn prestage_inf_in_driver_store(inf_path: &Path) {
        type DiInstallDriverWFn =
            unsafe extern "system" fn(*mut c_void, *const u16, u32, *mut i32) -> i32;
        const DIIRFLAG_FORCE_INF: u32 = 0x0000_0002;

        let inf_w = wide_z(&inf_path.to_string_lossy());
        unsafe {
            let newdev = LoadLibraryW(wide_z("newdev.dll").as_ptr());
            if !newdev.is_null() {
                let proc = GetProcAddress(newdev, c"DiInstallDriverW".as_ptr());
                if !proc.is_null() {
                    let f: DiInstallDriverWFn = std::mem::transmute(proc);
                    let mut reboot: i32 = 0;
                    if f(ptr::null_mut(), inf_w.as_ptr(), DIIRFLAG_FORCE_INF, &mut reboot) != 0 {
                        if reboot != 0 {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "win.vdd",
                                &format!(
                                    "DiInstallDriverW prestaged {} with reboot_required=true raw_reboot={reboot}",
                                    inf_path.display()
                                ),
                            );
                        }
                        return;
                    }
                }
            }
        }
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("pnputil")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/add-driver", &inf_path.to_string_lossy(), "/install"])
            .output();
    }

    /// Elevated in-process installer: trusts SignPath publisher cert from `MttVDD.cat`, writes
    /// `vdd_settings.xml` + `VDDPATH`, purges incompatible `26.12.3` OEM packages when downgrading
    /// on Windows 10, creates or enables `Root\MttVDD`, and force-binds `MttVDD.inf`
    /// non-interactively via `UpdateDriverForPlugAndPlayDevicesW(..., INSTALLFLAG_FORCE | ...)`.
    pub fn apply_extracted_vdd_install_elevated(
        extracted_driver_dir: &Path,
        width: u32,
        height: u32,
        refresh_rate: u32,
        initial_count: u32,
    ) -> Result<(), String> {
        apply_extracted_vdd_install_elevated_for_variant(
            extracted_driver_dir,
            current_target_vdd_variant(),
            width,
            height,
            refresh_rate,
            initial_count,
            false,
        )
    }

    fn apply_extracted_vdd_install_elevated_for_variant(
        extracted_driver_dir: &Path,
        target_variant: VddDriverVariant,
        width: u32,
        height: u32,
        refresh_rate: u32,
        initial_count: u32,
        force_purge_2612: bool,
    ) -> Result<(), String> {
        let Some(inf_src) = find_vdd_file_case_insensitive(extracted_driver_dir, "MttVDD.inf")
        else {
            return Err(format!(
                "extracted VDD folder {} is missing MttVDD.inf",
                extracted_driver_dir.display()
            ));
        };
        let Some(cat_src) = find_vdd_file_case_insensitive(extracted_driver_dir, "MttVDD.cat")
        else {
            return Err(format!(
                "extracted VDD folder {} is missing MttVDD.cat",
                extracted_driver_dir.display()
            ));
        };
        let Some(dll_src) = find_vdd_file_case_insensitive(extracted_driver_dir, "MttVDD.dll")
        else {
            return Err(format!(
                "extracted VDD folder {} is missing MttVDD.dll",
                extracted_driver_dir.display()
            ));
        };

        // Copy driver files into permanent variant-isolated
        // `C:\ProgramData\KuKuRemote\vdd\driver\<variant>\<arch>\` if staged elsewhere.
        let arch = detect_windows_native_driver_arch();
        let spec = vdd_archive_spec_for_variant(arch, target_variant);
        let perm_dir = PathBuf::from(KUKU_VDD_ROOT_DIR)
            .join("driver")
            .join(spec.variant_slug)
            .join(spec.arch_slug);
        if perm_dir != extracted_driver_dir {
            std::fs::create_dir_all(&perm_dir)
                .map_err(|e| format!("unable to create {}: {e}", perm_dir.display()))?;
            for (src, canonical_name) in [
                (&inf_src, "MttVDD.inf"),
                (&cat_src, "MttVDD.cat"),
                (&dll_src, "MttVDD.dll"),
            ] {
                std::fs::copy(src, perm_dir.join(canonical_name)).map_err(|e| {
                    format!(
                        "unable to copy {} -> {}: {e}",
                        src.display(),
                        perm_dir.join(canonical_name).display()
                    )
                })?;
            }
            if let Some(xml_src) =
                find_vdd_file_case_insensitive(extracted_driver_dir, "vdd_settings.xml")
            {
                let _ = std::fs::copy(xml_src, perm_dir.join("vdd_settings.xml"));
            }
        }
        let inf_path = find_vdd_file_case_insensitive(&perm_dir, "MttVDD.inf")
            .unwrap_or_else(|| perm_dir.join("MttVDD.inf"));
        let cat_path = find_vdd_file_case_insensitive(&perm_dir, "MttVDD.cat")
            .unwrap_or_else(|| perm_dir.join("MttVDD.cat"));

        let prev_state = load_kuku_managed_state();
        let force_variant_reinstall = force_purge_2612
            || should_force_vdd_variant_reinstall(
                spec.variant,
                prev_state.as_ref().map(|s| s.driver_variant.as_str()),
                prev_state.as_ref().map(|s| s.version.as_str()),
                count_usable_mtt_display_adapters(),
            );

        let xml_count = effective_vdd_xml_monitor_count(initial_count);
        let sync = sync_mtt_vdd_settings_on_disk(
            xml_count,
            Some((width, height, refresh_rate)),
            true,
        );
        trust_catalog_authenticode_publisher(&cat_path);

        if force_variant_reinstall {
            let _ = disable_existing_mttvdd_device_node();
            let pipe_stopped = wait_for_mtt_vdd_pipe_stopped(2_500);
            let purged = purge_2612_mttvdd_driver_packages();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "win.vdd",
                &format!(
                    "apply_vdd_install variant_downgrade_prep driver_variant={} pipe_stopped={pipe_stopped} purged_oems={purged:?}",
                    spec.variant_slug,
                ),
            );
        }

        if !force_variant_reinstall
            && initial_count == 0
            && is_mtt_vdd_wudf_registered()
            && disable_existing_mttvdd_device_node().is_ok_and(|had| had)
        {
            let _ = wait_for_mtt_vdd_pipe_stopped(2_500);
            return Ok(());
        }

        let had_node = enable_existing_mttvdd_device_node()?;
        if !had_node {
            create_root_mttvdd_device_node(&inf_path)?;
        } else if !force_variant_reinstall && initial_count > 0 && is_mtt_vdd_pipe_reachable() {
            if sync.xml_changed || count_usable_mtt_display_adapters() == 0 {
                let _ = send_mtt_vdd_pipe_command("RELOAD_DRIVER");
            } else if sync.count_changed {
                let _ = send_mtt_vdd_pipe_command(&format!("SETDISPLAYCOUNT {initial_count}"));
            }
            return Ok(());
        }

        prestage_inf_in_driver_store(&inf_path);

        let hwid_w = wide_z(MTT_VDD_HWID);
        let inf_full = std::fs::canonicalize(&inf_path).unwrap_or(inf_path);
        let inf_clean = crate::autostart::normalize_windows_exe_path(&inf_full.to_string_lossy());
        let inf_w = wide_z(&inf_clean);
        let mut reboot_required: i32 = 0;
        let ok = unsafe {
            UpdateDriverForPlugAndPlayDevicesW(
                ptr::null_mut(),
                hwid_w.as_ptr(),
                inf_w.as_ptr(),
                INSTALLFLAG_FORCE | INSTALLFLAG_NONINTERACTIVE,
                &mut reboot_required,
            )
        };
        let needs_reboot = reboot_required != 0;
        if ok == 0 {
            let err = unsafe { GetLastError() };
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Error,
                "win.vdd",
                &format!(
                    "UpdateDriverForPlugAndPlayDevicesW failed driver_variant={} force_variant_reinstall={force_variant_reinstall} reboot_required={needs_reboot} raw_reboot={reboot_required} err={err:#010x}",
                    spec.variant_slug,
                ),
            );
            return Err(format!(
                "UpdateDriverForPlugAndPlayDevicesW failed for Root\\MttVDD (driver_variant={}, reboot_required={needs_reboot}, Win32 err={err:#010x})",
                spec.variant_slug,
            ));
        }
        kuku_proto::record_diag(
            if needs_reboot {
                kuku_proto::DiagLevel::Warn
            } else {
                kuku_proto::DiagLevel::Info
            },
            "win.vdd",
            &format!(
                "UpdateDriverForPlugAndPlayDevicesW ok driver_variant={} force_variant_reinstall={force_variant_reinstall} reboot_required={needs_reboot} raw_reboot={reboot_required}",
                spec.variant_slug,
            ),
        );

        mark_kuku_managed_vdd_installed(&spec);

        if initial_count == 0 {
            for _ in 0..10u8 {
                if is_mtt_vdd_pipe_reachable() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            let _ = disable_existing_mttvdd_device_node()?;
            let _ = wait_for_mtt_vdd_pipe_stopped(2_500);
            return Ok(());
        }

        if force_variant_reinstall {
            let _ = enable_existing_mttvdd_device_node();
        }

        // Wait up to ~5.6s for `WUDFHost.exe` to start `MttVDD.dll` and publish `MTTVirtualDisplayPipe`.
        for _ in 0..35u8 {
            if is_mtt_vdd_pipe_reachable() {
                if sync.xml_changed {
                    let _ = send_mtt_vdd_pipe_command("RELOAD_DRIVER");
                } else if sync.count_changed {
                    let _ = send_mtt_vdd_pipe_command(&format!("SETDISPLAYCOUNT {initial_count}"));
                }
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(160));
        }
        Ok(())
    }

    fn download_verified_vdd_archive(spec: &VddArchiveSpec) -> Result<Vec<u8>, String> {
        let mut candidate_urls: Vec<(String, Option<&str>)> = Vec::with_capacity(3);
        if let Ok(custom) = std::env::var("KUKU_VDD_DRIVER_ZIP_URL") {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                candidate_urls.push((trimmed.to_owned(), None));
            }
        }
        for url in &spec.mirror_urls {
            candidate_urls.push((url.clone(), Some(spec.sha256_hex)));
        }

        let fetch_async = async {
            let proxy_mode = kuku_remote::system_proxy::current_user_proxy_settings().mode;
            let mut builder = reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(8))
                .timeout(std::time::Duration::from_secs(25))
                .user_agent(format!(
                    "KuKuRemote/{}",
                    kuku_proto::native_build_version()
                ));
            if proxy_mode == kuku_remote::system_proxy::NetworkProxyMode::Direct {
                builder = builder.no_proxy();
            } else {
                builder = builder.proxy(reqwest::Proxy::custom(
                    kuku_remote::system_proxy::resolve_http_proxy_for_url,
                ));
            }
            if let Ok(tls) = kuku_remote::ws::rustls_http_client_config() {
                builder = builder.tls_backend_preconfigured(tls);
            }
            let client = builder
                .build()
                .map_err(|e| format!("HTTP client init failed: {e}"))?;

            let mut last_err = String::from("no download URLs configured");
            for (url, expected_sha) in &candidate_urls {
                match client.get(url).send().await {
                    Ok(resp) => {
                        if !resp.status().is_success() {
                            last_err = format!("HTTP {} from {url}", resp.status());
                            continue;
                        }
                        match resp.bytes().await {
                            Ok(bytes) => {
                                if let Some(exp) = expected_sha {
                                    let actual = compute_sha256_hex(&bytes);
                                    if !actual.eq_ignore_ascii_case(exp) {
                                        last_err = format!(
                                            "SHA-256 mismatch from {url} (expected {exp}, got {actual})"
                                        );
                                        continue;
                                    }
                                }
                                return Ok(bytes.to_vec());
                            }
                            Err(e) => {
                                last_err = format!("body read failed from {url}: {e}");
                            }
                        }
                    }
                    Err(e) => {
                        last_err = format!("request failed for {url}: {e}");
                    }
                }
            }
            Err(last_err)
        };

        // Run on a dedicated short-lived single-thread runtime inside a worker thread so we are
        // 100% immune to nested Tokio runtime panics regardless of caller context.
        std::thread::scope(|s| {
            s.spawn(|| {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| format!("tokio runtime init failed: {e}"))?;
                rt.block_on(fetch_async)
            })
            .join()
            .unwrap_or_else(|_| Err("VDD download worker thread panicked".to_owned()))
        })
    }

    fn staging_driver_dir(spec: &VddArchiveSpec, elevated: bool) -> PathBuf {
        if elevated {
            PathBuf::from(KUKU_VDD_ROOT_DIR)
                .join("driver")
                .join(spec.variant_slug)
                .join(spec.arch_slug)
        } else {
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("KuKuRemote")
                .join("vdd_staging")
                .join(spec.variant_slug)
                .join(spec.arch_slug)
        }
    }

    fn wait_for_mtt_vdd_pipe_up(max_wait_ms: u64) -> bool {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(max_wait_ms);
        loop {
            if is_mtt_vdd_pipe_reachable() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }

    fn poll_usable_mtt_display_adapters(max_iters: u8, interval_ms: u64) -> (u32, u32) {
        for idx in 0..max_iters {
            let counts = count_mtt_display_adapter_counts();
            if counts.1 > 0 {
                return counts;
            }
            if idx + 1 < max_iters {
                std::thread::sleep(std::time::Duration::from_millis(interval_ms));
            }
        }
        count_mtt_display_adapter_counts()
    }

    /// Executes zero-output recovery when `MttVDD` has 0 usable adapters exposed in
    /// `EnumDisplayDevicesW` / `EnumDisplaySettingsExW` (including zombie `att=false, enum_modes=0`
    /// outputs):
    /// 1. Unless `force_safe_xml_pnp_bounce` is set, first sends `RELOAD_DRIVER` +
    ///    `SETDISPLAYCOUNT {desired_count}` over `MTTVirtualDisplayPipe` and polls briefly.
    /// 2. If still 0 usable adapters, writes safe fallback `vdd_settings.xml` (pure 5-block
    ///    duplicate-free XML with `default` GPU on Win10 `24.12.24`, or `default` GPU +
    ///    `D3D12SwapChain=false` on Win11 `26.12.3`) and performs a PnP power-cycle
    ///    (`DICS_DISABLE` -> wait pipe stop -> `DICS_ENABLE` -> wait pipe up) before re-checking
    ///    `count_usable_mtt_display_adapters()`.
    /// 3. If still 0 usable adapters on Windows 10 (`os_build < 22_000`), records a structured
    ///    error diagnostic (`VIRTUAL_DISPLAY_WIN10_ADAPTER_INIT_FAILED`) and returns `Err`.
    fn recover_mtt_vdd_zero_output_locked(
        width: u32,
        height: u32,
        refresh_rate: u32,
        desired_count: u32,
        elevated: bool,
        force_safe_xml_pnp_bounce: bool,
        started_at: std::time::Instant,
    ) -> Result<u32, String> {
        let desired_xml_count = effective_vdd_xml_monitor_count(desired_count);
        let mut reload_ok = false;
        let mut count_ok = false;

        if !force_safe_xml_pnp_bounce && is_mtt_vdd_pipe_reachable() {
            reload_ok = send_mtt_vdd_pipe_command("RELOAD_DRIVER");
            if reload_ok {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let _ = wait_for_mtt_vdd_pipe_up(1_500);
            }
            count_ok =
                send_mtt_vdd_pipe_command(&format!("SETDISPLAYCOUNT {desired_xml_count}"));
            if count_ok {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            let (_, after_pipe_usable) = poll_usable_mtt_display_adapters(8, 150);
            if after_pipe_usable > 0 {
                let telemetry = format_vdd_env_telemetry_fields();
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "win.vdd",
                    &format!(
                        "ensure_vdd zero_output_pipe_recovered elapsed_ms={} desired_count={desired_xml_count} reload_ok={reload_ok} count_ok={count_ok} {telemetry}",
                        started_at.elapsed().as_millis(),
                    ),
                );
                return Ok(after_pipe_usable);
            }
        }

        // Still 0 usable MttVDD adapters -> write pure/safe fallback XML (`default` GPU)
        // and perform a PnP power-cycle (`DICS_DISABLE` -> wait pipe stop -> `DICS_ENABLE` -> wait pipe up).
        let mut safe_xml_written = false;
        let mut pipe_stopped = false;
        let mut pipe_restarted = false;
        let mut pnp_err: Option<String> = None;

        if elevated {
            safe_xml_written = write_safe_fallback_vdd_settings_on_disk(
                desired_xml_count,
                Some((width, height, refresh_rate)),
            );
            match disable_existing_mttvdd_device_node() {
                Ok(_) => {
                    pipe_stopped = wait_for_mtt_vdd_pipe_stopped(2_500);
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    match enable_existing_mttvdd_device_node() {
                        Ok(_) => {
                            pipe_restarted = wait_for_mtt_vdd_pipe_up(5_000);
                        }
                        Err(e) => {
                            pnp_err = Some(format!("enable_failed: {e}"));
                        }
                    }
                }
                Err(e) => {
                    pnp_err = Some(format!("disable_failed: {e}"));
                }
            }
        } else {
            // Standard-user host: bounce the WUDF node via `KuKuRemoteService` UAC bridge without
            // spawning an interactive UAC dialog.
            if let Some(res_off) =
                crate::win_service::uac_bridge_provision_vdd("", width, height, refresh_rate, 0)
            {
                if res_off.is_ok() {
                    pipe_stopped = wait_for_mtt_vdd_pipe_stopped(2_500);
                } else if let Err(e) = res_off {
                    pnp_err = Some(format!("uac_disable_failed: {e}"));
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
                if let Some(res_on) = crate::win_service::uac_bridge_provision_vdd(
                    "",
                    width,
                    height,
                    refresh_rate,
                    desired_xml_count,
                ) {
                    if res_on.is_ok() {
                        pipe_restarted = wait_for_mtt_vdd_pipe_up(5_000);
                    } else if let Err(e) = res_on {
                        pnp_err = Some(format!("uac_enable_failed: {e}"));
                    }
                }
            }
        }

        let (final_mtt_count, final_usable_count) = poll_usable_mtt_display_adapters(10, 150);
        let os_build = detect_windows_os_build();
        let variant = current_target_vdd_variant();
        let iddcx_present = is_windows_iddcx_present();
        let pipe_reachable = is_mtt_vdd_pipe_reachable();
        let xml_summary = current_vdd_xml_diag_summary();

        if final_usable_count == 0 && pipe_reachable {
            probe_and_log_mtt_vdd_pipe_diagnostics("zero_output_after_pnp_recovery");
        }

        kuku_proto::record_diag(
            if final_usable_count > 0 {
                kuku_proto::DiagLevel::Info
            } else {
                kuku_proto::DiagLevel::Warn
            },
            "win.vdd",
            &format!(
                "ensure_vdd zero_output_pnp_recovery elapsed_ms={} desired_count={desired_xml_count} force_pnp={force_safe_xml_pnp_bounce} elevated={elevated} reload_ok={reload_ok} count_ok={count_ok} safe_xml_written={safe_xml_written} pipe_stopped={pipe_stopped} pipe_restarted={pipe_restarted} pnp_err={} os_build={os_build} driver_variant={} iddcx_present={iddcx_present} pipe_reachable={pipe_reachable} mtt_adapter_count={final_mtt_count} usable_mtt_adapters={final_usable_count} xml=({xml_summary})",
                started_at.elapsed().as_millis(),
                pnp_err.as_deref().unwrap_or("none"),
                variant.slug(),
            ),
        );

        // Win11 automatic fallback (`fb_a780dd4a`): if `MttVDD 26.12.3` STILL produces 0 usable
        // adapters after minimal-XML + `d3d12=false` PnP bounce, automatically purge the `26.12.3`
        // OEM INF and install the offline-bundled `MttVDD 24.12.24` (`Win10Legacy2412` + pure
        // 5-block XML), persisting `fallback_to_2412 = true` so subsequent syncs/restarts do not
        // revert back to the broken `26.12.3` driver.
        if elevated
            && should_fallback_win11_vdd_to_2412(
                os_build,
                variant,
                final_usable_count,
                is_win11_fallback_to_2412_active(),
            )
        {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "win.vdd",
                &format!(
                    "ensure_vdd win11_2612_zero_output_falling_back_to_2412 elapsed_ms={} os_build={os_build} desired_count={desired_xml_count}",
                    started_at.elapsed().as_millis(),
                ),
            );
            WIN11_VDD_FALLBACK_TO_2412.store(true, Ordering::SeqCst);
            let mut st = load_kuku_managed_state().unwrap_or_else(|| KukuManagedVddState {
                kuku_managed: true,
                version: String::new(),
                driver_variant: String::new(),
                fallback_to_2412: true,
                arch: match detect_windows_native_driver_arch() {
                    WindowsDriverArch::X64 => "x64".to_owned(),
                    WindowsDriverArch::Arm64 => "arm64".to_owned(),
                },
                custom_modes: Vec::new(),
            });
            st.kuku_managed = true;
            st.fallback_to_2412 = true;
            save_kuku_managed_state(&st);

            let arch = detect_windows_native_driver_arch();
            let fallback_spec =
                vdd_archive_spec_for_variant(arch, VddDriverVariant::Win10Legacy2412);
            let fallback_dir = PathBuf::from(KUKU_VDD_ROOT_DIR)
                .join("driver")
                .join(fallback_spec.variant_slug)
                .join(fallback_spec.arch_slug);
            let bundled_2412 =
                bundled_vdd_archive_bytes_for_variant(arch, VddDriverVariant::Win10Legacy2412);
            match extract_vdd_driver_zip_verified(
                bundled_2412,
                Some(fallback_spec.sha256_hex),
                &fallback_dir,
            ) {
                Ok(()) => {
                    match apply_extracted_vdd_install_elevated_for_variant(
                        &fallback_dir,
                        VddDriverVariant::Win10Legacy2412,
                        width,
                        height,
                        refresh_rate,
                        desired_xml_count,
                        true,
                    ) {
                        Ok(()) => {
                            let (fb_mtt, fb_usable) = poll_usable_mtt_display_adapters(12, 150);
                            let fb_pipe = is_mtt_vdd_pipe_reachable();
                            let fb_xml = current_vdd_xml_diag_summary();
                            if fb_usable == 0 && fb_pipe {
                                probe_and_log_mtt_vdd_pipe_diagnostics(
                                    "zero_output_after_win11_2412_fallback",
                                );
                            }
                            kuku_proto::record_diag(
                                if fb_usable > 0 {
                                    kuku_proto::DiagLevel::Info
                                } else {
                                    kuku_proto::DiagLevel::Warn
                                },
                                "win.vdd",
                                &format!(
                                    "ensure_vdd win11_fallback_to_2412_done elapsed_ms={} os_build={os_build} pipe_reachable={fb_pipe} mtt_adapter_count={fb_mtt} usable_mtt_adapters={fb_usable} xml=({fb_xml})",
                                    started_at.elapsed().as_millis(),
                                ),
                            );
                            return Ok(fb_usable);
                        }
                        Err(e) => {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Error,
                                "win.vdd",
                                &format!(
                                    "ensure_vdd win11_fallback_to_2412_install_failed elapsed_ms={}: {e}",
                                    started_at.elapsed().as_millis(),
                                ),
                            );
                        }
                    }
                }
                Err(e) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Error,
                        "win.vdd",
                        &format!(
                            "ensure_vdd win11_fallback_to_2412_extract_failed elapsed_ms={}: {e}",
                            started_at.elapsed().as_millis(),
                        ),
                    );
                }
            }
        }

        if final_usable_count == 0 && is_windows_10_build(os_build) {
            let msg = format!(
                "VIRTUAL_DISPLAY_WIN10_ADAPTER_INIT_FAILED: Windows 10 build {os_build} (iddcx_present={iddcx_present}) rejected MttVDD {} (driver_variant={}) IddCx adapter initialization (pipe_reachable={pipe_reachable}, mtt_adapter_count={final_mtt_count}, usable_mtt_adapters=0, xml=({xml_summary})) after pure-XML + PnP power-cycle recovery",
                variant.release_version(),
                variant.slug(),
            );
            kuku_proto::record_diag(kuku_proto::DiagLevel::Error, "win.vdd", &msg);
            return Err(msg);
        }

        Ok(final_usable_count)
    }

    /// Bounded zero-output recovery entry point invoked by `create_virtual_display_internal` when
    /// `pass == 0` exhausts with 0 `MttVDD` display adapters despite `provisioned_mtt == true`.
    pub fn recover_windows_vdd_zero_output(
        width: u32,
        height: u32,
        refresh_rate: u32,
        desired_count: u32,
    ) -> Result<u32, String> {
        let started_at = std::time::Instant::now();
        let _guard = VDD_PROVISION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let elevated = crate::desktop_host::is_process_elevated();
        recover_mtt_vdd_zero_output_locked(
            width,
            height,
            refresh_rate,
            desired_count,
            elevated,
            true,
            started_at,
        )
    }

    /// Ensures `MttVDD` is downloaded, verified, installed, and configured for at least
    /// `desired_count` virtual displays with `(width, height, refresh_rate)` mode support.
    pub fn ensure_windows_vdd_provisioned_and_active(
        width: u32,
        height: u32,
        refresh_rate: u32,
        desired_count: u32,
    ) -> Result<(), String> {
        let started_at = std::time::Instant::now();
        let _guard = VDD_PROVISION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let elevated = crate::desktop_host::is_process_elevated();
        let arch = detect_windows_native_driver_arch();
        let target_variant = current_target_vdd_variant();
        let spec = vdd_archive_spec_for_variant(arch, target_variant);

        let managed_state = load_kuku_managed_state();
        let needs_variant_reinstall = is_mtt_vdd_wudf_registered()
            && should_force_vdd_variant_reinstall(
                target_variant,
                managed_state.as_ref().map(|s| s.driver_variant.as_str()),
                managed_state.as_ref().map(|s| s.version.as_str()),
                count_usable_mtt_display_adapters(),
            );
        if needs_variant_reinstall {
            let telemetry = format_vdd_env_telemetry_fields();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "win.vdd",
                &format!(
                    "ensure_vdd win10_variant_downgrade_required elapsed_ms={} desired_count={desired_count} recorded_version={} recorded_variant={} {telemetry}",
                    started_at.elapsed().as_millis(),
                    managed_state
                        .as_ref()
                        .map(|s| s.version.as_str())
                        .unwrap_or("none"),
                    managed_state
                        .as_ref()
                        .map(|s| s.driver_variant.as_str())
                        .unwrap_or("none"),
                ),
            );
        }

        if !needs_variant_reinstall {
            if desired_count == 0 {
                if is_mtt_vdd_wudf_registered() {
                    if is_mtt_vdd_pipe_reachable() && is_kuku_managed_mtt_vdd() {
                        let _ = disable_mtt_vdd_driver();
                    }
                    return Ok(());
                }
            } else {
                // Fast path: `MttVDD` named pipe is already live!
                if is_mtt_vdd_pipe_reachable() {
                    let (mtt_adapter_count, usable_mtt_adapters) =
                        count_mtt_display_adapter_counts();
                    if !elevated
                        && usable_mtt_adapters > 0
                        && let Some(Ok(())) = crate::win_service::uac_bridge_provision_vdd(
                            "",
                            width,
                            height,
                            refresh_rate,
                            desired_count,
                        )
                    {
                        let telemetry = format_vdd_env_telemetry_fields();
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Info,
                            "win.vdd",
                            &format!(
                                "ensure_vdd fast_path_pipe uac_bridge_ok elapsed_ms={} desired_count={desired_count} {telemetry}",
                                started_at.elapsed().as_millis(),
                            ),
                        );
                        return Ok(());
                    }
                    let sync = if elevated {
                        sync_mtt_vdd_settings_on_disk(
                            desired_count,
                            Some((width, height, refresh_rate)),
                            true,
                        )
                    } else {
                        let desired_xml_count = effective_vdd_xml_monitor_count(desired_count);
                        let existing_raw = read_active_vdd_settings_xml_raw();
                        let existing_count =
                            existing_raw.as_deref().and_then(parse_vdd_xml_monitor_count);
                        let legacy_incompatible = target_variant == VddDriverVariant::Win10Legacy2412
                            && existing_raw
                                .as_deref()
                                .is_some_and(is_win10_legacy_2412_vdd_xml_incompatible);
                        MttVddXmlSyncOutcome {
                            xml_changed: legacy_incompatible,
                            count_changed: existing_count != Some(desired_xml_count),
                        }
                    };
                    match decide_mtt_vdd_fast_path_action(
                        mtt_adapter_count,
                        usable_mtt_adapters,
                        sync.xml_changed,
                        sync.count_changed,
                    ) {
                        MttVddFastPathAction::RecoverZeroOutput => {
                            let telemetry_before = format_vdd_env_telemetry_fields();
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "win.vdd",
                                &format!(
                                    "ensure_vdd fast_path_pipe_zero_output_detected elapsed_ms={} desired_count={desired_count} xml_changed={} count_changed={} {telemetry_before}",
                                    started_at.elapsed().as_millis(),
                                    sync.xml_changed,
                                    sync.count_changed,
                                ),
                            );
                            let _ = recover_mtt_vdd_zero_output_locked(
                                width,
                                height,
                                refresh_rate,
                                desired_count,
                                elevated,
                                false,
                                started_at,
                            )?;
                            return Ok(());
                        }
                        action => {
                            // Skip BOTH commands when nothing changed on disk and >= 1 MttVDD adapter
                            // exists; send at most ONE command (never `RELOAD_DRIVER` + `SETDISPLAYCOUNT`
                            // back-to-back) because `MttVDD.dll` unconditionally restarts the
                            // virtual adapter on either command.
                            let (reload_ok, count_ok, cmd_sent) = match action {
                                MttVddFastPathAction::NoOp => (true, true, "none"),
                                MttVddFastPathAction::ReloadDriver => {
                                    let ok = send_mtt_vdd_pipe_command("RELOAD_DRIVER");
                                    if ok {
                                        std::thread::sleep(std::time::Duration::from_millis(250));
                                        for _ in 0..10u8 {
                                            if is_mtt_vdd_pipe_reachable() {
                                                break;
                                            }
                                            std::thread::sleep(std::time::Duration::from_millis(120));
                                        }
                                    }
                                    (ok, true, "RELOAD_DRIVER")
                                }
                                MttVddFastPathAction::SetDisplayCount => {
                                    let ok = send_mtt_vdd_pipe_command(&format!(
                                        "SETDISPLAYCOUNT {desired_count}"
                                    ));
                                    if ok {
                                        std::thread::sleep(std::time::Duration::from_millis(200));
                                    }
                                    (true, ok, "SETDISPLAYCOUNT")
                                }
                                MttVddFastPathAction::RecoverZeroOutput => unreachable!(),
                            };
                            let telemetry = format_vdd_env_telemetry_fields();
                            kuku_proto::record_diag(
                                if reload_ok && count_ok {
                                    kuku_proto::DiagLevel::Info
                                } else {
                                    kuku_proto::DiagLevel::Warn
                                },
                                "win.vdd",
                                &format!(
                                    "ensure_vdd fast_path_pipe elapsed_ms={} desired_count={} xml_changed={} count_changed={} cmd={cmd_sent} reload_ok={} count_ok={} {telemetry}",
                                    started_at.elapsed().as_millis(),
                                    desired_count,
                                    sync.xml_changed,
                                    sync.count_changed,
                                    reload_ok,
                                    count_ok
                                ),
                            );
                            return Ok(());
                        }
                    }
                }

                // Second fast path: `MttVDD` UMDF driver is registered in WUDF, just disabled in PnP!
                if is_mtt_vdd_wudf_registered() {
                    if elevated {
                        let sync = sync_mtt_vdd_settings_on_disk(
                            desired_count,
                            Some((width, height, refresh_rate)),
                            true,
                        );
                        if let Ok(true) = enable_existing_mttvdd_device_node() {
                            let pipe_wait_deadline =
                                std::time::Instant::now() + std::time::Duration::from_secs(8);
                            while std::time::Instant::now() < pipe_wait_deadline {
                                if is_mtt_vdd_pipe_reachable() {
                                    // Enabling the WUDF device node loads the freshly written
                                    // `vdd_settings.xml` directly from disk; sending
                                    // `SETDISPLAYCOUNT` here would trigger a redundant second
                                    // adapter restart in `MttVDD.dll`.
                                    let count_skipped = true;
                                    let count_ok = true;
                                    let telemetry = format_vdd_env_telemetry_fields();
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Info,
                                        "win.vdd",
                                        &format!(
                                            "ensure_vdd fast_path_wudf_enabled elapsed_ms={} desired_count={} xml_changed={} count_changed={} reload_skipped=true count_skipped={} count_ok={} {telemetry}",
                                            started_at.elapsed().as_millis(),
                                            desired_count,
                                            sync.xml_changed,
                                            sync.count_changed,
                                            count_skipped,
                                            count_ok
                                        ),
                                    );
                                    return Ok(());
                                }
                                std::thread::sleep(std::time::Duration::from_millis(150));
                            }
                            let telemetry = format_vdd_env_telemetry_fields();
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "win.vdd",
                                &format!(
                                    "ensure_vdd fast_path_wudf_pipe_timeout elapsed_ms={} desired_count={} xml_changed={} count_changed={} {telemetry}",
                                    started_at.elapsed().as_millis(),
                                    desired_count,
                                    sync.xml_changed,
                                    sync.count_changed
                                ),
                            );
                            return Err(
                                "VIRTUAL_DISPLAY_PIPE_TIMEOUT: Root\\MttVDD is enabled in WUDF but MTTVirtualDisplayPipe did not become reachable within 8s"
                                    .to_owned(),
                            );
                        }
                    } else if let Some(Ok(())) = crate::win_service::uac_bridge_provision_vdd(
                        "",
                        width,
                        height,
                        refresh_rate,
                        desired_count,
                    ) && is_mtt_vdd_pipe_reachable()
                    {
                        let telemetry = format_vdd_env_telemetry_fields();
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Info,
                            "win.vdd",
                            &format!(
                                "ensure_vdd fast_path_wudf_uac_bridge elapsed_ms={} desired_count={} {telemetry}",
                                started_at.elapsed().as_millis(),
                                desired_count
                            ),
                        );
                        return Ok(());
                    }
                }
            }
        }

        // Full auto-pull & silent install (or Win10 variant downgrade) path:
        let stage_dir = staging_driver_dir(&spec, elevated);
        let perm_dir = PathBuf::from(KUKU_VDD_ROOT_DIR)
            .join("driver")
            .join(spec.variant_slug)
            .join(spec.arch_slug);

        let has_complete_vdd_files = |dir: &Path| {
            find_vdd_file_case_insensitive(dir, "MttVDD.inf").is_some()
                && find_vdd_file_case_insensitive(dir, "MttVDD.cat").is_some()
                && find_vdd_file_case_insensitive(dir, "MttVDD.dll").is_some()
        };

        let cached_dir = if has_complete_vdd_files(&perm_dir) {
            Some(perm_dir)
        } else if has_complete_vdd_files(&stage_dir) {
            Some(stage_dir.clone())
        } else {
            None
        };

        let extracted_dir = if let Some(dir) = cached_dir {
            dir
        } else {
            let has_custom_url = std::env::var("KUKU_VDD_DRIVER_ZIP_URL")
                .ok()
                .is_some_and(|v| !v.trim().is_empty());
            if !has_custom_url {
                // Offline-first path: extract directly from the SHA-256-verified archive bundled
                // inside `kuku-remote-app.exe` (0 internet dependency on air-gapped/headless hosts).
                let bundled = bundled_vdd_archive_bytes_for_variant(arch, target_variant);
                if extract_vdd_driver_zip_verified(bundled, Some(spec.sha256_hex), &stage_dir)
                    .is_ok()
                {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "video.virtual_display",
                        &format!(
                            "extracted offline-bundled Windows Virtual-Display-Driver ({} {} driver_variant={})",
                            spec.version, spec.arch_slug, spec.variant_slug
                        ),
                    );
                    stage_dir
                } else {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "video.virtual_display",
                        &format!(
                            "auto-downloading signed Windows Virtual-Display-Driver ({} {} driver_variant={})",
                            spec.version, spec.arch_slug, spec.variant_slug
                        ),
                    );
                    let zip_bytes = download_verified_vdd_archive(&spec).map_err(|e| {
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Error,
                            "win.vdd",
                            &format!(
                                "ensure_vdd full_install_fetch_failed driver_variant={} elapsed_ms={}: {e}",
                                spec.variant_slug,
                                started_at.elapsed().as_millis()
                            ),
                        );
                        format!("VIRTUAL_DISPLAY_AUTO_FETCH_FAILED: {e}")
                    })?;
                    extract_vdd_driver_zip_verified(&zip_bytes, Some(spec.sha256_hex), &stage_dir)
                        .map_err(|e| {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Error,
                                "win.vdd",
                                &format!(
                                    "ensure_vdd full_install_extract_failed driver_variant={} elapsed_ms={}: {e}",
                                    spec.variant_slug,
                                    started_at.elapsed().as_millis()
                                ),
                            );
                            format!("VIRTUAL_DISPLAY_AUTO_INSTALL_FAILED: {e}")
                        })?;
                    stage_dir
                }
            } else {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "video.virtual_display",
                    &format!(
                        "auto-downloading custom Windows Virtual-Display-Driver ({} {} driver_variant={})",
                        spec.version, spec.arch_slug, spec.variant_slug
                    ),
                );
                let zip_bytes = download_verified_vdd_archive(&spec).map_err(|e| {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Error,
                        "win.vdd",
                        &format!(
                            "ensure_vdd custom_fetch_failed driver_variant={} elapsed_ms={}: {e}",
                            spec.variant_slug,
                            started_at.elapsed().as_millis()
                        ),
                    );
                    format!("VIRTUAL_DISPLAY_AUTO_FETCH_FAILED: {e}")
                })?;
                extract_vdd_driver_zip_verified(&zip_bytes, None, &stage_dir).map_err(|e| {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Error,
                        "win.vdd",
                        &format!(
                            "ensure_vdd custom_extract_failed driver_variant={} elapsed_ms={}: {e}",
                            spec.variant_slug,
                            started_at.elapsed().as_millis()
                        ),
                    );
                    format!("VIRTUAL_DISPLAY_AUTO_INSTALL_FAILED: {e}")
                })?;
                stage_dir
            }
        };

        if elevated {
            let res = apply_extracted_vdd_install_elevated(
                &extracted_dir,
                width,
                height,
                refresh_rate,
                desired_count,
            );
            match res {
                Ok(()) => {
                    let telemetry = format_vdd_env_telemetry_fields();
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "win.vdd",
                        &format!(
                            "ensure_vdd full_install_elevated_ok elapsed_ms={} desired_count={} {telemetry}",
                            started_at.elapsed().as_millis(),
                            desired_count
                        ),
                    );
                    return Ok(());
                }
                Err(e) => {
                    let telemetry = format_vdd_env_telemetry_fields();
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Error,
                        "win.vdd",
                        &format!(
                            "ensure_vdd full_install_elevated_failed elapsed_ms={} {telemetry}: {e}",
                            started_at.elapsed().as_millis()
                        ),
                    );
                    return Err(format!("VIRTUAL_DISPLAY_AUTO_INSTALL_FAILED: {e}"));
                }
            }
        }

        // Non-elevated host fallback #1: delegate silently to `KuKuRemoteService` SYSTEM worker (0 UAC prompt).
        let dir_str = extracted_dir.to_string_lossy().into_owned();
        if let Some(res) = crate::win_service::uac_bridge_provision_vdd(
            &dir_str,
            width,
            height,
            refresh_rate,
            desired_count,
        ) {
            return match res {
                Ok(()) => {
                    let telemetry = format_vdd_env_telemetry_fields();
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "win.vdd",
                        &format!(
                            "ensure_vdd full_install_uac_bridge_ok elapsed_ms={} desired_count={} {telemetry}",
                            started_at.elapsed().as_millis(),
                            desired_count
                        ),
                    );
                    Ok(())
                }
                Err(e) => {
                    let telemetry = format_vdd_env_telemetry_fields();
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Error,
                        "win.vdd",
                        &format!(
                            "ensure_vdd full_install_uac_bridge_failed elapsed_ms={} {telemetry}: {e}",
                            started_at.elapsed().as_millis()
                        ),
                    );
                    Err(format!("VIRTUAL_DISPLAY_AUTO_INSTALL_FAILED: {e}"))
                }
            };
        }

        // Non-elevated host fallback #2: single elevated helper invocation (`--provision-windows-vdd`).
        let exe_raw =
            std::env::current_exe().map_err(|e| format!("unable to locate executable: {e}"))?;
        let exe_resolved = std::fs::canonicalize(&exe_raw).unwrap_or(exe_raw);
        let exe = crate::autostart::normalize_windows_exe_path(&exe_resolved.to_string_lossy());
        let args = format!(
            "--provision-windows-vdd \"{}\" {width} {height} {refresh_rate} {desired_count}",
            dir_str.trim_end_matches('\\')
        );
        if let Err(err) = crate::ota_updater::run_elevated_windows_helper_and_wait_with_timeout(
            Path::new(&exe),
            &args,
            30_000,
        ) {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Error,
                "win.vdd",
                &format!(
                    "ensure_vdd full_install_uac_helper_failed elapsed_ms={}: {err}",
                    started_at.elapsed().as_millis()
                ),
            );
            return Err(format!("VIRTUAL_DISPLAY_AUTO_INSTALL_FAILED: {err}"));
        }
        let telemetry = format_vdd_env_telemetry_fields();
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "win.vdd",
            &format!(
                "ensure_vdd full_install_uac_helper_ok elapsed_ms={} desired_count={} {telemetry}",
                started_at.elapsed().as_millis(),
                desired_count
            ),
        );
        Ok(())
    }

    /// CLI entry point for `--provision-windows-vdd <dir> <w> <h> <hz> <count>` (or empty `<dir>`
    /// when syncing settings/re-enabling or disabling an already-installed `Root\MttVDD` node).
    pub fn handle_elevated_vdd_cli_provision(
        extracted_dir_raw: &str,
        width: u32,
        height: u32,
        refresh_rate: u32,
        desired_count: u32,
    ) -> Result<(), String> {
        let trimmed = extracted_dir_raw.trim();
        if trimmed.is_empty() {
            if desired_count == 0 {
                let _ = sync_mtt_vdd_settings_on_disk(
                    1,
                    Some((width, height, refresh_rate)),
                    false,
                );
                let found = disable_existing_mttvdd_device_node()?;
                let stopped = wait_for_mtt_vdd_pipe_stopped(2_500);
                kuku_proto::record_diag(
                    if stopped {
                        kuku_proto::DiagLevel::Info
                    } else {
                        kuku_proto::DiagLevel::Warn
                    },
                    "win.vdd",
                    &format!(
                        "elevated_vdd_cli disable_node found={found} pipe_stopped={stopped}"
                    ),
                );
                return Ok(());
            }
            let sync = sync_mtt_vdd_settings_on_disk(
                desired_count,
                Some((width, height, refresh_rate)),
                false,
            );
            let pipe_was_reachable = is_mtt_vdd_pipe_reachable();
            if !pipe_was_reachable {
                let _ = enable_existing_mttvdd_device_node();
            }
            let pipe_deadline =
                std::time::Instant::now() + std::time::Duration::from_secs(8);
            while std::time::Instant::now() < pipe_deadline {
                if is_mtt_vdd_pipe_reachable() {
                    if pipe_was_reachable {
                        if sync.xml_changed || count_usable_mtt_display_adapters() == 0 {
                            let _ = send_mtt_vdd_pipe_command("RELOAD_DRIVER");
                        } else if sync.count_changed {
                            let _ = send_mtt_vdd_pipe_command(&format!(
                                "SETDISPLAYCOUNT {desired_count}"
                            ));
                        }
                    }
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            return Err("VIRTUAL_DISPLAY_PIPE_TIMEOUT: MttVDD pipe did not become reachable within 8s".into());
        }
        apply_extracted_vdd_install_elevated(
            Path::new(trimmed),
            width,
            height,
            refresh_rate,
            desired_count,
        )
    }

    /// Safe SYSTEM-service VDD provision path for verified non-elevated `Program Files` callers:
    /// ignores any caller-supplied user-writable directory and extracts strictly from the
    /// pinned-SHA-256 OS-matched archive embedded inside the trusted service binary itself.
    pub fn handle_service_bundled_vdd_provision(
        width: u32,
        height: u32,
        refresh_rate: u32,
        desired_count: u32,
    ) -> Result<(), String> {
        let arch = detect_windows_native_driver_arch();
        let variant = current_target_vdd_variant();
        let spec = vdd_archive_spec_for_variant(arch, variant);
        let stage_dir = PathBuf::from(KUKU_VDD_ROOT_DIR)
            .join("service_stage")
            .join(spec.variant_slug)
            .join(spec.arch_slug);
        let bundled = bundled_vdd_archive_bytes_for_variant(arch, variant);
        extract_vdd_driver_zip_verified(bundled, Some(spec.sha256_hex), &stage_dir)?;
        apply_extracted_vdd_install_elevated(&stage_dir, width, height, refresh_rate, desired_count)
    }

    /// Disables KuKu-managed `Root\MttVDD` (`DICS_DISABLE`) so `MttVDD.dll` unloads with 0 ghost
    /// monitors without triggering a UAC prompt during unattended disconnect.
    pub fn disable_mtt_vdd_driver() -> bool {
        if !is_kuku_managed_mtt_vdd() {
            return false;
        }
        if !is_mtt_vdd_pipe_reachable() && !is_mtt_vdd_wudf_registered() {
            return true;
        }
        if crate::desktop_host::is_process_elevated() {
            let _ = sync_mtt_vdd_settings_on_disk(1, None, false);
            match disable_existing_mttvdd_device_node() {
                Ok(true) => {
                    let stopped = wait_for_mtt_vdd_pipe_stopped(2_500);
                    return stopped || !is_mtt_vdd_pipe_reachable();
                }
                Ok(false) => return !is_mtt_vdd_pipe_reachable(),
                Err(e) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "win.vdd",
                        &format!("disable_mtt_vdd_driver elevated disable failed: {e}"),
                    );
                    return false;
                }
            }
        }
        if let Some(res) = crate::win_service::uac_bridge_provision_vdd("", 1920, 1080, 60, 0) {
            match res {
                Ok(()) => {
                    let stopped = wait_for_mtt_vdd_pipe_stopped(2_500);
                    return stopped || !is_mtt_vdd_pipe_reachable();
                }
                Err(e) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "win.vdd",
                        &format!("disable_mtt_vdd_driver uac_bridge failed: {e}"),
                    );
                    return false;
                }
            }
        }
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "win.vdd",
            "disable_mtt_vdd_driver skipped PnP DICS_DISABLE (host non-elevated and UAC bridge unavailable); falling back to ChangeDisplaySettingsExW",
        );
        false
    }

    pub fn set_mtt_vdd_display_count(desired_count: u32) -> bool {
        if should_disable_mtt_vdd_for_count(desired_count, is_kuku_managed_mtt_vdd()) {
            return disable_mtt_vdd_driver();
        }
        if desired_count == 0 {
            return false;
        }
        if is_kuku_managed_mtt_vdd() {
            if crate::desktop_host::is_process_elevated() {
                let _ = sync_mtt_vdd_settings_on_disk(desired_count, None, false);
            } else if let Some(Ok(())) =
                crate::win_service::uac_bridge_provision_vdd("", 1920, 1080, 60, desired_count)
            {
                return true;
            }
        }
        if is_mtt_vdd_pipe_reachable() {
            return send_mtt_vdd_pipe_command(&format!("SETDISPLAYCOUNT {desired_count}"));
        }
        false
    }
}

#[cfg(target_os = "windows")]
pub use imp::{
    WindowsVddEnvProbe, count_mtt_display_adapters, count_usable_mtt_display_adapters,
    current_vdd_xml_diag_summary, detect_preferred_windows_gpu_friendly_name,
    disable_mtt_vdd_driver, ensure_windows_vdd_provisioned_and_active,
    format_vdd_env_telemetry_fields, handle_elevated_vdd_cli_provision,
    handle_service_bundled_vdd_provision, is_kuku_managed_mtt_vdd, is_mtt_vdd_pipe_reachable,
    is_mtt_vdd_wudf_registered, probe_windows_vdd_environment, read_headless_vdd_flag,
    recover_windows_vdd_zero_output, set_mtt_vdd_display_count, write_headless_vdd_flag,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn build_minimal_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::<u8>::new();
        let mut cd = Vec::<u8>::new();

        for &(name, data, deflate) in entries {
            let loc_off = out.len() as u32;
            let crc = crc32_ieee(data);
            let (method, comp): (u16, Vec<u8>) = if deflate {
                let mut enc =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(data).unwrap();
                (8, enc.finish().unwrap())
            } else {
                (0, data.to_vec())
            };
            let nb = name.as_bytes();

            // Local file header
            out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(&comp);

            // Central directory header
            cd.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&loc_off.to_le_bytes());
            cd.extend_from_slice(nb);
        }

        let cd_off = out.len() as u32;
        let cd_sz = cd.len() as u32;
        out.extend_from_slice(&cd);

        // EOCD
        out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_sz.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn encode_mtt_pipe_command_matches_utf16le_wchar_wire_contract() {
        let bytes = encode_mtt_pipe_command_utf16le("SETDISPLAYCOUNT 1");
        assert_eq!(bytes.len(), (17 + 1) * 2);
        assert_eq!(&bytes[..6], &[b'S', 0, b'E', 0, b'T', 0]);
        assert_eq!(&bytes[bytes.len() - 4..], &[b'1', 0, 0, 0]);
    }

    #[test]
    fn render_and_inject_vdd_settings_xml_includes_custom_tablet_modes() {
        let xml = render_vdd_settings_xml(
            1,
            &[(2360, 1640, 120)],
            Some("NVIDIA GeForce RTX 4070 & Ti"),
        );
        assert!(xml.contains("<count>1</count>"));
        assert!(xml.contains("<friendlyname>NVIDIA GeForce RTX 4070 &amp; Ti</friendlyname>"));
        assert!(xml.contains("<D3D12SwapChain>true</D3D12SwapChain>"));
        assert!(xml.contains("<width>2360</width>"));
        assert!(xml.contains("<height>1640</height>"));
        assert!(xml.contains("<g_refresh_rate>120</g_refresh_rate>"));
        // Zero duplicate 60Hz modes between <resolution> and <g_refresh_rate> (`fb_a780dd4a`)
        assert!(!xml.contains("<g_refresh_rate>60</g_refresh_rate>"));
        let expanded = expand_mtt_vdd_2412_modes(&xml);
        let unique: std::collections::HashSet<_> = expanded.iter().copied().collect();
        assert_eq!(
            unique.len(),
            expanded.len(),
            "Win11 26.12.3 XML must have 0 duplicate Cartesian modes"
        );
        assert!(expanded.contains(&(2360, 1640, 60)));
        assert!(expanded.contains(&(2360, 1640, 120)));
        assert!(expanded.len() <= 64, "Win11 26.12.3 XML should stay compact, got {} modes", expanded.len());
        // Must include all 4 official 26.12.3 sections
        for section in [
            "<edid_integration>",
            "<hdr_advanced>",
            "<auto_resolutions>",
            "<color_advanced>",
        ] {
            assert!(xml.contains(section), "missing official 26.12.3 section {section}");
        }
        for (w, h) in [
            (1920, 1080),
            (1920, 1200),
            (2048, 1280),
            (2160, 1440),
            (2560, 1440),
            (2880, 1800),
            (3840, 2160),
        ] {
            assert!(
                xml.contains(&format!("<width>{w}</width>\n            <height>{h}</height>")),
                "missing default VDD preset {w}x{h}"
            );
        }

        assert!(!should_enable_d3d12_swapchain_for_build(17_763));
        assert!(!should_enable_d3d12_swapchain_for_build(19_041));
        assert!(!should_enable_d3d12_swapchain_for_build(19_044));
        assert!(!should_enable_d3d12_swapchain_for_build(19_045));
        assert!(should_enable_d3d12_swapchain_for_build(22_000));
        assert!(should_enable_d3d12_swapchain_for_build(22_631));
        assert!(should_enable_d3d12_swapchain_for_build(26_100));
        assert!(should_enable_d3d12_swapchain_for_build(0));
        let legacy_xml = render_vdd_settings_xml_with_swapchain(
            1,
            &[],
            None,
            should_enable_d3d12_swapchain_for_build(19_044),
        );
        assert!(legacy_xml.contains("<friendlyname>default</friendlyname>"));
        assert!(legacy_xml.contains("<D3D12SwapChain>false</D3D12SwapChain>"));
        assert!(legacy_xml.contains("<options>"));
        assert!(!legacy_xml.contains("<g_refresh_rate>60</g_refresh_rate>"));
        let safe_expanded = expand_mtt_vdd_2412_modes(&legacy_xml);
        assert!(safe_expanded.len() <= 20, "safe fallback XML should stay minimal, got {} modes", safe_expanded.len());

        // Duplicate mode injection (custom or built-in preset like 2160x1440) should be a no-op (`None`)
        assert!(inject_custom_mode_into_existing_vdd_xml(&xml, 2360, 1640, 120).is_none());
        assert!(inject_custom_mode_into_existing_vdd_xml(&xml, 2160, 1440, 90).is_none());

        // New custom mode injection preserves XML and inserts before `</resolutions>`
        let updated = inject_custom_mode_into_existing_vdd_xml(&xml, 2480, 2200, 90).unwrap();
        assert!(updated.contains("<width>2480</width>"));
        assert!(updated.contains("<height>2200</height>"));
    }

    #[test]
    fn fb_a780dd4a_win11_fallback_to_2412_and_pipe_response_decoding() {
        // Win11 + 26.12.3 + 0 usable adapters + not yet fallen back -> trigger fallback
        assert!(should_fallback_win11_vdd_to_2412(
            26_100,
            VddDriverVariant::Win11IddCx111,
            0,
            false
        ));
        // Already has usable adapters -> do NOT fall back
        assert!(!should_fallback_win11_vdd_to_2412(
            26_100,
            VddDriverVariant::Win11IddCx111,
            1,
            false
        ));
        // Already fell back once -> do NOT loop
        assert!(!should_fallback_win11_vdd_to_2412(
            26_100,
            VddDriverVariant::Win11IddCx111,
            0,
            true
        ));
        // Already running 24.12.24 -> do NOT trigger Win11 26.12.3 fallback
        assert!(!should_fallback_win11_vdd_to_2412(
            26_100,
            VddDriverVariant::Win10Legacy2412,
            0,
            false
        ));
        // Win10 -> handled by Win10 path, not Win11 fallback
        assert!(!should_fallback_win11_vdd_to_2412(
            19_045,
            VddDriverVariant::Win11IddCx111,
            0,
            false
        ));

        // Persisted fallback flag keeps Win11 pinned on Win10Legacy2412 (never reverts to 26.12.3)
        assert_eq!(
            effective_vdd_driver_variant(26_100, false),
            VddDriverVariant::Win11IddCx111
        );
        assert_eq!(
            effective_vdd_driver_variant(26_100, true),
            VddDriverVariant::Win10Legacy2412
        );
        assert!(!should_force_vdd_variant_reinstall(
            effective_vdd_driver_variant(26_100, true),
            Some("win10_24.12.24"),
            Some("24.12.24"),
            1,
        ));

        // Pipe response decoder handles UTF-16LE and UTF-8 cleanly
        let utf16 = encode_mtt_pipe_command_utf16le("NVIDIA GeForce RTX 4070\r\n");
        assert_eq!(decode_mtt_pipe_response(&utf16), "NVIDIA GeForce RTX 4070");
        assert_eq!(
            decode_mtt_pipe_response(b"IddCx 1.11 D3D12=true\0\0"),
            "IddCx 1.11 D3D12=true"
        );
        assert_eq!(decode_mtt_pipe_response(&[]), "");
    }

    #[test]
    fn select_preferred_gpu_prefers_primary_dwm_or_default_and_skips_warp_and_virtual() {
        // Dual-GPU laptop without output topology: returns "default" instead of blindly pinning dGPU
        let dual = vec![
            (0x8086, 0x46A6, 128 * 1024 * 1024, 0, "Intel(R) Iris(R) Xe Graphics".into()),
            (0x10DE, 0x2782, 12 * 1024 * 1024 * 1024, 0, "NVIDIA GeForce RTX 4070 Ti".into()),
            (0x1414, 0x008C, 0, 2, "Microsoft Basic Render Driver".into()),
            (0x0000, 0x0000, 0, 0, "Virtual Display Driver".into()),
        ];
        assert_eq!(
            select_preferred_gpu_friendly_name_from_candidates(&dual),
            "default"
        );

        // Dual-GPU laptop where Intel iGPU owns the active primary DWM output: binds to Intel iGPU
        let dual_igpu_primary = vec![
            (0x8086, 0x46A6, 128 * 1024 * 1024, 0, true, true, "Intel(R) Iris(R) Xe Graphics".into()),
            (0x10DE, 0x2782, 12 * 1024 * 1024 * 1024, 0, false, false, "NVIDIA GeForce RTX 4070 Ti".into()),
            (0x1414, 0x008C, 0, 2, false, false, "Microsoft Basic Render Driver".into()),
        ];
        assert_eq!(
            select_preferred_gpu_for_dwm_candidates(&dual_igpu_primary),
            "Intel(R) Iris(R) Xe Graphics"
        );

        // Single physical GPU: binds directly to that GPU
        let single = vec![
            (0x10DE, 0x2782, 12 * 1024 * 1024 * 1024, 0, "NVIDIA GeForce RTX 4070 Ti".into()),
            (0x1414, 0x008C, 0, 2, "Microsoft Basic Render Driver".into()),
        ];
        assert_eq!(
            select_preferred_gpu_friendly_name_from_candidates(&single),
            "NVIDIA GeForce RTX 4070 Ti"
        );

        // GPU-less Windows Server / VM: only Basic Render Driver -> falls back to "default"
        let headless_vm = vec![
            (0x1414, 0x008C, 0, 2, "Microsoft Basic Render Driver".into()),
            (0x1414, 0x0001, 0, 0, "Microsoft Basic Display Adapter".into()),
        ];
        assert_eq!(
            select_preferred_gpu_friendly_name_from_candidates(&headless_vm),
            "default"
        );
    }

    #[test]
    fn bundled_vdd_archives_match_pinned_sha256_and_extract_cleanly() {
        for variant in [
            VddDriverVariant::Win10Legacy2412,
            VddDriverVariant::Win11IddCx111,
        ] {
            for arch in [WindowsDriverArch::X64, WindowsDriverArch::Arm64] {
                let spec = vdd_archive_spec_for_variant(arch, variant);
                let bytes = bundled_vdd_archive_bytes_for_variant(arch, variant);
                let dir = std::env::temp_dir().join(format!(
                    "kuku-bundled-vdd-{}-{}-{}",
                    spec.variant_slug,
                    spec.arch_slug,
                    uuid::Uuid::new_v4()
                ));
                extract_vdd_driver_zip_verified(bytes, Some(spec.sha256_hex), &dir)
                    .expect("bundled MttVDD archive must pass SHA-256 and ZIP extraction");
                assert!(dir.join("MttVDD.inf").is_file());
                assert!(dir.join("MttVDD.cat").is_file());
                assert!(dir.join("MttVDD.dll").is_file());
                assert!(find_vdd_file_case_insensitive(&dir, "mttvdd.cat").is_some());
                assert!(find_vdd_file_case_insensitive(&dir, "MttVDD.inf").is_some());
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }

    #[test]
    fn win10_dual_driver_variant_selection_downgrade_and_case_insensitive_lookup() {
        // Variant selection across Win10 / Win11 / unknown builds
        for b in [17_763, 19_041, 19_044, 19_045] {
            assert_eq!(
                select_vdd_driver_variant_for_build(b),
                VddDriverVariant::Win10Legacy2412
            );
            assert!(!should_enable_d3d12_swapchain_for_build(b));
        }
        for b in [0, 22_000, 22_631, 26_100] {
            assert_eq!(
                select_vdd_driver_variant_for_build(b),
                VddDriverVariant::Win11IddCx111
            );
            assert!(should_enable_d3d12_swapchain_for_build(b));
        }
        assert_eq!(VddDriverVariant::Win10Legacy2412.slug(), "win10_24.12.24");
        assert_eq!(VddDriverVariant::Win11IddCx111.slug(), "win11_26.12.3");

        // Downgrade decision logic on Win10 vs Win11
        assert!(should_force_vdd_variant_reinstall(
            VddDriverVariant::Win10Legacy2412,
            Some(""),
            Some("26.12.3"),
            0,
        ));
        assert!(should_force_vdd_variant_reinstall(
            VddDriverVariant::Win10Legacy2412,
            Some("win11_26.12.3"),
            Some("26.12.3"),
            1,
        ));
        assert!(should_force_vdd_variant_reinstall(
            VddDriverVariant::Win10Legacy2412,
            None,
            None,
            0,
        ));
        // Working external MttVDD on Win10 must not be clobbered
        assert!(!should_force_vdd_variant_reinstall(
            VddDriverVariant::Win10Legacy2412,
            None,
            None,
            1,
        ));
        // Already downgraded to Win10 24.12.24 -> no infinite loop even if 0 adapters
        assert!(!should_force_vdd_variant_reinstall(
            VddDriverVariant::Win10Legacy2412,
            Some("win10_24.12.24"),
            Some("24.12.24"),
            0,
        ));
        // Never force downgrade on Win11
        assert!(!should_force_vdd_variant_reinstall(
            VddDriverVariant::Win11IddCx111,
            Some(""),
            Some("26.12.3"),
            0,
        ));

        // Locale-independent pnputil parser (English + Chinese Windows output)
        let pnputil_mixed = "\
Microsoft PnP Utility\r\n\
\r\n\
Published Name:     oem12.inf\r\n\
Original Name:      mttvdd.inf\r\n\
Provider Name:      Virtual Drivers\r\n\
Class Name:         Display\r\n\
Driver Version:     12/03/2026 26.12.3.103\r\n\
\r\n\
发布名称:           oem19.inf\r\n\
原始名称:           MttVDD.inf\r\n\
提供程序名称:       Virtual Drivers\r\n\
类名:               Display\r\n\
驱动程序版本:       12/24/2024 11.30.4.434\r\n\
\r\n\
发布名称:           oem23.inf\r\n\
原始名称:           mttvdd.inf\r\n\
驱动程序版本:       01/05/2026 26.1.0.5\r\n\
\r\n\
Published Name:     oem7.inf\r\n\
Original Name:      nv_dispi.inf\r\n\
Driver Version:     11/01/2025 32.0.15.6603\r\n";
        assert_eq!(
            parse_incompatible_mttvdd_oem_infs_from_pnputil_output(pnputil_mixed),
            vec!["oem12.inf".to_owned(), "oem23.inf".to_owned()]
        );

        // Case-insensitive lookup for lowercase `mttvdd.cat` on disk
        let dir = std::env::temp_dir().join(format!(
            "kuku-vdd-case-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mttvdd.cat"), b"cat").unwrap();
        std::fs::write(dir.join("MttVDD.inf"), b"inf").unwrap();
        let found_cat = find_vdd_file_case_insensitive(&dir, "MttVDD.cat")
            .expect("must find lowercase mttvdd.cat");
        assert_eq!(
            found_cat.file_name().and_then(|n| n.to_str()).unwrap().to_ascii_lowercase(),
            "mttvdd.cat"
        );
        assert!(find_vdd_file_case_insensitive(&dir, "MttVDD.inf").is_some());
        assert!(find_vdd_file_case_insensitive(&dir, "MttVDD.dll").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_vdd_driver_zip_verifies_sha256_crc_and_ignores_unexpected_entries() {
        let zip_bytes = build_minimal_zip(&[
            ("nested/mttvdd.cat", b"dummy-cat-bytes", true),
            ("MttVDD.dll", b"dummy-umdf-dll-payload", true),
            ("MttVDD.inf", b"[Version]\r\nClass=Display\r\n", false),
            ("../../evil.exe", b"blocked", true),
        ]);
        let sha = compute_sha256_hex(&zip_bytes);

        let dir = std::env::temp_dir().join(format!("kuku-vdd-test-{}", uuid::Uuid::new_v4()));
        assert!(
            extract_vdd_driver_zip_verified(
                &zip_bytes,
                Some("0000000000000000000000000000000000000000000000000000000000000000"),
                &dir
            )
            .is_err()
        );

        extract_vdd_driver_zip_verified(&zip_bytes, Some(&sha), &dir).unwrap();
        assert_eq!(
            std::fs::read(dir.join("MttVDD.cat")).unwrap(),
            b"dummy-cat-bytes"
        );
        assert_eq!(
            std::fs::read(dir.join("MttVDD.dll")).unwrap(),
            b"dummy-umdf-dll-payload"
        );
        assert!(!dir.join("evil.exe").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vdd_archive_spec_pins_official_mirror_and_github_fallback() {
        let x64 = vdd_archive_spec(WindowsDriverArch::X64);
        assert_eq!(x64.sha256_hex.len(), 64);
        assert!(x64.mirror_urls[0].starts_with("https://downloads.kukuvm.com/drivers/vdd/"));
        assert!(x64.mirror_urls[1].starts_with("https://github.com/VirtualDrivers/"));

        let arm64 = vdd_archive_spec(WindowsDriverArch::Arm64);
        assert_eq!(arm64.sha256_hex.len(), 64);
        assert_ne!(x64.sha256_hex, arm64.sha256_hex);
    }

    #[test]
    fn zero_display_teardown_requires_pnp_disable_and_xml_clamps_to_at_least_one() {
        assert!(should_disable_mtt_vdd_for_count(0, true));
        assert!(!should_disable_mtt_vdd_for_count(0, false));
        assert!(!should_disable_mtt_vdd_for_count(1, true));

        assert_eq!(effective_vdd_xml_monitor_count(0), 1);
        assert_eq!(effective_vdd_xml_monitor_count(1), 1);
        assert_eq!(effective_vdd_xml_monitor_count(2), 2);
        assert_eq!(effective_vdd_xml_monitor_count(9), 4);

        let xml = render_vdd_settings_xml(0, &[], None);
        assert!(xml.contains("<count>1</count>"));
        assert!(!xml.contains("<count>0</count>"));
    }

    #[test]
    fn fast_path_and_pass1_recovery_decisions_never_noop_with_zero_mtt_adapters() {
        // When `mtt_adapter_count == 0`, NEVER take `NoOp` even if XML and count did not change.
        assert_eq!(
            decide_mtt_vdd_fast_path_action(0, 0, false, false),
            MttVddFastPathAction::RecoverZeroOutput
        );
        assert_eq!(
            decide_mtt_vdd_fast_path_action(0, 0, true, false),
            MttVddFastPathAction::RecoverZeroOutput
        );
        assert_eq!(
            decide_mtt_vdd_fast_path_action(0, 0, false, true),
            MttVddFastPathAction::RecoverZeroOutput
        );
        // Zombie output (`mtt_adapter_count == 1 && usable_mtt_adapters == 0`, e.g. `\\.\DISPLAY19`
        // `att=false, enum_modes=0`): NEVER take `NoOp`; must trigger recovery!
        assert_eq!(
            decide_mtt_vdd_fast_path_action(1, 0, false, false),
            MttVddFastPathAction::RecoverZeroOutput
        );
        assert_eq!(
            decide_mtt_vdd_fast_path_action(1, 0, true, false),
            MttVddFastPathAction::RecoverZeroOutput
        );
        assert_eq!(
            decide_mtt_vdd_fast_path_action(1, 0, false, true),
            MttVddFastPathAction::RecoverZeroOutput
        );
        // Once >= 1 usable MttVDD adapter exists in GDI, follow normal minimal-command fast paths.
        assert_eq!(
            decide_mtt_vdd_fast_path_action(1, 1, false, false),
            MttVddFastPathAction::NoOp
        );
        assert_eq!(
            decide_mtt_vdd_fast_path_action(1, 1, true, true),
            MttVddFastPathAction::ReloadDriver
        );
        assert_eq!(
            decide_mtt_vdd_fast_path_action(1, 1, false, true),
            MttVddFastPathAction::SetDisplayCount
        );

        // `create_virtual_display_internal` pass == 1 decisions:
        // - `provisioned_mtt == true` + 0 MttVDD adapters + not yet recovered -> RecoverZeroOutput (once!)
        assert_eq!(
            decide_vdd_create_pass1_action(true, true, true, 0, 0, false),
            VddCreatePass1Action::RecoverZeroOutput
        );
        assert_eq!(
            decide_vdd_create_pass1_action(false, true, true, 0, 0, false),
            VddCreatePass1Action::RecoverZeroOutput
        );
        // - Zombie output (`mtt_adapter_count == 1 && usable_mtt_adapters == 0`): MUST return
        //   `RecoverZeroOutput`, NEVER `Abort`!
        assert_eq!(
            decide_vdd_create_pass1_action(true, true, true, 1, 0, false),
            VddCreatePass1Action::RecoverZeroOutput
        );
        assert_eq!(
            decide_vdd_create_pass1_action(false, true, true, 1, 0, false),
            VddCreatePass1Action::RecoverZeroOutput
        );
        // - Bounded to 1 recovery pass: once attempted, abort.
        assert_eq!(
            decide_vdd_create_pass1_action(true, true, true, 0, 0, true),
            VddCreatePass1Action::Abort
        );
        assert_eq!(
            decide_vdd_create_pass1_action(true, true, true, 1, 0, true),
            VddCreatePass1Action::Abort
        );
        // - If usable MttVDD adapters are already present, don't force zero-output recovery.
        assert_eq!(
            decide_vdd_create_pass1_action(true, true, true, 1, 1, false),
            VddCreatePass1Action::Abort
        );
        // - Stale third-party registry remnants (never attempted MttVDD) -> ProvisionMtt.
        assert_eq!(
            decide_vdd_create_pass1_action(true, false, false, 0, 0, false),
            VddCreatePass1Action::ProvisionMtt
        );
        assert_eq!(
            decide_vdd_create_pass1_action(false, false, false, 0, 0, false),
            VddCreatePass1Action::Abort
        );
    }

    #[test]
    fn zako_and_mtt_adapter_classification_and_host_status_and_xml_summary() {
        // Zako IDD variants are classified as generic non-MttVDD indirect/virtual adapters, never MttVDD.
        for (desc, dev_id) in [
            ("Zako Virtual Display", r"root\zako\0000"),
            ("ZakoHDR Virtual Display Driver", r"root\display\0001"),
            ("Generic Display", r"root\zako_idd\0000"),
        ] {
            assert!(
                is_generic_non_mtt_idd_name(desc) || is_generic_non_mtt_idd_name(dev_id),
                "expected {desc:?}/{dev_id:?} to match generic non-MttVDD IDD"
            );
            assert!(
                !is_mtt_vdd_adapter_name(desc, dev_id),
                "expected {desc:?}/{dev_id:?} NOT to match MttVDD"
            );
        }
        assert!(is_indirect_or_virtual_adapter_name_str("ZakoHDR Display"));
        assert!(is_indirect_or_virtual_adapter_name_str("zako"));
        assert!(is_mtt_vdd_adapter_name(
            "Virtual Display Driver",
            r"ROOT\MTTVDD\0000"
        ));
        assert!(!is_mtt_vdd_adapter_name(
            "NVIDIA GeForce RTX 4070",
            r"PCI\VEN_10DE"
        ));

        // Win10 detection & host status classification:
        assert!(is_windows_10_build(19_045));
        assert!(is_windows_10_build(17_763));
        assert!(!is_windows_10_build(0));
        assert!(!is_windows_10_build(22_000));
        assert!(!is_windows_10_build(26_100));

        // Pipe reachable with 0 initialized outputs must NOT be "ready"
        let (code_w10, detail_w10) = classify_windows_vdd_host_status(
            true,
            19_045,
            true,
            true,
            true,
            "MttVDD 24.12.24",
            "NVIDIA GeForce RTX 3060",
            1,
            0,
            0,
            0,
        );
        assert_ne!(code_w10, "ready");
        assert!(detail_w10.contains("0 initialized display outputs"));
        assert!(detail_w10.contains("Windows 10"));

        // Zombie output (`mtt_adapter_count == 1, usable_mtt_adapters == 0`) must NEVER report "ready"
        assert!(!is_windows_vdd_driver_active(0, 0));
        let (code_zombie, detail_zombie) = classify_windows_vdd_host_status(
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
        assert_ne!(code_zombie, "ready");
        assert!(detail_zombie.contains("mtt_adapter_count=1"));
        assert!(detail_zombie.contains("usable_mtt_adapters=0"));

        let (code_w11_zero, detail_w11_zero) = classify_windows_vdd_host_status(
            true,
            22_631,
            true,
            true,
            true,
            "MttVDD 26.12.3",
            "NVIDIA GeForce RTX 4070",
            1,
            0,
            0,
            0,
        );
        assert_ne!(code_w11_zero, "ready");
        assert!(detail_w11_zero.contains("0 initialized display outputs"));
        assert!(!detail_w11_zero.contains("Windows 10"));

        // Ready status uses D3D12 vs D3D11 SwapChain dynamically based on os_build
        let (code_ready_d3d12, detail_ready_d3d12) = classify_windows_vdd_host_status(
            true,
            22_631,
            true,
            true,
            true,
            "MttVDD 26.12.3",
            "NVIDIA GeForce RTX 4070",
            1,
            0,
            1,
            1,
        );
        assert_eq!(code_ready_d3d12, "ready");
        assert!(detail_ready_d3d12.contains("D3D12 SwapChain"));

        let (code_ready_d3d11, detail_ready_d3d11) = classify_windows_vdd_host_status(
            true,
            18_363,
            true,
            true,
            true,
            "MttVDD 24.12.24",
            "Intel UHD 630",
            1,
            1,
            1,
            1,
        );
        assert_eq!(code_ready_d3d11, "ready");
        assert!(detail_ready_d3d11.contains("D3D11 SwapChain"));

        // XML summary parsing
        let safe_xml = render_vdd_settings_xml_with_swapchain(2, &[], Some("default"), false);
        assert_eq!(parse_vdd_xml_d3d12_swapchain(&safe_xml), Some(false));
        assert_eq!(format_vdd_xml_summary(Some(&safe_xml)), "count=2 d3d12=false");
        assert_eq!(format_vdd_xml_summary(None), "count=none d3d12=none");
        let win10_xml = render_vdd_settings_xml_for_variant(
            1,
            &[],
            Some("NVIDIA GeForce RTX 3060"),
            VddDriverVariant::Win10Legacy2412,
        );
        assert_eq!(
            format_vdd_xml_summary(Some(&win10_xml)),
            "count=1 d3d12=legacy2412"
        );
    }

    #[test]
    fn fb_8bfbff80_win10_2412_xml_is_pure_five_block_and_zero_cartesian_duplicates() {
        // 1. Even when a discrete GPU name and multiple custom modes (including 30Hz & custom Hz)
        //    are passed, Win10 24.12.24 emits ONLY the 5 native blocks with `<friendlyname>default</friendlyname>`,
        //    ZERO 26.12.3 blocks, ZERO duplicate `(w, h, hz)` modes after Cartesian expansion, and <= 55 modes.
        for custom_modes in [
            &[][..],
            &[(1920, 1080, 60)][..],
            &[(2360, 1640, 120)][..],
            &[(2360, 1640, 30)][..],
            &[(2360, 1640, 75)][..],
            &[
                (1920, 1080, 60),
                (2048, 1280, 60),
                (2360, 1640, 120),
                (2480, 2200, 90),
                (2880, 1800, 60),
            ][..],
        ] {
            let xml = render_vdd_settings_xml_for_variant(
                1,
                custom_modes,
                Some("NVIDIA GeForce RTX 3060"),
                VddDriverVariant::Win10Legacy2412,
            );
            assert!(xml.contains("<monitors>"));
            assert!(xml.contains("<count>1</count>"));
            assert!(xml.contains("<friendlyname>default</friendlyname>"));
            assert!(!xml.contains("RTX 3060"));
            assert!(xml.contains("<global>"));
            assert!(xml.contains("<resolutions>"));
            assert!(xml.contains("<options>"));
            assert!(xml.contains("<CustomEdid>false</CustomEdid>"));
            assert!(xml.contains("<PreventSpoof>false</PreventSpoof>"));
            assert!(xml.contains("<EdidCeaOverride>false</EdidCeaOverride>"));
            assert!(xml.contains("<HardwareCursor>true</HardwareCursor>"));
            assert!(xml.contains("<SDR10bit>false</SDR10bit>"));
            assert!(xml.contains("<HDRPlus>false</HDRPlus>"));
            assert!(xml.contains("<logging>false</logging>"));
            assert!(xml.contains("<debuglogging>false</debuglogging>"));

            // Forbidden 26.12.3 blocks must NEVER appear
            assert!(!xml.contains("<iddcx>"));
            assert!(!xml.contains("<D3D12SwapChain>"));
            assert!(!xml.contains("<colour>"));
            assert!(!xml.contains("<cursor>"));
            assert!(!xml.contains("<edid>"));
            assert!(!xml.contains("<SendLogsThroughPipe>"));
            assert!(!is_win10_legacy_2412_vdd_xml_incompatible(&xml));

            // Simulate MttVDD 24.12.24 LoadSettings Cartesian product: 0 duplicates & <= 55 modes
            let expanded = expand_mtt_vdd_2412_modes(&xml);
            assert!(!expanded.is_empty());
            assert!(
                expanded.len() <= 55,
                "Win10 24.12.24 expanded modes exceeded 55: got {}",
                expanded.len()
            );
            let unique: std::collections::HashSet<_> = expanded.iter().copied().collect();
            assert_eq!(
                unique.len(),
                expanded.len(),
                "Win10 24.12.24 expanded modes must have 0 duplicates"
            );
            // Every resolution uses 30Hz and `<global>` must never duplicate 30Hz
            assert!(!xml.contains("<g_refresh_rate>30</g_refresh_rate>"));
        }

        // Verify custom resolution + custom refresh rate (2360x1640@75) is present in expanded modes
        let xml_custom = render_vdd_settings_xml_for_variant(
            1,
            &[(2360, 1640, 75)],
            Some("Intel UHD Graphics 630"),
            VddDriverVariant::Win10Legacy2412,
        );
        let expanded_custom = expand_mtt_vdd_2412_modes(&xml_custom);
        assert!(expanded_custom.contains(&(2360, 1640, 75)));
        assert!(expanded_custom.contains(&(2360, 1640, 30)));
        assert!(expanded_custom.contains(&(1920, 1080, 60)));

        // 2. Polluted 26.12.3 XML or duplicate-refresh-rate XML on disk forces rewrite on Win10 24.12.24
        let polluted_2612 = render_vdd_settings_xml_for_variant(
            1,
            &[],
            Some("NVIDIA GeForce RTX 3060"),
            VddDriverVariant::Win11IddCx111,
        );
        assert!(is_win10_legacy_2412_vdd_xml_incompatible(&polluted_2612));
        assert!(should_rewrite_vdd_settings_xml(
            Some(&polluted_2612),
            &xml_custom,
            VddDriverVariant::Win10Legacy2412,
        ));

        let dup_rate_xml = xml_custom.replace(
            "<refresh_rate>30</refresh_rate>",
            "<refresh_rate>60</refresh_rate>",
        );
        assert!(is_win10_legacy_2412_vdd_xml_incompatible(&dup_rate_xml));
        assert!(should_rewrite_vdd_settings_xml(
            Some(&dup_rate_xml),
            &xml_custom,
            VddDriverVariant::Win10Legacy2412,
        ));

        // 3. Win11 26.12.3 stays 100% backward compatible (preserves GPU name & 26.12.3 blocks)
        assert!(polluted_2612.contains("<friendlyname>NVIDIA GeForce RTX 3060</friendlyname>"));
        assert!(polluted_2612.contains("<iddcx>"));
        assert!(polluted_2612.contains("<D3D12SwapChain>true</D3D12SwapChain>"));
        assert!(polluted_2612.contains("<colour>"));
        assert!(polluted_2612.contains("<cursor>"));
        assert!(polluted_2612.contains("<edid>"));
        assert!(polluted_2612.contains("<SendLogsThroughPipe>false</SendLogsThroughPipe>"));
        assert!(!should_rewrite_vdd_settings_xml(
            Some(&polluted_2612),
            &polluted_2612,
            VddDriverVariant::Win11IddCx111,
        ));
    }

    #[test]
    fn bug_d03_03_and_d03_04_win10_mtt_vdd_variant_and_ghost_cleanup_regression() {
        // BUG-D03-03: Win10 (<22000) selects Win10Legacy2412 (IddCx <= 1.10); Win11 (>=22000) selects Win11IddCx111.
        assert_eq!(
            select_vdd_driver_variant_for_build(19_045),
            VddDriverVariant::Win10Legacy2412
        );
        assert_eq!(
            select_vdd_driver_variant_for_build(22_631),
            VddDriverVariant::Win11IddCx111
        );
        assert!(should_force_vdd_variant_reinstall(
            VddDriverVariant::Win10Legacy2412,
            Some("win11_26.12.3"),
            Some("26.12.3"),
            1
        ));
        assert!(!should_force_vdd_variant_reinstall(
            VddDriverVariant::Win10Legacy2412,
            Some("win10_24.12.24"),
            Some("24.12.24"),
            1
        ));

        // MttVDD vs competing virtual display driver classification
        assert!(is_mtt_vdd_adapter_name("Virtual Display Driver", "ROOT\\MttVDD"));
        assert!(is_competing_remote_app_vdd_name("UU Remote Virtual Display"));
        assert!(is_competing_remote_app_vdd_name("ToDesk Virtual Display"));
        assert!(is_generic_non_mtt_idd_name("Parsec Virtual Display Adapter"));
        assert!(!is_competing_remote_app_vdd_name("NVIDIA GeForce RTX 4080"));

        // BUG-D03-04: Disabling wireless second display disables KuKu-managed MttVDD so zero Ghost displays linger.
        assert!(should_disable_mtt_vdd_for_count(0, true));
        assert!(!should_disable_mtt_vdd_for_count(0, false));
        assert!(!should_disable_mtt_vdd_for_count(1, true));

        let xml = render_vdd_settings_xml_with_swapchain(1, &[], Some("default"), false);
        assert_eq!(parse_vdd_xml_monitor_count(&xml), Some(1));
        assert_eq!(effective_vdd_xml_monitor_count(1), 1);
    }
}
