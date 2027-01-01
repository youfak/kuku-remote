//! Cross-OS anti-regression tests for GitHub Issue #125:
//! Ubuntu 24.04 GNOME 46 Mutter Wayland (`motty v0.5.22`: buttons unclickable,
//! window dragging very laggy or unresponsive).
//!
//! Runs on macOS, Windows, and Linux CI to enforce all 5 fixes across
//! `kuku-remote/backend/src/linux/portal_input.rs` and `portal_dbus.rs`:
//! 1. Same-device EI button & scroll selection (`pointer-abs` preferred over earlier `pointer-rel`
//!    on Mutter 46), `last_pointer_dev` tracking, and releasing held buttons across ALL active
//!    `has_btn` devices.
//! 2. Single `ei_device_frame` per pointer+button packet and suppression of redundant no-op
//!    absolute motion on click/release at the already-hovered coordinate.
//! 3. `EisClientInner::open()` waits for pointer + button + keyboard (never exits early on keyboard).
//! 4. `RemoteDesktop.Notify*` D-Bus fallback uses order-preserving tail-coalescing (`PortalNotifyQueue`
//!    with `tokio::sync::Notify`) so motion bursts never saturate the queue or drop `PointerButton`,
//!    plus `last_dbus_abs` deduplication on click/release packets.
//! 5. `portal_dbus.rs` logs a warning when `ConnectToEIS` fd decode fails instead of swallowing `Err(_)`.
//!
//! Companion runtime unit tests exercising `select_eis_button_device_from`,
//! `select_eis_scroll_device_from`, `is_eis_handshake_ready_from`, `plan_eis_abs_and_buttons`,
//! `plan_eis_rel_and_buttons`, and `PortalNotifyQueue` live directly in
//! `kuku_remote_backend::linux::portal_input::tests` (executed via `cargo test --lib` on all OSes).

use std::fs;
use std::path::{Path, PathBuf};

fn backend_src_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(rel)
}

fn read_portal_input() -> String {
    fs::read_to_string(backend_src_path("linux/portal_input.rs")).expect("read portal_input.rs")
}

fn read_portal_dbus() -> String {
    fs::read_to_string(backend_src_path("linux/portal_dbus.rs")).expect("read portal_dbus.rs")
}

fn slice_function<'a>(src: &'a str, signature: &str) -> &'a str {
    let start = src
        .find(signature)
        .unwrap_or_else(|| panic!("missing `{signature}`"));
    let tail = &src[start..];
    // Find the start of the next `    fn ` or top-level `fn ` / `impl ` after the body opens.
    let body_offset = tail.find('{').expect("function body open brace");
    let mut depth = 0usize;
    for (idx, ch) in tail[body_offset..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &tail[..body_offset + idx + 1];
                }
            }
            _ => {}
        }
    }
    tail
}

#[test]
fn gh_125_mutter46_same_device_button_scroll_and_full_release_invariants() {
    let src = read_portal_input();

    // 1. Dedicated helpers prefer the active pointer device before falling back.
    for required in [
        "pub fn select_eis_button_device_from<I>(",
        "pub fn select_eis_scroll_device_from<I>(",
        "fn select_eis_button_device(",
        "fn select_eis_scroll_device(",
        "d.id == pref && d.is_active() && d.has_btn",
        "d.id == pref && d.is_active() && d.has_scroll",
        "last_pointer_dev: Option<*mut c_void>",
    ] {
        assert!(
            src.contains(required),
            "GH #125 regression: portal_input.rs missing same-device selection invariant `{required}`"
        );
    }

    // 2. inject_abs_and_buttons must prefer dev_ptr (pointer-abs), never blindly pick first has_btn.
    let abs_fn = slice_function(&src, "fn inject_abs_and_buttons(");
    assert!(
        abs_fn.contains("self.last_pointer_dev = Some(dev_ptr);"),
        "GH #125 regression: inject_abs_and_buttons must update last_pointer_dev"
    );
    assert!(
        abs_fn.contains("select_eis_button_device(&self.devices, Some(dev_ptr))"),
        "GH #125 regression: inject_abs_and_buttons must prefer dev_ptr via select_eis_button_device"
    );
    assert!(
        !abs_fn.contains(".find(|d| d.resumed && d.has_btn)"),
        "GH #125 regression: inject_abs_and_buttons must not pick the first resumed has_btn device (breaks Mutter 46)"
    );

    // 3. inject_rel_and_buttons must use select_eis_button_device (preferring rel_dev or last_pointer_dev).
    let rel_fn = slice_function(&src, "fn inject_rel_and_buttons(");
    assert!(
        rel_fn.contains("select_eis_button_device(&self.devices, preferred_btn)"),
        "GH #125 regression: inject_rel_and_buttons must route buttons via select_eis_button_device"
    );
    assert!(
        rel_fn.contains("self.last_abs_sent = None;"),
        "GH #125 regression: relative motion must invalidate last_abs_sent"
    );

    // 4. inject_wheel must prefer last_pointer_dev via select_eis_scroll_device.
    let wheel_fn = slice_function(&src, "fn inject_wheel(");
    assert!(
        wheel_fn.contains("select_eis_scroll_device(&self.devices, self.last_pointer_dev)"),
        "GH #125 regression: inject_wheel must prefer last_pointer_dev via select_eis_scroll_device"
    );

    // 5. release_buttons_and_modifiers must release held buttons across ALL active has_btn devices.
    let release_fn = slice_function(&src, "fn release_buttons_and_modifiers(");
    assert!(
        release_fn.contains(".filter(|d| d.resumed && d.emulating && d.has_btn)"),
        "GH #125 regression: release_buttons_and_modifiers must iterate all active has_btn devices"
    );
    assert!(
        !release_fn.contains(".find(|d| d.resumed && d.has_btn)"),
        "GH #125 regression: release_buttons_and_modifiers must not stop at only the first has_btn device"
    );

    // 6. pump_events must clear last_pointer_dev and last_abs_sent on DISCONNECT / REMOVED / PAUSED.
    let pump_fn = slice_function(&src, "fn pump_events(");
    assert!(
        pump_fn.matches("self.last_pointer_dev = None;").count() >= 3,
        "GH #125 regression: pump_events must clear last_pointer_dev on DISCONNECT, DEVICE_REMOVED, and DEVICE_PAUSED"
    );
    assert!(
        pump_fn.matches("self.last_abs_sent = None;").count() >= 3,
        "GH #125 regression: pump_events must clear last_abs_sent on DISCONNECT, DEVICE_REMOVED, and DEVICE_PAUSED"
    );
}

#[test]
fn gh_125_single_ei_frame_and_redundant_abs_motion_suppression_invariants() {
    let src = read_portal_input();

    assert!(
        src.contains("last_abs_sent: Option<(*mut c_void, f64, f64)>"),
        "GH #125 regression: EisClientInner must track last_abs_sent"
    );

    let abs_fn = slice_function(&src, "fn inject_abs_and_buttons(");
    for required in [
        "let buttons_changed = prev_btns != cur_btns;",
        "let moved = self.last_abs_sent != Some((dev_ptr, ax, ay));",
        "plan_eis_abs_and_buttons(",
        "EisAbsEmitPlan::MotionOnly",
        "EisAbsEmitPlan::CombinedSingleFrame { emit_motion }",
        "EisAbsEmitPlan::SplitDevices { emit_motion }",
        "if emit_motion {",
        "let btn_ts = self.now_us().max(ts.saturating_add(1));",
    ] {
        assert!(
            abs_fn.contains(required),
            "GH #125 regression: inject_abs_and_buttons missing single-frame/dedup invariant `{required}`"
        );
    }

    let rel_fn = slice_function(&src, "fn inject_rel_and_buttons(");
    for required in [
        "plan_eis_rel_and_buttons(",
        "EisRelEmitPlan::CombinedSingleFrame",
        "EisRelEmitPlan::SplitDevices",
        "let btn_ts = self.now_us().max(ts.saturating_add(1));",
    ] {
        assert!(
            rel_fn.contains(required),
            "GH #125 regression: inject_rel_and_buttons missing single-frame invariant `{required}`"
        );
    }
}

#[test]
fn gh_125_eis_handshake_waits_for_pointer_button_and_keyboard() {
    let src = read_portal_input();

    let open_fn = slice_function(&src, "fn open(fd: OwnedFd) -> Option<Self>");
    assert!(
        open_fn.contains("if is_eis_handshake_ready(&client.devices)"),
        "GH #125 regression: EisClientInner::open must wait until pointer + button + keyboard have resumed"
    );
    assert!(
        !open_fn.contains(".any(|d| d.resumed && (d.has_abs_ptr || d.has_kbd))"),
        "GH #125 regression: EisClientInner::open must never break early when only keyboard has resumed"
    );

    let ready_fn = slice_function(&src, "pub fn is_eis_handshake_ready_from<I>(");
    for required in [
        "has_ptr |= d.has_abs_ptr || d.has_rel_ptr;",
        "has_btn |= d.has_btn;",
        "has_kbd |= d.has_kbd;",
        "if has_ptr && has_btn && has_kbd",
    ] {
        assert!(
            ready_fn.contains(required),
            "GH #125 regression: is_eis_handshake_ready_from missing `{required}`"
        );
    }
}

#[test]
fn gh_125_dbus_portal_notify_coalescing_dedup_and_connect_to_eis_warn_invariants() {
    let portal_input = read_portal_input();
    let portal_dbus = read_portal_dbus();

    // 1. D-Bus fallback uses tail-coalescing PortalNotifyQueue + Notify (no raw mpsc(512) try_send).
    for required in [
        "pub struct PortalNotifyQueue",
        "struct PortalNotifyChannel",
        "struct PortalNotifySender",
        "impl Drop for PortalNotifySender",
        "last_dbus_abs: Mutex<Option<(u32, f64, f64)>>",
        "if !buttons_changed || !same_abs",
        "self.cmds.iter().position(PortalNotifyCmd::is_motion)",
    ] {
        assert!(
            portal_input.contains(required),
            "GH #125 regression: portal_input.rs missing D-Bus coalescing/dedup invariant `{required}`"
        );
    }
    assert!(
        !portal_input.contains("mpsc::channel::<PortalNotifyCmd>(512)"),
        "GH #125 regression: portal_input.rs must not regress to uncoalesced mpsc::channel(512)"
    );
    assert!(
        !portal_input.contains("tx.try_send(cmd)"),
        "GH #125 regression: portal_input.rs must not drop buttons via raw mpsc::try_send"
    );

    // 2. Unit tests inside portal_input.rs must remain present and cover all GH #125 scenarios.
    for unit_test in [
        "fn gh_125_mutter46_button_and_scroll_device_selection_prefers_active_pointer_device()",
        "fn gh_125_eis_handshake_waits_for_pointer_button_and_keyboard()",
        "fn gh_125_single_frame_and_redundant_abs_motion_suppression_for_click_drag_release()",
        "fn gh_125_portal_notify_queue_tail_coalesces_motion_and_never_drops_buttons()",
    ] {
        assert!(
            portal_input.contains(unit_test),
            "GH #125 regression: portal_input.rs missing companion unit test `{unit_test}`"
        );
    }

    // 3. ConnectToEIS fd decode failure must log a clear warning instead of silently eating Err(_).
    assert!(
        portal_dbus.contains("RemoteDesktop.ConnectToEIS succeeded on portal but fd decode failed"),
        "GH #125 regression: portal_dbus.rs must log a warning when ConnectToEIS fd decode fails"
    );
    assert!(
        !portal_dbus.contains("Err(_) => (None, true)"),
        "GH #125 regression: portal_dbus.rs must not silently swallow ConnectToEIS fd decode errors"
    );
}
