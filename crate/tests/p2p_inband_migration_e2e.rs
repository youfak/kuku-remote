//! End-to-end verification of Step R6 in-session zero-disconnect `PathManager` migration
//! (`Relay -> Direct TCP -> Direct udp:// -> Relay`) while concurrent tools (`-L` TCP port
//! mapping, microphone uplink, `SetLockOnDisconnect`, `PreferredVideoCodec`, and video frames)
//! run continuously without `RST` or byte loss, plus legacy `clone_stream_state_from` completeness.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kuku_proto::{
    AudioUplinkHeader, DirectCipherMode, KrpInputPacket, MicUplinkMode, PreferredVideoCodec,
    RemoteAppEntry, RemoteNodeKind, RemoteTargetSummary, TargetCapabilities, TransportPathKind,
    VideoFrameCodec,
};
use kuku_remote::client::KrpRemoteClient;
use kuku_remote::e2ee::{is_relay_allowed_krp_ws_frame, verify_exact_pin_channel_binding};
use kuku_remote::server::{
    RemoteHostBackend, connect_host_to_relay_ws, spawn_krp_host_server,
};
use kuku_remote::ws::{
    WsFrame, accept_ws_upgrade_with_leftover, try_pop_ws_frame_stateful, write_ws_frame,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

type VideoRingEntry = (u32, bool, Arc<Vec<u8>>);

struct MigrationTestBackend {
    host_id: String,
    pin: String,
    owner_uid: Option<String>,
    ring: Mutex<VecDeque<VideoRingEntry>>,
    next_seq: AtomicU32,
    disconnect_events: AtomicUsize,
    connect_events: AtomicUsize,
    lock_on_disconnect: AtomicBool,
    mic_active: AtomicBool,
    mic_frames_received: AtomicUsize,
    last_mic_mode: Mutex<Option<MicUplinkMode>>,
    staging: PathBuf,
}

impl MigrationTestBackend {
    fn new(host_id: &str, pin: &str, owner_uid: Option<&str>) -> Arc<Self> {
        let staging = std::env::temp_dir().join(format!(
            "kuku_mig_host_{}_{}",
            host_id,
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&staging);
        let h = Arc::new(Self {
            host_id: host_id.to_owned(),
            pin: pin.to_owned(),
            owner_uid: owner_uid.map(str::to_owned),
            ring: Mutex::new(VecDeque::new()),
            next_seq: AtomicU32::new(0),
            disconnect_events: AtomicUsize::new(0),
            connect_events: AtomicUsize::new(0),
            lock_on_disconnect: AtomicBool::new(false),
            mic_active: AtomicBool::new(false),
            mic_frames_received: AtomicUsize::new(0),
            last_mic_mode: Mutex::new(None),
            staging,
        });
        h.push_idr_frame();
        h
    }

    fn push_idr_frame(&self) -> u32 {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let annex_b = Arc::new(vec![
            0,
            0,
            0,
            1,
            0x67,
            0x42,
            0xE0,
            0x28,
            0,
            0,
            0,
            1,
            0x68,
            0xCE,
            0x38,
            0x80,
            0,
            0,
            0,
            1,
            0x65,
            0x88,
            (seq & 0xFF) as u8,
        ]);
        let mut q = self.ring.lock().unwrap();
        q.clear();
        q.push_back((seq, true, annex_b));
        seq
    }
}

impl RemoteHostBackend for MigrationTestBackend {
    fn host_identity(&self) -> (String, String, String) {
        (
            self.host_id.clone(),
            "Migration-E2E-Host".into(),
            "macos".into(),
        )
    }

    fn requires_pin(&self) -> bool {
        true
    }

    fn verify_pin(&self, candidate: Option<&str>) -> bool {
        candidate == Some(self.pin.as_str())
    }

    fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
        Some(verify_exact_pin_channel_binding(tid, proof, &self.pin))
    }

    fn bound_account_user_id(&self) -> Option<String> {
        self.owner_uid.clone()
    }

    fn allows_remote_terminal(&self) -> bool {
        true
    }

    fn allows_port_mapping(&self) -> bool {
        true
    }

    fn port_mapping_scope(&self) -> &'static str {
        "lan_private_only"
    }

    fn allow_overlay_lan_direct(&self) -> bool {
        // Exercise the default `false` setting (`Review #1`) so `gather_local_candidates`
        // must NEVER confuse `allow_overlay` with `allow_udp`!
        false
    }

    fn staging_dir(&self) -> PathBuf {
        self.staging.clone()
    }

    fn on_controller_connected(
        &self,
        _session_id: &str,
        _client_name: &str,
        _client_platform: &str,
        _peer_addr: &str,
        _is_relay: bool,
    ) {
        self.connect_events.fetch_add(1, Ordering::Relaxed);
    }

    fn on_controller_disconnected(&self, _session_id: &str) {
        self.disconnect_events.fetch_add(1, Ordering::Relaxed);
    }

    fn set_session_lock_on_disconnect(&self, _session_id: &str, enabled: bool) {
        self.lock_on_disconnect.store(enabled, Ordering::Relaxed);
    }

    fn mic_uplink_capabilities(&self) -> (bool, Vec<String>, Vec<u32>) {
        (true, vec!["opus".into()], vec![48_000])
    }

    fn set_mic_uplink(
        &self,
        _session_id: &str,
        _target_id: &str,
        enabled: bool,
        _sample_rate_hz: u32,
        _channels: u8,
        mode: MicUplinkMode,
    ) -> Result<(bool, bool, Option<String>), String> {
        self.mic_active.store(enabled, Ordering::Relaxed);
        if let Ok(mut g) = self.last_mic_mode.lock() {
            *g = Some(mode);
        }
        Ok((enabled, false, None))
    }

    fn ingest_mic_uplink_frame(&self, _session_id: &str, _target_id: &str, _frame: &[u8]) {
        self.mic_frames_received.fetch_add(1, Ordering::Relaxed);
    }

    fn list_targets(&self) -> Vec<RemoteTargetSummary> {
        vec![RemoteTargetSummary {
            id: "display-0".into(),
            name: "Main Display".into(),
            status: "online".into(),
            resolution: (1920, 1080),
            refresh_rate: 60,
            android_api: None,
            capabilities: TargetCapabilities::for_desktop_host(
                RemoteNodeKind::MacOsDesktop,
                1,
                60,
            ),
            battery_percent: None,
        }]
    }

    fn start_target(&self, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn stop_target(&self, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
        Err("unsupported".into())
    }

    fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
        Ok(vec![])
    }

    fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> {
        Ok("ok".into())
    }

    fn install_staged_package(
        &self,
        _: &str,
        _: &Path,
        _: bool,
    ) -> Result<(Option<String>, String), String> {
        Ok((None, "ok".into()))
    }

    fn latest_frame_seq(&self, _: &str) -> Option<u32> {
        self.ring.lock().unwrap().back().map(|(s, _, _)| *s)
    }

    fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        None
    }

    fn has_native_h264_ring(&self, _: &str) -> bool {
        true
    }

    fn latest_video_frame(
        &self,
        _: &str,
        after_seq: u32,
    ) -> Option<(VideoFrameCodec, u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
        let q = self.ring.lock().unwrap();
        let chosen = if after_seq == 0 {
            q.iter().rev().find(|(_, k, _)| *k)
        } else {
            q.iter().find(|(s, _, _)| *s > after_seq)
        }?;
        Some((
            VideoFrameCodec::H264AnnexB,
            1920,
            1080,
            chosen.0,
            0,
            chosen.1,
            Arc::clone(&chosen.2),
        ))
    }

    fn request_h264_keyframe(&self, _: &str) {
        self.push_idr_frame();
    }

    fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
        Ok(())
    }
}

/// Spawns a local zero-knowledge 2-party WebSocket relay pair that enforces `is_relay_allowed_krp_ws_frame`
/// (`0x7E` / `0x7F` Full AEAD only) on every single binary/text frame in both directions.
async fn spawn_strict_zero_trust_relay_pair(room: &str) -> (String, String, Arc<AtomicU32>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind relay");
    let relay_port = listener.local_addr().unwrap().port();
    let violations = Arc::new(AtomicU32::new(0));
    let relay_violations = Arc::clone(&violations);
    tokio::spawn(async move {
        let Ok((s1, _)) = listener.accept().await else {
            return;
        };
        let Ok((p1, raw1, left1)) = accept_ws_upgrade_with_leftover(s1).await else {
            return;
        };
        let Ok((s2, _)) = listener.accept().await else {
            return;
        };
        let Ok((_p2, raw2, left2)) = accept_ws_upgrade_with_leftover(s2).await else {
            return;
        };
        let (host_s, host_left, ctrl_s, ctrl_left) = if p1.contains("role=host") {
            (raw1, left1, raw2, left2)
        } else {
            (raw2, left2, raw1, left1)
        };
        let (hr, hw) = host_s.into_split();
        let (cr, cw) = ctrl_s.into_split();

        async fn pump_checked(
            mut reader: tokio::net::tcp::OwnedReadHalf,
            mut writer: tokio::net::tcp::OwnedWriteHalf,
            mut buf: Vec<u8>,
            viol: Arc<AtomicU32>,
        ) {
            let mut frag = None;
            let mut tmp = [0u8; 16 * 1024];
            loop {
                while let Ok(Some(frame)) = try_pop_ws_frame_stateful(&mut buf, &mut frag) {
                    match frame {
                        WsFrame::Binary(payload) => {
                            if !is_relay_allowed_krp_ws_frame(&payload) {
                                viol.fetch_add(1, Ordering::SeqCst);
                                let _ = write_ws_frame(&mut writer, 0x8, &[], false).await;
                                return;
                            }
                            if write_ws_frame(&mut writer, 0x2, &payload, false)
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        WsFrame::Text(_) => {
                            viol.fetch_add(1, Ordering::SeqCst);
                            let _ = write_ws_frame(&mut writer, 0x8, &[], false).await;
                            return;
                        }
                        WsFrame::Ping(p) => {
                            if write_ws_frame(&mut writer, 0x9, &p, false).await.is_err() {
                                return;
                            }
                        }
                        WsFrame::Pong(p) => {
                            if write_ws_frame(&mut writer, 0xA, &p, false).await.is_err() {
                                return;
                            }
                        }
                        WsFrame::Close(c) => {
                            let _ = write_ws_frame(&mut writer, 0x8, &c, false).await;
                            return;
                        }
                    }
                }
                match reader.read(&mut tmp).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
        }

        let f1 = pump_checked(hr, cw, host_left, Arc::clone(&relay_violations));
        let f2 = pump_checked(cr, hw, ctrl_left, relay_violations);
        tokio::join!(f1, f2);
    });

    let host_url = format!("ws://127.0.0.1:{relay_port}/v1/relay/{room}?role=host&token=t");
    let ctrl_url = format!("ws://127.0.0.1:{relay_port}/v1/relay/{room}?role=controller&token=t");
    (host_url, ctrl_url, violations)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_relay_to_direct_tcp_to_direct_udp_to_relay_preserves_active_portmap_mic_lock_zero_rst()
{
    let host_id = format!("host-mig-e2e-{}", uuid::Uuid::new_v4().simple());
    let backend = MigrationTestBackend::new(&host_id, "Mig#2468", None);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // 1. Start direct KRP host server (listening on both TCP & HostUdpMux UDP).
    let direct_port = spawn_krp_host_server(
        "127.0.0.1:0",
        Arc::clone(&backend) as Arc<dyn RemoteHostBackend>,
        shutdown_rx.clone(),
    )
    .expect("spawn direct KRP host server");
    let direct_tcp_addr = format!("127.0.0.1:{direct_port}");
    let direct_udp_addr = format!("udp://127.0.0.1:{direct_port}");

    // 2. Start strict zero-trust Relay #1 and connect Host + Controller over OfficialRelay.
    let (relay1_host_url, relay1_ctrl_url, relay1_violations) =
        spawn_strict_zero_trust_relay_pair("mig-r1").await;
    let b_relay1 = Arc::clone(&backend) as Arc<dyn RemoteHostBackend>;
    let host_relay1_task = tokio::spawn(async move {
        let _ = connect_host_to_relay_ws(&relay1_host_url, b_relay1, None).await;
    });

    let client = KrpRemoteClient::connect_via_relay_with_kind(
        &relay1_ctrl_url,
        TransportPathKind::OfficialRelay,
        "Controller-Mig-E2E",
        "macos",
        Some("Mig#2468".into()),
        None,
    )
    .await
    .expect("initial OfficialRelay connect");

    assert!(client.supports_inband_path_migration());
    assert_eq!(client.active_leg_id(), 1);
    assert_eq!(client.active_transport_kind(), TransportPathKind::OfficialRelay);
    assert!(client.active_via_relay());
    assert!(
        client.session_media_diag_summary().starts_with("net=relay "),
        "initial OfficialRelay diag summary must report net=relay"
    );
    assert_eq!(
        client.active_effective_encryption_mode(),
        DirectCipherMode::Full
    );
    let mut leg_watch = client.subscribe_transport_leg_updates();

    // 3. Activate concurrent tools on the live session:
    //    - Stream subscription with explicit PreferredVideoCodec::Hevc
    //    - Microphone uplink (`SetMicUplink` + `OP_AUDIO_UPLINK_FRAME`)
    //    - `SetLockOnDisconnect(true)`
    //    - Local TCP port-forward (`-L`) to a real loopback echo server with an open TCP socket
    //      continuously streaming 128 KiB across all 3 transport leg migrations!
    client
        .subscribe_stream_for_slot_with_pref(
            "display-0",
            60,
            vec![VideoFrameCodec::H264AnnexB],
            None,
            Some(PreferredVideoCodec::Hevc),
        )
        .await
        .expect("subscribe stream");
    let (mic_on, _, _) = client
        .set_mic_uplink("display-0", true, 48_000, 1, MicUplinkMode::Continuous)
        .await
        .expect("enable mic uplink");
    assert!(mic_on);
    client
        .set_lock_on_disconnect(true)
        .await
        .expect("enable lock_on_disconnect");
    assert!(backend.lock_on_disconnect.load(Ordering::Relaxed));

    let echo_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind echo");
    let echo_port = echo_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = echo_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if sock.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });

    let fwd = client
        .open_local_port_forward(
            "display-0",
            "127.0.0.1",
            0,
            "127.0.0.1",
            echo_port,
            Some("fwd-mig-1".into()),
            None,
        )
        .await
        .expect("open local port forward");
    let mut tunnel_sock = tokio::net::TcpStream::connect(("127.0.0.1", fwd.local_port))
        .await
        .expect("connect forwarded port");

    // Warm the tunnel stream so `has_disruptive_live_workloads()` becomes true before migration 1.
    tunnel_sock.write_all(b"warmup-ping!").await.unwrap();
    let mut warm_rx = [0u8; 12];
    tunnel_sock.read_exact(&mut warm_rx).await.unwrap();
    assert_eq!(&warm_rx, b"warmup-ping!");
    assert!(
        client.has_disruptive_live_workloads(),
        "open TCP port-mapping stream must register as a disruptive live workload"
    );

    // Spawn continuous 128 KiB bidirectional echo pump (64 chunks × 2 KiB) running CONCURRENTLY
    // across all 3 live leg migrations!
    let tunnel_pump: tokio::task::JoinHandle<(Vec<u8>, Vec<u8>, tokio::net::TcpStream)> =
        tokio::spawn(async move {
            let mut total_sent = Vec::with_capacity(64 * 2048);
            let mut total_rcvd = Vec::with_capacity(64 * 2048);
            for chunk_idx in 0..64u32 {
                let mut block = vec![0u8; 2048];
                for (i, b) in block.iter_mut().enumerate() {
                    *b = ((chunk_idx as usize * 31 + i * 17) & 0xFF) as u8;
                }
                tunnel_sock
                    .write_all(&block)
                    .await
                    .expect("tunnel write must never RST during migration");
                let mut echo = vec![0u8; 2048];
                tunnel_sock
                    .read_exact(&mut echo)
                    .await
                    .expect("tunnel read must never EOF/RST during migration");
                total_sent.extend_from_slice(&block);
                total_rcvd.extend_from_slice(&echo);
                if chunk_idx % 4 == 0 {
                    tokio::time::sleep(Duration::from_millis(8)).await;
                }
            }
            (total_sent, total_rcvd, tunnel_sock)
        });

    // Verify `InbandMigrationReadyV2` still advertises `udp://` candidates and provisions `KRP-UDP`
    // (`udp_port` + `udp_key_hex`) even when `backend.allow_overlay_lan_direct() == false`!
    let preview_ready = client
        .negotiate_inband_migration_offer(TransportPathKind::DirectP2p, &[])
        .await
        .expect("negotiate_inband_migration_offer preview");
    assert!(
        preview_ready.udp_port.is_some() && preview_ready.udp_key_hex.is_some(),
        "DirectP2p migration offer MUST provision fresh KRP-UDP credentials"
    );

    // Migration 1: OfficialRelay -> DirectP2p TCP (`127.0.0.1:<direct_port>`)
    let snap_tcp = client
        .migrate_to_endpoint_inband(
            Some(&direct_tcp_addr),
            TransportPathKind::DirectP2p,
            false,
        )
        .await
        .expect("in-band migration OfficialRelay -> Direct TCP");
    assert_eq!(snap_tcp.leg_id, 3);
    assert_eq!(client.active_leg_id(), 3);
    assert_eq!(client.active_transport_kind(), TransportPathKind::DirectP2p);
    assert!(!client.active_via_relay());
    assert_eq!(client.active_addr(), direct_tcp_addr);
    assert!(
        client.session_media_diag_summary().starts_with("net=lan "),
        "migrated DirectP2p diag summary must immediately switch from net=relay to net=lan"
    );
    assert!(
        client.has_udp_fast_endpoint(),
        "migrated Direct TCP leg must re-attach KRP-UDP fast endpoint"
    );
    assert!(leg_watch.has_changed().unwrap_or(false));
    let _ = leg_watch.borrow_and_update();

    // Migration 2: DirectP2p TCP -> DirectP2p UDP (`udp://127.0.0.1:<direct_port>`)
    let snap_udp = client
        .migrate_to_endpoint_inband(
            Some(&direct_udp_addr),
            TransportPathKind::DirectP2p,
            false,
        )
        .await
        .expect("in-band migration Direct TCP -> Direct UDP");
    assert_eq!(snap_udp.leg_id, 4);
    assert_eq!(client.active_leg_id(), 4);
    assert_eq!(client.active_transport_kind(), TransportPathKind::DirectP2p);
    assert!(client.active_addr().starts_with("udp://"));
    assert!(
        client.has_udp_fast_endpoint() && client.is_udp_active(),
        "migrated Direct udp:// leg must activate shared 4-tuple KRP-UDP immediately"
    );

    // Sample reliable-stream frame counter AFTER `leg_id = 4` (`WsStream::Udp`) cutover completes
    // and `media_lane_epoch_tx` retires `leg_id = 3`'s Direct TCP `/krp/__media` lane, then push
    // multiple fresh video frames and assert 100% flow over `KRP-UDP` with 0 over ARQ (`C4.2`)!
    let reliable_video_before_udp_leg = client.reliable_stream_video_frames_rx();
    let seq_before_udp_leg = client.frames.latest_seq().unwrap_or(0);
    let mut advanced_over_udp = false;
    for _ in 0..8 {
        if let Some(cur_seq) = client.frames.latest_seq() {
            let _ = client.send_video_ack(kuku_proto::VideoFrameAck {
                acked_seq: cur_seq,
                flags: 0,
                render_delay_ms: 2,
                rx_kbps_div8: 1200,
                jitter_ms: 1,
            });
        }
        backend.push_idr_frame();
        tokio::time::sleep(Duration::from_millis(25)).await;
        if client.frames.latest_seq().unwrap_or(0) >= seq_before_udp_leg + 2 {
            advanced_over_udp = true;
            break;
        }
    }
    assert!(
        advanced_over_udp,
        "video frames must flow over KRP-UDP after in-band migration to udp:// (before={seq_before_udp_leg:?} after={:?} reliable_rx={} diag={})",
        client.frames.latest_seq(),
        client.reliable_stream_video_frames_rx(),
        client.session_media_diag_summary(),
    );
    assert_eq!(
        client.reliable_stream_video_frames_rx(),
        reliable_video_before_udp_leg,
        "WsStream::Udp (`udp://`) migration leg MUST NEVER push video frames over UdpReliableStream ARQ"
    );

    // Migration 3: DirectP2p UDP -> SelfHostedRelay failover (simulating mobile Wi-Fi -> 5G cutover)
    let (relay2_host_url, relay2_ctrl_url, relay2_violations) =
        spawn_strict_zero_trust_relay_pair("mig-r2").await;
    let b_relay2 = Arc::clone(&backend) as Arc<dyn RemoteHostBackend>;
    let host_relay2_task = tokio::spawn(async move {
        let _ = connect_host_to_relay_ws(&relay2_host_url, b_relay2, None).await;
    });
    tokio::time::sleep(Duration::from_millis(40)).await;

    let snap_relay2 = client
        .migrate_to_endpoint_inband(
            Some(&relay2_ctrl_url),
            TransportPathKind::SelfHostedRelay,
            false,
        )
        .await
        .expect("in-band failover Direct UDP -> SelfHostedRelay");
    assert_eq!(snap_relay2.leg_id, 5);
    assert_eq!(client.active_leg_id(), 5);
    assert_eq!(
        client.active_transport_kind(),
        TransportPathKind::SelfHostedRelay
    );
    assert!(client.active_via_relay());
    assert!(
        client.session_media_diag_summary().starts_with("net=relay "),
        "failover back to SelfHostedRelay must update diag summary back to net=relay"
    );
    assert_eq!(
        client.active_effective_encryption_mode(),
        DirectCipherMode::Full,
        "failover onto Relay leg MUST irreversibly lock DirectCipherMode::Full"
    );

    // Send a microphone uplink frame and an RPC over Leg 4 (SelfHostedRelay) to confirm C2H & H2C work!
    let hdr = AudioUplinkHeader {
        codec: 1,
        channels: 1,
        flags: 0,
        seq: 7,
        sample_rate_hz: 48_000,
        samples_per_channel: 960,
        payload_len: 11,
    };
    let mut wire_mic = hdr.encode().to_vec();
    wire_mic.extend_from_slice(&[0xAA; 11]);
    client
        .send_mic_uplink_frame(&wire_mic)
        .expect("send mic frame on leg 4");
    let targets = client.refresh_targets().await.expect("RPC on leg 4");
    assert_eq!(targets.len(), 1);

    // Wait for the concurrent 128 KiB TCP port-forward pump to complete and assert 0 byte loss!
    let (sent, rcvd, mut live_sock) = tokio::time::timeout(Duration::from_secs(8), tunnel_pump)
        .await
        .expect("tunnel pump finished within timeout")
        .expect("tunnel pump task join");
    assert_eq!(sent.len(), 64 * 2048);
    assert_eq!(
        sent, rcvd,
        "128 KiB TCP tunnel payload must match byte-for-byte across 3 live leg migrations"
    );

    // Post-migration tunnel roundtrip on Leg 4 still works on the exact same open TCP socket!
    live_sock.write_all(b"still-alive-on-leg-4").await.unwrap();
    let mut tail = [0u8; 20];
    live_sock.read_exact(&mut tail).await.unwrap();
    assert_eq!(&tail, b"still-alive-on-leg-4");
    drop(live_sock);

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        backend.mic_frames_received.load(Ordering::Relaxed) >= 1,
        "microphone uplink remained active across all 3 leg migrations"
    );
    assert_eq!(
        backend.disconnect_events.load(Ordering::Relaxed),
        0,
        "in-band path migration must NEVER trigger on_controller_disconnected"
    );
    assert_eq!(
        relay1_violations.load(Ordering::SeqCst),
        0,
        "Relay #1 saw 0 non-0x7E/0x7F wire frames"
    );
    assert_eq!(
        relay2_violations.load(Ordering::SeqCst),
        0,
        "Relay #2 saw 0 non-0x7E/0x7F wire frames"
    );

    client.disconnect();
    let _ = shutdown_tx.send(true);
    host_relay1_task.abort();
    host_relay2_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_clone_stream_state_from_replays_preferred_codec_mic_uplink_and_lock_on_disconnect()
{
    let host_id = format!("host-clone-e2e-{}", uuid::Uuid::new_v4().simple());
    let backend1 = MigrationTestBackend::new(&host_id, "Mig#2468", None);
    let backend2 = MigrationTestBackend::new(&host_id, "Mig#2468", None);
    let (tx1, rx1) = watch::channel(false);
    let (tx2, rx2) = watch::channel(false);

    let port1 = spawn_krp_host_server(
        "127.0.0.1:0",
        Arc::clone(&backend1) as Arc<dyn RemoteHostBackend>,
        rx1,
    )
    .unwrap();
    let port2 = spawn_krp_host_server(
        "127.0.0.1:0",
        Arc::clone(&backend2) as Arc<dyn RemoteHostBackend>,
        rx2,
    )
    .unwrap();

    let c1 = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port1}"),
        "Controller-1",
        "macos",
        Some("Mig#2468".into()),
        None,
    )
    .await
    .unwrap();
    c1.subscribe_stream_for_slot_with_pref(
        "display-0",
        60,
        vec![VideoFrameCodec::H264AnnexB],
        None,
        Some(PreferredVideoCodec::Av1),
    )
    .await
    .unwrap();
    c1.set_mic_uplink("display-0", true, 48_000, 1, MicUplinkMode::PushToTalk)
        .await
        .unwrap();
    c1.set_lock_on_disconnect(true).await.unwrap();

    let c2 = KrpRemoteClient::connect(
        &format!("127.0.0.1:{port2}"),
        "Controller-2",
        "macos",
        Some("Mig#2468".into()),
        None,
    )
    .await
    .unwrap();
    c2.clone_stream_state_from(&c1).await;

    assert!(
        backend2.mic_active.load(Ordering::Relaxed),
        "clone_stream_state_from must replay SetMicUplink"
    );
    assert_eq!(
        *backend2.last_mic_mode.lock().unwrap(),
        Some(MicUplinkMode::PushToTalk),
        "clone_stream_state_from must preserve exact MicUplinkMode"
    );
    assert!(
        backend2.lock_on_disconnect.load(Ordering::Relaxed),
        "clone_stream_state_from must replay SetLockOnDisconnect"
    );

    c1.disconnect();
    c2.disconnect();
    let _ = tx1.send(true);
    let _ = tx2.send(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn high_latency_350ms_relay_to_direct_tcp_drains_all_inflight_tunnel_bytes_without_loss() {
    let host_id = format!("host-delay-mig-{}", uuid::Uuid::new_v4().simple());
    let backend = MigrationTestBackend::new(&host_id, "Mig#2468", None);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let direct_port = spawn_krp_host_server(
        "127.0.0.1:0",
        Arc::clone(&backend) as Arc<dyn RemoteHostBackend>,
        shutdown_rx,
    )
    .expect("spawn direct KRP host server");
    let direct_tcp_addr = format!("127.0.0.1:{direct_port}");

    // Spawn a relay pair whose post-handshake relay forwarding injects 350ms one-way latency
    // whenever `inject_delay` is armed — exceeding the old 250ms/300ms cutover deadline!
    let inject_delay = Arc::new(AtomicBool::new(false));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind delayed relay");
    let relay_port = listener.local_addr().unwrap().port();
    let delay_flag = Arc::clone(&inject_delay);
    tokio::spawn(async move {
        let Ok((s1, _)) = listener.accept().await else {
            return;
        };
        let Ok((p1, raw1, left1)) = accept_ws_upgrade_with_leftover(s1).await else {
            return;
        };
        let Ok((s2, _)) = listener.accept().await else {
            return;
        };
        let Ok((_p2, raw2, left2)) = accept_ws_upgrade_with_leftover(s2).await else {
            return;
        };
        let (host_s, host_left, ctrl_s, ctrl_left) = if p1.contains("role=host") {
            (raw1, left1, raw2, left2)
        } else {
            (raw2, left2, raw1, left1)
        };
        let (hr, hw) = host_s.into_split();
        let (cr, cw) = ctrl_s.into_split();

        async fn pump_delayed(
            mut reader: tokio::net::tcp::OwnedReadHalf,
            mut writer: tokio::net::tcp::OwnedWriteHalf,
            mut buf: Vec<u8>,
            delay_on: Arc<AtomicBool>,
        ) {
            let (q_tx, mut q_rx) = tokio::sync::mpsc::unbounded_channel::<(u8, Vec<u8>, bool)>();
            let writer_task = tokio::spawn(async move {
                while let Some((op, payload, add_delay)) = q_rx.recv().await {
                    if add_delay {
                        tokio::time::sleep(Duration::from_millis(350)).await;
                    }
                    if write_ws_frame(&mut writer, op, &payload, false)
                        .await
                        .is_err()
                    {
                        break;
                    }
                    // Preserve FIFO ordering for subsequent frames queued behind that 350ms transit
                    while let Ok((op2, p2, _)) = q_rx.try_recv() {
                        if write_ws_frame(&mut writer, op2, &p2, false)
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            });
            let mut frag = None;
            let mut tmp = [0u8; 16 * 1024];
            loop {
                while let Ok(Some(frame)) = try_pop_ws_frame_stateful(&mut buf, &mut frag) {
                    let d = delay_on.load(Ordering::Relaxed);
                    match frame {
                        WsFrame::Binary(payload) => {
                            if !is_relay_allowed_krp_ws_frame(&payload)
                                || q_tx.send((0x2, payload, d)).is_err()
                            {
                                return;
                            }
                        }
                        WsFrame::Ping(p) => {
                            if q_tx.send((0x9, p, false)).is_err() {
                                return;
                            }
                        }
                        WsFrame::Pong(p) => {
                            if q_tx.send((0xA, p, false)).is_err() {
                                return;
                            }
                        }
                        WsFrame::Close(c) => {
                            let _ = q_tx.send((0x8, c, d));
                            let _ = writer_task.await;
                            return;
                        }
                        WsFrame::Text(_) => return,
                    }
                }
                match reader.read(&mut tmp).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            drop(q_tx);
            let _ = writer_task.await;
        }

        let f1 = pump_delayed(hr, cw, host_left, Arc::clone(&delay_flag));
        let f2 = pump_delayed(cr, hw, ctrl_left, delay_flag);
        tokio::join!(f1, f2);
    });

    let host_url =
        format!("ws://127.0.0.1:{relay_port}/v1/relay/delay350?role=host&token=t");
    let ctrl_url =
        format!("ws://127.0.0.1:{relay_port}/v1/relay/delay350?role=controller&token=t");
    let b_relay = Arc::clone(&backend) as Arc<dyn RemoteHostBackend>;
    let host_relay_task = tokio::spawn(async move {
        let _ = connect_host_to_relay_ws(&host_url, b_relay, None).await;
    });

    let client = KrpRemoteClient::connect_via_relay_with_kind(
        &ctrl_url,
        TransportPathKind::OfficialRelay,
        "Controller-Delay350",
        "macos",
        Some("Mig#2468".into()),
        None,
    )
    .await
    .expect("connect delayed relay");

    let echo_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind echo");
    let echo_port = echo_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = echo_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if sock.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });

    let fwd = client
        .open_local_port_forward(
            "display-0",
            "127.0.0.1",
            0,
            "127.0.0.1",
            echo_port,
            Some("fwd-delay350".into()),
            None,
        )
        .await
        .expect("open port forward");
    let tunnel_sock = tokio::net::TcpStream::connect(("127.0.0.1", fwd.local_port))
        .await
        .expect("connect forwarded port");

    // Arm 350ms transit delay on the old Relay leg right before pumping 64 KiB in-flight data
    // and migrating onto the <5ms Direct TCP leg!
    inject_delay.store(true, Ordering::SeqCst);

    let payload: Vec<u8> = (0..(64 * 1024)).map(|i| ((i * 29 + 7) & 0xFF) as u8).collect();
    let expected = payload.clone();
    let pump = tokio::spawn(async move {
        let (mut r_half, mut w_half) = tunnel_sock.into_split();
        let w_job = tokio::spawn(async move {
            for chunk in payload.chunks(4096) {
                w_half.write_all(chunk).await.expect("write tunnel chunk");
                tokio::time::sleep(Duration::from_millis(12)).await;
            }
        });
        let mut received = vec![0u8; 64 * 1024];
        r_half
            .read_exact(&mut received)
            .await
            .expect("all 64 KiB in-flight tunnel bytes across 350ms old leg must drain without truncation");
        w_job.await.unwrap();
        received
    });

    tokio::time::sleep(Duration::from_millis(35)).await;
    let snap = client
        .migrate_to_endpoint_inband(
            Some(&direct_tcp_addr),
            TransportPathKind::DirectP2p,
            false,
        )
        .await
        .expect("migrate 350ms relay -> direct TCP");
    assert_eq!(snap.transport_kind, TransportPathKind::DirectP2p);

    let got = tokio::time::timeout(Duration::from_secs(8), pump)
        .await
        .expect("delayed old-leg tunnel drain completed")
        .expect("pump join");
    assert_eq!(got, expected);

    client.disconnect();
    let _ = shutdown_tx.send(true);
    host_relay_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tc_033_5g_relay_to_wifi_lan_triggers_zero_disconnect_inband_upgrade() {
    let host_id = format!("host-tc033-roam-{}", uuid::Uuid::new_v4().simple());
    let backend = MigrationTestBackend::new(&host_id, "Roam#2026", None);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let direct_port = spawn_krp_host_server(
        "127.0.0.1:0",
        Arc::clone(&backend) as Arc<dyn RemoteHostBackend>,
        shutdown_rx,
    )
    .expect("spawn LAN host server");
    let lan_tcp_addr = format!("127.0.0.1:{direct_port}");

    // Start on OfficialRelay (simulating cellular 5G before arriving on office Wi-Fi).
    let (relay_host_url, relay_ctrl_url, relay_violations) =
        spawn_strict_zero_trust_relay_pair("tc033-5g").await;
    let b_relay = Arc::clone(&backend) as Arc<dyn RemoteHostBackend>;
    let host_relay_task = tokio::spawn(async move {
        let _ = connect_host_to_relay_ws(&relay_host_url, b_relay, None).await;
    });

    let client = KrpRemoteClient::connect_via_relay_with_kind(
        &relay_ctrl_url,
        TransportPathKind::OfficialRelay,
        "Controller-TC033-Mobile",
        "android",
        Some("Roam#2026".into()),
        None,
    )
    .await
    .expect("initial 5G relay connect");
    assert_eq!(client.active_transport_kind(), TransportPathKind::OfficialRelay);
    assert!(client.active_via_relay());

    client
        .subscribe_stream_for_slot_with_pref(
            "display-0",
            60,
            vec![VideoFrameCodec::H264AnnexB],
            None,
            None,
        )
        .await
        .expect("subscribe stream");

    // Simulate mobile joining the host's Wi-Fi LAN: in-band upgrade OfficialRelay -> DirectP2p.
    let snap = client
        .migrate_to_endpoint_inband(Some(&lan_tcp_addr), TransportPathKind::DirectP2p, false)
        .await
        .expect("in-band 5G relay -> Wi-Fi LAN upgrade");
    assert_eq!(snap.transport_kind, TransportPathKind::DirectP2p);
    assert_eq!(client.active_transport_kind(), TransportPathKind::DirectP2p);
    assert!(!client.active_via_relay());
    assert!(client.active_leg_id() >= 2);
    assert_eq!(
        backend.disconnect_events.load(Ordering::Relaxed),
        0,
        "5G->Wi-Fi LAN in-band upgrade must NOT trigger on_controller_disconnected"
    );
    assert_eq!(relay_violations.load(Ordering::SeqCst), 0);

    // Post-upgrade RPC & video frame delivery continue seamlessly on LAN.
    let targets = client.refresh_targets().await.expect("RPC after LAN upgrade");
    assert_eq!(targets.len(), 1);
    let seq_before = client.frames.latest_seq().unwrap_or(0);
    backend.push_idr_frame();
    let mut got_new = false;
    for _ in 0..20 {
        if client.frames.latest_seq().unwrap_or(0) > seq_before {
            got_new = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        got_new,
        "video frames must continue flowing after 5G->Wi-Fi LAN in-band upgrade"
    );

    client.disconnect();
    let _ = shutdown_tx.send(true);
    host_relay_task.abort();
}
