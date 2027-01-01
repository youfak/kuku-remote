//! Cross-platform desktop gamepad host engine (`docs/31-GAMEPAD-PASSTHROUGH-AND-VIGEM-ARCHITECTURE.md`).
//!
//! Translates inbound `KrpInputPacket::Gamepad` frames (`OP_INPUT_GAMEPAD = 0x05`, W3C standard
//! button layout + signed 16-bit sticks + unsigned 16-bit triggers) into:
//! - **Windows**: Native zero-SDK-dep ViGEmBus kernel IOCTL virtual Xbox 360 (`XUSB`) controller
//!   via dynamically loaded `setupapi.dll` + `DeviceIoControl` (lazy hot-plug on first active
//!   packet, automatic unplug on `ReleaseAll`, disconnect, or 15s idle).
//! - **Linux**: `/dev/uinput` virtual `Microsoft X-Box 360 pad` (`0x045E:0x028E`) with lazy
//!   creation and automatic teardown on `ReleaseAll`, disconnect, or 15s idle.
//! - **macOS**: Responsive desktop mouse/scroll/keyboard fallback mapper (left stick -> cursor,
//!   right stick -> scroll wheel, D-pad -> arrow keys, A/X -> left/right click, B/Y/LB/RB/LT/RT
//!   -> Escape/Space/PageUp/PageDown/Backspace/Return) with on-demand 60Hz stick repeat that
//!   consumes 0% CPU when sticks are centered.

use kuku_proto::{
    GAMEPAD_BTN_A, GAMEPAD_BTN_B, GAMEPAD_BTN_BACK, GAMEPAD_BTN_DPAD_DOWN, GAMEPAD_BTN_DPAD_LEFT,
    GAMEPAD_BTN_DPAD_RIGHT, GAMEPAD_BTN_DPAD_UP, GAMEPAD_BTN_GUIDE, GAMEPAD_BTN_L3, GAMEPAD_BTN_LB,
    GAMEPAD_BTN_LT, GAMEPAD_BTN_R3, GAMEPAD_BTN_RB, GAMEPAD_BTN_RT, GAMEPAD_BTN_START,
    GAMEPAD_BTN_X, GAMEPAD_BTN_Y, KrpInputPacket,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Official signed Nefarius ViGEmBus driver release page for Windows host setup guidance.
pub const VIGEMBUS_DOWNLOAD_URL: &str = "https://github.com/nefarius/ViGEmBus/releases/latest";
/// Pinned official WHQL-signed ViGEmBus universal installer version (x64 / x86 / ARM64).
pub const VIGEMBUS_VERSION: &str = "v1.22.0";
/// Official WHQL-signed ViGEmBus installer filename.
pub const VIGEMBUS_INSTALLER_FILENAME: &str = "ViGEmBus_1.22.0_x64_x86_arm64.exe";
/// Verified SHA-256 hex digest of official `ViGEmBus_1.22.0_x64_x86_arm64.exe` (`docs/31` §4).
pub const VIGEMBUS_INSTALLER_SHA256: &str =
    "89220a7865076b342892f98865f3499fb7c4cfd673159e89d352c360fd014c6a";
/// Exact byte length of official `ViGEmBus_1.22.0_x64_x86_arm64.exe`.
pub const VIGEMBUS_INSTALLER_SIZE_BYTES: u64 = 6_278_576;

/// Ordered mirror + official upstream URLs for the WHQL-signed ViGEmBus installer.
pub fn vigembus_mirror_urls() -> [String; 2] {
    [
        format!(
            "https://downloads.kukuvm.com/drivers/vigembus/{VIGEMBUS_VERSION}/{VIGEMBUS_INSTALLER_FILENAME}"
        ),
        format!(
            "https://github.com/nefarius/ViGEmBus/releases/download/{VIGEMBUS_VERSION}/{VIGEMBUS_INSTALLER_FILENAME}"
        ),
    ]
}

/// Computes lowercase hex SHA-256 digest of a byte slice.
pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Live status of the local host virtual gamepad driver download & install workflow (`docs/31`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamepadDriverInstallStatus {
    /// `"idle" | "downloading" | "verifying" | "installing" | "installed" | "error" | "unsupported"`
    pub state: String,
    pub progress_pct: u8,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub driver_ready: bool,
    pub backend: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installer_path: Option<String>,
}

static DRIVER_INSTALL_STATUS: OnceLock<Mutex<GamepadDriverInstallStatus>> = OnceLock::new();

fn driver_install_mutex() -> &'static Mutex<GamepadDriverInstallStatus> {
    DRIVER_INSTALL_STATUS.get_or_init(|| {
        let caps = probe_host_capabilities();
        Mutex::new(GamepadDriverInstallStatus {
            state: if caps.driver_ready {
                "installed".to_owned()
            } else {
                "idle".to_owned()
            },
            progress_pct: if caps.driver_ready { 100 } else { 0 },
            downloaded_bytes: 0,
            total_bytes: VIGEMBUS_INSTALLER_SIZE_BYTES,
            driver_ready: caps.driver_ready,
            backend: caps.backend,
            message: String::new(),
            installer_path: None,
        })
    })
}

fn update_driver_install_status(
    ui_port: Option<&Arc<dyn crate::ui_port::UiPort>>,
    next: GamepadDriverInstallStatus,
) -> GamepadDriverInstallStatus {
    if let Ok(mut guard) = driver_install_mutex().lock() {
        *guard = next.clone();
    }
    if let Some(ui) = ui_port
        && let Ok(val) = serde_json::to_value(&next)
    {
        ui.emit_json("gamepad-driver-install-progress", val);
    }
    next
}

/// Returns the latest local virtual gamepad driver install status (refreshing readiness when idle).
pub fn get_driver_install_status() -> GamepadDriverInstallStatus {
    let cur = driver_install_mutex()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| GamepadDriverInstallStatus {
            state: "idle".to_owned(),
            progress_pct: 0,
            downloaded_bytes: 0,
            total_bytes: VIGEMBUS_INSTALLER_SIZE_BYTES,
            driver_ready: false,
            backend: "unknown".to_owned(),
            message: String::new(),
            installer_path: None,
        });
    if matches!(cur.state.as_str(), "downloading" | "verifying" | "installing") {
        return cur;
    }
    let caps = probe_host_capabilities();
    if caps.driver_ready {
        return GamepadDriverInstallStatus {
            state: "installed".to_owned(),
            progress_pct: 100,
            downloaded_bytes: cur.downloaded_bytes,
            total_bytes: cur.total_bytes,
            driver_ready: true,
            backend: caps.backend,
            message: cur.message,
            installer_path: cur.installer_path,
        };
    }
    GamepadDriverInstallStatus {
        driver_ready: false,
        backend: caps.backend,
        ..cur
    }
}

/// Starts (or joins an in-flight) verified official virtual gamepad driver download & installation
/// on the local host. On Windows this downloads the SHA-256-pinned official Nefarius ViGEmBus
/// installer and invokes Windows UAC (`runas`) for explicit user approval (`docs/31` §4).
pub fn start_local_driver_install(
    ui_port: Option<Arc<dyn crate::ui_port::UiPort>>,
) -> GamepadDriverInstallStatus {
    let caps = refresh_host_capabilities();
    if caps.driver_ready {
        return update_driver_install_status(
            ui_port.as_ref(),
            GamepadDriverInstallStatus {
                state: "installed".to_owned(),
                progress_pct: 100,
                downloaded_bytes: VIGEMBUS_INSTALLER_SIZE_BYTES,
                total_bytes: VIGEMBUS_INSTALLER_SIZE_BYTES,
                driver_ready: true,
                backend: caps.backend,
                message: "already_ready".to_owned(),
                installer_path: None,
            },
        );
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(guard) = driver_install_mutex().lock()
            && matches!(
                guard.state.as_str(),
                "downloading" | "verifying" | "installing"
            )
        {
            return guard.clone();
        }
        let initial = update_driver_install_status(
            ui_port.as_ref(),
            GamepadDriverInstallStatus {
                state: "downloading".to_owned(),
                progress_pct: 1,
                downloaded_bytes: 0,
                total_bytes: VIGEMBUS_INSTALLER_SIZE_BYTES,
                driver_ready: false,
                backend: "vigem_missing".to_owned(),
                message: format!("downloading {VIGEMBUS_INSTALLER_FILENAME}"),
                installer_path: None,
            },
        );
        let ui_bg = ui_port;
        let _ = std::thread::Builder::new()
            .name("kuku-vigem-installer".to_owned())
            .spawn(move || {
                windows_vigem::run_driver_download_and_install(ui_bg);
            });
        initial
    }

    #[cfg(not(target_os = "windows"))]
    {
        let msg = if cfg!(target_os = "linux") {
            "uinput_permission_required".to_owned()
        } else {
            "no_driver_required".to_owned()
        };
        update_driver_install_status(
            ui_port.as_ref(),
            GamepadDriverInstallStatus {
                state: "unsupported".to_owned(),
                progress_pct: 0,
                downloaded_bytes: 0,
                total_bytes: 0,
                driver_ready: caps.driver_ready,
                backend: caps.backend,
                message: msg,
                installer_path: None,
            },
        )
    }
}

/// Idle timeout before auto-unplugging a lazily created virtual gamepad (`docs/31` §3.3).
#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
const VIRTUAL_GAMEPAD_IDLE_UNPLUG_MS: u64 = 15_000;

/// Runtime-probed host gamepad capabilities advertised to controllers during handshake (`BUG-D09-02`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamepadHostCapabilities {
    pub supported: bool,
    pub virtual_gamepad_slots: u8,
    pub backend: String,
    pub driver_ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver_download_url: Option<String>,
}

/// Snapshot of a physical gamepad connected to the local machine (macOS `IOHIDManager` /
/// native controller bridge) for low-latency forwarding and Settings diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalGamepadSnapshot {
    pub connected: bool,
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub buttons: u32,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub lt: u16,
    pub rt: u16,
}

/// Standard `XUSB_REPORT` layout matching `ViGEm/Common.h` (`XINPUT_GAMEPAD`, 12 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct XusbReport {
    pub w_buttons: u16,
    pub b_left_trigger: u8,
    pub b_right_trigger: u8,
    pub s_thumb_lx: i16,
    pub s_thumb_ly: i16,
    pub s_thumb_rx: i16,
    pub s_thumb_ry: i16,
}

pub const XUSB_GAMEPAD_DPAD_UP: u16 = 0x0001;
pub const XUSB_GAMEPAD_DPAD_DOWN: u16 = 0x0002;
pub const XUSB_GAMEPAD_DPAD_LEFT: u16 = 0x0004;
pub const XUSB_GAMEPAD_DPAD_RIGHT: u16 = 0x0008;
pub const XUSB_GAMEPAD_START: u16 = 0x0010;
pub const XUSB_GAMEPAD_BACK: u16 = 0x0020;
pub const XUSB_GAMEPAD_LEFT_THUMB: u16 = 0x0040;
pub const XUSB_GAMEPAD_RIGHT_THUMB: u16 = 0x0080;
pub const XUSB_GAMEPAD_LEFT_SHOULDER: u16 = 0x0100;
pub const XUSB_GAMEPAD_RIGHT_SHOULDER: u16 = 0x0200;
pub const XUSB_GAMEPAD_GUIDE: u16 = 0x0400;
pub const XUSB_GAMEPAD_A: u16 = 0x1000;
pub const XUSB_GAMEPAD_B: u16 = 0x2000;
pub const XUSB_GAMEPAD_X: u16 = 0x4000;
pub const XUSB_GAMEPAD_Y: u16 = 0x8000;

/// Windows `CTL_CODE(DeviceType, Function, Method, Access)` helper (verified against `ViGEm/km/BusShared.h`).
pub const fn win_ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

pub const FILE_DEVICE_BUS_EXTENDER: u32 = 0x0000_002A;
pub const METHOD_BUFFERED: u32 = 0;
pub const FILE_WRITE_DATA: u32 = 0x0002;
pub const IOCTL_VIGEM_BASE: u32 = 0x801;
pub const IOCTL_VIGEM_PLUGIN_TARGET: u32 = win_ctl_code(
    FILE_DEVICE_BUS_EXTENDER,
    IOCTL_VIGEM_BASE,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_VIGEM_UNPLUG_TARGET: u32 = win_ctl_code(
    FILE_DEVICE_BUS_EXTENDER,
    IOCTL_VIGEM_BASE + 0x001,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_VIGEM_CHECK_VERSION: u32 = win_ctl_code(
    FILE_DEVICE_BUS_EXTENDER,
    IOCTL_VIGEM_BASE + 0x002,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_VIGEM_WAIT_DEVICE_READY: u32 = win_ctl_code(
    FILE_DEVICE_BUS_EXTENDER,
    IOCTL_VIGEM_BASE + 0x003,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_XUSB_SUBMIT_REPORT: u32 = win_ctl_code(
    FILE_DEVICE_BUS_EXTENDER,
    IOCTL_VIGEM_BASE + 0x201,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);

/// Converts a W3C-standard KRP `Gamepad` packet into a Windows XInput / ViGEmBus `XUSB_REPORT`.
///
/// Key axis/trigger conversions:
/// - W3C / Android `ly` and `ry` use negative = UP, positive = DOWN, whereas XInput uses
///   positive = UP, negative = DOWN -> both Y axes are negated cleanly (`saturating_neg()`).
/// - `lt` / `rt` (`0..=65535`) scale linearly to `0..=255`; if a digital-only trigger button bit
///   (`GAMEPAD_BTN_LT` / `GAMEPAD_BTN_RT`) is set with zero analog value (e.g. touch keymap),
///   the trigger reports `255`.
pub fn w3c_to_xusb_report(
    buttons: u32,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    lt: u16,
    rt: u16,
) -> XusbReport {
    let mut xbtns: u16 = 0;
    if (buttons & GAMEPAD_BTN_DPAD_UP) != 0 {
        xbtns |= XUSB_GAMEPAD_DPAD_UP;
    }
    if (buttons & GAMEPAD_BTN_DPAD_DOWN) != 0 {
        xbtns |= XUSB_GAMEPAD_DPAD_DOWN;
    }
    if (buttons & GAMEPAD_BTN_DPAD_LEFT) != 0 {
        xbtns |= XUSB_GAMEPAD_DPAD_LEFT;
    }
    if (buttons & GAMEPAD_BTN_DPAD_RIGHT) != 0 {
        xbtns |= XUSB_GAMEPAD_DPAD_RIGHT;
    }
    if (buttons & GAMEPAD_BTN_START) != 0 {
        xbtns |= XUSB_GAMEPAD_START;
    }
    if (buttons & GAMEPAD_BTN_BACK) != 0 {
        xbtns |= XUSB_GAMEPAD_BACK;
    }
    if (buttons & GAMEPAD_BTN_L3) != 0 {
        xbtns |= XUSB_GAMEPAD_LEFT_THUMB;
    }
    if (buttons & GAMEPAD_BTN_R3) != 0 {
        xbtns |= XUSB_GAMEPAD_RIGHT_THUMB;
    }
    if (buttons & GAMEPAD_BTN_LB) != 0 {
        xbtns |= XUSB_GAMEPAD_LEFT_SHOULDER;
    }
    if (buttons & GAMEPAD_BTN_RB) != 0 {
        xbtns |= XUSB_GAMEPAD_RIGHT_SHOULDER;
    }
    if (buttons & GAMEPAD_BTN_GUIDE) != 0 {
        xbtns |= XUSB_GAMEPAD_GUIDE;
    }
    if (buttons & GAMEPAD_BTN_A) != 0 {
        xbtns |= XUSB_GAMEPAD_A;
    }
    if (buttons & GAMEPAD_BTN_B) != 0 {
        xbtns |= XUSB_GAMEPAD_B;
    }
    if (buttons & GAMEPAD_BTN_X) != 0 {
        xbtns |= XUSB_GAMEPAD_X;
    }
    if (buttons & GAMEPAD_BTN_Y) != 0 {
        xbtns |= XUSB_GAMEPAD_Y;
    }

    let mut b_lt = ((u32::from(lt) * 255 + 32_767) / 65_535) as u8;
    if b_lt == 0 && (buttons & GAMEPAD_BTN_LT) != 0 {
        b_lt = 255;
    }
    let mut b_rt = ((u32::from(rt) * 255 + 32_767) / 65_535) as u8;
    if b_rt == 0 && (buttons & GAMEPAD_BTN_RT) != 0 {
        b_rt = 255;
    }

    XusbReport {
        w_buttons: xbtns,
        b_left_trigger: b_lt,
        b_right_trigger: b_rt,
        s_thumb_lx: lx,
        s_thumb_ly: ly.saturating_neg(),
        s_thumb_rx: rx,
        s_thumb_ry: ry.saturating_neg(),
    }
}

/// Returns `true` if a gamepad packet carries any active button, trigger, or stick deflection.
#[inline]
pub fn is_gamepad_packet_active(
    buttons: u32,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    lt: u16,
    rt: u16,
) -> bool {
    const AXIS_ACTIVE_THRESHOLD: i32 = 2_600; // ~8% deadzone
    const TRIGGER_ACTIVE_THRESHOLD: u16 = 2_048;
    buttons != 0
        || lt > TRIGGER_ACTIVE_THRESHOLD
        || rt > TRIGGER_ACTIVE_THRESHOLD
        || i32::from(lx).abs() > AXIS_ACTIVE_THRESHOLD
        || i32::from(ly).abs() > AXIS_ACTIVE_THRESHOLD
        || i32::from(rx).abs() > AXIS_ACTIVE_THRESHOLD
        || i32::from(ry).abs() > AXIS_ACTIVE_THRESHOLD
}

#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
fn monotonic_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

static LAST_DRIVER_WARN_MS: AtomicU64 = AtomicU64::new(0);

#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
fn log_driver_warn_throttled(msg: &str) {
    let now = monotonic_ms();
    let prev = LAST_DRIVER_WARN_MS.load(Ordering::Relaxed);
    if (prev == 0 || now.saturating_sub(prev) >= 15_000)
        && LAST_DRIVER_WARN_MS
            .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
    {
        kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.gamepad", msg);
    }
}

/// Probes the current desktop host's gamepad injection capabilities (fast cached check).
pub fn probe_host_capabilities() -> GamepadHostCapabilities {
    #[cfg(target_os = "windows")]
    {
        windows_vigem::probe_capabilities(false)
    }
    #[cfg(target_os = "linux")]
    {
        linux_uinput::probe_capabilities()
    }
    #[cfg(target_os = "macos")]
    {
        GamepadHostCapabilities {
            supported: true,
            virtual_gamepad_slots: 0,
            backend: "macos_desktop_fallback".to_owned(),
            driver_ready: true,
            driver_download_url: None,
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        GamepadHostCapabilities {
            supported: false,
            virtual_gamepad_slots: 0,
            backend: "unsupported".to_owned(),
            driver_ready: false,
            driver_download_url: None,
        }
    }
}

/// Forces a fresh host gamepad driver probe (used when the user clicks "Refresh" in Settings
/// right after installing ViGEmBus on Windows).
pub fn refresh_host_capabilities() -> GamepadHostCapabilities {
    #[cfg(target_os = "windows")]
    {
        windows_vigem::probe_capabilities(true)
    }
    #[cfg(not(target_os = "windows"))]
    {
        probe_host_capabilities()
    }
}

/// Dispatches an inbound `KrpInputPacket::Gamepad` frame on Windows or Linux virtual gamepad
/// backends. On macOS, desktop fallback packets are synthesized via [`MacOsGamepadDesktopMapper`]
/// inside `desktop_host_macos.rs` so mouse/keyboard events reuse the exact CGEvent injector.
#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)]
pub fn dispatch_virtual_gamepad(
    buttons: u32,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    lt: u16,
    rt: u16,
) -> Result<(), String> {
    windows_vigem::submit(buttons, lx, ly, rx, ry, lt, rt)
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
pub fn dispatch_virtual_gamepad(
    buttons: u32,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    lt: u16,
    rt: u16,
) -> Result<(), String> {
    linux_uinput::submit(buttons, lx, ly, rx, ry, lt, rt)
}

/// Unplugs any active virtual gamepad or releases any held desktop-fallback gamepad state
/// (invoked on `KrpInputPacket::ReleaseAll` and remote session teardown).
pub fn release_all() {
    #[cfg(target_os = "windows")]
    windows_vigem::unplug();
    #[cfg(target_os = "linux")]
    linux_uinput::unplug();
    #[cfg(target_os = "macos")]
    macos_desktop_fallback::stop_repeat_ticker();
}

/// Reads a live snapshot of the first physical gamepad attached to this machine via native OS
/// APIs (macOS `IOHIDManager`; returns `connected: false` on other targets where WebView/Android
/// native bridge handles capture).
pub fn read_local_native_gamepad() -> LocalGamepadSnapshot {
    #[cfg(target_os = "macos")]
    {
        macos_native_reader::read_snapshot()
    }
    #[cfg(not(target_os = "macos"))]
    {
        LocalGamepadSnapshot::default()
    }
}

// =============================================================================
// macOS Desktop Fallback Mapper (Cross-platform unit-testable!)
// =============================================================================

/// Stateful Xbox/W3C gamepad -> desktop mouse/scroll/keyboard translator used on macOS hosts
/// (where Apple restricts system-wide virtual HID gamepad creation to signed DriverKit dexts).
///
/// Button & stick mapping (safe, reversible desktop actions):
/// - **Left Stick**: Smooth mouse pointer movement (with 60Hz repeat while held deflected).
/// - **Right Stick**: Smooth 2D scroll wheel (vertical + horizontal).
/// - **D-Pad**: Keyboard Arrow Up / Down / Left / Right.
/// - **A**: Mouse Left Button (press & release; supports click & drag with Left Stick).
/// - **X**: Mouse Right Button (press & release).
/// - **L3**: Mouse Middle Button (press & release).
/// - **B**: `Escape` (`0x29`).
/// - **Y / R3**: `Space` (`0x2C`).
/// - **LB / RB**: `PageUp` (`0x4B`) / `PageDown` (`0x4E`).
/// - **LT**: `Backspace` (`0x2A`).
/// - **RT / Start**: `Return` (`0x28`).
/// - **Back / View**: `Tab` (`0x2B`).
#[derive(Debug, Clone, Default)]
pub struct MacOsGamepadDesktopMapper {
    pub prev_effective_buttons: u32,
    pub held_mouse_mask: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub rem_move_x: f32,
    pub rem_move_y: f32,
}

impl MacOsGamepadDesktopMapper {
    const TRIGGER_DIGITAL_THRESHOLD: u16 = 20_000;
    const STICK_DEADZONE: f32 = 0.14;
    const MAX_POINTER_PX_PER_TICK: f32 = 16.0;
    const MAX_SCROLL_PX_PER_TICK: f32 = 28.0;

    /// Ordered `(gamepad_bit_mask, usb_hid_usage)` table for keyboard-mapped buttons.
    const KEY_MAP: &'static [(u32, u16)] = &[
        (GAMEPAD_BTN_B, 0x29),          // Escape
        (GAMEPAD_BTN_Y | GAMEPAD_BTN_R3, 0x2C), // Space
        (GAMEPAD_BTN_LB, 0x4B),         // PageUp
        (GAMEPAD_BTN_RB, 0x4E),         // PageDown
        (GAMEPAD_BTN_LT, 0x2A),         // Backspace
        (GAMEPAD_BTN_RT | GAMEPAD_BTN_START, 0x28), // Return
        (GAMEPAD_BTN_BACK, 0x2B),       // Tab
        (GAMEPAD_BTN_DPAD_UP, 0x52),    // ArrowUp
        (GAMEPAD_BTN_DPAD_DOWN, 0x51),  // ArrowDown
        (GAMEPAD_BTN_DPAD_LEFT, 0x50),  // ArrowLeft
        (GAMEPAD_BTN_DPAD_RIGHT, 0x4F), // ArrowRight
    ];

    /// Applies an inbound gamepad state snapshot and returns the immediate desktop packets
    /// (button edge transitions + initial stick tick) to dispatch.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_packet(
        &mut self,
        buttons: u32,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
    ) -> Vec<KrpInputPacket> {
        let mut eff = buttons;
        if lt >= Self::TRIGGER_DIGITAL_THRESHOLD {
            eff |= GAMEPAD_BTN_LT;
        }
        if rt >= Self::TRIGGER_DIGITAL_THRESHOLD {
            eff |= GAMEPAD_BTN_RT;
        }

        let prev = self.prev_effective_buttons;
        self.prev_effective_buttons = eff;
        self.lx = lx;
        self.ly = ly;
        self.rx = rx;
        self.ry = ry;

        let mut out = Vec::new();

        // 1. Mouse buttons (A = Left, X = Right, L3 = Middle)
        let mut next_mouse: u8 = 0;
        if (eff & GAMEPAD_BTN_A) != 0 {
            next_mouse |= 0x01;
        }
        if (eff & GAMEPAD_BTN_X) != 0 {
            next_mouse |= 0x02;
        }
        if (eff & GAMEPAD_BTN_L3) != 0 {
            next_mouse |= 0x04;
        }
        if next_mouse != self.held_mouse_mask {
            self.held_mouse_mask = next_mouse;
            out.push(KrpInputPacket::PointerMouse {
                relative: true,
                buttons: next_mouse,
                x_or_dx: 0,
                y_or_dy: 0,
            });
        }

        // 2. Keyboard buttons (grouped so OR-aliased keys like RT|Start don't double-fire)
        for &(mask, hid_usage) in Self::KEY_MAP {
            let was = (prev & mask) != 0;
            let now = (eff & mask) != 0;
            if now != was {
                out.push(KrpInputPacket::HidKey {
                    usb_hid_usage: hid_usage,
                    pressed: now,
                    modifiers: 0,
                    lock_flags: 0,
                });
            }
        }

        // 3. Emit one immediate stick motion step so quick stick flicks respond with 0 wait.
        self.append_stick_tick(&mut out);
        out
    }

    /// Generates one 60Hz repeat step for deflected left/right analog sticks.
    pub fn tick_sticks(&mut self) -> Vec<KrpInputPacket> {
        let mut out = Vec::new();
        self.append_stick_tick(&mut out);
        out
    }

    /// Returns `true` when either analog stick is currently outside the deadzone.
    #[inline]
    pub fn has_active_sticks(&self) -> bool {
        Self::axis_norm(self.lx) != 0.0
            || Self::axis_norm(self.ly) != 0.0
            || Self::axis_norm(self.rx) != 0.0
            || Self::axis_norm(self.ry) != 0.0
    }

    /// Releases every currently held mouse button and keyboard key mapped from the gamepad.
    pub fn release_all_packets(&mut self) -> Vec<KrpInputPacket> {
        let mut out = Vec::new();
        if self.held_mouse_mask != 0 {
            self.held_mouse_mask = 0;
            out.push(KrpInputPacket::PointerMouse {
                relative: true,
                buttons: 0,
                x_or_dx: 0,
                y_or_dy: 0,
            });
        }
        let prev = self.prev_effective_buttons;
        for &(mask, hid_usage) in Self::KEY_MAP {
            if (prev & mask) != 0 {
                out.push(KrpInputPacket::HidKey {
                    usb_hid_usage: hid_usage,
                    pressed: false,
                    modifiers: 0,
                    lock_flags: 0,
                });
            }
        }
        self.prev_effective_buttons = 0;
        self.lx = 0;
        self.ly = 0;
        self.rx = 0;
        self.ry = 0;
        self.rem_move_x = 0.0;
        self.rem_move_y = 0.0;
        out
    }

    #[inline]
    fn axis_norm(raw: i16) -> f32 {
        let f = (f32::from(raw) / 32_767.0).clamp(-1.0, 1.0);
        let mag = f.abs();
        if mag < Self::STICK_DEADZONE {
            return 0.0;
        }
        let rescaled = (mag - Self::STICK_DEADZONE) / (1.0 - Self::STICK_DEADZONE);
        // Gentle quadratic response curve: fine aiming at low tilt, fast traversal at full tilt.
        f.signum() * (rescaled * (0.35 + 0.65 * rescaled))
    }

    fn append_stick_tick(&mut self, out: &mut Vec<KrpInputPacket>) {
        let lnx = Self::axis_norm(self.lx);
        let lny = Self::axis_norm(self.ly);
        if lnx != 0.0 || lny != 0.0 {
            self.rem_move_x += lnx * Self::MAX_POINTER_PX_PER_TICK;
            self.rem_move_y += lny * Self::MAX_POINTER_PX_PER_TICK;
            let dx = self.rem_move_x.trunc() as i32;
            let dy = self.rem_move_y.trunc() as i32;
            self.rem_move_x -= dx as f32;
            self.rem_move_y -= dy as f32;
            if dx != 0 || dy != 0 {
                out.push(KrpInputPacket::PointerMouse {
                    relative: true,
                    buttons: self.held_mouse_mask,
                    x_or_dx: dx,
                    y_or_dy: dy,
                });
            }
        } else {
            self.rem_move_x = 0.0;
            self.rem_move_y = 0.0;
        }

        let rnx = Self::axis_norm(self.rx);
        let rny = Self::axis_norm(self.ry);
        if rnx != 0.0 || rny != 0.0 {
            // Up on right stick (`ry < 0`) scrolls content UP (`dy > 0`).
            let dx = -rnx * Self::MAX_SCROLL_PX_PER_TICK;
            let dy = -rny * Self::MAX_SCROLL_PX_PER_TICK;
            if dx.abs() >= 0.5 || dy.abs() >= 0.5 {
                out.push(KrpInputPacket::WheelScroll {
                    line_units: false,
                    dx,
                    dy,
                    phase_flags: 0,
                });
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub mod macos_desktop_fallback {
    use super::MacOsGamepadDesktopMapper;
    use crate::desktop_host::{DesktopInputState, DesktopMonitorInfo};
    use kuku_proto::KrpInputPacket;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    struct StickRepeatState {
        mapper: MacOsGamepadDesktopMapper,
        monitor: Option<DesktopMonitorInfo>,
        last_update: Instant,
    }

    static REPEAT_STATE: OnceLock<Mutex<StickRepeatState>> = OnceLock::new();
    static TICKER_RUNNING: AtomicBool = AtomicBool::new(false);

    fn state() -> &'static Mutex<StickRepeatState> {
        REPEAT_STATE.get_or_init(|| {
            Mutex::new(StickRepeatState {
                mapper: MacOsGamepadDesktopMapper::default(),
                monitor: None,
                last_update: Instant::now(),
            })
        })
    }

    /// Processes a `KrpInputPacket::Gamepad` frame on macOS by translating it into native
    /// `PointerMouse`, `WheelScroll`, and `HidKey` packets and starting the on-demand 60Hz stick
    /// repeat worker only when an analog stick is held deflected.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_gamepad(
        monitor: &DesktopMonitorInfo,
        desktop_state: &mut DesktopInputState,
        buttons: u32,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
        dispatch_fn: fn(&DesktopMonitorInfo, &mut DesktopInputState, &KrpInputPacket) -> Result<(), String>,
    ) {
        let (packets, need_ticker) = {
            let Ok(mut guard) = state().lock() else {
                return;
            };
            guard.monitor = Some(monitor.clone());
            guard.last_update = Instant::now();
            let pkts = guard.mapper.apply_packet(buttons, lx, ly, rx, ry, lt, rt);
            (pkts, guard.mapper.has_active_sticks())
        };
        for pkt in &packets {
            let _ = dispatch_fn(monitor, desktop_state, pkt);
        }
        if need_ticker && !cfg!(test) {
            ensure_repeat_ticker(dispatch_fn);
        }
    }

    /// Releases all held macOS desktop-fallback gamepad keys/buttons and stops any active ticker.
    pub fn release_all_with_dispatch(
        monitor: &DesktopMonitorInfo,
        desktop_state: &mut DesktopInputState,
        dispatch_fn: fn(&DesktopMonitorInfo, &mut DesktopInputState, &KrpInputPacket) -> Result<(), String>,
    ) {
        let packets = {
            let Ok(mut guard) = state().lock() else {
                return;
            };
            guard.mapper.release_all_packets()
        };
        TICKER_RUNNING.store(false, Ordering::Release);
        for pkt in &packets {
            let _ = dispatch_fn(monitor, desktop_state, pkt);
        }
    }

    pub fn stop_repeat_ticker() {
        TICKER_RUNNING.store(false, Ordering::Release);
        if let Ok(mut guard) = state().lock() {
            let _ = guard.mapper.release_all_packets();
        }
    }

    fn ensure_repeat_ticker(
        dispatch_fn: fn(&DesktopMonitorInfo, &mut DesktopInputState, &KrpInputPacket) -> Result<(), String>,
    ) {
        if TICKER_RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("kuku-macos-gp-stick".to_owned())
            .spawn(move || {
                let mut local_state = DesktopInputState::default();
                while TICKER_RUNNING.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(16));
                    let (mon_opt, pkts, still_active) = {
                        let Ok(mut guard) = state().lock() else {
                            break;
                        };
                        // Safety cutoff: if controller went silent > 5s while deflected, auto-zero.
                        if guard.last_update.elapsed() > Duration::from_secs(5) {
                            let release = guard.mapper.release_all_packets();
                            (guard.monitor.clone(), release, false)
                        } else if !guard.mapper.has_active_sticks() {
                            (None, Vec::new(), false)
                        } else {
                            let step = guard.mapper.tick_sticks();
                            (guard.monitor.clone(), step, true)
                        }
                    };
                    if let Some(mon) = mon_opt {
                        for pkt in &pkts {
                            let _ = dispatch_fn(&mon, &mut local_state, pkt);
                        }
                    }
                    if !still_active {
                        break;
                    }
                }
                TICKER_RUNNING.store(false, Ordering::Release);
            });
    }
}

// =============================================================================
// macOS Native IOHIDManager Gamepad Reader (Zero-entitlement, Live Xbox Support)
// =============================================================================

#[cfg(target_os = "macos")]
mod macos_native_reader {
    use super::LocalGamepadSnapshot;
    use std::ffi::CStr;
    use std::os::raw::c_char;

    #[repr(C)]
    struct KukuMacosGamepadState {
        connected: i32,
        vendor_id: u16,
        product_id: u16,
        buttons: u32,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
        name: [c_char; 128],
    }

    unsafe extern "C" {
        fn kuku_macos_read_gamepad_state(out: *mut KukuMacosGamepadState) -> i32;
    }

    pub fn read_snapshot() -> LocalGamepadSnapshot {
        if cfg!(test) {
            // Still allow real probing in live/integration runs; safe no-op if no controller attached.
        }
        let mut raw = KukuMacosGamepadState {
            connected: 0,
            vendor_id: 0,
            product_id: 0,
            buttons: 0,
            lx: 0,
            ly: 0,
            rx: 0,
            ry: 0,
            lt: 0,
            rt: 0,
            name: [0; 128],
        };
        let ok = unsafe { kuku_macos_read_gamepad_state(&mut raw) };
        if ok == 0 || raw.connected == 0 {
            return LocalGamepadSnapshot::default();
        }
        let name = unsafe { CStr::from_ptr(raw.name.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_owned();
        LocalGamepadSnapshot {
            connected: true,
            name: if name.is_empty() {
                "Gamepad".to_owned()
            } else {
                name
            },
            vendor_id: raw.vendor_id,
            product_id: raw.product_id,
            buttons: raw.buttons,
            lx: raw.lx,
            ly: raw.ly,
            rx: raw.rx,
            ry: raw.ry,
            lt: raw.lt,
            rt: raw.rt,
        }
    }
}

// =============================================================================
// Windows Native Zero-SDK-Dep ViGEmBus Backend (`DeviceIoControl` + SetupAPI)
// =============================================================================

#[cfg(target_os = "windows")]
mod windows_vigem {
    use super::{
        GamepadHostCapabilities, IOCTL_VIGEM_CHECK_VERSION, IOCTL_VIGEM_PLUGIN_TARGET,
        IOCTL_VIGEM_UNPLUG_TARGET, IOCTL_VIGEM_WAIT_DEVICE_READY, IOCTL_XUSB_SUBMIT_REPORT,
        VIGEMBUS_DOWNLOAD_URL, VIRTUAL_GAMEPAD_IDLE_UNPLUG_MS, XusbReport,
        is_gamepad_packet_active, log_driver_warn_throttled, monotonic_ms, w3c_to_xusb_report,
    };
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};

    const VIGEM_COMMON_VERSION: u32 = 0x0001;
    const VIGEM_TARGET_XBOX360_WIRED: u32 = 0;
    const VIGEM_SLOT_SERIAL: u32 = 1;

    const DIGCF_PRESENT: u32 = 0x0000_0002;
    const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const ERROR_IO_PENDING: u32 = 997;
    const WAIT_OBJECT_0: u32 = 0;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // {96E42B22-F5E9-42F8-B043-ED0F932F014F}
    const GUID_DEVINTERFACE_BUSENUM_VIGEM: Guid = Guid {
        data1: 0x96E4_2B22,
        data2: 0xF5E9,
        data3: 0x42F8,
        data4: [0xB0, 0x43, 0xED, 0x0F, 0x93, 0x2F, 0x01, 0x4F],
    };

    #[repr(C)]
    struct SpDeviceInterfaceData {
        cb_size: u32,
        interface_class_guid: Guid,
        flags: u32,
        reserved: usize,
    }

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    #[repr(C)]
    struct VigemCheckVersion {
        size: u32,
        version: u32,
    }

    #[repr(C)]
    struct VigemPluginTarget {
        size: u32,
        serial_no: u32,
        target_type: u32,
        vendor_id: u16,
        product_id: u16,
    }

    #[repr(C)]
    struct VigemUnplugTarget {
        size: u32,
        serial_no: u32,
    }

    #[repr(C)]
    struct VigemWaitDeviceReady {
        size: u32,
        serial_no: u32,
    }

    #[repr(C)]
    struct XusbSubmitReport {
        size: u32,
        serial_no: u32,
        report: XusbReport,
    }

    type FnSetupDiGetClassDevsW =
        unsafe extern "system" fn(*const Guid, *const u16, *mut c_void, u32) -> *mut c_void;
    type FnSetupDiEnumDeviceInterfaces = unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        *const Guid,
        u32,
        *mut SpDeviceInterfaceData,
    ) -> i32;
    type FnSetupDiGetDeviceInterfaceDetailW = unsafe extern "system" fn(
        *mut c_void,
        *mut SpDeviceInterfaceData,
        *mut c_void,
        u32,
        *mut u32,
        *mut c_void,
    ) -> i32;
    type FnSetupDiDestroyDeviceInfoList = unsafe extern "system" fn(*mut c_void) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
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
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn CreateEventW(
            lp_event_attributes: *mut c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
        fn CancelIo(h_file: *mut c_void) -> i32;
        fn DeviceIoControl(
            h_device: *mut c_void,
            dw_io_control_code: u32,
            lp_in_buffer: *const c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn GetOverlappedResult(
            h_file: *mut c_void,
            lp_overlapped: *mut Overlapped,
            lp_number_of_bytes_transferred: *mut u32,
            b_wait: i32,
        ) -> i32;
        fn GetLastError() -> u32;
    }

    struct SetupApiFns {
        get_class_devs: FnSetupDiGetClassDevsW,
        enum_interfaces: FnSetupDiEnumDeviceInterfaces,
        get_detail: FnSetupDiGetDeviceInterfaceDetailW,
        destroy_list: FnSetupDiDestroyDeviceInfoList,
    }

    unsafe impl Send for SetupApiFns {}
    unsafe impl Sync for SetupApiFns {}

    static SETUP_API: OnceLock<Option<SetupApiFns>> = OnceLock::new();

    fn load_setup_api() -> Option<&'static SetupApiFns> {
        SETUP_API
            .get_or_init(|| unsafe {
                let mut dll: Vec<u16> = "setupapi.dll".encode_utf16().collect();
                dll.push(0);
                let h = LoadLibraryW(dll.as_ptr());
                if h.is_null() {
                    return None;
                }
                let p1 = GetProcAddress(h, c"SetupDiGetClassDevsW".as_ptr());
                let p2 = GetProcAddress(h, c"SetupDiEnumDeviceInterfaces".as_ptr());
                let p3 = GetProcAddress(h, c"SetupDiGetDeviceInterfaceDetailW".as_ptr());
                let p4 = GetProcAddress(h, c"SetupDiDestroyDeviceInfoList".as_ptr());
                if p1.is_null() || p2.is_null() || p3.is_null() || p4.is_null() {
                    return None;
                }
                Some(SetupApiFns {
                    get_class_devs: std::mem::transmute::<*const c_void, FnSetupDiGetClassDevsW>(p1),
                    enum_interfaces: std::mem::transmute::<
                        *const c_void,
                        FnSetupDiEnumDeviceInterfaces,
                    >(p2),
                    get_detail: std::mem::transmute::<
                        *const c_void,
                        FnSetupDiGetDeviceInterfaceDetailW,
                    >(p3),
                    destroy_list: std::mem::transmute::<
                        *const c_void,
                        FnSetupDiDestroyDeviceInfoList,
                    >(p4),
                })
            })
            .as_ref()
    }

    fn find_vigem_device_path() -> Option<Vec<u16>> {
        let api = load_setup_api()?;
        unsafe {
            let dev_info = (api.get_class_devs)(
                &GUID_DEVINTERFACE_BUSENUM_VIGEM,
                null(),
                null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if dev_info.is_null() || dev_info == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut iface_data = SpDeviceInterfaceData {
                cb_size: size_of::<SpDeviceInterfaceData>() as u32,
                interface_class_guid: Guid {
                    data1: 0,
                    data2: 0,
                    data3: 0,
                    data4: [0; 8],
                },
                flags: 0,
                reserved: 0,
            };
            let ok = (api.enum_interfaces)(
                dev_info,
                null(),
                &GUID_DEVINTERFACE_BUSENUM_VIGEM,
                0,
                &mut iface_data,
            );
            if ok == 0 {
                (api.destroy_list)(dev_info);
                return None;
            }
            let mut req_size: u32 = 0;
            let _ = (api.get_detail)(
                dev_info,
                &mut iface_data,
                null_mut(),
                0,
                &mut req_size,
                null_mut(),
            );
            if req_size <= 8 || req_size > 4096 {
                (api.destroy_list)(dev_info);
                return None;
            }
            let mut buf = vec![0u8; req_size as usize];
            // `SP_DEVICE_INTERFACE_DETAIL_DATA_W::cbSize` is 8 on 64-bit Windows, 6 on 32-bit.
            let cb_detail: u32 = if size_of::<usize>() == 8 { 8 } else { 6 };
            buf[..4].copy_from_slice(&cb_detail.to_le_bytes());
            let detail_ok = (api.get_detail)(
                dev_info,
                &mut iface_data,
                buf.as_mut_ptr() as *mut c_void,
                req_size,
                null_mut(),
                null_mut(),
            );
            (api.destroy_list)(dev_info);
            if detail_ok == 0 {
                return None;
            }
            let path_bytes = &buf[4..];
            let mut wide: Vec<u16> = path_bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .take_while(|&w| w != 0)
                .collect();
            if wide.is_empty() {
                return None;
            }
            wide.push(0);
            Some(wide)
        }
    }

    fn send_ioctl_sync<T>(handle: *mut c_void, ioctl: u32, payload: &T, timeout_ms: u32) -> bool {
        unsafe {
            let ev = CreateEventW(null_mut(), 1, 0, null());
            if ev.is_null() {
                return false;
            }
            let mut ov = Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: ev,
            };
            let mut transferred: u32 = 0;
            let res = DeviceIoControl(
                handle,
                ioctl,
                payload as *const T as *const c_void,
                size_of::<T>() as u32,
                null_mut(),
                0,
                &mut transferred,
                &mut ov,
            );
            let ok = if res != 0 {
                true
            } else if GetLastError() == ERROR_IO_PENDING {
                if WaitForSingleObject(ev, timeout_ms) == WAIT_OBJECT_0 {
                    GetOverlappedResult(handle, &mut ov, &mut transferred, 0) != 0
                } else {
                    let _ = CancelIo(handle);
                    false
                }
            } else {
                false
            };
            CloseHandle(ev);
            ok
        }
    }

    fn open_verified_bus_handle() -> Option<*mut c_void> {
        let path = find_vigem_device_path()?;
        unsafe {
            let h = CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                return None;
            }
            let check = VigemCheckVersion {
                size: size_of::<VigemCheckVersion>() as u32,
                version: VIGEM_COMMON_VERSION,
            };
            if !send_ioctl_sync(h, IOCTL_VIGEM_CHECK_VERSION, &check, 1500) {
                CloseHandle(h);
                return None;
            }
            Some(h)
        }
    }

    struct ActiveVigemSlot {
        handle: *mut c_void,
        serial_no: u32,
    }

    unsafe impl Send for ActiveVigemSlot {}

    impl Drop for ActiveVigemSlot {
        fn drop(&mut self) {
            if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
                let neutral = XusbSubmitReport {
                    size: size_of::<XusbSubmitReport>() as u32,
                    serial_no: self.serial_no,
                    report: XusbReport::default(),
                };
                let _ = send_ioctl_sync(self.handle, IOCTL_XUSB_SUBMIT_REPORT, &neutral, 500);
                let unplug = VigemUnplugTarget {
                    size: size_of::<VigemUnplugTarget>() as u32,
                    serial_no: self.serial_no,
                };
                let _ = send_ioctl_sync(self.handle, IOCTL_VIGEM_UNPLUG_TARGET, &unplug, 1000);
                unsafe {
                    CloseHandle(self.handle);
                }
                self.handle = null_mut();
            }
        }
    }

    static ACTIVE_SLOT: OnceLock<Mutex<Option<ActiveVigemSlot>>> = OnceLock::new();
    static LAST_ACTIVE_MS: AtomicU64 = AtomicU64::new(0);
    static WATCHDOG_RUNNING: AtomicBool = AtomicBool::new(false);
    static CACHED_PROBE: OnceLock<Mutex<(u64, bool)>> = OnceLock::new();

    fn slot_mutex() -> &'static Mutex<Option<ActiveVigemSlot>> {
        ACTIVE_SLOT.get_or_init(|| Mutex::new(None))
    }

    pub fn probe_capabilities(force: bool) -> GamepadHostCapabilities {
        let now = monotonic_ms();
        let cache = CACHED_PROBE.get_or_init(|| Mutex::new((0, false)));
        let ready = {
            let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            if !force && guard.0 != 0 && now.saturating_sub(guard.0) < 5_000 {
                guard.1
            } else {
                let detected = if let Some(h) = open_verified_bus_handle() {
                    unsafe {
                        CloseHandle(h);
                    }
                    true
                } else {
                    false
                };
                *guard = (now.max(1), detected);
                detected
            }
        };
        if ready {
            GamepadHostCapabilities {
                supported: true,
                virtual_gamepad_slots: 4,
                backend: "vigem_x360".to_owned(),
                driver_ready: true,
                driver_download_url: None,
            }
        } else {
            GamepadHostCapabilities {
                supported: false,
                virtual_gamepad_slots: 0,
                backend: "vigem_missing".to_owned(),
                driver_ready: false,
                driver_download_url: Some(VIGEMBUS_DOWNLOAD_URL.to_owned()),
            }
        }
    }

    fn ensure_watchdog() {
        if WATCHDOG_RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("kuku-vigem-idle".to_owned())
            .spawn(|| {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    let last = LAST_ACTIVE_MS.load(Ordering::Relaxed);
                    if last == 0 {
                        break;
                    }
                    if monotonic_ms().saturating_sub(last) >= VIRTUAL_GAMEPAD_IDLE_UNPLUG_MS {
                        unplug();
                        break;
                    }
                }
                WATCHDOG_RUNNING.store(false, Ordering::Release);
            });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn submit(
        buttons: u32,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
    ) -> Result<(), String> {
        let mut guard = slot_mutex().lock().map_err(|_| "vigem_lock_poisoned".to_owned())?;
        if guard.is_none() {
            if !is_gamepad_packet_active(buttons, lx, ly, rx, ry, lt, rt) {
                return Ok(());
            }
            let Some(handle) = open_verified_bus_handle() else {
                log_driver_warn_throttled(
                    "ViGEmBus driver not detected on Windows host; install Nefarius ViGEmBus to enable virtual Xbox 360 gamepad injection",
                );
                return Ok(());
            };
            let plugin = VigemPluginTarget {
                size: size_of::<VigemPluginTarget>() as u32,
                serial_no: VIGEM_SLOT_SERIAL,
                target_type: VIGEM_TARGET_XBOX360_WIRED,
                vendor_id: 0,
                product_id: 0,
            };
            if !send_ioctl_sync(handle, IOCTL_VIGEM_PLUGIN_TARGET, &plugin, 2500) {
                unsafe {
                    CloseHandle(handle);
                }
                log_driver_warn_throttled("ViGEmBus IOCTL_VIGEM_PLUGIN_TARGET failed");
                return Ok(());
            }
            let wait_ready = VigemWaitDeviceReady {
                size: size_of::<VigemWaitDeviceReady>() as u32,
                serial_no: VIGEM_SLOT_SERIAL,
            };
            let _ = send_ioctl_sync(handle, IOCTL_VIGEM_WAIT_DEVICE_READY, &wait_ready, 2500);
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "host.gamepad",
                "Plugged in virtual Xbox 360 gamepad via ViGEmBus (slot 1)",
            );
            *guard = Some(ActiveVigemSlot {
                handle,
                serial_no: VIGEM_SLOT_SERIAL,
            });
            ensure_watchdog();
        }

        LAST_ACTIVE_MS.store(monotonic_ms().max(1), Ordering::Relaxed);
        if let Some(slot) = guard.as_ref() {
            let report = w3c_to_xusb_report(buttons, lx, ly, rx, ry, lt, rt);
            let req = XusbSubmitReport {
                size: size_of::<XusbSubmitReport>() as u32,
                serial_no: slot.serial_no,
                report,
            };
            if !send_ioctl_sync(slot.handle, IOCTL_XUSB_SUBMIT_REPORT, &req, 500) {
                // Bus driver restarted or device dropped: tear down cleanly so next active packet re-plugs.
                *guard = None;
                LAST_ACTIVE_MS.store(0, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    pub fn unplug() {
        LAST_ACTIVE_MS.store(0, Ordering::Relaxed);
        if let Ok(mut guard) = slot_mutex().lock()
            && guard.take().is_some()
        {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "host.gamepad",
                "Unplugged virtual Xbox 360 gamepad (ViGEmBus)",
            );
        }
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    fn installer_cache_path() -> std::path::PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("KuKuRemote")
            .join("drivers")
            .join("vigembus")
            .join(super::VIGEMBUS_INSTALLER_FILENAME)
    }

    fn launch_elevated_installer(exe_path: &std::path::Path) -> Result<(), String> {
        let mut op: Vec<u16> = "runas".encode_utf16().collect();
        op.push(0);
        let mut file: Vec<u16> = exe_path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .collect();
        file.push(0);
        let mut params: Vec<u16> = "/passive /norestart".encode_utf16().collect();
        params.push(0);
        const SW_SHOWNORMAL: i32 = 1;
        let rc = unsafe {
            ShellExecuteW(
                null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                params.as_ptr(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if rc <= 32 {
            return Err(format!("UAC_OR_SHELL_EXECUTE_FAILED (code={rc})"));
        }
        Ok(())
    }

    pub fn run_driver_download_and_install(
        ui_port: Option<std::sync::Arc<dyn crate::ui_port::UiPort>>,
    ) {
        let dest = installer_cache_path();
        if let Some(parent) = dest.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            super::update_driver_install_status(
                ui_port.as_ref(),
                super::GamepadDriverInstallStatus {
                    state: "error".to_owned(),
                    progress_pct: 0,
                    downloaded_bytes: 0,
                    total_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                    driver_ready: false,
                    backend: "vigem_missing".to_owned(),
                    message: format!("failed to prepare driver cache dir: {e}"),
                    installer_path: None,
                },
            );
            return;
        }

        // Reuse already cached & SHA-256 verified installer if present.
        let cached_ok = std::fs::read(&dest)
            .ok()
            .is_some_and(|b| {
                super::compute_sha256_hex(&b).eq_ignore_ascii_case(super::VIGEMBUS_INSTALLER_SHA256)
            });

        if !cached_ok {
            let mut candidate_urls: Vec<(String, Option<&'static str>)> = Vec::with_capacity(3);
            if let Ok(custom) = std::env::var("KUKU_VIGEMBUS_INSTALLER_URL") {
                let trimmed = custom.trim();
                if !trimmed.is_empty() {
                    candidate_urls.push((trimmed.to_owned(), None));
                }
            }
            for url in super::vigembus_mirror_urls() {
                candidate_urls.push((url, Some(super::VIGEMBUS_INSTALLER_SHA256)));
            }

            let fetch_res: Result<Vec<u8>, String> = (|| {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| format!("tokio runtime init failed: {e}"))?;
                rt.block_on(async {
                    let proxy_mode =
                        kuku_remote::system_proxy::current_user_proxy_settings().mode;
                    let mut builder = reqwest::Client::builder()
                        .connect_timeout(std::time::Duration::from_secs(10))
                        .timeout(std::time::Duration::from_secs(90))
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

                    let mut last_err = String::from("no download mirrors available");
                    for (url, expected_sha) in &candidate_urls {
                        let resp = match client.get(url).send().await {
                            Ok(r) if r.status().is_success() => r,
                            Ok(r) => {
                                last_err = format!("HTTP {} from {url}", r.status());
                                continue;
                            }
                            Err(e) => {
                                last_err = format!("download failed ({url}): {e}");
                                continue;
                            }
                        };
                        let total = resp
                            .content_length()
                            .unwrap_or(super::VIGEMBUS_INSTALLER_SIZE_BYTES)
                            .max(1);
                        let mut buf = Vec::with_capacity(total as usize);
                        let mut resp = resp;
                        let mut last_pct: u8 = 0;
                        let mut read_err: Option<String> = None;
                        loop {
                            match resp.chunk().await {
                                Ok(Some(chunk)) => {
                                    buf.extend_from_slice(&chunk);
                                    let pct = (((buf.len() as u64) * 90) / total).min(90) as u8;
                                    if pct >= last_pct.saturating_add(3) || pct == 90 {
                                        last_pct = pct;
                                        super::update_driver_install_status(
                                            ui_port.as_ref(),
                                            super::GamepadDriverInstallStatus {
                                                state: "downloading".to_owned(),
                                                progress_pct: pct.max(1),
                                                downloaded_bytes: buf.len() as u64,
                                                total_bytes: total,
                                                driver_ready: false,
                                                backend: "vigem_missing".to_owned(),
                                                message: format!(
                                                    "downloading {}",
                                                    super::VIGEMBUS_INSTALLER_FILENAME
                                                ),
                                                installer_path: None,
                                            },
                                        );
                                    }
                                }
                                Ok(None) => break,
                                Err(e) => {
                                    read_err = Some(format!("stream read error ({url}): {e}"));
                                    break;
                                }
                            }
                        }
                        if let Some(err) = read_err {
                            last_err = err;
                            continue;
                        }
                        super::update_driver_install_status(
                            ui_port.as_ref(),
                            super::GamepadDriverInstallStatus {
                                state: "verifying".to_owned(),
                                progress_pct: 92,
                                downloaded_bytes: buf.len() as u64,
                                total_bytes: total,
                                driver_ready: false,
                                backend: "vigem_missing".to_owned(),
                                message: "verifying SHA-256".to_owned(),
                                installer_path: None,
                            },
                        );
                        if let Some(exp) = expected_sha {
                            let actual = super::compute_sha256_hex(&buf);
                            if !actual.eq_ignore_ascii_case(exp) {
                                last_err = format!(
                                    "SHA-256 mismatch from {url} (expected {exp}, got {actual})"
                                );
                                continue;
                            }
                        }
                        return Ok(buf);
                    }
                    Err(last_err)
                })
            })();

            let bytes = match fetch_res {
                Ok(b) => b,
                Err(err) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "host.gamepad",
                        &format!("ViGEmBus installer download failed: {err}"),
                    );
                    super::update_driver_install_status(
                        ui_port.as_ref(),
                        super::GamepadDriverInstallStatus {
                            state: "error".to_owned(),
                            progress_pct: 0,
                            downloaded_bytes: 0,
                            total_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                            driver_ready: false,
                            backend: "vigem_missing".to_owned(),
                            message: err,
                            installer_path: None,
                        },
                    );
                    return;
                }
            };

            let tmp = dest.with_extension("exe.part");
            if let Err(e) = std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &dest))
            {
                let _ = std::fs::remove_file(&tmp);
                super::update_driver_install_status(
                    ui_port.as_ref(),
                    super::GamepadDriverInstallStatus {
                        state: "error".to_owned(),
                        progress_pct: 0,
                        downloaded_bytes: bytes.len() as u64,
                        total_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                        driver_ready: false,
                        backend: "vigem_missing".to_owned(),
                        message: format!("failed to write installer: {e}"),
                        installer_path: None,
                    },
                );
                return;
            }
        }

        let path_str = dest.to_string_lossy().to_string();
        super::update_driver_install_status(
            ui_port.as_ref(),
            super::GamepadDriverInstallStatus {
                state: "installing".to_owned(),
                progress_pct: 95,
                downloaded_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                total_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                driver_ready: false,
                backend: "vigem_missing".to_owned(),
                message: "awaiting_uac_and_install".to_owned(),
                installer_path: Some(path_str.clone()),
            },
        );

        if let Err(err) = launch_elevated_installer(&dest) {
            super::update_driver_install_status(
                ui_port.as_ref(),
                super::GamepadDriverInstallStatus {
                    state: "error".to_owned(),
                    progress_pct: 92,
                    downloaded_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                    total_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                    driver_ready: false,
                    backend: "vigem_missing".to_owned(),
                    message: err,
                    installer_path: Some(path_str),
                },
            );
            return;
        }

        // Poll up to 45 seconds for the signed ViGEmBus driver interface to appear.
        for _ in 0..38 {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            let caps = probe_capabilities(true);
            if caps.driver_ready {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "host.gamepad",
                    "ViGEmBus virtual gamepad driver installed and verified ready",
                );
                super::update_driver_install_status(
                    ui_port.as_ref(),
                    super::GamepadDriverInstallStatus {
                        state: "installed".to_owned(),
                        progress_pct: 100,
                        downloaded_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                        total_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                        driver_ready: true,
                        backend: caps.backend,
                        message: "installed".to_owned(),
                        installer_path: Some(path_str),
                    },
                );
                return;
            }
        }

        super::update_driver_install_status(
            ui_port.as_ref(),
            super::GamepadDriverInstallStatus {
                state: "error".to_owned(),
                progress_pct: 95,
                downloaded_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                total_bytes: super::VIGEMBUS_INSTALLER_SIZE_BYTES,
                driver_ready: false,
                backend: "vigem_missing".to_owned(),
                message: "installer_launched_pending_verification".to_owned(),
                installer_path: Some(path_str),
            },
        );
    }
}

// =============================================================================
// Linux `/dev/uinput` Virtual Xbox 360 Backend
// =============================================================================

#[cfg(target_os = "linux")]
mod linux_uinput {
    use super::{
        GamepadHostCapabilities, VIRTUAL_GAMEPAD_IDLE_UNPLUG_MS, is_gamepad_packet_active,
        log_driver_warn_throttled, monotonic_ms,
    };
    use kuku_proto::{
        GAMEPAD_BTN_A, GAMEPAD_BTN_B, GAMEPAD_BTN_BACK, GAMEPAD_BTN_DPAD_DOWN,
        GAMEPAD_BTN_DPAD_LEFT, GAMEPAD_BTN_DPAD_RIGHT, GAMEPAD_BTN_DPAD_UP, GAMEPAD_BTN_GUIDE,
        GAMEPAD_BTN_L3, GAMEPAD_BTN_LB, GAMEPAD_BTN_LT, GAMEPAD_BTN_R3, GAMEPAD_BTN_RB,
        GAMEPAD_BTN_RT, GAMEPAD_BTN_START, GAMEPAD_BTN_X, GAMEPAD_BTN_Y,
    };
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::unix::io::AsRawFd;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};

    const EV_SYN: u16 = 0x00;
    const EV_KEY: u16 = 0x01;
    const EV_ABS: u16 = 0x03;
    const SYN_REPORT: u16 = 0x00;

    const BTN_SOUTH: u16 = 0x130;
    const BTN_EAST: u16 = 0x131;
    const BTN_NORTH: u16 = 0x133;
    const BTN_WEST: u16 = 0x134;
    const BTN_TL: u16 = 0x136;
    const BTN_TR: u16 = 0x137;
    const BTN_SELECT: u16 = 0x13a;
    const BTN_START: u16 = 0x13b;
    const BTN_MODE: u16 = 0x13c;
    const BTN_THUMBL: u16 = 0x13d;
    const BTN_THUMBR: u16 = 0x13e;

    const ABS_X: u16 = 0x00;
    const ABS_Y: u16 = 0x01;
    const ABS_Z: u16 = 0x02;
    const ABS_RX: u16 = 0x03;
    const ABS_RY: u16 = 0x04;
    const ABS_RZ: u16 = 0x05;
    const ABS_HAT0X: u16 = 0x10;
    const ABS_HAT0Y: u16 = 0x11;

    const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
    const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
    const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567;
    const UI_DEV_CREATE: libc::c_ulong = 0x5501;
    const UI_DEV_DESTROY: libc::c_ulong = 0x5502;
    const BUS_USB: u16 = 0x03;

    #[repr(C)]
    struct UinputUserDev {
        name: [u8; 80],
        id_bustype: u16,
        id_vendor: u16,
        id_product: u16,
        id_version: u16,
        ff_effects_max: u32,
        absmax: [i32; 64],
        absmin: [i32; 64],
        absfuzz: [i32; 64],
        absflat: [i32; 64],
    }

    #[repr(C)]
    struct InputEvent {
        tv_sec: libc::time_t,
        tv_usec: libc::suseconds_t,
        kind: u16,
        code: u16,
        value: i32,
    }

    struct ActiveUinputPad {
        file: File,
    }

    impl Drop for ActiveUinputPad {
        fn drop(&mut self) {
            unsafe {
                let _ = libc::ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY as _);
            }
        }
    }

    static ACTIVE_PAD: OnceLock<Mutex<Option<ActiveUinputPad>>> = OnceLock::new();
    static LAST_ACTIVE_MS: AtomicU64 = AtomicU64::new(0);
    static WATCHDOG_RUNNING: AtomicBool = AtomicBool::new(false);

    fn pad_mutex() -> &'static Mutex<Option<ActiveUinputPad>> {
        ACTIVE_PAD.get_or_init(|| Mutex::new(None))
    }

    pub fn probe_capabilities() -> GamepadHostCapabilities {
        let ok = OpenOptions::new().write(true).open("/dev/uinput").is_ok();
        if ok {
            GamepadHostCapabilities {
                supported: true,
                virtual_gamepad_slots: 1,
                backend: "uinput_x360".to_owned(),
                driver_ready: true,
                driver_download_url: None,
            }
        } else {
            GamepadHostCapabilities {
                supported: false,
                virtual_gamepad_slots: 0,
                backend: "uinput_unavailable".to_owned(),
                driver_ready: false,
                driver_download_url: None,
            }
        }
    }

    fn create_uinput_xbox360() -> Option<ActiveUinputPad> {
        let mut file = OpenOptions::new().write(true).open("/dev/uinput").ok()?;
        let fd = file.as_raw_fd();
        unsafe {
            if libc::ioctl(fd, UI_SET_EVBIT as _, libc::c_int::from(EV_KEY)) < 0
                || libc::ioctl(fd, UI_SET_EVBIT as _, libc::c_int::from(EV_ABS)) < 0
            {
                return None;
            }
            for &btn in &[
                BTN_SOUTH, BTN_EAST, BTN_NORTH, BTN_WEST, BTN_TL, BTN_TR, BTN_SELECT, BTN_START,
                BTN_MODE, BTN_THUMBL, BTN_THUMBR,
            ] {
                if libc::ioctl(fd, UI_SET_KEYBIT as _, libc::c_int::from(btn)) < 0 {
                    return None;
                }
            }
            for &abs in &[
                ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_HAT0X, ABS_HAT0Y,
            ] {
                if libc::ioctl(fd, UI_SET_ABSBIT as _, libc::c_int::from(abs)) < 0 {
                    return None;
                }
            }
        }
        let mut dev = UinputUserDev {
            name: [0; 80],
            id_bustype: BUS_USB,
            id_vendor: 0x045E,
            id_product: 0x028E,
            id_version: 0x0110,
            ff_effects_max: 0,
            absmax: [0; 64],
            absmin: [0; 64],
            absfuzz: [0; 64],
            absflat: [0; 64],
        };
        let label = b"Microsoft X-Box 360 pad";
        dev.name[..label.len()].copy_from_slice(label);
        for &idx in &[ABS_X as usize, ABS_Y as usize, ABS_RX as usize, ABS_RY as usize] {
            dev.absmin[idx] = -32_768;
            dev.absmax[idx] = 32_767;
            dev.absfuzz[idx] = 16;
            dev.absflat[idx] = 128;
        }
        for &idx in &[ABS_Z as usize, ABS_RZ as usize] {
            dev.absmin[idx] = 0;
            dev.absmax[idx] = 255;
        }
        for &idx in &[ABS_HAT0X as usize, ABS_HAT0Y as usize] {
            dev.absmin[idx] = -1;
            dev.absmax[idx] = 1;
        }
        let raw_bytes = unsafe {
            std::slice::from_raw_parts(
                std::ptr::from_ref(&dev).cast::<u8>(),
                std::mem::size_of::<UinputUserDev>(),
            )
        };
        if file.write_all(raw_bytes).is_err() {
            return None;
        }
        if unsafe { libc::ioctl(fd, UI_DEV_CREATE as _) } < 0 {
            return None;
        }
        Some(ActiveUinputPad { file })
    }

    fn write_ev(file: &mut File, kind: u16, code: u16, value: i32) {
        let ev = InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            kind,
            code,
            value,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                std::ptr::from_ref(&ev).cast::<u8>(),
                std::mem::size_of::<InputEvent>(),
            )
        };
        let _ = file.write_all(bytes);
    }

    fn ensure_watchdog() {
        if WATCHDOG_RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("kuku-uinput-gp-idle".to_owned())
            .spawn(|| {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    let last = LAST_ACTIVE_MS.load(Ordering::Relaxed);
                    if last == 0 {
                        break;
                    }
                    if monotonic_ms().saturating_sub(last) >= VIRTUAL_GAMEPAD_IDLE_UNPLUG_MS {
                        unplug();
                        break;
                    }
                }
                WATCHDOG_RUNNING.store(false, Ordering::Release);
            });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn submit(
        buttons: u32,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
    ) -> Result<(), String> {
        let mut guard = pad_mutex().lock().map_err(|_| "uinput_lock_poisoned".to_owned())?;
        if guard.is_none() {
            if !is_gamepad_packet_active(buttons, lx, ly, rx, ry, lt, rt) {
                return Ok(());
            }
            let Some(pad) = create_uinput_xbox360() else {
                log_driver_warn_throttled(
                    "/dev/uinput is not writable; grant uinput group permissions to enable virtual Xbox 360 gamepad",
                );
                return Ok(());
            };
            *guard = Some(pad);
            ensure_watchdog();
        }
        LAST_ACTIVE_MS.store(monotonic_ms().max(1), Ordering::Relaxed);
        if let Some(pad) = guard.as_mut() {
            let f = &mut pad.file;
            let btn_pairs = [
                (GAMEPAD_BTN_A, BTN_SOUTH),
                (GAMEPAD_BTN_B, BTN_EAST),
                (GAMEPAD_BTN_X, BTN_WEST),
                (GAMEPAD_BTN_Y, BTN_NORTH),
                (GAMEPAD_BTN_LB, BTN_TL),
                (GAMEPAD_BTN_RB, BTN_TR),
                (GAMEPAD_BTN_BACK, BTN_SELECT),
                (GAMEPAD_BTN_START, BTN_START),
                (GAMEPAD_BTN_GUIDE, BTN_MODE),
                (GAMEPAD_BTN_L3, BTN_THUMBL),
                (GAMEPAD_BTN_R3, BTN_THUMBR),
            ];
            for (mask, code) in btn_pairs {
                write_ev(f, EV_KEY, code, i32::from((buttons & mask) != 0));
            }
            let mut z = ((u32::from(lt) * 255 + 32_767) / 65_535) as i32;
            if z == 0 && (buttons & GAMEPAD_BTN_LT) != 0 {
                z = 255;
            }
            let mut rz = ((u32::from(rt) * 255 + 32_767) / 65_535) as i32;
            if rz == 0 && (buttons & GAMEPAD_BTN_RT) != 0 {
                rz = 255;
            }
            let hat_x = i32::from((buttons & GAMEPAD_BTN_DPAD_RIGHT) != 0)
                - i32::from((buttons & GAMEPAD_BTN_DPAD_LEFT) != 0);
            let hat_y = i32::from((buttons & GAMEPAD_BTN_DPAD_DOWN) != 0)
                - i32::from((buttons & GAMEPAD_BTN_DPAD_UP) != 0);
            write_ev(f, EV_ABS, ABS_X, i32::from(lx));
            write_ev(f, EV_ABS, ABS_Y, i32::from(ly));
            write_ev(f, EV_ABS, ABS_RX, i32::from(rx));
            write_ev(f, EV_ABS, ABS_RY, i32::from(ry));
            write_ev(f, EV_ABS, ABS_Z, z);
            write_ev(f, EV_ABS, ABS_RZ, rz);
            write_ev(f, EV_ABS, ABS_HAT0X, hat_x);
            write_ev(f, EV_ABS, ABS_HAT0Y, hat_y);
            write_ev(f, EV_SYN, SYN_REPORT, 0);
        }
        Ok(())
    }

    pub fn unplug() {
        LAST_ACTIVE_MS.store(0, Ordering::Relaxed);
        if let Ok(mut guard) = pad_mutex().lock() {
            let _ = guard.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vigem_ioctl_codes_match_official_bus_shared_header() {
        assert_eq!(IOCTL_VIGEM_PLUGIN_TARGET, 0x002A_A004);
        assert_eq!(IOCTL_VIGEM_UNPLUG_TARGET, 0x002A_A008);
        assert_eq!(IOCTL_VIGEM_CHECK_VERSION, 0x002A_A00C);
        assert_eq!(IOCTL_VIGEM_WAIT_DEVICE_READY, 0x002A_A010);
        assert_eq!(IOCTL_XUSB_SUBMIT_REPORT, 0x002A_A808);
        assert_eq!(std::mem::size_of::<XusbReport>(), 12);
    }

    #[test]
    fn w3c_to_xusb_maps_all_buttons_inverts_y_axes_and_scales_triggers() {
        let btns = GAMEPAD_BTN_A
            | GAMEPAD_BTN_X
            | GAMEPAD_BTN_LB
            | GAMEPAD_BTN_START
            | GAMEPAD_BTN_DPAD_UP
            | GAMEPAD_BTN_GUIDE
            | GAMEPAD_BTN_RT;
        // W3C ly = -32767 (UP) -> XInput s_thumb_ly = +32767 (UP)
        let rep = w3c_to_xusb_report(btns, 12_345, -32_767, -5_000, 32_767, 32_768, 0);
        assert_eq!(
            rep.w_buttons,
            XUSB_GAMEPAD_A
                | XUSB_GAMEPAD_X
                | XUSB_GAMEPAD_LEFT_SHOULDER
                | XUSB_GAMEPAD_START
                | XUSB_GAMEPAD_DPAD_UP
                | XUSB_GAMEPAD_GUIDE
        );
        assert_eq!(rep.s_thumb_lx, 12_345);
        assert_eq!(rep.s_thumb_ly, 32_767);
        assert_eq!(rep.s_thumb_rx, -5_000);
        assert_eq!(rep.s_thumb_ry, -32_767);
        assert!((127..=128).contains(&rep.b_left_trigger));
        // Digital RT bit with analog rt=0 synthesizes full trigger 255
        assert_eq!(rep.b_right_trigger, 255);
    }

    #[test]
    fn macos_desktop_mapper_translates_buttons_sticks_and_releases_cleanly() {
        let mut mapper = MacOsGamepadDesktopMapper::default();

        // Press A (Left Click) + D-Pad Up + push Left Stick right & Right Stick up
        let pkts = mapper.apply_packet(
            GAMEPAD_BTN_A | GAMEPAD_BTN_DPAD_UP,
            32_767,
            0,
            0,
            -32_767,
            0,
            0,
        );
        assert!(pkts.iter().any(|p| matches!(
            p,
            KrpInputPacket::PointerMouse {
                relative: true,
                buttons: 0x01,
                x_or_dx: 0,
                y_or_dy: 0
            }
        )));
        assert!(pkts.iter().any(|p| matches!(
            p,
            KrpInputPacket::HidKey {
                usb_hid_usage: 0x52,
                pressed: true,
                ..
            }
        )));
        assert!(pkts.iter().any(|p| matches!(
            p,
            KrpInputPacket::PointerMouse {
                relative: true,
                buttons: 0x01,
                x_or_dx,
                ..
            } if *x_or_dx > 0
        )));
        assert!(pkts.iter().any(|p| matches!(
            p,
            KrpInputPacket::WheelScroll { dy, .. } if *dy > 0.0
        )));
        assert!(mapper.has_active_sticks());

        // Release all cleanly releases held left click and ArrowUp
        let rel = mapper.release_all_packets();
        assert!(rel.iter().any(|p| matches!(
            p,
            KrpInputPacket::PointerMouse {
                relative: true,
                buttons: 0,
                ..
            }
        )));
        assert!(rel.iter().any(|p| matches!(
            p,
            KrpInputPacket::HidKey {
                usb_hid_usage: 0x52,
                pressed: false,
                ..
            }
        )));
        assert!(!mapper.has_active_sticks());
    }

    #[test]
    fn vigem_installer_mirrors_and_sha256_helper_are_pinned() {
        let mirrors = vigembus_mirror_urls();
        assert!(mirrors[0].starts_with("https://downloads.kukuvm.com/drivers/vigembus/v1.22.0/"));
        assert_eq!(
            mirrors[1],
            "https://github.com/nefarius/ViGEmBus/releases/download/v1.22.0/ViGEmBus_1.22.0_x64_x86_arm64.exe"
        );
        assert_eq!(VIGEMBUS_INSTALLER_SHA256.len(), 64);
        assert_eq!(
            compute_sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let st = get_driver_install_status();
        #[cfg(target_os = "macos")]
        {
            assert!(st.driver_ready);
            assert_eq!(st.state, "installed");
        }
        let _ = st;
    }

    #[test]
    fn host_capability_probe_and_local_native_reader_never_panic() {
        let caps = probe_host_capabilities();
        assert!(!caps.backend.is_empty());
        #[cfg(target_os = "macos")]
        {
            assert!(caps.supported);
            assert_eq!(caps.backend, "macos_desktop_fallback");
            assert_eq!(caps.virtual_gamepad_slots, 0);
        }
        let snap = read_local_native_gamepad();
        eprintln!(
            "[live-gamepad-probe] connected={} name={:?} vid=0x{:04X} pid=0x{:04X} btns=0x{:X} ls=({},{}) rs=({},{}) lt={} rt={}",
            snap.connected,
            snap.name,
            snap.vendor_id,
            snap.product_id,
            snap.buttons,
            snap.lx,
            snap.ly,
            snap.rx,
            snap.ry,
            snap.lt,
            snap.rt
        );
    }
}
