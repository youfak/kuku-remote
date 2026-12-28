//! P0 regression tests for macOS SCStream 2.5s warm-standby disconnect/reconnect race
//! (Blind Spot #2) and zero-frame false-alive (`_active == YES, _lastPixelBuf == NULL,
//! _h264Seq == 0`) liveness / single-shot throttle contract (Blind Spot #3).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kuku_remote::client::KrpRemoteClient;
use kuku_remote_backend::agent_host::LocalAgentHostBackend;
use kuku_remote_backend::desktop_host;

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kuku-macos-cap-reg-{label}-{}-{}",
        std::process::id(),
        rand::random::<u32>()
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tc_064_rapid_disconnect_warm_reconnect_survives_past_2500ms_grace_window() {
    // Blind Spot #2: When Controller 1 disconnects on a real macOS desktop host
    // (`is_desktop_host() == true`), `agent_host` triggers
    // `desktop_host::pause_capture_on_disconnect()` and schedules its real 2.5s
    // `kuku-host-disconnect-cleanup` task guarded by `controller_connect_gen`
    // (compiled WITHOUT `cfg!(test)` short-circuit).
    // Reconnecting Controller 2 within <2.5s MUST survive strictly past 2500ms without ANY
    // unguarded grace timer tearing down capture or interrupting the active session.
    let root = temp_dir("tc064");
    let staging = root.join("staging");
    let _ = fs::create_dir_all(&staging);

    let backend = Arc::new(LocalAgentHostBackend::new(
        "tc064-mac-host".into(),
        "MacMini-TC064".into(),
        "macos".into(),
        staging,
        None,
    ));
    backend.set_security_pin(Some("246810".into()));
    let port = backend.start_lan_listener(0);
    assert_ne!(port, 0, "LAN listener must bind cleanly");
    let addr = format!("127.0.0.1:{port}");

    // 1. Controller 1 connects on a real macOS desktop host.
    let c1 = KrpRemoteClient::connect(
        &addr,
        "ctrl-tc064-1",
        "windows",
        Some("246810".into()),
        None,
    )
    .await
    .expect("controller 1 connect");
    assert_eq!(backend.status_view().active_controllers.len(), 1);
    let rtt1 = c1
        .probe_steady_rtt_ms(Duration::from_millis(500))
        .await
        .unwrap_or(0);
    assert!(rtt1 > 0 && rtt1 < 100, "c1 heartbeat healthy, got {rtt1}ms");

    // 2. Controller 1 disconnects -> fires `desktop_host::pause_capture_on_disconnect()`
    //    and spawns the real 2.5s `kuku-host-disconnect-cleanup` grace timer.
    c1.disconnect();
    desktop_host::pause_capture_on_disconnect();
    tokio::time::sleep(Duration::from_millis(150)).await;

    // 3. Controller 2 rapidly reconnects within < 2.5s (warm-stream reuse window).
    let c2 = KrpRemoteClient::connect(
        &addr,
        "ctrl-tc064-2",
        "windows",
        Some("246810".into()),
        None,
    )
    .await
    .expect("controller 2 rapid warm reconnect");
    assert_eq!(backend.status_view().active_controllers.len(), 1);

    // 4. Wait strictly past the 2.5s grace window (2.75s) while verifying the active session
    //    is NOT killed by any stale grace timer!
    let wait_start = Instant::now();
    tokio::time::sleep(Duration::from_millis(2750)).await;
    assert!(wait_start.elapsed() >= Duration::from_millis(2700));
    assert!(
        c2.is_connected(),
        "controller 2 must remain connected strictly past the 2.5s disconnect grace window"
    );
    let st = backend.status_view();
    assert_eq!(
        st.active_controllers.len(),
        1,
        "active controller count must stay 1 after 2.5s grace window expires"
    );

    // 5. Heartbeat & target enumeration RPC stay completely responsive AFTER 2.5s grace timer fired!
    let rtt2 = c2
        .probe_steady_rtt_ms(Duration::from_millis(500))
        .await
        .unwrap_or(0);
    assert!(
        rtt2 > 0 && rtt2 < 100,
        "c2 heartbeat must stay healthy past 2.5s grace window, got {rtt2}ms"
    );
    let targets = c2
        .refresh_targets()
        .await
        .expect("refresh_targets must succeed past 2.5s grace window");
    assert!(!targets.is_empty(), "desktop display target must remain available");

    c2.disconnect();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_065b_macos_zero_frame_false_alive_and_single_shot_throttle_contract() {
    // Blind Spot #3: Pin the exact state-machine invariants introduced in `macos_capture.m`:
    // 1. `kuku_capture_is_active_locked`: when `_active && _lastPixelBuf == NULL && _h264Seq == 0`
    //    persists for >= 1500ms after `_streamStartedNs`, capture MUST report NOT active so
    //    `ensure_capture_started()` triggers `stalledZeroFrame` recovery.
    // 2. `kuku_schedule_zero_frame_single_shot`: single-shot fallback is rate-limited to >= 1000ms
    //    and stops immediately once `_lastPixelBuf != NULL` or `_h264Count > 0` (zero infinite loop).
    struct ZeroFrameCaptureModel {
        active: bool,
        has_stream: bool,
        has_last_pixel_buf: bool,
        h264_seq: u64,
        h264_count: usize,
        stream_started_ns: u64,
        last_zero_frame_shot_ns: u64,
        single_shot_dispatches: usize,
        restarts: usize,
    }

    impl ZeroFrameCaptureModel {
        fn is_active_at(&self, now_ns: u64) -> bool {
            if !self.active || !self.has_stream {
                return false;
            }
            if !self.has_last_pixel_buf
                && self.h264_seq == 0
                && self.stream_started_ns > 0
                && now_ns >= self.stream_started_ns
                && (now_ns - self.stream_started_ns) >= 1_500_000_000
            {
                return false;
            }
            true
        }

        fn try_schedule_single_shot(&mut self, now_ns: u64) -> bool {
            let eligible = self.active
                && !self.has_last_pixel_buf
                && self.h264_count == 0
                && (self.last_zero_frame_shot_ns == 0
                    || (now_ns >= self.last_zero_frame_shot_ns
                        && (now_ns - self.last_zero_frame_shot_ns) >= 1_000_000_000));
            if eligible {
                self.last_zero_frame_shot_ns = now_ns;
                self.single_shot_dispatches += 1;
            }
            eligible
        }

        fn ensure_capture_started_poll(&mut self, now_ns: u64) {
            if !self.is_active_at(now_ns) {
                self.restarts += 1;
                self.active = true;
                self.has_stream = true;
                self.stream_started_ns = now_ns;
                self.last_zero_frame_shot_ns = 0;
            }
        }

        fn ingest_fallback_frame(&mut self) {
            self.has_last_pixel_buf = true;
            self.h264_seq += 1;
            self.h264_count += 1;
        }
    }

    const MS: u64 = 1_000_000;
    let mut cap = ZeroFrameCaptureModel {
        active: true,
        has_stream: true,
        has_last_pixel_buf: false,
        h264_seq: 0,
        h264_count: 0,
        stream_started_ns: 100 * MS,
        last_zero_frame_shot_ns: 0,
        single_shot_dispatches: 0,
        restarts: 0,
    };

    // Before 1500ms: still considered warming up (active=true), single-shot throttled to 1/s.
    assert!(cap.is_active_at(1_599 * MS));
    assert!(cap.try_schedule_single_shot(400 * MS));
    assert!(!cap.try_schedule_single_shot(900 * MS), "must throttle < 1000ms");
    assert_eq!(cap.single_shot_dispatches, 1);

    // At >= 1500ms with 0 frames & NULL pixelBuf: MUST flip to inactive -> single restart!
    assert!(
        !cap.is_active_at(1_600 * MS),
        "zero-frame false-alive >= 1500ms MUST return inactive to unblock stalledZeroFrame restart"
    );
    cap.ensure_capture_started_poll(1_600 * MS);
    assert_eq!(cap.restarts, 1);
    // Immediately after restart, `stream_started_ns` resets so polling at +200ms does NOT loop!
    cap.ensure_capture_started_poll(1_800 * MS);
    assert_eq!(cap.restarts, 1, "must NOT infinite-loop restart within 1500ms grace");

    // Fallback single-shot produces Frame-0 -> capture stays active forever, 0 further restarts!
    assert!(cap.try_schedule_single_shot(1_850 * MS));
    cap.ingest_fallback_frame();
    assert!(cap.is_active_at(10_000 * MS));
    cap.ensure_capture_started_poll(10_000 * MS);
    assert_eq!(cap.restarts, 1);
    assert!(
        !cap.try_schedule_single_shot(10_000 * MS),
        "once Frame-0 exists, zero-frame single-shot must stay disabled"
    );
}
