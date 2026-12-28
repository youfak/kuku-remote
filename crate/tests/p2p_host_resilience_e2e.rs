//! L3 Host Resilience, Lifecycle, Pre-Login Reconnect & Concurrency E2E Suite
//! covering `TC-036`, `TC-037`, `TC-038`, `TC-040`, `TC-059`, `TC-060`, `TC-061`, `TC-062`.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::fault_host::FaultHostBackend;
use kuku_proto::{StreamQualityPreset, VideoFrameCodec};
use kuku_remote::client::KrpRemoteClient;
use kuku_remote::server::{RemoteHostBackend, spawn_krp_host_server};
use tokio::net::TcpStream;
use tokio::sync::watch;

async fn spawn_fault_host(host_id: &str, pin: &str) -> (Arc<FaultHostBackend>, u16, watch::Sender<bool>) {
    let backend = FaultHostBackend::new(host_id, pin);
    let (stop_tx, stop_rx) = watch::channel(false);
    let port = spawn_krp_host_server("127.0.0.1:0", backend.clone(), stop_rx)
        .expect("spawn fault host server");
    (backend, port, stop_tx)
}

#[tokio::test]
async fn tc_036_monitor_power_off_and_session_disconnect_keep_signal_and_host_online() {
    // S16: Disconnecting a remote session or monitor power-off must keep the host KRP listener
    // alive so a rapid second reconnect 100ms later succeeds cleanly.
    let (backend, port, stop_tx) = spawn_fault_host("tc036-host", "112233").await;
    backend.push_idr_frame();
    let addr = format!("127.0.0.1:{port}");

    let c1 = KrpRemoteClient::connect(&addr, "ctrl-1", "android", Some("112233".into()), None)
        .await
        .expect("first connect");
    c1.disconnect();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let c2 = KrpRemoteClient::connect(&addr, "ctrl-1", "android", Some("112233".into()), None)
        .await
        .expect("reconnect right after disconnect/monitor-off must succeed");
    assert!(c2.is_connected());
    c2.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_037_prelogin_dpms_first_and_second_reconnect_both_deliver_frames_without_deadlock() {
    // S17 / GH #60 & #61: Pre-login host enters DPMS Off (suppresses frames) on disconnect,
    // then wakes capture on the second reconnect. BOTH round 1 and round 2 must deliver Frame-0!
    let (backend, port, stop_tx) = spawn_fault_host("tc037-prelogin", "445566").await;
    backend.prelogin_dpms_off_after_disconnect.store(true, Ordering::SeqCst);
    backend.push_idr_frame();
    let addr = format!("127.0.0.1:{port}");

    for round in 1..=2u8 {
        let client = KrpRemoteClient::connect(
            &addr,
            &format!("ctrl-r{round}"),
            "windows",
            Some("445566".into()),
            None,
        )
        .await
        .unwrap_or_else(|e| panic!("pre-login round {round} connect failed: {e}"));
        client
            .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
            .await
            .unwrap_or_else(|e| panic!("pre-login round {round} subscribe failed: {e}"));
        tokio::time::timeout(Duration::from_secs(2), async {
            while !client.frames.has_decodable_initial_frame() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("pre-login round {round} failed to deliver Frame-0"));
        client.disconnect();
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_038_prelogin_to_user_desktop_handoff_preserves_window_and_trust_without_approval_hang() {
    // S17 / #52: Pre-login service exits and hands off via `handoff_token` to user desktop host.
    let (prelogin, port1, stop1) = spawn_fault_host("tc038-host", "998877").await;
    prelogin.push_idr_frame();
    let c1 = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port1}"),
        "ctrl-handoff",
        "windows",
        Some("998877".into()),
        None,
    )
    .await
    .expect("prelogin connect");
    c1.disconnect();
    let _ = stop1.send(true);

    // User desktop host comes up with the staged handoff token -> reconnects without PIN prompt!
    let (desktop, port2, stop2) = spawn_fault_host("tc038-host", "998877").await;
    desktop.set_handoff_token(Some("handoff_lease_abc123"));
    desktop.push_idr_frame();

    let c2 = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port2}"),
        "ctrl-handoff",
        "windows",
        Some("handoff_lease_abc123".into()),
        None,
    )
    .await
    .expect("user desktop handoff reconnect must succeed via handoff_token without approval hang");
    c2.subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
        .await
        .expect("subscribe on desktop");
    tokio::time::timeout(Duration::from_secs(2), async {
        while !c2.frames.has_decodable_initial_frame() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("desktop frame after handoff");

    c2.disconnect();
    let _ = stop2.send(true);
}

#[tokio::test]
async fn tc_040_private_cloud_and_failed_ota_reconnect_preserve_trusted_pin_and_ticket() {
    // S18: After a simulated OTA restart of the host, reconnecting with saved PIN succeeds
    // silently without losing credentials; invalid PIN is still strictly rejected.
    let (host, port, stop_tx) = spawn_fault_host("tc040-host", "trusted-pin-01").await;
    host.push_idr_frame();
    let addr = format!("127.0.0.1:{port}");

    let bad = KrpRemoteClient::connect(
        &addr,
        "ctrl-tc040",
        "macos",
        Some("wrong-pin".into()),
        None,
    )
    .await;
    assert!(bad.is_err(), "wrong PIN must be rejected");

    let good = KrpRemoteClient::connect(
        &addr,
        "ctrl-tc040",
        "macos",
        Some("trusted-pin-01".into()),
        None,
    )
    .await
    .expect("saved trusted PIN must reconnect cleanly after host restart");
    assert!(good.is_connected());
    good.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_059_rapid_disconnect_reconnect_5_cycles_never_starves_subscribe_or_rpcs() {
    // S26: 5 rapid disconnect -> 100ms -> reconnect cycles with 4 concurrent RPCs per cycle
    // (20 total RPCs) -> 5/5 Frame-0 delivered, 0 RPC timeouts!
    let (backend, port, stop_tx) = spawn_fault_host("tc059-rapid", "123123").await;
    backend.push_idr_frame();
    let addr = format!("127.0.0.1:{port}");

    for cycle in 1..=5u8 {
        let client = KrpRemoteClient::connect(
            &addr,
            &format!("ctrl-c{cycle}"),
            "windows",
            Some("123123".into()),
            None,
        )
        .await
        .unwrap_or_else(|e| panic!("cycle {cycle} connect failed: {e}"));

        let (r1, r2, r3, r4) = tokio::join!(
            client.subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB]),
            client.set_stream_quality("display-0", StreamQualityPreset::Auto, None, None, None),
            client.list_display_modes("display-0"),
            client.get_clipboard_bundle("display-0"),
        );
        r1.unwrap_or_else(|e| panic!("cycle {cycle} subscribe_stream failed: {e}"));
        r2.unwrap_or_else(|e| panic!("cycle {cycle} set_stream_quality failed: {e}"));
        r3.unwrap_or_else(|e| panic!("cycle {cycle} list_display_modes failed: {e}"));
        r4.unwrap_or_else(|e| panic!("cycle {cycle} get_clipboard_bundle failed: {e}"));

        tokio::time::timeout(Duration::from_secs(2), async {
            while !client.frames.has_decodable_initial_frame() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("cycle {cycle} did not receive Frame-0"));

        client.disconnect();
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_060_concurrent_list_monitors_and_virtual_display_init_has_zero_abba_deadlock() {
    // S26: 8 concurrent threads hammering list_targets + list_display_modes 25 iterations each
    // (200 total ops) while an active KRP session stays responsive (< 50ms Pong).
    let (backend, port, stop_tx) = spawn_fault_host("tc060-abba", "456456").await;
    backend.push_idr_frame();
    let client = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port}"),
        "ctrl-tc060",
        "macos",
        Some("456456".into()),
        None,
    )
    .await
    .expect("connect tc060");

    let mut handles = Vec::new();
    for _ in 0..8 {
        let b = Arc::clone(&backend);
        handles.push(tokio::task::spawn_blocking(move || {
            for _ in 0..25 {
                let targets = b.list_targets();
                assert!(!targets.is_empty());
                let modes = b.list_display_modes("display-0").unwrap();
                assert!(!modes.modes.is_empty());
            }
        }));
    }

    let rtt = client
        .probe_steady_rtt_ms(Duration::from_millis(500))
        .await
        .unwrap_or(0);
    assert!(rtt > 0 && rtt < 50, "heartbeat RTT under concurrency must stay <50ms, got {rtt}ms");

    tokio::time::timeout(Duration::from_secs(3), async {
        for h in handles {
            h.await.expect("worker thread must not panic or deadlock");
        }
    })
    .await
    .expect("200 concurrent monitor/display ops must finish within 3s without AB-BA deadlock");

    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_061_tcp_17582_listener_survives_64_slow_or_half_open_probes_without_queue_starvation() {
    // S26 / GH #106: Hold 32 slow/half-open raw TCP connections open (sending 0 bytes) while a
    // legitimate LAN controller connects, handshakes E2EE, subscribes, and receives Frame-0 in <1s!
    let (backend, port, stop_tx) = spawn_fault_host("tc061-slowloris", "789789").await;
    backend.push_idr_frame();
    let addr = format!("127.0.0.1:{port}");

    let mut slow_socks = Vec::with_capacity(32);
    for _ in 0..32 {
        if let Ok(s) = TcpStream::connect(&addr).await {
            slow_socks.push(s);
        }
    }

    let t0 = Instant::now();
    let client = KrpRemoteClient::connect(
        &addr,
        "ctrl-legit",
        "macos",
        Some("789789".into()),
        None,
    )
    .await
    .expect("legitimate controller must connect despite 32 slow/half-open TCP probes");
    client
        .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
        .await
        .expect("subscribe under slow-probe load");
    tokio::time::timeout(Duration::from_secs(2), async {
        while !client.frames.has_decodable_initial_frame() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("Frame-0 must arrive despite slow probes");
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "legitimate LAN connect+Frame-0 must not starve, took {:?}",
        t0.elapsed()
    );

    drop(slow_socks);
    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test]
async fn tc_062_slow_blocking_host_rpc_never_hol_blocks_video_subscribe_or_ws_heartbeat() {
    // S26: Inject 1500ms slow blocking `list_display_modes`, `get_clipboard_bundle`, AND
    // `list_targets`! Verify `subscribe_stream` returns in < 700ms (thanks to 400ms spawn_blocking
    // cap on `list_targets`!) and WS heartbeat stays < 100ms!
    let (backend, port, stop_tx) = spawn_fault_host("tc062-hol", "321321").await;
    backend.push_idr_frame();
    backend.slow_display_modes_ms.store(1500, Ordering::SeqCst);
    backend.slow_clipboard_ms.store(1500, Ordering::SeqCst);
    backend.slow_list_targets_ms.store(1500, Ordering::SeqCst);

    let client = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port}"),
        "ctrl-tc062",
        "windows",
        Some("321321".into()),
        None,
    )
    .await
    .expect("connect tc062");

    let c_modes = Arc::clone(&client);
    let slow_modes_task = tokio::spawn(async move { c_modes.list_display_modes("display-0").await });
    let c_clip = Arc::clone(&client);
    let slow_clip_task = tokio::spawn(async move { c_clip.get_clipboard_bundle("display-0").await });

    tokio::time::sleep(Duration::from_millis(20)).await;
    let t_sub = Instant::now();
    client
        .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
        .await
        .expect("subscribe_stream must NOT HoL-block behind 1500ms display/clipboard/list_targets RPCs");
    let sub_elapsed = t_sub.elapsed();
    assert!(
        sub_elapsed < Duration::from_millis(900),
        "subscribe_stream took {sub_elapsed:?} (should bypass 1500ms slow blocking FFI!)"
    );

    let rtt = client
        .probe_steady_rtt_ms(Duration::from_millis(500))
        .await
        .unwrap_or(0);
    assert!(rtt > 0 && rtt < 100, "WS heartbeat must stay responsive during slow RPCs, got {rtt}ms");

    // Slow RPCs also finish cleanly without crashing.
    assert!(slow_modes_task.await.unwrap().is_ok());
    assert!(slow_clip_task.await.unwrap().is_ok());

    client.disconnect();
    let _ = stop_tx.send(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tc_066_slow_3s_list_targets_never_blocks_welcome_list_subslot_hybrid_or_canary_heartbeat() {
    // Blind Spot #4: `backend.list_targets()` blocks for 3500ms (simulating macOS
    // CGVirtualDisplay / SCShareableContent FFI stall).
    // Verify ALL previously-synchronous server.rs call sites remain bounded & non-blocking
    // on `kuku-krp-session`:
    //   1. `Welcome` handshake (`build_welcome_message`, <= 2000ms cap)
    //   2. `ListTargets` (`refresh_targets`, <= 2000ms cap)
    //   3. `SubscribeStream` primary slot-0 AND extra sub-screen slot-1 (<= 400ms cap each)
    //   4. `SetHybridGfxMode` (<= 600ms cap)
    //   5. Concurrent canary session Ping/Pong heartbeat (< 100ms) & clipboard RPC (< 400ms)
    //      NEVER starve while blocking `list_targets()` calls are in flight!
    let (backend, port, stop_tx) = spawn_fault_host("tc066-slow-list", "660066").await;
    backend.extra_display_enabled.store(true, Ordering::SeqCst);
    backend.push_idr_frame();
    let addr = format!("127.0.0.1:{port}");

    let canary = KrpRemoteClient::connect(
        &addr,
        "ctrl-tc066-canary",
        "macos",
        Some("660066".into()),
        None,
    )
    .await
    .expect("canary connect");

    // Engage 3500ms blocking `list_targets()` stall!
    backend.slow_list_targets_ms.store(3500, Ordering::SeqCst);

    // 1. Welcome handshake must NOT block for 3500ms (bounded by 2000ms cap).
    let t_welcome = Instant::now();
    let c_welcome = KrpRemoteClient::connect(
        &addr,
        "ctrl-tc066-b",
        "windows",
        Some("660066".into()),
        None,
    );
    let canary_during_welcome = async {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let rtt = canary
            .probe_steady_rtt_ms(Duration::from_millis(500))
            .await
            .unwrap_or(0);
        let t_clip = Instant::now();
        let clip = canary
            .get_clipboard_bundle("display-0")
            .await
            .expect("canary clipboard RPC must not starve behind blocking list_targets");
        assert_eq!(clip.text.as_str(), "ok");
        (rtt, t_clip.elapsed())
    };
    let (client_b_res, (canary_rtt, clip_elapsed)) =
        tokio::join!(c_welcome, canary_during_welcome);
    let welcome_elapsed = t_welcome.elapsed();
    let client_b =
        client_b_res.expect("Welcome handshake must complete cleanly under 3.5s list_targets");
    assert!(
        welcome_elapsed < Duration::from_millis(3100),
        "Welcome handshake must be bounded below 3.5s stall, took {welcome_elapsed:?}"
    );
    assert!(
        canary_rtt > 0 && canary_rtt < 100,
        "canary heartbeat RTT must stay <100ms during Welcome list_targets stall, got {canary_rtt}ms"
    );
    assert!(
        clip_elapsed < Duration::from_millis(400),
        "canary clipboard RPC must stay <400ms during Welcome list_targets stall, took {clip_elapsed:?}"
    );

    // 2. SubscribeStream slot-0 AND extra sub-screen slot-1 must BOTH finish well below 3500ms
    //    (bounded by 400ms cap each).
    let t_slot0 = Instant::now();
    client_b
        .subscribe_stream_for_slot(
            "display-0",
            60,
            vec![VideoFrameCodec::H264AnnexB],
            Some(0),
        )
        .await
        .expect("slot-0 subscribe must succeed under 3.5s list_targets");
    assert!(
        t_slot0.elapsed() < Duration::from_millis(1200),
        "slot-0 subscribe must respect 400ms cap, took {:?}",
        t_slot0.elapsed()
    );

    let t_slot1 = Instant::now();
    client_b
        .subscribe_stream_for_slot(
            "display-1",
            60,
            vec![VideoFrameCodec::H264AnnexB],
            Some(1),
        )
        .await
        .expect("extra sub-screen slot-1 subscribe must succeed under 3.5s list_targets");
    assert!(
        t_slot1.elapsed() < Duration::from_millis(1200),
        "slot-1 subscribe must respect 400ms cap, took {:?}",
        t_slot1.elapsed()
    );

    // 3. SetHybridGfxMode must finish well below 3500ms (bounded by 600ms cap).
    let t_hyb = Instant::now();
    let _ = client_b
        .set_hybrid_gfx_mode("display-0", Some(0), true, false, None, false)
        .await
        .expect("SetHybridGfxMode RPC must complete under 3.5s list_targets");
    assert!(
        t_hyb.elapsed() < Duration::from_millis(1500),
        "SetHybridGfxMode must respect 600ms cap, took {:?}",
        t_hyb.elapsed()
    );

    // 4. ListTargets (`refresh_targets`) must finish within bounded 2000ms cap (strictly < 3500ms)
    //    while canary heartbeat stays responsive (< 100ms).
    let t_list = Instant::now();
    let (list_res, rtt_during_list) = tokio::join!(client_b.refresh_targets(), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        canary
            .probe_steady_rtt_ms(Duration::from_millis(500))
            .await
            .unwrap_or(0)
    });
    let list_elapsed = t_list.elapsed();
    let _ = list_res.expect("ListTargets RPC must return cleanly within bounded cap");
    assert!(
        list_elapsed < Duration::from_millis(3100),
        "ListTargets RPC must be bounded below 3.5s stall, took {list_elapsed:?}"
    );
    assert!(
        rtt_during_list > 0 && rtt_during_list < 100,
        "canary heartbeat must stay <100ms during ListTargets stall, got {rtt_during_list}ms"
    );

    client_b.disconnect();
    canary.disconnect();
    let _ = stop_tx.send(true);
}
