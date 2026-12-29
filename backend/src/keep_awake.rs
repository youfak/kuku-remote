//! Cross-platform background keep-awake / anti-sleep manager for `KuKu Remote`.
//!
//! - **macOS**: spawns `/usr/bin/caffeinate -i -s -w <pid>` (auto-exits if the app crashes) +
//!   sets `KEEP_AWAKE_FORCED` for `IOPMAssertion` / App Nap keep-awake. Optional session-only
//!   closed-lid mode elevates once via `osascript` to run `pmset -a disablesleep 1` alongside a
//!   detached watchdog that automatically restores `pmset -a disablesleep 0` within 2s after
//!   sentinel deletion or process exit. `prevent_lid_sleep` is NEVER persisted across restarts.
//! - **Windows**: sets `KEEP_AWAKE_FORCED` and reapplies `SetThreadExecutionState` /
//!   `PowerSetRequest` (`ES_SYSTEM_REQUIRED`) on the immortal `kuku-win-power` worker thread.
//! - **Linux**: spawns `systemd-inhibit --what=idle:sleep:handle-lid-switch` (with automatic
//!   fallback to `--what=idle:sleep` if the session denies lid-switch inhibition).

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
use std::sync::Mutex;
#[cfg(target_os = "macos")]
use std::sync::{Arc, Condvar, OnceLock};
#[cfg(target_os = "macos")]
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const KEEP_AWAKE_CONFIG_FILE: &str = "keep_awake.json";
pub const KEEP_AWAKE_LID_SENTINEL_FILE: &str = "keep_awake_lid.active";

static KEEP_AWAKE_FORCED: AtomicBool = AtomicBool::new(false);
static KEEP_AWAKE_ENABLED: AtomicBool = AtomicBool::new(false);
static KEEP_AWAKE_ONLY_ON_AC: AtomicBool = AtomicBool::new(false);
static KEEP_AWAKE_PAUSED_ON_BATTERY: AtomicBool = AtomicBool::new(false);
static KEEP_AWAKE_LID_ACTIVE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static KEEP_AWAKE_LID_PAUSED_ON_BATTERY: AtomicBool = AtomicBool::new(false);
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
static KEEP_AWAKE_TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
static KEEP_AWAKE_TRANSITION_LOCK: Mutex<()> = Mutex::new(());
#[cfg(target_os = "macos")]
static KEEP_AWAKE_LID_AUTH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
#[cfg(any(target_os = "macos", target_os = "windows"))]
static LAST_HOST_POWER_ARGS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static TEST_AC_POWER_OVERRIDE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[cfg(any(target_os = "macos", target_os = "linux"))]
static KEEP_AWAKE_CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);

#[cfg(target_os = "macos")]
type StatusChangeCallback = Arc<dyn Fn(KeepAwakeStatus) + Send + Sync>;

#[cfg(target_os = "macos")]
static STATUS_CHANGE_CALLBACK: Mutex<Option<StatusChangeCallback>> = Mutex::new(None);

#[cfg(target_os = "macos")]
struct PowerMonitorControl {
    running: bool,
    want_active: bool,
    data_dir: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
static POWER_MONITOR_CTRL: OnceLock<(Mutex<PowerMonitorControl>, Condvar)> = OnceLock::new();

#[cfg(target_os = "macos")]
fn power_monitor_ctrl() -> &'static (Mutex<PowerMonitorControl>, Condvar) {
    POWER_MONITOR_CTRL.get_or_init(|| {
        (
            Mutex::new(PowerMonitorControl {
                running: false,
                want_active: false,
                data_dir: None,
            }),
            Condvar::new(),
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeepAwakeStatus {
    pub supported: bool,
    pub enabled: bool,
    pub active: bool,
    pub prevent_lid_sleep: bool,
    pub lid_sleep_supported: bool,
    pub only_on_ac_power: bool,
    pub on_ac_power: Option<bool>,
    pub paused_on_battery: bool,
    pub platform: String,
    pub method: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct KeepAwakeConfig {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    only_on_ac_power: bool,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn kuku_macos_is_on_ac_power() -> i32;
}

/// Returns live AC power status (`Some(true)` on AC / desktop Mac without battery,
/// `Some(false)` on battery, `None` on platforms without AC detection).
pub fn is_on_ac_power() -> Option<bool> {
    #[cfg(test)]
    {
        match TEST_AC_POWER_OVERRIDE.load(Ordering::Acquire) {
            1 => return Some(false),
            2 => return Some(true),
            3 => return None,
            _ => {}
        }
    }
    #[cfg(target_os = "macos")]
    {
        if cfg!(test) {
            return Some(true);
        }
        Some(unsafe { kuku_macos_is_on_ac_power() != 0 })
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Pure decision function for whether background keep-awake should actively hold assertions.
///
/// - `!enabled` -> `false`
/// - `enabled && !only_on_ac_power` -> `true`
/// - `enabled && only_on_ac_power` -> `on_ac_power.unwrap_or(true)`
pub fn effective_keep_awake_active(
    enabled: bool,
    only_on_ac_power: bool,
    on_ac_power: Option<bool>,
) -> bool {
    if !enabled {
        false
    } else if !only_on_ac_power {
        true
    } else {
        on_ac_power.unwrap_or(true)
    }
}

fn is_paused_on_battery_state(
    enabled: bool,
    only_on_ac_power: bool,
    on_ac_power: Option<bool>,
) -> bool {
    enabled && only_on_ac_power && on_ac_power == Some(false)
}

/// Returns `true` when background keep-awake is currently actively forcing the host awake.
pub fn is_keep_awake_forced() -> bool {
    KEEP_AWAKE_FORCED.load(Ordering::Acquire)
}

/// Returns `true` when the user's background keep-awake preference toggle is enabled
/// (even if temporarily paused on battery power).
pub fn is_keep_awake_enabled() -> bool {
    KEEP_AWAKE_ENABLED.load(Ordering::Acquire)
}

/// Returns `true` when keep-awake is enabled with `only_on_ac_power` and currently paused on battery.
pub fn is_keep_awake_paused_on_battery() -> bool {
    KEEP_AWAKE_PAUSED_ON_BATTERY.load(Ordering::Acquire)
}

/// Registers an optional callback invoked on macOS whenever AC/battery transitions dynamically
/// pause or resume keep-awake.
#[cfg(target_os = "macos")]
pub fn set_status_change_callback<F>(cb: F)
where
    F: Fn(KeepAwakeStatus) + Send + Sync + 'static,
{
    if let Ok(mut guard) = STATUS_CHANGE_CALLBACK.lock() {
        *guard = Some(Arc::new(cb));
    }
}

#[cfg(target_os = "macos")]
fn notify_status_change(status: KeepAwakeStatus) {
    let cb = STATUS_CHANGE_CALLBACK
        .lock()
        .ok()
        .and_then(|guard| guard.clone());
    if let Some(cb) = cb {
        cb(status);
    }
}

/// Records the most recent `(listening, active_controllers)` host power assertion arguments so
/// toggling keep-awake reapplies the exact effective state without dropping active host assertions.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn record_host_power_args(listening: bool, active_controllers: usize) {
    let packed =
        ((u64::from(listening)) << 32) | ((active_controllers.min(u32::MAX as usize)) as u64);
    LAST_HOST_POWER_ARGS.store(packed, Ordering::Release);
}

fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(KEEP_AWAKE_CONFIG_FILE)
}

fn sentinel_path(data_dir: &Path) -> PathBuf {
    data_dir.join(KEEP_AWAKE_LID_SENTINEL_FILE)
}

fn load_config(data_dir: &Path) -> KeepAwakeConfig {
    let path = config_path(data_dir);
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<KeepAwakeConfig>(&raw).ok())
        .unwrap_or_default()
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
fn save_config(data_dir: &Path, cfg: &KeepAwakeConfig) -> Result<(), String> {
    if kuku_remote::portable::is_read_only_portable() {
        return Ok(());
    }
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("failed to create data directory {}: {e}", data_dir.display()))?;
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("failed to serialize keep-awake config: {e}"))?;
    let target = config_path(data_dir);
    let seq = KEEP_AWAKE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = data_dir.join(format!(
        "{KEEP_AWAKE_CONFIG_FILE}.tmp.{}.{seq}",
        std::process::id()
    ));
    fs::write(&tmp, json)
        .map_err(|e| format!("failed to write temp keep-awake config {}: {e}", tmp.display()))?;
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to replace keep-awake config {}: {e}",
            target.display()
        ));
    }
    Ok(())
}

/// Parses read-only `pmset -g` output and returns `true` when `SleepDisabled` is `1`.
pub fn parse_pmset_sleep_disabled(output: &str) -> bool {
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        if let Some(key) = parts.next()
            && key.eq_ignore_ascii_case("SleepDisabled")
        {
            return parts.next() == Some("1");
        }
    }
    false
}

#[cfg(any(target_os = "macos", test))]
fn shell_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

#[cfg(any(target_os = "macos", test))]
fn build_macos_lid_sleep_shell_cmd(pid: u32, sentinel: &Path, token: &str) -> String {
    let q_sentinel = shell_single_quote(&sentinel.to_string_lossy());
    let q_token = shell_single_quote(token);
    let inner = format!(
        "while /bin/kill -0 {pid} 2>/dev/null && [ -f {q_sentinel} ] && [ \"$(/bin/cat {q_sentinel} 2>/dev/null)\" = {q_token} ]; do /bin/sleep 2; done; if [ ! -f {q_sentinel} ] || [ \"$(/bin/cat {q_sentinel} 2>/dev/null)\" = {q_token} ]; then /usr/bin/pmset -a disablesleep 0; fi"
    );
    let q_inner = shell_single_quote(&inner);
    format!(
        "/usr/bin/pmset -a disablesleep 1 && ( /bin/sh -c {q_inner} </dev/null >/dev/null 2>&1 & )"
    )
}

#[cfg(target_os = "macos")]
fn run_macos_admin_shell(shell_cmd: &str) -> Result<(), String> {
    let escaped = shell_cmd.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("do shell script \"{escaped}\" with administrator privileges");
    let out = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .output()
        .map_err(|e| format!("无法调用 macOS 管理员授权组件: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if stderr.contains("-128") || stderr.to_ascii_lowercase().contains("canceled") {
            Err("已取消管理员密码授权".to_owned())
        } else if stderr.is_empty() {
            Err("管理员权限执行失败".to_owned())
        } else {
            Err(format!("管理员权限执行失败: {stderr}"))
        }
    }
}

#[cfg(target_os = "macos")]
fn read_pmset_sleep_disabled_live() -> bool {
    if cfg!(test) {
        return false;
    }
    std::process::Command::new("/usr/bin/pmset")
        .arg("-g")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_pmset_sleep_disabled(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or(false)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn is_child_alive() -> bool {
    let Ok(mut guard) = KEEP_AWAKE_CHILD.lock() else {
        return false;
    };
    if let Some(child) = guard.as_mut() {
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) | Err(_) => {
                *guard = None;
                false
            }
        }
    } else {
        false
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn stop_child() {
    let child_opt = KEEP_AWAKE_CHILD.lock().ok().and_then(|mut g| g.take());
    if let Some(mut child) = child_opt {
        #[cfg(target_os = "linux")]
        {
            let pid = child.id() as libc::pid_t;
            if pid > 0 {
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
            for _ in 0..15 {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
                    Err(_) => break,
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(target_os = "macos")]
fn start_macos_caffeinate() -> Result<(), String> {
    if cfg!(test) || is_child_alive() {
        return Ok(());
    }
    let pid = std::process::id().to_string();
    let child = std::process::Command::new("/usr/bin/caffeinate")
        .args(["-i", "-s", "-w", &pid])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn /usr/bin/caffeinate: {e}"))?;
    if let Ok(mut guard) = KEEP_AWAKE_CHILD.lock()
        && let Some(mut prev) = guard.replace(child)
    {
        let _ = prev.kill();
        let _ = prev.wait();
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn enable_macos_lid_sleep(data_dir: &Path) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    if KEEP_AWAKE_LID_AUTH_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("正在等待上一项合盖保活管理员授权，请稍候".to_owned());
    }
    struct AuthFlagReset;
    impl Drop for AuthFlagReset {
        fn drop(&mut self) {
            KEEP_AWAKE_LID_AUTH_IN_FLIGHT.store(false, Ordering::Release);
        }
    }
    let _auth_guard = AuthFlagReset;

    fs::create_dir_all(data_dir)
        .map_err(|e| format!("failed to create data directory {}: {e}", data_dir.display()))?;
    let sentinel = sentinel_path(data_dir);
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = KEEP_AWAKE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let token = format!("pid={pid};ts={nanos};seq={seq}");
    fs::write(&sentinel, &token)
        .map_err(|e| format!("failed to write lid-sleep sentinel {}: {e}", sentinel.display()))?;
    let shell_cmd = build_macos_lid_sleep_shell_cmd(pid, &sentinel, &token);
    if let Err(err) = run_macos_admin_shell(&shell_cmd) {
        let cur = fs::read_to_string(&sentinel).ok();
        if cur.as_deref() == Some(token.as_str()) {
            let _ = fs::remove_file(&sentinel);
            KEEP_AWAKE_LID_ACTIVE.store(false, Ordering::Release);
        }
        return Err(err);
    }
    KEEP_AWAKE_LID_ACTIVE.store(true, Ordering::Release);
    Ok(())
}

#[cfg(target_os = "macos")]
fn disable_macos_lid_sleep(data_dir: &Path) {
    let _ = fs::remove_file(sentinel_path(data_dir));
    KEEP_AWAKE_LID_ACTIVE.store(false, Ordering::Release);
}

#[cfg(target_os = "linux")]
fn spawn_linux_inhibit_mode(what: &str) -> Result<std::process::Child, String> {
    let mut child = std::process::Command::new("systemd-inhibit")
        .args([
            &format!("--what={what}"),
            "--who=KuKu Remote",
            "--why=KuKu Remote background keep-awake",
            "--mode=block",
            "sleep",
            "infinity",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn systemd-inhibit ({what}): {e}"))?;
    std::thread::sleep(std::time::Duration::from_millis(50));
    match child.try_wait() {
        Ok(None) => Ok(child),
        Ok(Some(status)) => Err(format!("systemd-inhibit ({what}) exited immediately: {status}")),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(format!("failed to probe systemd-inhibit ({what}): {e}"))
        }
    }
}

#[cfg(target_os = "linux")]
fn start_linux_inhibit(allow_lid_switch: bool) -> Result<bool, String> {
    if cfg!(test) {
        return Ok(allow_lid_switch);
    }
    if is_child_alive() {
        let already_lid = KEEP_AWAKE_LID_ACTIVE.load(Ordering::Acquire);
        if already_lid == allow_lid_switch {
            return Ok(already_lid);
        }
        stop_child();
    }
    let (child, lid_active) = if allow_lid_switch {
        match spawn_linux_inhibit_mode("idle:sleep:handle-lid-switch") {
            Ok(c) => (c, true),
            Err(_) => {
                let c = spawn_linux_inhibit_mode("idle:sleep")?;
                (c, false)
            }
        }
    } else {
        let c = spawn_linux_inhibit_mode("idle:sleep")?;
        (c, false)
    };
    if let Ok(mut guard) = KEEP_AWAKE_CHILD.lock()
        && let Some(mut prev) = guard.replace(child)
    {
        let _ = prev.kill();
        let _ = prev.wait();
    }
    KEEP_AWAKE_LID_ACTIVE.store(lid_active, Ordering::Release);
    Ok(lid_active)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn reapply_platform_power_assertion() {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let packed = LAST_HOST_POWER_ARGS.load(Ordering::Acquire);
        let listening = (packed >> 32) != 0;
        let active = (packed & 0xFFFF_FFFF) as usize;
        crate::desktop_host::sync_host_power_keepawake(listening, active);
    }
}

fn current_platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

#[cfg(target_os = "macos")]
fn sync_macos_ac_power_state(data_dir: &Path) -> Option<KeepAwakeStatus> {
    let changed = {
        let _transition_guard = KEEP_AWAKE_TRANSITION_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let enabled = KEEP_AWAKE_ENABLED.load(Ordering::Acquire);
        let only_on_ac = KEEP_AWAKE_ONLY_ON_AC.load(Ordering::Acquire);
        if !enabled || !only_on_ac {
            return None;
        }
        let on_ac = is_on_ac_power();
        let should_be_active = effective_keep_awake_active(enabled, only_on_ac, on_ac);
        let paused = is_paused_on_battery_state(enabled, only_on_ac, on_ac);
        let was_forced = KEEP_AWAKE_FORCED.load(Ordering::Acquire);
        let was_paused = KEEP_AWAKE_PAUSED_ON_BATTERY.load(Ordering::Acquire);
        if should_be_active == was_forced && paused == was_paused {
            false
        } else {
            KEEP_AWAKE_FORCED.store(should_be_active, Ordering::Release);
            KEEP_AWAKE_PAUSED_ON_BATTERY.store(paused, Ordering::Release);
            if should_be_active {
                if let Err(err) = start_macos_caffeinate() {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "power.keep_awake",
                        &format!("failed to resume macOS caffeinate on AC power: {err}"),
                    );
                }
                reapply_platform_power_assertion();
                if KEEP_AWAKE_LID_PAUSED_ON_BATTERY.swap(false, Ordering::AcqRel) {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "power.keep_awake",
                        "AC power restored; resumed background keep-awake (closed-lid sleep prevention requires manual re-enable)",
                    );
                } else {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "power.keep_awake",
                        "AC power connected; resumed background keep-awake",
                    );
                }
            } else {
                stop_child();
                let had_lid = KEEP_AWAKE_LID_ACTIVE.load(Ordering::Acquire)
                    || sentinel_path(data_dir).is_file();
                if had_lid {
                    disable_macos_lid_sleep(data_dir);
                    KEEP_AWAKE_LID_PAUSED_ON_BATTERY.store(true, Ordering::Release);
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "power.keep_awake",
                        "switched to battery power; paused keep-awake and released closed-lid sleep prevention",
                    );
                } else {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "power.keep_awake",
                        "switched to battery power; paused background keep-awake",
                    );
                }
                reapply_platform_power_assertion();
            }
            true
        }
    };
    if changed {
        Some(get_status(data_dir))
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn ensure_macos_power_monitor(data_dir: &Path, want_active: bool) {
    if cfg!(test) {
        return;
    }
    let (lock, cvar) = power_monitor_ctrl();
    let mut ctrl = lock.lock().unwrap_or_else(|e| e.into_inner());
    ctrl.want_active = want_active;
    if want_active {
        ctrl.data_dir = Some(data_dir.to_path_buf());
        if !ctrl.running {
            ctrl.running = true;
            let spawn_res = std::thread::Builder::new()
                .name("kuku-keepawake-ac-mon".to_owned())
                .spawn(|| {
                    loop {
                        let poll_dir = {
                            let (lock, cvar) = power_monitor_ctrl();
                            let mut ctrl = lock.lock().unwrap_or_else(|e| e.into_inner());
                            if !ctrl.want_active {
                                ctrl.running = false;
                                return;
                            }
                            let (guard, _) = cvar
                                .wait_timeout(ctrl, Duration::from_secs(5))
                                .unwrap_or_else(|e| e.into_inner());
                            ctrl = guard;
                            if !ctrl.want_active {
                                ctrl.running = false;
                                return;
                            }
                            match ctrl.data_dir.clone() {
                                Some(dir) => dir,
                                None => continue,
                            }
                        };
                        if let Some(status) = sync_macos_ac_power_state(&poll_dir) {
                            notify_status_change(status);
                        }
                    }
                });
            if let Err(err) = spawn_res {
                ctrl.running = false;
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "power.keep_awake",
                    &format!("failed to spawn macOS AC power monitor thread: {err}"),
                );
            }
        }
    }
    cvar.notify_all();
}

/// Returns the current live keep-awake status.
pub fn get_status(data_dir: &Path) -> KeepAwakeStatus {
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
        allow(unused_variables)
    )]
    let (enabled, only_on_ac_power) = if kuku_remote::portable::is_read_only_portable() {
        (
            KEEP_AWAKE_ENABLED.load(Ordering::Acquire),
            KEEP_AWAKE_ONLY_ON_AC.load(Ordering::Acquire),
        )
    } else {
        let cfg = load_config(data_dir);
        (cfg.enabled, cfg.only_on_ac_power)
    };
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
        allow(unused_variables)
    )]
    let on_ac_power = is_on_ac_power();
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
        allow(unused_variables)
    )]
    let paused_on_battery = is_paused_on_battery_state(enabled, only_on_ac_power, on_ac_power);
    let platform = current_platform_name().to_owned();

    #[cfg(target_os = "macos")]
    {
        let child_alive = is_child_alive();
        let forced = is_keep_awake_forced();
        let sentinel_present = sentinel_path(data_dir).is_file();
        let prevent_lid_sleep = sentinel_present && read_pmset_sleep_disabled_live();
        let active = child_alive || forced || prevent_lid_sleep;
        let method = if prevent_lid_sleep {
            "caffeinate+pmset_disablesleep"
        } else if child_alive || forced {
            "caffeinate"
        } else {
            "idle"
        };
        let detail = if prevent_lid_sleep {
            "caffeinate active with session closed-lid sleep disabled".to_owned()
        } else if child_alive {
            "caffeinate preventing idle and system sleep".to_owned()
        } else if forced {
            "IOPMAssertion keep-awake active".to_owned()
        } else if paused_on_battery {
            "paused while on battery power (only-on-AC enabled)".to_owned()
        } else if sentinel_present {
            "closed-lid sleep sentinel present; awaiting pmset state".to_owned()
        } else {
            String::new()
        };
        KeepAwakeStatus {
            supported: true,
            enabled,
            active,
            prevent_lid_sleep,
            lid_sleep_supported: true,
            only_on_ac_power,
            on_ac_power,
            paused_on_battery,
            platform,
            method: method.to_owned(),
            detail,
        }
    }

    #[cfg(target_os = "windows")]
    {
        let active = is_keep_awake_forced();
        let method = if active {
            "win32_power_request"
        } else {
            "idle"
        };
        let detail = if active {
            "SetThreadExecutionState / PowerSetRequest (ES_SYSTEM_REQUIRED) active".to_owned()
        } else {
            String::new()
        };
        KeepAwakeStatus {
            supported: true,
            enabled,
            active,
            prevent_lid_sleep: false,
            lid_sleep_supported: false,
            only_on_ac_power,
            on_ac_power,
            paused_on_battery,
            platform,
            method: method.to_owned(),
            detail,
        }
    }

    #[cfg(target_os = "linux")]
    {
        let child_alive = is_child_alive();
        let lid_active = child_alive && KEEP_AWAKE_LID_ACTIVE.load(Ordering::Acquire);
        let method = if child_alive {
            "systemd_inhibit"
        } else {
            "idle"
        };
        let detail = if lid_active {
            "systemd-inhibit blocking idle, sleep, and lid switch".to_owned()
        } else if child_alive {
            "systemd-inhibit blocking idle and sleep".to_owned()
        } else {
            String::new()
        };
        KeepAwakeStatus {
            supported: true,
            enabled,
            active: child_alive,
            prevent_lid_sleep: lid_active,
            lid_sleep_supported: true,
            only_on_ac_power,
            on_ac_power,
            paused_on_battery,
            platform,
            method: method.to_owned(),
            detail,
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        KeepAwakeStatus {
            supported: false,
            enabled: false,
            active: false,
            prevent_lid_sleep: false,
            lid_sleep_supported: false,
            only_on_ac_power: false,
            on_ac_power: None,
            paused_on_battery: false,
            platform,
            method: "idle".to_owned(),
            detail: "unsupported platform".to_owned(),
        }
    }
}

/// Restores persisted standard keep-awake preference on desktop startup and removes any stale
/// `keep_awake_lid.active` sentinel left over from an abnormal exit.
pub fn restore_from_disk(data_dir: &Path) {
    let _ = fs::remove_file(sentinel_path(data_dir));
    KEEP_AWAKE_LID_ACTIVE.store(false, Ordering::Release);
    #[cfg(target_os = "macos")]
    KEEP_AWAKE_LID_PAUSED_ON_BATTERY.store(false, Ordering::Release);

    let cfg = load_config(data_dir);
    let on_ac = is_on_ac_power();
    let effective = effective_keep_awake_active(cfg.enabled, cfg.only_on_ac_power, on_ac);
    let paused = is_paused_on_battery_state(cfg.enabled, cfg.only_on_ac_power, on_ac);

    KEEP_AWAKE_ENABLED.store(cfg.enabled, Ordering::Release);
    KEEP_AWAKE_ONLY_ON_AC.store(cfg.only_on_ac_power, Ordering::Release);
    KEEP_AWAKE_FORCED.store(effective, Ordering::Release);
    KEEP_AWAKE_PAUSED_ON_BATTERY.store(paused, Ordering::Release);

    #[cfg(target_os = "macos")]
    {
        if effective {
            if let Err(err) = start_macos_caffeinate() {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "power.keep_awake",
                    &format!("failed to restore macOS caffeinate: {err}"),
                );
            }
        } else {
            stop_child();
        }
        reapply_platform_power_assertion();
        ensure_macos_power_monitor(data_dir, cfg.enabled && cfg.only_on_ac_power);
    }
    #[cfg(target_os = "windows")]
    {
        if effective {
            reapply_platform_power_assertion();
        }
    }
    #[cfg(target_os = "linux")]
    {
        if effective && let Err(err) = start_linux_inhibit(true) {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "power.keep_awake",
                &format!("failed to restore Linux systemd-inhibit: {err}"),
            );
        }
    }
}

/// Cleanly disables keep-awake during process shutdown: stops the AC power monitor, deletes the
/// closed-lid sentinel so the watchdog restores `pmset -a disablesleep 0` within 2s, clears
/// `KEEP_AWAKE_FORCED`, and kills & reaps any spawned helper process.
pub fn shutdown(data_dir: &Path) {
    #[cfg(target_os = "macos")]
    {
        ensure_macos_power_monitor(data_dir, false);
        KEEP_AWAKE_LID_PAUSED_ON_BATTERY.store(false, Ordering::Release);
    }
    let _ = fs::remove_file(sentinel_path(data_dir));
    KEEP_AWAKE_LID_ACTIVE.store(false, Ordering::Release);
    KEEP_AWAKE_FORCED.store(false, Ordering::Release);
    KEEP_AWAKE_PAUSED_ON_BATTERY.store(false, Ordering::Release);

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    stop_child();

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    reapply_platform_power_assertion();
}

/// Updates standard keep-awake (`enabled`, persisted), AC-only restriction (`only_on_ac_power`,
/// persisted), and optional closed-lid sleep prevention (`prevent_lid_sleep`, session-only on
/// macOS, never persisted).
pub fn set_preferences(
    data_dir: &Path,
    enabled: Option<bool>,
    prevent_lid_sleep: Option<bool>,
    only_on_ac_power: Option<bool>,
) -> Result<KeepAwakeStatus, String> {
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (enabled, prevent_lid_sleep, only_on_ac_power);
        Ok(get_status(data_dir))
    }

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        // On macOS, check AC-only restriction and run interactive `osascript` admin authorization
        // outside the transition lock.
        #[cfg(target_os = "macos")]
        let mut lid_enabled_this_call = false;
        #[cfg(target_os = "macos")]
        if prevent_lid_sleep == Some(true) {
            let preview_only_on_ac = only_on_ac_power.unwrap_or_else(|| {
                if kuku_remote::portable::is_read_only_portable() {
                    KEEP_AWAKE_ONLY_ON_AC.load(Ordering::Acquire)
                } else {
                    load_config(data_dir).only_on_ac_power
                }
            });
            if preview_only_on_ac && is_on_ac_power() == Some(false) {
                return Err(
                    "当前使用电池供电且已开启“仅在连接电源时开启”，请先接通电源或关闭该限制后再开启合盖不休眠"
                        .to_owned(),
                );
            }
            enable_macos_lid_sleep(data_dir)?;
            lid_enabled_this_call = true;
        }

        let _transition_guard = KEEP_AWAKE_TRANSITION_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (prev_enabled, prev_only_on_ac) = if kuku_remote::portable::is_read_only_portable() {
            (
                KEEP_AWAKE_ENABLED.load(Ordering::Acquire),
                KEEP_AWAKE_ONLY_ON_AC.load(Ordering::Acquire),
            )
        } else {
            let cfg = load_config(data_dir);
            (cfg.enabled, cfg.only_on_ac_power)
        };
        let next_enabled = match (enabled, prevent_lid_sleep) {
            (_, Some(true)) => true,
            (Some(val), _) => val,
            (None, _) => prev_enabled,
        };
        let next_only_on_ac = only_on_ac_power.unwrap_or(prev_only_on_ac);
        let next_cfg = KeepAwakeConfig {
            enabled: next_enabled,
            only_on_ac_power: next_only_on_ac,
        };

        #[cfg(target_os = "windows")]
        {
            if prevent_lid_sleep == Some(true) {
                return Err("closed-lid sleep prevention is not supported on Windows".to_owned());
            }
            save_config(data_dir, &next_cfg)?;
            let effective =
                effective_keep_awake_active(next_enabled, next_only_on_ac, is_on_ac_power());
            KEEP_AWAKE_ENABLED.store(next_enabled, Ordering::Release);
            KEEP_AWAKE_ONLY_ON_AC.store(next_only_on_ac, Ordering::Release);
            KEEP_AWAKE_FORCED.store(effective, Ordering::Release);
            KEEP_AWAKE_PAUSED_ON_BATTERY.store(false, Ordering::Release);
            reapply_platform_power_assertion();
            Ok(get_status(data_dir))
        }

        #[cfg(target_os = "macos")]
        {
            if prevent_lid_sleep == Some(false) {
                disable_macos_lid_sleep(data_dir);
                KEEP_AWAKE_LID_PAUSED_ON_BATTERY.store(false, Ordering::Release);
            }

            let on_ac = is_on_ac_power();
            let effective = effective_keep_awake_active(next_enabled, next_only_on_ac, on_ac);
            let paused = is_paused_on_battery_state(next_enabled, next_only_on_ac, on_ac);

            if effective {
                let res = (|| -> Result<(), String> {
                    start_macos_caffeinate()?;
                    save_config(data_dir, &next_cfg)?;
                    Ok(())
                })();
                if let Err(err) = res {
                    if lid_enabled_this_call {
                        disable_macos_lid_sleep(data_dir);
                    }
                    return Err(err);
                }
                KEEP_AWAKE_ENABLED.store(true, Ordering::Release);
                KEEP_AWAKE_ONLY_ON_AC.store(next_only_on_ac, Ordering::Release);
                KEEP_AWAKE_FORCED.store(true, Ordering::Release);
                KEEP_AWAKE_PAUSED_ON_BATTERY.store(false, Ordering::Release);
                KEEP_AWAKE_LID_PAUSED_ON_BATTERY.store(false, Ordering::Release);
                reapply_platform_power_assertion();
                ensure_macos_power_monitor(data_dir, next_only_on_ac);
            } else {
                if let Err(err) = save_config(data_dir, &next_cfg) {
                    if lid_enabled_this_call {
                        disable_macos_lid_sleep(data_dir);
                    }
                    return Err(err);
                }
                let had_lid = KEEP_AWAKE_LID_ACTIVE.load(Ordering::Acquire)
                    || sentinel_path(data_dir).is_file();
                disable_macos_lid_sleep(data_dir);
                KEEP_AWAKE_LID_PAUSED_ON_BATTERY
                    .store(paused && had_lid, Ordering::Release);
                KEEP_AWAKE_ENABLED.store(next_enabled, Ordering::Release);
                KEEP_AWAKE_ONLY_ON_AC.store(next_only_on_ac, Ordering::Release);
                KEEP_AWAKE_FORCED.store(false, Ordering::Release);
                KEEP_AWAKE_PAUSED_ON_BATTERY.store(paused, Ordering::Release);
                stop_child();
                reapply_platform_power_assertion();
                ensure_macos_power_monitor(data_dir, next_enabled && next_only_on_ac);
            }
            Ok(get_status(data_dir))
        }

        #[cfg(target_os = "linux")]
        {
            let want_lid = match prevent_lid_sleep {
                Some(v) => v,
                None => KEEP_AWAKE_LID_ACTIVE.load(Ordering::Acquire),
            };
            if next_enabled {
                let lid_active = start_linux_inhibit(want_lid)?;
                save_config(data_dir, &next_cfg)?;
                KEEP_AWAKE_ENABLED.store(true, Ordering::Release);
                KEEP_AWAKE_ONLY_ON_AC.store(next_only_on_ac, Ordering::Release);
                KEEP_AWAKE_FORCED.store(true, Ordering::Release);
                KEEP_AWAKE_PAUSED_ON_BATTERY.store(false, Ordering::Release);
                if prevent_lid_sleep == Some(true) && !lid_active {
                    return Err(
                        "systemd-inhibit denied handle-lid-switch; fell back to idle:sleep".to_owned(),
                    );
                }
            } else {
                save_config(data_dir, &next_cfg)?;
                KEEP_AWAKE_ENABLED.store(false, Ordering::Release);
                KEEP_AWAKE_ONLY_ON_AC.store(next_only_on_ac, Ordering::Release);
                KEEP_AWAKE_FORCED.store(false, Ordering::Release);
                KEEP_AWAKE_PAUSED_ON_BATTERY.store(false, Ordering::Release);
                KEEP_AWAKE_LID_ACTIVE.store(false, Ordering::Release);
                stop_child();
            }
            Ok(get_status(data_dir))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_SERIAL_LOCK: Mutex<()> = Mutex::new(());

    struct AcPowerOverrideGuard;
    impl AcPowerOverrideGuard {
        fn set(val: Option<bool>) -> Self {
            let code = match val {
                Some(false) => 1,
                Some(true) => 2,
                None => 3,
            };
            TEST_AC_POWER_OVERRIDE.store(code, Ordering::Release);
            Self
        }
    }
    impl Drop for AcPowerOverrideGuard {
        fn drop(&mut self) {
            TEST_AC_POWER_OVERRIDE.store(0, Ordering::Release);
        }
    }

    fn unique_test_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "kuku-keep-awake-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_status_is_disabled() {
        let _guard = TEST_SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_test_dir("default");
        shutdown(&dir);
        let cfg = load_config(&dir);
        assert!(!cfg.enabled);
        assert!(!cfg.only_on_ac_power);
        let status = get_status(&dir);
        assert!(!status.enabled);
        assert!(!status.only_on_ac_power);
        assert!(!status.paused_on_battery);
        assert!(!status.prevent_lid_sleep);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_keep_awake_active_full_matrix() {
        // Disabled: always false regardless of AC setting or power source
        assert!(!effective_keep_awake_active(false, false, Some(true)));
        assert!(!effective_keep_awake_active(false, false, Some(false)));
        assert!(!effective_keep_awake_active(false, false, None));
        assert!(!effective_keep_awake_active(false, true, Some(true)));
        assert!(!effective_keep_awake_active(false, true, Some(false)));
        assert!(!effective_keep_awake_active(false, true, None));

        // Enabled without AC restriction: always true
        assert!(effective_keep_awake_active(true, false, Some(true)));
        assert!(effective_keep_awake_active(true, false, Some(false)));
        assert!(effective_keep_awake_active(true, false, None));

        // Enabled with AC restriction: active on AC or desktop/unknown (None), paused on battery
        assert!(effective_keep_awake_active(true, true, Some(true)));
        assert!(!effective_keep_awake_active(true, true, Some(false)));
        assert!(effective_keep_awake_active(true, true, None));
    }

    #[test]
    fn legacy_config_without_only_on_ac_power_defaults_to_false() {
        let _guard = TEST_SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_test_dir("legacy");
        fs::write(config_path(&dir), r#"{"enabled": true}"#).unwrap();
        let cfg = load_config(&dir);
        assert!(cfg.enabled);
        assert!(!cfg.only_on_ac_power);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_persistence_round_trip_never_persists_lid_sleep() {
        let _guard = TEST_SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_test_dir("persist");
        save_config(
            &dir,
            &KeepAwakeConfig {
                enabled: true,
                only_on_ac_power: true,
            },
        )
        .unwrap();
        let raw = fs::read_to_string(config_path(&dir)).unwrap();
        assert!(raw.contains("\"enabled\": true"));
        assert!(raw.contains("\"only_on_ac_power\": true"));
        assert!(!raw.contains("prevent_lid_sleep"));
        let loaded = load_config(&dir);
        assert!(loaded.enabled);
        assert!(loaded.only_on_ac_power);

        save_config(
            &dir,
            &KeepAwakeConfig {
                enabled: false,
                only_on_ac_power: false,
            },
        )
        .unwrap();
        let loaded = load_config(&dir);
        assert!(!loaded.enabled);
        assert!(!loaded.only_on_ac_power);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_preferences_persists_and_preserves_only_on_ac_power_and_tracks_battery_pause() {
        let _guard = TEST_SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_test_dir("ac_prefs");
        shutdown(&dir);

        // Start on AC power: enable keep-awake with only_on_ac_power = true
        let _ac_guard = AcPowerOverrideGuard::set(Some(true));
        let st = set_preferences(&dir, Some(true), None, Some(true)).unwrap();
        assert!(st.enabled);
        assert!(st.only_on_ac_power);
        assert_eq!(st.on_ac_power, Some(true));
        assert!(!st.paused_on_battery);
        assert!(is_keep_awake_enabled());
        assert!(is_keep_awake_forced());
        assert!(!is_keep_awake_paused_on_battery());

        // Passing only_on_ac_power = None (e.g., tray toggle / legacy UI) preserves only_on_ac_power
        let st_off = set_preferences(&dir, Some(false), None, None).unwrap();
        assert!(!st_off.enabled);
        assert!(st_off.only_on_ac_power);
        assert!(!st_off.paused_on_battery);
        assert!(!is_keep_awake_enabled());
        assert!(!is_keep_awake_forced());

        // Switch to battery power and re-enable keep-awake with only_on_ac_power still true
        let _bat_guard = AcPowerOverrideGuard::set(Some(false));
        let st_bat = set_preferences(&dir, Some(true), None, None).unwrap();
        assert!(st_bat.enabled);
        assert!(st_bat.only_on_ac_power);
        assert_eq!(st_bat.on_ac_power, Some(false));
        assert!(st_bat.paused_on_battery);
        assert!(is_keep_awake_enabled());
        #[cfg(target_os = "macos")]
        {
            assert!(!st_bat.active);
            assert!(!is_keep_awake_forced());
            assert!(is_keep_awake_paused_on_battery());
        }

        // Dynamic power transition on macOS: Battery -> AC -> Battery
        #[cfg(target_os = "macos")]
        {
            let _ac_again = AcPowerOverrideGuard::set(Some(true));
            let resumed = sync_macos_ac_power_state(&dir).expect("should detect AC resume");
            assert!(resumed.enabled);
            assert!(resumed.only_on_ac_power);
            assert!(resumed.active);
            assert!(!resumed.paused_on_battery);
            assert!(is_keep_awake_forced());
            assert!(!is_keep_awake_paused_on_battery());

            let _bat_again = AcPowerOverrideGuard::set(Some(false));
            let paused = sync_macos_ac_power_state(&dir).expect("should detect battery pause");
            assert!(paused.enabled);
            assert!(paused.only_on_ac_power);
            assert!(!paused.active);
            assert!(paused.paused_on_battery);
            assert!(!is_keep_awake_forced());
            assert!(is_keep_awake_paused_on_battery());

            // restore_from_disk on battery restores enabled+only_on_ac without forcing awake
            restore_from_disk(&dir);
            assert!(is_keep_awake_enabled());
            assert!(!is_keep_awake_forced());
            assert!(is_keep_awake_paused_on_battery());

            // Turning off only_on_ac_power while on battery immediately resumes keep-awake
            let st_unrestricted = set_preferences(&dir, None, None, Some(false)).unwrap();
            assert!(st_unrestricted.enabled);
            assert!(!st_unrestricted.only_on_ac_power);
            assert!(!st_unrestricted.paused_on_battery);
            assert!(st_unrestricted.active);
            assert!(is_keep_awake_forced());
        }

        shutdown(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_pmset_sleep_disabled_handles_formats() {
        let sample_on = "\
System-wide power settings:
 SleepDisabled\t\t1
Currently in use:
 standby              1
 Sleep On Power Button 1
";
        assert!(parse_pmset_sleep_disabled(sample_on));

        let sample_off = "\
System-wide power settings:
 SleepDisabled\t\t0
Currently in use:
 sleep                1
";
        assert!(!parse_pmset_sleep_disabled(sample_off));
        assert!(!parse_pmset_sleep_disabled("SleepDisabledReason 1\n"));
        assert!(!parse_pmset_sleep_disabled(""));
        assert!(parse_pmset_sleep_disabled("  SleepDisabled   1  \n"));
    }

    #[test]
    fn build_macos_lid_sleep_shell_cmd_escapes_spaces_and_quotes() {
        let path = Path::new("/Users/O'Brien/Application Support/KuKu Remote/keep_awake_lid.active");
        let cmd = build_macos_lid_sleep_shell_cmd(4242, path, "pid=4242;ts=1;seq=1");
        assert!(cmd.starts_with("/usr/bin/pmset -a disablesleep 1 && ( /bin/sh -c '"));
        assert!(cmd.contains("4242"));
        assert!(cmd.contains("pid=4242;ts=1;seq=1"));
        assert!(cmd.contains("/usr/bin/pmset -a disablesleep 0"));
        assert!(cmd.ends_with("</dev/null >/dev/null 2>&1 & )"));
        assert!(cmd.contains("O"));
        assert!(cmd.contains("Brien"));
    }

    #[test]
    fn shutdown_and_restore_remove_lid_sentinel_and_clear_forced() {
        let _guard = TEST_SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_test_dir("sentinel");
        let sentinel = sentinel_path(&dir);
        fs::write(&sentinel, "pid=123\n").unwrap();
        KEEP_AWAKE_FORCED.store(true, Ordering::Release);
        KEEP_AWAKE_LID_ACTIVE.store(true, Ordering::Release);

        shutdown(&dir);
        assert!(!sentinel.exists());
        assert!(!is_keep_awake_forced());
        assert!(!KEEP_AWAKE_LID_ACTIVE.load(Ordering::Acquire));

        fs::write(&sentinel, "stale=1\n").unwrap();
        save_config(
            &dir,
            &KeepAwakeConfig {
                enabled: false,
                only_on_ac_power: false,
            },
        )
        .unwrap();
        restore_from_disk(&dir);
        assert!(!sentinel.exists());
        assert!(!is_keep_awake_forced());

        let _ = fs::remove_dir_all(&dir);
    }
}
