//! Multi-card / multi-CRTC Linux DRM/KMS scanout capturer (`O_RDONLY | O_CLOEXEC`, dropping any implicitly acquired DRM Master immediately).
//!
//! Captures both `DRM_PLANE_TYPE_PRIMARY` and `DRM_PLANE_TYPE_CURSOR` planes via `GETFB2` (or `GETFB`
//! fallback), exports DMA-BUF FDs via `PRIME_HANDLE_TO_FD`, guarantees zero GEM handle leaks via RAII
//! `GemHandleGuard`, and detiles via `egl_detile::detile_dmabuf_to_rgba`.

#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::ffi::{CString, c_int, c_void};
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(target_os = "linux")]
use std::sync::{Mutex, OnceLock};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use crate::desktop_host::DesktopMonitorInfo;
#[cfg(target_os = "linux")]
use crate::desktop_host::{
    MonitorRgbaSource, composite_monitors_into_rgba_canvas, compute_all_monitors_canvas_dims,
    compute_virtual_desktop_bounds,
};

#[cfg(target_os = "linux")]
use super::drm_uapi::{
    DRM_CLIENT_CAP_ATOMIC, DRM_CLIENT_CAP_UNIVERSAL_PLANES, DRM_CLOEXEC,
    DRM_FORMAT_MOD_INVALID, DRM_FORMAT_XRGB8888, DRM_IOCTL_DROP_MASTER, DRM_IOCTL_MODE_GETCONNECTOR,
    DRM_IOCTL_MODE_GETCRTC, DRM_IOCTL_MODE_GETENCODER, DRM_IOCTL_MODE_GETFB,
    DRM_IOCTL_MODE_GETFB2, DRM_IOCTL_MODE_GETPLANE, DRM_IOCTL_MODE_GETPLANERESOURCES,
    DRM_IOCTL_MODE_GETPROPERTY, DRM_IOCTL_MODE_GETRESOURCES, DRM_IOCTL_MODE_OBJ_GETPROPERTIES,
    DRM_IOCTL_PRIME_HANDLE_TO_FD, DRM_IOCTL_SET_CLIENT_CAP, DRM_MODE_CONNECTED,
    DRM_MODE_OBJECT_PLANE, DRM_PLANE_TYPE_CURSOR, DRM_PLANE_TYPE_PRIMARY, DRM_RDONLY,
    DrmModeCardRes, DrmModeCrtc, DrmModeFbCmd, DrmModeFbCmd2, DrmModeGetConnector,
    DrmModeGetEncoder, DrmModeGetPlane, DrmModeGetPlaneRes, DrmModeGetProperty,
    DrmModeModeInfo, DrmModeObjGetProperties, DrmPrimeHandle, DrmSetClientCap, GemHandleGuard,
    drm_connector_type_prefix, drm_ioctl_retry,
};
#[cfg(target_os = "linux")]
use super::egl_detile::{
    CursorOverlayDesc, DmaBufDesc, blend_rgba_cursor_scaled, detile_dmabuf_to_rgba,
    is_egl_detile_available,
};

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DrmProbeStatus {
    pub cards_found: u32,
    pub active_crtcs: u32,
    pub cap_sys_admin_ok: bool,
    pub egl_detile_available: bool,
    pub nvidia_detected: bool,
    pub nvidia_modeset_ok: bool,
}

#[derive(Debug, Clone)]
pub struct DrmMonitorDesc {
    pub card_path: String,
    pub crtc_id: u32,
    pub connector_name: String,
    pub width: u32,
    pub height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub refresh_rate: u32,
    pub is_primary: bool,
}

/// Parses `/sys/module/nvidia_drm/parameters/modeset` content (`"Y\n"`, `"1\n"` => `true`).
pub fn parse_nvidia_modeset_param(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.eq_ignore_ascii_case("y") || trimmed == "1" || trimmed.eq_ignore_ascii_case("yes")
}

/// Computes stable FNV-1a 64-bit native display IDs matching `desktop_host_linux::fnv1a_str_id`.
fn fnv1a_str_id(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Converts enumerated `DrmMonitorDesc` entries into `DesktopMonitorInfo` list.
pub fn drm_descs_to_monitors(descs: &[DrmMonitorDesc]) -> Vec<DesktopMonitorInfo> {
    descs
        .iter()
        .enumerate()
        .map(|(idx, d)| {
            let suffix = if d.is_primary { " (Primary)" } else { "" };
            let native_id = fnv1a_str_id(&format!("{}:{}", d.card_path, d.crtc_id));
            DesktopMonitorInfo {
                id: format!("display-{idx}"),
                name: format!("Display {} · {} [DRM]{suffix}", idx + 1, d.connector_name),
                width: d.width,
                height: d.height,
                pixel_width: 0,
                pixel_height: 0,
                origin_x: d.origin_x,
                origin_y: d.origin_y,
                refresh_rate: d.refresh_rate.clamp(30, 144),
                is_primary: d.is_primary,
                is_virtual: false,
                native_id,
            }
        })
        .collect()
}

#[cfg(target_os = "linux")]
struct CachedDrmCard {
    fd: OwnedFd,
    prop_names: HashMap<u32, String>,
}

#[cfg(target_os = "linux")]
static DRM_CARD_POOL: OnceLock<Mutex<HashMap<String, CachedDrmCard>>> = OnceLock::new();
#[cfg(target_os = "linux")]
static DRM_TOPO_CACHE: OnceLock<Mutex<(Option<Instant>, Vec<DrmMonitorDesc>)>> = OnceLock::new();

/// Drops any DRM Master status that the kernel implicitly grants when opening a primary
/// `/dev/dri/card*` node while `!dev->master` (even with `O_RDONLY`), preventing GDM/Plymouth/DE
/// from failing `TakeDevice`/`DRM_IOCTL_SET_MASTER` and freezing on the boot splash.
#[cfg(target_os = "linux")]
pub(crate) fn drop_drm_master_best_effort(fd: c_int, device_path: &str) {
    let rc = drm_ioctl_retry(fd, DRM_IOCTL_DROP_MASTER, c_void_null());
    if rc == 0 {
        tracing::info!(device = %device_path, "Dropped implicitly acquired DRM master on device open");
    }
}

#[cfg(target_os = "linux")]
#[inline]
fn c_void_null() -> *mut c_void {
    std::ptr::null_mut()
}

#[cfg(target_os = "linux")]
fn open_drm_card_ro(path: &str) -> Option<OwnedFd> {
    let cpath = CString::new(path).ok()?;
    let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    drop_drm_master_best_effort(owned.as_raw_fd(), path);
    let mut cap_univ = DrmSetClientCap {
        capability: DRM_CLIENT_CAP_UNIVERSAL_PLANES,
        value: 1,
    };
    let _ = drm_ioctl_retry(
        owned.as_raw_fd(),
        DRM_IOCTL_SET_CLIENT_CAP,
        (&raw mut cap_univ).cast::<c_void>(),
    );
    let mut cap_atomic = DrmSetClientCap {
        capability: DRM_CLIENT_CAP_ATOMIC,
        value: 1,
    };
    let _ = drm_ioctl_retry(
        owned.as_raw_fd(),
        DRM_IOCTL_SET_CLIENT_CAP,
        (&raw mut cap_atomic).cast::<c_void>(),
    );
    Some(owned)
}

#[cfg(target_os = "linux")]
fn with_cached_drm_card<T>(card_path: &str, f: impl FnOnce(&mut CachedDrmCard) -> T) -> Option<T> {
    let pool = DRM_CARD_POOL.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = pool.lock().ok()?;
    if !g.contains_key(card_path) {
        let fd = open_drm_card_ro(card_path)?;
        g.insert(
            card_path.to_owned(),
            CachedDrmCard {
                fd,
                prop_names: HashMap::new(),
            },
        );
    }
    g.get_mut(card_path).map(f)
}

#[cfg(target_os = "linux")]
pub fn release_drm_card_pool() {
    if let Some(pool) = DRM_CARD_POOL.get()
        && let Ok(mut g) = pool.lock()
    {
        g.clear();
    }
    if let Some(lk) = DRM_TOPO_CACHE.get()
        && let Ok(mut g) = lk.lock()
    {
        g.0 = None;
    }
}

#[cfg(target_os = "linux")]
pub fn invalidate_drm_caches(card_path: Option<&str>) {
    if let Some(lk) = DRM_TOPO_CACHE.get()
        && let Ok(mut g) = lk.lock()
    {
        g.0 = None;
    }
    if let Some(cp) = card_path
        && let Some(pool) = DRM_CARD_POOL.get()
        && let Ok(mut g) = pool.lock()
    {
        g.remove(cp);
    }
}

#[cfg(target_os = "linux")]
fn compute_mode_refresh(mode: &DrmModeModeInfo) -> u32 {
    if mode.vrefresh > 0 {
        return mode.vrefresh.clamp(30, 144);
    }
    if mode.htotal > 0 && mode.vtotal > 0 && mode.clock > 0 {
        let denom = u64::from(mode.htotal) * u64::from(mode.vtotal);
        let hz = (u64::from(mode.clock) * 1000 + denom / 2) / denom;
        return (hz as u32).clamp(30, 144);
    }
    60
}

#[cfg(target_os = "linux")]
static LAST_DRM_CAPTURE_ERR: OnceLock<Mutex<Option<String>>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn set_last_drm_capture_error(msg: impl Into<String>) {
    let cell = LAST_DRM_CAPTURE_ERR.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = Some(msg.into());
    }
}

#[cfg(target_os = "linux")]
fn clear_last_drm_capture_error() {
    if let Some(cell) = LAST_DRM_CAPTURE_ERR.get()
        && let Ok(mut g) = cell.lock()
    {
        *g = None;
    }
}

#[cfg(target_os = "linux")]
pub fn last_drm_capture_error() -> Option<String> {
    LAST_DRM_CAPTURE_ERR
        .get()
        .and_then(|cell| cell.lock().ok())
        .and_then(|g| g.clone())
}

#[cfg(target_os = "linux")]
fn query_card_crtcs(card_path: &str, fd: c_int) -> Result<Vec<DrmMonitorDesc>, i32> {
    let mut res = DrmModeCardRes::default();
    if drm_ioctl_retry(
        fd,
        DRM_IOCTL_MODE_GETRESOURCES,
        (&raw mut res).cast::<c_void>(),
    ) < 0
    {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0));
    }
    let mut crtc_ids = vec![0u32; (res.count_crtcs as usize).min(64)];
    let mut conn_ids = vec![0u32; (res.count_connectors as usize).min(64)];
    // CRITICAL: zero count_fbs & count_encoders AND write back clamped crtc/conn counts so
    // kernel `drm_mode_getresources()` never hits NULL `fb_id_ptr` / `encoder_id_ptr` (-EFAULT)
    // and never overflows Rust vectors.
    res.count_crtcs = crtc_ids.len() as u32;
    res.count_connectors = conn_ids.len() as u32;
    res.count_fbs = 0;
    res.count_encoders = 0;
    res.crtc_id_ptr = if crtc_ids.is_empty() {
        0
    } else {
        crtc_ids.as_mut_ptr() as u64
    };
    res.connector_id_ptr = if conn_ids.is_empty() {
        0
    } else {
        conn_ids.as_mut_ptr() as u64
    };
    res.fb_id_ptr = 0;
    res.encoder_id_ptr = 0;
    if drm_ioctl_retry(
        fd,
        DRM_IOCTL_MODE_GETRESOURCES,
        (&raw mut res).cast::<c_void>(),
    ) < 0
    {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0));
    }

    let actual_crtcs = (res.count_crtcs as usize).min(crtc_ids.len());
    let actual_conns = (res.count_connectors as usize).min(conn_ids.len());

    // Build crtc_id -> connector_name map using Current mode semantics (`count_modes = 1` dummy
    // buffer avoids synchronous kernel I2C/DP-AUX DDC/EDID probes on `GETCONNECTOR`).
    let mut crtc_names: HashMap<u32, String> = HashMap::new();
    for &cid in &conn_ids[..actual_conns] {
        if cid == 0 {
            continue;
        }
        let mut dummy_mode = DrmModeModeInfo::default();
        let mut conn = DrmModeGetConnector {
            connector_id: cid,
            count_modes: 1,
            modes_ptr: (&raw mut dummy_mode) as u64,
            ..Default::default()
        };
        if drm_ioctl_retry(
            fd,
            DRM_IOCTL_MODE_GETCONNECTOR,
            (&raw mut conn).cast::<c_void>(),
        ) < 0
        {
            continue;
        }
        if conn.connection != DRM_MODE_CONNECTED || conn.encoder_id == 0 {
            continue;
        }
        let mut enc = DrmModeGetEncoder {
            encoder_id: conn.encoder_id,
            ..Default::default()
        };
        if drm_ioctl_retry(
            fd,
            DRM_IOCTL_MODE_GETENCODER,
            (&raw mut enc).cast::<c_void>(),
        ) < 0
        {
            continue;
        }
        if enc.crtc_id != 0 {
            let prefix = drm_connector_type_prefix(conn.connector_type);
            let name = format!("{prefix}-{}", conn.connector_type_id);
            crtc_names.insert(enc.crtc_id, name);
        }
    }

    let mut out = Vec::new();
    for &crtc_id in &crtc_ids[..actual_crtcs] {
        if crtc_id == 0 {
            continue;
        }
        let mut crtc = DrmModeCrtc {
            crtc_id,
            ..Default::default()
        };
        if drm_ioctl_retry(fd, DRM_IOCTL_MODE_GETCRTC, (&raw mut crtc).cast::<c_void>()) < 0 {
            continue;
        }
        if crtc.mode_valid == 0 || crtc.mode.hdisplay < 64 || crtc.mode.vdisplay < 64 {
            continue;
        }
        let connector_name = crtc_names
            .remove(&crtc_id)
            .unwrap_or_else(|| format!("CRTC-{crtc_id}"));
        out.push(DrmMonitorDesc {
            card_path: card_path.to_owned(),
            crtc_id,
            connector_name,
            width: u32::from(crtc.mode.hdisplay),
            height: u32::from(crtc.mode.vdisplay),
            origin_x: crtc.x as i32,
            origin_y: crtc.y as i32,
            refresh_rate: compute_mode_refresh(&crtc.mode),
            is_primary: false,
        });
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
pub fn enumerate_drm_monitor_descs_fresh() -> Vec<DrmMonitorDesc> {
    let mut all = Vec::new();
    let mut stale_cards: Vec<(String, i32)> = Vec::new();
    for idx in 0..8 {
        let path = format!("/dev/dri/card{idx}");
        if !std::path::Path::new(&path).exists() {
            continue;
        }
        match with_cached_drm_card(&path, |c| query_card_crtcs(&path, c.fd.as_raw_fd())) {
            Some(Ok(crtcs)) => all.extend(crtcs),
            Some(Err(errno)) => stale_cards.push((path, errno)),
            None => {}
        }
    }
    for (stale_path, errno) in stale_cards {
        tracing::warn!(
            card = %stale_path,
            errno,
            "[video.prelogin_drm] evicting stale DRM card FD after GETRESOURCES failure"
        );
        invalidate_drm_caches(Some(&stale_path));
    }
    all.sort_by(|a, b| {
        a.origin_x
            .cmp(&b.origin_x)
            .then_with(|| a.origin_y.cmp(&b.origin_y))
            .then_with(|| a.card_path.cmp(&b.card_path))
            .then_with(|| a.crtc_id.cmp(&b.crtc_id))
    });
    // On Wayland compositors where every per-output CRTC reports (origin_x, origin_y) = (0, 0),
    // synthesize non-overlapping side-by-side virtual layout so desktop-all doesn't stack outputs.
    if all.len() >= 2 && all.iter().all(|m| m.origin_x == 0 && m.origin_y == 0) {
        let mut cur_x = 0i32;
        for m in &mut all {
            m.origin_x = cur_x;
            cur_x = cur_x.saturating_add(m.width as i32);
        }
    }
    if let Some(first) = all.first_mut() {
        first.is_primary = true;
    }
    all
}

#[cfg(target_os = "linux")]
pub fn enumerate_drm_monitor_descs() -> Vec<DrmMonitorDesc> {
    let cell = DRM_TOPO_CACHE.get_or_init(|| Mutex::new((None, Vec::new())));
    if let Ok(g) = cell.lock()
        && let Some(ts) = g.0
        && ts.elapsed() < Duration::from_millis(1500)
        && !g.1.is_empty()
    {
        return g.1.clone();
    }
    let fresh = enumerate_drm_monitor_descs_fresh();
    if let Ok(mut g) = cell.lock() {
        *g = (Some(Instant::now()), fresh.clone());
    }
    fresh
}

#[cfg(target_os = "linux")]
pub fn list_drm_monitors() -> Vec<DesktopMonitorInfo> {
    drm_descs_to_monitors(&enumerate_drm_monitor_descs())
}

#[cfg(target_os = "linux")]
fn detect_nvidia_driver_and_modeset() -> (bool, bool) {
    let mut nvidia_detected = std::path::Path::new("/sys/module/nvidia_drm").exists();
    if !nvidia_detected
        && let Ok(entries) = fs::read_dir("/sys/class/drm")
    {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }
            let uevent = entry.path().join("device/uevent");
            if let Ok(txt) = fs::read_to_string(uevent)
                && txt.to_ascii_lowercase().contains("nvidia")
            {
                nvidia_detected = true;
                break;
            }
        }
    }
    if !nvidia_detected {
        return (false, true);
    }
    let modeset_ok = fs::read_to_string("/sys/module/nvidia_drm/parameters/modeset")
        .ok()
        .is_some_and(|raw| parse_nvidia_modeset_param(&raw));
    (true, modeset_ok)
}

#[cfg(target_os = "linux")]
pub fn probe_drm_kms_status_with_descs(descs: &[DrmMonitorDesc]) -> DrmProbeStatus {
    let mut cards_found = 0u32;
    let mut cap_sys_admin_ok = unsafe { libc::geteuid() == 0 };
    for idx in 0..8 {
        let path = format!("/dev/dri/card{idx}");
        if std::path::Path::new(&path).exists() {
            cards_found += 1;
            if !cap_sys_admin_ok
                && let Some(first) = descs.iter().find(|d| d.card_path == path)
                && let Some(ok) = with_cached_drm_card(&path, |c| {
                    let fd = c.fd.as_raw_fd();
                    let mut crtc = DrmModeCrtc {
                        crtc_id: first.crtc_id,
                        ..Default::default()
                    };
                    if drm_ioctl_retry(fd, DRM_IOCTL_MODE_GETCRTC, (&raw mut crtc).cast::<c_void>())
                        >= 0
                        && crtc.fb_id != 0
                    {
                        let mut fb2 = DrmModeFbCmd2 {
                            fb_id: crtc.fb_id,
                            ..Default::default()
                        };
                        if drm_ioctl_retry(
                            fd,
                            DRM_IOCTL_MODE_GETFB2,
                            (&raw mut fb2).cast::<c_void>(),
                        ) >= 0
                        {
                            let _guard = GemHandleGuard {
                                card_fd: fd,
                                handles: fb2.handles,
                            };
                            return fb2.handles[0] != 0;
                        }
                    }
                    false
                })
                && ok
            {
                cap_sys_admin_ok = true;
            }
        }
    }
    let (nvidia_detected, nvidia_modeset_ok) = detect_nvidia_driver_and_modeset();
    DrmProbeStatus {
        cards_found,
        active_crtcs: descs.len() as u32,
        cap_sys_admin_ok,
        egl_detile_available: is_egl_detile_available(),
        nvidia_detected,
        nvidia_modeset_ok,
    }
}

#[cfg(target_os = "linux")]
pub fn probe_drm_kms_status() -> DrmProbeStatus {
    let descs = enumerate_drm_monitor_descs();
    probe_drm_kms_status_with_descs(&descs)
}

#[cfg(target_os = "linux")]
const DRM_MODE_OBJECT_CONNECTOR: u32 = 0xc0c0_c0c0;

#[cfg(target_os = "linux")]
fn drm_connection_label(connection: u32) -> &'static str {
    match connection {
        1 => "connected",
        2 => "disconnected",
        _ => "unknown",
    }
}

#[cfg(target_os = "linux")]
fn read_drm_card_driver_name(card_idx: u32) -> String {
    let uevent_path = format!("/sys/class/drm/card{card_idx}/device/uevent");
    if let Ok(txt) = fs::read_to_string(&uevent_path) {
        for line in txt.lines() {
            if let Some(drv) = line.strip_prefix("DRIVER=") {
                let trimmed = drv.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_owned();
                }
            }
        }
    }
    let drv_link = format!("/sys/class/drm/card{card_idx}/device/driver");
    if let Ok(target) = fs::read_link(&drv_link)
        && let Some(name) = target.file_name().and_then(|n| n.to_str())
        && !name.is_empty()
    {
        return name.to_owned();
    }
    "unknown".to_owned()
}

#[cfg(target_os = "linux")]
fn query_connector_dpms(card: &mut CachedDrmCard, connector_id: u32) -> Option<u64> {
    let fd = card.fd.as_raw_fd();
    let mut obj_props = DrmModeObjGetProperties {
        obj_id: connector_id,
        obj_type: DRM_MODE_OBJECT_CONNECTOR,
        ..Default::default()
    };
    if drm_ioctl_retry(
        fd,
        DRM_IOCTL_MODE_OBJ_GETPROPERTIES,
        (&raw mut obj_props).cast::<c_void>(),
    ) < 0
        || obj_props.count_props == 0
    {
        return None;
    }
    let n = (obj_props.count_props as usize).min(64);
    let mut prop_ids = vec![0u32; n];
    let mut prop_vals = vec![0u64; n];
    obj_props.count_props = n as u32;
    obj_props.props_ptr = prop_ids.as_mut_ptr() as u64;
    obj_props.prop_values_ptr = prop_vals.as_mut_ptr() as u64;
    if drm_ioctl_retry(
        fd,
        DRM_IOCTL_MODE_OBJ_GETPROPERTIES,
        (&raw mut obj_props).cast::<c_void>(),
    ) < 0
    {
        return None;
    }
    let actual_n = (obj_props.count_props as usize).min(prop_ids.len());
    for i in 0..actual_n {
        let pid = prop_ids[i];
        let name = if let Some(cached) = card.prop_names.get(&pid) {
            cached.as_str()
        } else {
            let mut prop = DrmModeGetProperty {
                prop_id: pid,
                ..Default::default()
            };
            if drm_ioctl_retry(
                fd,
                DRM_IOCTL_MODE_GETPROPERTY,
                (&raw mut prop).cast::<c_void>(),
            ) < 0
            {
                continue;
            }
            let name_end = prop
                .name
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(prop.name.len());
            let resolved = std::str::from_utf8(&prop.name[..name_end])
                .unwrap_or("")
                .to_owned();
            card.prop_names.insert(pid, resolved);
            card.prop_names.get(&pid).map(String::as_str).unwrap_or("")
        };
        if name == "DPMS" {
            return Some(prop_vals[i]);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn collect_sysfs_connector_diag(card_idx: u32) -> Vec<String> {
    let prefix = format!("card{card_idx}-");
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) {
            continue;
        }
        let dir = entry.path();
        let status = fs::read_to_string(dir.join("status"))
            .ok()
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|| "n/a".to_owned());
        let enabled = fs::read_to_string(dir.join("enabled"))
            .ok()
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|| "n/a".to_owned());
        let modes = fs::read_to_string(dir.join("modes"))
            .ok()
            .map(|s| {
                let first: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).take(3).collect();
                if first.is_empty() {
                    "none".to_owned()
                } else {
                    first.join(",")
                }
            })
            .unwrap_or_else(|| "n/a".to_owned());
        out.push(format!("{name}(status={status},enabled={enabled},modes=[{modes}])"));
    }
    out.sort();
    out
}

#[cfg(target_os = "linux")]
fn collect_single_card_zero_crtc_diag(card_idx: u32, card_path: &str) -> String {
    let driver = read_drm_card_driver_name(card_idx);
    let sysfs = collect_sysfs_connector_diag(card_idx);
    let sysfs_str = if sysfs.is_empty() {
        "none".to_owned()
    } else {
        sysfs.join("; ")
    };

    let ioctl_detail = with_cached_drm_card(card_path, |card| {
        let fd = card.fd.as_raw_fd();
        let mut res = DrmModeCardRes::default();
        if drm_ioctl_retry(fd, DRM_IOCTL_MODE_GETRESOURCES, (&raw mut res).cast::<c_void>()) < 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return format!("GETRESOURCES_errno={errno}");
        }
        let mut crtc_ids = vec![0u32; (res.count_crtcs as usize).min(64)];
        let mut conn_ids = vec![0u32; (res.count_connectors as usize).min(64)];
        let orig_crtcs = res.count_crtcs;
        let orig_conns = res.count_connectors;
        let orig_encs = res.count_encoders;
        let orig_fbs = res.count_fbs;
        res.count_crtcs = crtc_ids.len() as u32;
        res.count_connectors = conn_ids.len() as u32;
        res.count_fbs = 0;
        res.count_encoders = 0;
        res.crtc_id_ptr = if crtc_ids.is_empty() {
            0
        } else {
            crtc_ids.as_mut_ptr() as u64
        };
        res.connector_id_ptr = if conn_ids.is_empty() {
            0
        } else {
            conn_ids.as_mut_ptr() as u64
        };
        res.fb_id_ptr = 0;
        res.encoder_id_ptr = 0;
        if drm_ioctl_retry(fd, DRM_IOCTL_MODE_GETRESOURCES, (&raw mut res).cast::<c_void>()) < 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return format!("GETRESOURCES_2_errno={errno}");
        }
        let actual_crtcs = (res.count_crtcs as usize).min(crtc_ids.len());
        let actual_conns = (res.count_connectors as usize).min(conn_ids.len());

        let mut conn_parts = Vec::new();
        for &cid in &conn_ids[..actual_conns] {
            if cid == 0 {
                continue;
            }
            let mut dummy_mode = DrmModeModeInfo::default();
            let mut conn = DrmModeGetConnector {
                connector_id: cid,
                count_modes: 1,
                modes_ptr: (&raw mut dummy_mode) as u64,
                ..Default::default()
            };
            if drm_ioctl_retry(
                fd,
                DRM_IOCTL_MODE_GETCONNECTOR,
                (&raw mut conn).cast::<c_void>(),
            ) < 0
            {
                let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                conn_parts.push(format!("conn#{cid}(errno={errno})"));
                continue;
            }
            let prefix = drm_connector_type_prefix(conn.connector_type);
            let cname = format!("{prefix}-{}", conn.connector_type_id);
            let dpms = query_connector_dpms(card, cid)
                .map(|v| v.to_string())
                .unwrap_or_else(|| "n/a".to_owned());
            conn_parts.push(format!(
                "{cname}(status={},enc={},dpms={dpms})",
                drm_connection_label(conn.connection),
                conn.encoder_id
            ));
        }

        let mut crtc_parts = Vec::new();
        for &crtc_id in &crtc_ids[..actual_crtcs] {
            if crtc_id == 0 {
                continue;
            }
            let mut crtc = DrmModeCrtc {
                crtc_id,
                ..Default::default()
            };
            if drm_ioctl_retry(fd, DRM_IOCTL_MODE_GETCRTC, (&raw mut crtc).cast::<c_void>()) < 0 {
                let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                crtc_parts.push(format!("crtc#{crtc_id}(errno={errno})"));
                continue;
            }
            crtc_parts.push(format!(
                "crtc#{crtc_id}(errno=0,fb={},mode_valid={},{}x{})",
                crtc.fb_id, crtc.mode_valid, crtc.mode.hdisplay, crtc.mode.vdisplay
            ));
        }
        format!(
            "GETRESOURCES_errno=0 counts=(crtcs={orig_crtcs},conns={orig_conns},encs={orig_encs},fbs={orig_fbs}) conns=[{}] crtcs=[{}]",
            if conn_parts.is_empty() {
                "none".to_owned()
            } else {
                conn_parts.join(",")
            },
            if crtc_parts.is_empty() {
                "none".to_owned()
            } else {
                crtc_parts.join(",")
            }
        )
    })
    .unwrap_or_else(|| {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        format!("open_failed_errno={errno}")
    });

    format!("card={card_path} driver={driver} {ioctl_detail} sysfs=[{sysfs_str}]")
}

#[cfg(any(target_os = "linux", test))]
fn format_zero_crtc_vt_xorg_suffix(
    active_vt: Option<&str>,
    xorg: Option<(&str, bool)>,
) -> String {
    let vt_str = active_vt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    let (xorg_disp, has_auth) = xorg.unwrap_or(("none", false));
    format!("active_vt={vt_str} xorg_display={xorg_disp} has_auth={has_auth}")
}

/// Emits throttled (10s/card) per-card DRM ioctl + sysfs diagnostic lines when `active_crtcs == 0`.
#[cfg(target_os = "linux")]
pub fn log_drm_zero_crtc_diagnostics() {
    static LAST_LOG: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    const PER_CARD_COOLDOWN: Duration = Duration::from_secs(10);

    let mut vt_xorg_suffix: Option<String> = None;
    for idx in 0..8u32 {
        let path = format!("/dev/dri/card{idx}");
        if !std::path::Path::new(&path).exists() {
            continue;
        }
        let should_log = LAST_LOG
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .ok()
            .is_some_and(|mut map| {
                if map
                    .get(&path)
                    .is_some_and(|t| t.elapsed() < PER_CARD_COOLDOWN)
                {
                    return false;
                }
                map.insert(path.clone(), Instant::now());
                true
            });
        if !should_log {
            continue;
        }
        let suffix = vt_xorg_suffix.get_or_insert_with(|| {
            let active_vt = crate::desktop_host::platform::read_active_linux_vt();
            let xorg = crate::desktop_host::platform::discover_prelogin_xorg_display_auth();
            format_zero_crtc_vt_xorg_suffix(
                active_vt.as_deref(),
                xorg.as_ref().map(|(d, a)| (d.as_str(), a.is_some())),
            )
        });
        let line = format!("{} {suffix}", collect_single_card_zero_crtc_diag(idx, &path));
        tracing::warn!("[video.prelogin_drm.diag] {line}");
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "video.prelogin_drm",
            &format!("[zero_crtc_diag] {line}"),
        );
    }
}

#[cfg(target_os = "linux")]
struct PlaneFbInfo {
    fb_id: u32,
    crtc_x: i32,
    crtc_y: i32,
    src_x: u32,
    src_y: u32,
    src_w: u32,
    src_h: u32,
}

#[cfg(target_os = "linux")]
fn query_plane_type_and_rect(
    card: &mut CachedDrmCard,
    plane_id: u32,
) -> (Option<u64>, i32, i32, u32, u32, u32, u32) {
    let fd = card.fd.as_raw_fd();
    let mut obj_props = DrmModeObjGetProperties {
        obj_id: plane_id,
        obj_type: DRM_MODE_OBJECT_PLANE,
        ..Default::default()
    };
    if drm_ioctl_retry(
        fd,
        DRM_IOCTL_MODE_OBJ_GETPROPERTIES,
        (&raw mut obj_props).cast::<c_void>(),
    ) < 0
        || obj_props.count_props == 0
    {
        return (None, 0, 0, 0, 0, 0, 0);
    }
    let n = (obj_props.count_props as usize).min(64);
    let mut prop_ids = vec![0u32; n];
    let mut prop_vals = vec![0u64; n];
    obj_props.count_props = n as u32;
    obj_props.props_ptr = prop_ids.as_mut_ptr() as u64;
    obj_props.prop_values_ptr = prop_vals.as_mut_ptr() as u64;
    if drm_ioctl_retry(
        fd,
        DRM_IOCTL_MODE_OBJ_GETPROPERTIES,
        (&raw mut obj_props).cast::<c_void>(),
    ) < 0
    {
        return (None, 0, 0, 0, 0, 0, 0);
    }

    let actual_n = (obj_props.count_props as usize).min(prop_ids.len());
    let mut ptype = None;
    let mut cx = 0i32;
    let mut cy = 0i32;
    let mut sx = 0u32;
    let mut sy = 0u32;
    let mut sw = 0u32;
    let mut sh = 0u32;

    for i in 0..actual_n {
        let pid = prop_ids[i];
        let name = if let Some(cached) = card.prop_names.get(&pid) {
            cached.as_str()
        } else {
            let mut prop = DrmModeGetProperty {
                prop_id: pid,
                ..Default::default()
            };
            if drm_ioctl_retry(
                fd,
                DRM_IOCTL_MODE_GETPROPERTY,
                (&raw mut prop).cast::<c_void>(),
            ) < 0
            {
                continue;
            }
            let name_end = prop
                .name
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(prop.name.len());
            let resolved = std::str::from_utf8(&prop.name[..name_end])
                .unwrap_or("")
                .to_owned();
            card.prop_names.insert(pid, resolved);
            card.prop_names.get(&pid).map(String::as_str).unwrap_or("")
        };
        let val = prop_vals[i];
        match name {
            "type" => ptype = Some(val),
            "CRTC_X" => cx = val as i64 as i32,
            "CRTC_Y" => cy = val as i64 as i32,
            "SRC_X" => sx = (val >> 16) as u32,
            "SRC_Y" => sy = (val >> 16) as u32,
            "SRC_W" => sw = (val >> 16) as u32,
            "SRC_H" => sh = (val >> 16) as u32,
            _ => {}
        }
    }
    (ptype, cx, cy, sx, sy, sw, sh)
}

#[cfg(target_os = "linux")]
fn find_crtc_planes(
    card: &mut CachedDrmCard,
    crtc_id: u32,
    want_cursor: bool,
) -> (Option<PlaneFbInfo>, Option<PlaneFbInfo>) {
    let fd = card.fd.as_raw_fd();
    let mut pres = DrmModeGetPlaneRes::default();
    if drm_ioctl_retry(
        fd,
        DRM_IOCTL_MODE_GETPLANERESOURCES,
        (&raw mut pres).cast::<c_void>(),
    ) < 0
        || pres.count_planes == 0
    {
        return (None, None);
    }
    let n = (pres.count_planes as usize).min(128);
    let mut plane_ids = vec![0u32; n];
    pres.count_planes = n as u32;
    pres.plane_id_ptr = plane_ids.as_mut_ptr() as u64;
    if drm_ioctl_retry(
        fd,
        DRM_IOCTL_MODE_GETPLANERESOURCES,
        (&raw mut pres).cast::<c_void>(),
    ) < 0
    {
        return (None, None);
    }
    let actual_planes = (pres.count_planes as usize).min(plane_ids.len());

    let mut primary: Option<PlaneFbInfo> = None;
    let mut cursor: Option<PlaneFbInfo> = None;
    for &pid in &plane_ids[..actual_planes] {
        if pid == 0 {
            continue;
        }
        let mut plane = DrmModeGetPlane {
            plane_id: pid,
            ..Default::default()
        };
        if drm_ioctl_retry(
            fd,
            DRM_IOCTL_MODE_GETPLANE,
            (&raw mut plane).cast::<c_void>(),
        ) < 0
        {
            continue;
        }
        if plane.crtc_id != crtc_id || plane.fb_id == 0 {
            continue;
        }
        let (ptype, cx, cy, sx, sy, sw, sh) = query_plane_type_and_rect(card, pid);
        match ptype {
            Some(DRM_PLANE_TYPE_PRIMARY) if primary.is_none() => {
                primary = Some(PlaneFbInfo {
                    fb_id: plane.fb_id,
                    crtc_x: cx,
                    crtc_y: cy,
                    src_x: sx,
                    src_y: sy,
                    src_w: sw,
                    src_h: sh,
                });
            }
            Some(DRM_PLANE_TYPE_CURSOR) if want_cursor && cursor.is_none() => {
                cursor = Some(PlaneFbInfo {
                    fb_id: plane.fb_id,
                    crtc_x: cx,
                    crtc_y: cy,
                    src_x: sx,
                    src_y: sy,
                    src_w: sw,
                    src_h: sh,
                });
            }
            _ => {}
        }
    }

    if primary.is_none() {
        let mut crtc = DrmModeCrtc {
            crtc_id,
            ..Default::default()
        };
        if drm_ioctl_retry(fd, DRM_IOCTL_MODE_GETCRTC, (&raw mut crtc).cast::<c_void>()) >= 0
            && crtc.fb_id != 0
        {
            primary = Some(PlaneFbInfo {
                fb_id: crtc.fb_id,
                crtc_x: 0,
                crtc_y: 0,
                src_x: crtc.x,
                src_y: crtc.y,
                src_w: u32::from(crtc.mode.hdisplay),
                src_h: u32::from(crtc.mode.vdisplay),
            });
        }
    }
    (primary, cursor)
}

#[cfg(target_os = "linux")]
fn export_fb_to_rgba(
    card_path: &str,
    fd: c_int,
    fb_id: u32,
    crop_hint: Option<(u32, u32, u32, u32)>,
    max_short_edge: u32,
    keep_alpha: bool,
    out_rgba: &mut Vec<u8>,
) -> Option<(u32, u32)> {
    let mut fb2 = DrmModeFbCmd2 {
        fb_id,
        ..Default::default()
    };
    let got_fb2 = drm_ioctl_retry(fd, DRM_IOCTL_MODE_GETFB2, (&raw mut fb2).cast::<c_void>()) >= 0
        && fb2.handles[0] != 0;

    let (width, height, fourcc, handles, pitches, offsets, modifiers, has_modifiers) = if got_fb2 {
        (
            fb2.width,
            fb2.height,
            fb2.pixel_format,
            fb2.handles,
            fb2.pitches,
            fb2.offsets,
            fb2.modifier,
            (fb2.flags & 2) != 0 && fb2.modifier[0] != DRM_FORMAT_MOD_INVALID,
        )
    } else {
        let mut fb1 = DrmModeFbCmd {
            fb_id,
            ..Default::default()
        };
        if drm_ioctl_retry(fd, DRM_IOCTL_MODE_GETFB, (&raw mut fb1).cast::<c_void>()) < 0
            || fb1.handle == 0
        {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            set_last_drm_capture_error(format!("getfb_failed(errno={errno})"));
            return None;
        }
        let fmt = if fb1.depth == 32 {
            super::drm_uapi::DRM_FORMAT_ARGB8888
        } else {
            DRM_FORMAT_XRGB8888
        };
        (
            fb1.width,
            fb1.height,
            fmt,
            [fb1.handle, 0, 0, 0],
            [fb1.pitch, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            false,
        )
    };

    let _gem_guard = GemHandleGuard {
        card_fd: fd,
        handles,
    };
    if width == 0 || height == 0 {
        set_last_drm_capture_error("fb_zero_dimensions");
        return None;
    }

    let mut owned_fds: Vec<OwnedFd> = Vec::with_capacity(4);
    let mut raw_fds = [-1i32; 4];
    let mut num_planes = 0usize;
    for i in 0..4 {
        if handles[i] == 0 {
            break;
        }
        // Reuse already-exported DMA-BUF FD when multiple planes share the same GEM handle (CCS/DCC).
        if let Some(prev) = (0..i).find(|&j| handles[j] == handles[i]) {
            raw_fds[i] = raw_fds[prev];
            num_planes += 1;
            continue;
        }
        let mut prime = DrmPrimeHandle {
            handle: handles[i],
            flags: DRM_CLOEXEC | DRM_RDONLY,
            fd: -1,
        };
        if drm_ioctl_retry(
            fd,
            DRM_IOCTL_PRIME_HANDLE_TO_FD,
            (&raw mut prime).cast::<c_void>(),
        ) < 0
            || prime.fd < 0
        {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            set_last_drm_capture_error(format!("prime_handle_to_fd_failed(errno={errno})"));
            return None;
        }
        raw_fds[i] = prime.fd;
        owned_fds.push(unsafe { OwnedFd::from_raw_fd(prime.fd) });
        num_planes += 1;
    }
    if num_planes == 0 {
        set_last_drm_capture_error("fb_zero_planes");
        return None;
    }

    let effective_crop = crop_hint.filter(|&(cx, cy, cw, ch)| {
        cw > 0 && ch > 0 && (cx > 0 || cy > 0 || cw < width || ch < height)
    });
    let desc = DmaBufDesc {
        width,
        height,
        fourcc,
        num_planes,
        fds: raw_fds,
        offsets,
        pitches,
        modifiers,
        has_modifiers,
        crop: effective_crop,
    };

    let detiled =
        detile_dmabuf_to_rgba(Some(card_path), &desc, max_short_edge, keep_alpha, out_rgba);
    if detiled.is_none() {
        set_last_drm_capture_error(format!(
            "detile_dmabuf_failed(fmt=0x{fourcc:08x},mod=0x{:x})",
            modifiers[0]
        ));
    }
    detiled
}

#[cfg(target_os = "linux")]
fn capture_single_drm_desc_into(
    desc: &DrmMonitorDesc,
    max_short_edge: u32,
    include_cursor: bool,
    out_rgba: &mut Vec<u8>,
) -> Option<(u32, u32)> {
    with_cached_drm_card(&desc.card_path, |card| {
        let (primary_opt, cursor_opt) = find_crtc_planes(card, desc.crtc_id, include_cursor);
        let Some(primary) = primary_opt else {
            set_last_drm_capture_error("no_primary_plane_fb");
            return None;
        };
        let fd = card.fd.as_raw_fd();

        let crop = if primary.src_w > 0 && primary.src_h > 0 {
            Some((primary.src_x, primary.src_y, primary.src_w, primary.src_h))
        } else {
            Some((
                desc.origin_x.max(0) as u32,
                desc.origin_y.max(0) as u32,
                desc.width,
                desc.height,
            ))
        };

        let (fw, fh) = export_fb_to_rgba(
            &desc.card_path,
            fd,
            primary.fb_id,
            crop,
            max_short_edge,
            false,
            out_rgba,
        )?;

        if include_cursor
            && let Some(cur_plane) = cursor_opt
            && cur_plane.fb_id != 0
        {
            let mut cur_rgba = Vec::new();
            if let Some((cw, ch)) = export_fb_to_rgba(
                &desc.card_path,
                fd,
                cur_plane.fb_id,
                None,
                0,
                true,
                &mut cur_rgba,
            ) {
                let sx = f64::from(fw) / f64::from(desc.width.max(1));
                let sy = f64::from(fh) / f64::from(desc.height.max(1));
                let target_cw = ((f64::from(cw) * sx).round() as u32).max(1);
                let target_ch = ((f64::from(ch) * sy).round() as u32).max(1);
                let overlay = CursorOverlayDesc {
                    x: (f64::from(cur_plane.crtc_x) * sx).round() as i32,
                    y: (f64::from(cur_plane.crtc_y) * sy).round() as i32,
                    width: cw,
                    height: ch,
                    rgba: cur_rgba,
                };
                blend_rgba_cursor_scaled(fw, fh, out_rgba, &overlay, true, target_cw, target_ch);
            }
        }

        Some((fw, fh))
    })
    .flatten()
}

/// Captures a single DRM monitor or `"desktop-all"` multi-CRTC canvas into `out_rgba`.
#[cfg(target_os = "linux")]
pub fn capture_drm_monitor_into(
    monitor: &DesktopMonitorInfo,
    max_short_edge: u32,
    include_cursor: bool,
    out_rgba: &mut Vec<u8>,
) -> Option<(u32, u32)> {
    let descs = enumerate_drm_monitor_descs();
    if descs.is_empty() {
        log_drm_zero_crtc_diagnostics();
        set_last_drm_capture_error("no_active_crtcs");
        return None;
    }

    if monitor.id == crate::desktop_host::ALL_MONITORS_TARGET_ID {
        let mons = drm_descs_to_monitors(&descs);
        if let Some(vbounds) = compute_virtual_desktop_bounds(&mons) {
            let (cw, ch) =
                compute_all_monitors_canvas_dims(vbounds.width, vbounds.height, max_short_edge);
            let mut per_bufs: Vec<Vec<u8>> = vec![Vec::new(); descs.len()];
            let mut per_dims: Vec<Option<(u32, u32)>> = Vec::with_capacity(descs.len());
            for (idx, d) in descs.iter().take(4).enumerate() {
                per_dims.push(capture_single_drm_desc_into(
                    d,
                    0,
                    include_cursor,
                    &mut per_bufs[idx],
                ));
            }
            let mut sources = Vec::new();
            for (idx, d_opt) in per_dims.iter().enumerate() {
                if let Some((sw, sh)) = *d_opt {
                    sources.push(MonitorRgbaSource {
                        monitor: &mons[idx],
                        src_w: sw,
                        src_h: sh,
                        rgba: &per_bufs[idx],
                    });
                }
            }
            if !sources.is_empty()
                && composite_monitors_into_rgba_canvas(&vbounds, cw, ch, &sources, out_rgba)
            {
                clear_last_drm_capture_error();
                return Some((cw, ch));
            }
        }
    }

    // Match cross-backend `DesktopMonitorInfo`:
    // 1. exact DRM `native_id`, 2. connector name token, 3. `display-N` index, 4. geometry.
    let display_idx = monitor
        .id
        .strip_prefix("display-")
        .and_then(|n| n.parse::<usize>().ok());
    let matched = descs
        .iter()
        .find(|d| fnv1a_str_id(&format!("{}:{}", d.card_path, d.crtc_id)) == monitor.native_id)
        .or_else(|| {
            descs
                .iter()
                .find(|d| monitor.name.contains(d.connector_name.as_str()))
        })
        .or_else(|| display_idx.and_then(|idx| descs.get(idx)))
        .or_else(|| {
            descs.iter().find(|d| {
                d.origin_x == monitor.origin_x
                    && d.origin_y == monitor.origin_y
                    && d.width == monitor.width
                    && d.height == monitor.height
            })
        })
        .or_else(|| descs.first())?;

    let res = capture_single_drm_desc_into(matched, max_short_edge, include_cursor, out_rgba);
    if res.is_some() {
        clear_last_drm_capture_error();
    } else {
        let is_fatal_fd_err = last_drm_capture_error().is_some_and(|err| {
            err.contains("errno=19)") || err.contains("errno=9)") || err.contains("errno=5)")
        });
        let is_transient = !is_fatal_fd_err
            && last_drm_capture_error().is_some_and(|err| {
                err.contains("no_primary_plane_fb")
                    || err.contains("no_active_crtcs")
                    || err.contains("detile_dmabuf_failed")
                    || err.contains("prime_handle_to_fd_failed")
                    || err.contains("getfb_failed")
            });
        if is_transient {
            invalidate_drm_caches(None);
        } else {
            invalidate_drm_caches(Some(&matched.card_path));
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_modeset_param_parses_yes_and_no() {
        assert!(parse_nvidia_modeset_param("Y\n"));
        assert!(parse_nvidia_modeset_param("1"));
        assert!(!parse_nvidia_modeset_param("N\n"));
        assert!(!parse_nvidia_modeset_param("0"));
    }

    #[test]
    fn drm_descs_map_to_stable_desktop_monitor_info() {
        let descs = vec![
            DrmMonitorDesc {
                card_path: "/dev/dri/card0".into(),
                crtc_id: 39,
                connector_name: "DP-1".into(),
                width: 2560,
                height: 1440,
                origin_x: 0,
                origin_y: 0,
                refresh_rate: 144,
                is_primary: true,
            },
            DrmMonitorDesc {
                card_path: "/dev/dri/card0".into(),
                crtc_id: 42,
                connector_name: "HDMI-A-1".into(),
                width: 1920,
                height: 1080,
                origin_x: 2560,
                origin_y: 0,
                refresh_rate: 60,
                is_primary: false,
            },
        ];
        let mons = drm_descs_to_monitors(&descs);
        assert_eq!(mons.len(), 2);
        assert_eq!(mons[0].id, "display-0");
        assert!(mons[0].is_primary);
        assert_eq!(mons[0].refresh_rate, 144);
        assert_eq!(mons[1].id, "display-1");
        assert_eq!(mons[1].origin_x, 2560);
    }

    #[test]
    fn zero_crtc_vt_xorg_suffix_formats_present_and_absent_states() {
        assert_eq!(
            format_zero_crtc_vt_xorg_suffix(Some("tty1"), Some((":0", true))),
            "active_vt=tty1 xorg_display=:0 has_auth=true"
        );
        assert_eq!(
            format_zero_crtc_vt_xorg_suffix(None, None),
            "active_vt=unknown xorg_display=none has_auth=false"
        );
    }
}
