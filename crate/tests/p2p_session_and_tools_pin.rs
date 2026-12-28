//! End-to-end live KRP Host <-> Controller pinning tests covering Direct TCP (`127.0.0.1`),
//! Direct UDP (`udp://127.0.0.1`), E2EE channel-bound PIN auth, video streaming, input injection,
//! multiplexed TCP port mapping (`-L`), SSRF blocking, cross-account guest port-mapping blocking,
//! and `has_disruptive_live_workloads()` contracts (Plan §4.1, §4.2 & §5.2).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kuku_proto::{
    DirectCipherMode, KrpInputPacket, RemoteAppEntry, RemoteNodeKind, RemoteTargetSummary,
    TargetCapabilities, TransportPathKind, VideoFrameAck, VideoFrameCodec,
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

struct PinTestHostBackend {
    host_id: String,
    pin: String,
    owner_uid: Option<String>,
    ring: Mutex<VecDeque<VideoRingEntry>>,
    next_seq: AtomicU32,
    received_inputs: Arc<Mutex<Vec<KrpInputPacket>>>,
    staging: PathBuf,
}

impl PinTestHostBackend {
    fn new(host_id: &str, pin: &str, owner_uid: Option<&str>) -> Arc<Self> {
        let staging = std::env::temp_dir().join(format!(
            "kuku_pin_host_{}_{}",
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
            received_inputs: Arc::new(Mutex::new(Vec::new())),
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

impl RemoteHostBackend for PinTestHostBackend {
    fn host_identity(&self) -> (String, String, String) {
        (
            self.host_id.clone(),
            format!("PinHost {}", self.host_id),
            "macos".into(),
        )
    }

    fn requires_pin(&self) -> bool {
        true
    }

    fn verify_pin(&self, pin: Option<&str>) -> bool {
        pin == Some(self.pin.as_str())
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

    fn staging_dir(&self) -> PathBuf {
        self.staging.clone()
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

    fn dispatch_input(&self, _: &str, packet: KrpInputPacket) -> Result<(), String> {
        self.received_inputs.lock().unwrap().push(packet);
        Ok(())
    }
}

async fn spawn_tcp_echo_server() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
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
    (port, handle)
}

#[tokio::test]
async fn pin_live_direct_tcp_and_udp_sessions_video_input_portmap_ssrf_and_lock() {
    let backend = PinTestHostBackend::new("pin-live-dual", "Pin#20269", None);
    let (shut_tx, shut_rx) = watch::channel(false);
    let host_port = spawn_krp_host_server("127.0.0.1:0", backend.clone(), shut_rx)
        .expect("spawn krp host server");
    let (echo_port, echo_task) = spawn_tcp_echo_server().await;

    // 1. Wrong PIN must be deterministically rejected over E2EE channel binding
    let bad_pin_err = KrpRemoteClient::connect(
        &format!("127.0.0.1:{host_port}"),
        "BadPinClient",
        "macos",
        Some("WrongPin99".into()),
        None,
    )
    .await
    .err()
    .expect("wrong PIN must fail authentication");
    assert!(
        !bad_pin_err.is_empty(),
        "wrong PIN must surface an auth error"
    );

    // 2. Exercise BOTH Direct TCP (`127.0.0.1:<port>`) and Direct UDP (`udp://127.0.0.1:<port>`)
    for (label, dial_addr) in [
        ("direct-tcp", format!("127.0.0.1:{host_port}")),
        ("direct-udp", format!("udp://127.0.0.1:{host_port}")),
    ] {
        backend.received_inputs.lock().unwrap().clear();

        let client = KrpRemoteClient::connect(
            &dial_addr,
            &format!("PinClient-{label}"),
            "macos",
            Some("Pin#20269".into()),
            None,
        )
        .await
        .unwrap_or_else(|e| panic!("{label} connect failed: {e}"));

        assert!(client.e2ee_active, "{label}: E2EE must be active");
        assert!(!client.via_relay, "{label}: direct connect must not be via_relay");
        assert_eq!(client.transport_kind, TransportPathKind::DirectP2p);
        assert_eq!(client.host_id, "pin-live-dual");
        assert!(
            !client.has_disruptive_live_workloads(),
            "{label}: fresh session without port forwards/files must not report disruptive workloads"
        );

        // Video stream subscribe + ACK + keyframe request + SetLockOnDisconnect
        client
            .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
            .await
            .expect("subscribe stream");
        assert!(client.is_stream_subscribed());
        client
            .send_video_ack(VideoFrameAck {
                acked_seq: 1,
                flags: 0,
                render_delay_ms: 4,
                rx_kbps_div8: 500,
                jitter_ms: 1,
            })
            .expect("send video ack");
        client.request_keyframe().expect("request keyframe");
        client
            .set_lock_on_disconnect(true)
            .await
            .expect("set_lock_on_disconnect");

        // Local-only bind guard on port mapping: `0.0.0.0` MUST be rejected!
        let bad_bind = client
            .open_local_port_forward(
                "display-0",
                "0.0.0.0",
                0,
                "127.0.0.1",
                echo_port,
                Some("bad-bind".into()),
                None,
            )
            .await;
        assert!(
            bad_bind.is_err(),
            "{label}: non-loopback port-forward bind 0.0.0.0 must be rejected"
        );

        // SSRF cloud metadata probes MUST be rejected by host!
        for ssrf_host in ["169.254.169.254", "100.100.100.200"] {
            let probe = client.probe_tcp_tunnel("display-0", ssrf_host, 80).await;
            let blocked = match probe {
                Err(_) => true,
                Ok(out) => !out.reachable,
            };
            assert!(
                blocked,
                "{label}: SSRF cloud metadata target {ssrf_host} must be blocked"
            );
        }

        // Open legitimate loopback TCP port forward `-L 127.0.0.1:0 -> 127.0.0.1:<echo_port>`
        let fwd = client
            .open_local_port_forward(
                "display-0",
                "127.0.0.1",
                0,
                "127.0.0.1",
                echo_port,
                Some(format!("echo-{label}")),
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("{label} open_local_port_forward failed: {e}"));
        assert!(fwd.local_addr.starts_with("127.0.0.1:"));
        assert!(fwd.local_port > 0);
        // Idle listener with 0 active streams is not yet disruptive; an active TCP stream IS.
        assert!(
            !client.has_disruptive_live_workloads(),
            "{label}: idle port-forward listener without active streams is not yet disruptive"
        );

        // Push 48 KiB through the multiplexed E2EE TCP tunnel while concurrently sending inputs & RPC
        let tun_sock = tokio::net::TcpStream::connect(("127.0.0.1", fwd.local_port))
            .await
            .expect("connect to local port-forward listener");
        let (mut tun_r, mut tun_w) = tun_sock.into_split();
        let payload: Vec<u8> = (0..49_152usize)
            .map(|i| (i.wrapping_mul(13) ^ 0x5A) as u8)
            .collect();
        let write_payload = payload.clone();
        let wt = tokio::spawn(async move {
            tun_w.write_all(&write_payload).await.unwrap();
            tun_w.flush().await.unwrap();
            tun_w
        });

        // Wait until the stream is registered in `tunnel_streams` and verify `has_disruptive_live_workloads`
        let mut echoed = vec![0u8; payload.len()];
        let reader = tokio::spawn(async move {
            tun_r.read_exact(&mut echoed).await.unwrap();
            assert_eq!(echoed, payload);
            tun_r
        });

        // Concurrent input + RPC must remain responsive during tunnel transfer
        client.send_hid_key(0x28, true).expect("send hid key");
        client
            .send_pointer_mouse(false, 0, 500, 500)
            .expect("send pointer mouse");
        client
            .send_text_commit("kuku-p2p-pin")
            .expect("send text commit");
        let targets = client
            .refresh_targets()
            .await
            .expect("refresh_targets RPC during tunnel transfer");
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].id, "display-0");

        let tun_w = tokio::time::timeout(Duration::from_secs(5), wt)
            .await
            .expect("port-forward write timeout")
            .expect("port-forward write task failed");
        let tun_r = tokio::time::timeout(Duration::from_secs(5), reader)
            .await
            .expect("port-forward read timeout")
            .expect("port-forward read task failed");

        // While the TCP tunnel connection is still open, `has_disruptive_live_workloads` MUST be true
        assert!(
            client.has_disruptive_live_workloads(),
            "{label}: active TCP tunnel stream must mark has_disruptive_live_workloads=true"
        );
        drop(tun_w);
        drop(tun_r);

        // Wait briefly for host input callbacks
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while backend.received_inputs.lock().unwrap().len() < 3
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            backend.received_inputs.lock().unwrap().len() >= 3,
            "{label}: expected >= 3 delivered input packets, got {}",
            backend.received_inputs.lock().unwrap().len()
        );

        // Closing port forwards clears disruptive workload state
        assert_eq!(client.close_local_port_forward(None), 1);
        assert!(client.list_local_port_forwards().is_empty());
        assert!(!client.has_disruptive_live_workloads());

        client.disconnect();
    }

    let _ = shut_tx.send(true);
    echo_task.abort();
}

#[tokio::test]
async fn pin_cross_account_guest_hard_blocked_from_port_mapping() {
    let backend = PinTestHostBackend::new("pin-guest-block", "Guest#2026", Some("owner-u1"));
    let (shut_tx, shut_rx) = watch::channel(false);
    let host_port = spawn_krp_host_server("127.0.0.1:0", backend.clone(), shut_rx)
        .expect("spawn guest-block host server");
    let (echo_port, echo_task) = spawn_tcp_echo_server().await;

    // Cross-account guest (`guest-u2` != `owner-u1`) connects with valid PIN for remote assistance
    let guest = KrpRemoteClient::connect_with_account(
        &format!("127.0.0.1:{host_port}"),
        "GuestController",
        "macos",
        Some("Guest#2026".into()),
        None,
        Some("guest-u2".into()),
    )
    .await
    .expect("guest with valid PIN must be allowed basic remote assistance");

    // Port-mapping probe MUST be hard-blocked for cross-account guests (`HOST_GUEST_BLOCKED`)
    let outcome = guest
        .probe_tcp_tunnel("display-0", "127.0.0.1", echo_port)
        .await
        .expect("probe_tcp_tunnel returns structured TcpTunnelProbeOutcome");
    assert!(
        !outcome.reachable,
        "cross-account guest must not reach host TCP ports"
    );
    assert_eq!(
        outcome.error_code.as_deref(),
        Some("HOST_GUEST_BLOCKED"),
        "expected HOST_GUEST_BLOCKED error_code, got: {outcome:?}"
    );

    guest.disconnect();
    let _ = shut_tx.send(true);
    echo_task.abort();
}

#[tokio::test]
async fn pin_live_relay_session_locks_full_aead_on_every_wire_frame() {
    let backend = PinTestHostBackend::new("pin-relay-e2ee", "Relay#2026", None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_port = listener.local_addr().unwrap().port();

    let inspected_frames = Arc::new(AtomicU32::new(0));
    let non_full_violations = Arc::new(AtomicU32::new(0));

    let relay_inspected = Arc::clone(&inspected_frames);
    let relay_violations = Arc::clone(&non_full_violations);
    let relay_task = tokio::spawn(async move {
        let (s1, _) = listener.accept().await.unwrap();
        let (p1, stream1, left1) = accept_ws_upgrade_with_leftover(s1).await.unwrap();
        let (s2, _) = listener.accept().await.unwrap();
        let (p2, stream2, left2) = accept_ws_upgrade_with_leftover(s2).await.unwrap();
        let ((host_s, host_left), (ctrl_s, ctrl_left)) = if p1.contains("role=host") {
            ((stream1, left1), (stream2, left2))
        } else {
            assert!(p2.contains("role=host"), "expected one host leg");
            ((stream2, left2), (stream1, left1))
        };

        let (hr, hw) = host_s.into_split();
        let (cr, cw) = ctrl_s.into_split();

        async fn forward_checked(
            mut reader: tokio::net::tcp::OwnedReadHalf,
            mut writer: tokio::net::tcp::OwnedWriteHalf,
            mut buf: Vec<u8>,
            inspected: Arc<AtomicU32>,
            violations: Arc<AtomicU32>,
        ) {
            let mut frag = None;
            let mut tmp = [0u8; 8192];
            loop {
                while let Ok(Some(frame)) = try_pop_ws_frame_stateful(&mut buf, &mut frag) {
                    match frame {
                        WsFrame::Binary(payload) => {
                            inspected.fetch_add(1, Ordering::SeqCst);
                            if !is_relay_allowed_krp_ws_frame(&payload) {
                                violations.fetch_add(1, Ordering::SeqCst);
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
                            // Plaintext text frames are strictly forbidden on relay sessions
                            violations.fetch_add(1, Ordering::SeqCst);
                            return;
                        }
                        WsFrame::Ping(p) => {
                            let _ = write_ws_frame(&mut writer, 0x9, &p, false).await;
                        }
                        WsFrame::Pong(p) => {
                            let _ = write_ws_frame(&mut writer, 0xA, &p, false).await;
                        }
                        WsFrame::Close(_) => return,
                    }
                }
                match reader.read(&mut tmp).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
        }

        let f1 = forward_checked(
            hr,
            cw,
            host_left,
            Arc::clone(&relay_inspected),
            Arc::clone(&relay_violations),
        );
        let f2 = forward_checked(cr, hw, ctrl_left, relay_inspected, relay_violations);
        tokio::join!(f1, f2);
    });

    let host_url = format!("ws://127.0.0.1:{relay_port}/v1/relay/pin-e2ee-1?role=host&token=t");
    let ctrl_url =
        format!("ws://127.0.0.1:{relay_port}/v1/relay/pin-e2ee-1?role=controller&token=t");

    let host_backend = Arc::clone(&backend);
    let host_task = tokio::spawn(async move {
        let _ = connect_host_to_relay_ws(&host_url, host_backend, None).await;
    });

    let client = KrpRemoteClient::connect_via_relay_with_kind(
        &ctrl_url,
        TransportPathKind::SelfHostedRelay,
        "RelayPinCtrl",
        "macos",
        Some("Relay#2026".into()),
        None,
    )
    .await
    .expect("relay E2EE session connect");

    assert!(client.via_relay);
    assert!(client.e2ee_active);
    assert_eq!(client.transport_kind, TransportPathKind::SelfHostedRelay);
    assert_eq!(
        client.effective_encryption_mode,
        DirectCipherMode::Full,
        "relay session must unconditionally lock effective_encryption_mode to Full"
    );

    client
        .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
        .await
        .expect("subscribe over relay");
    client.send_hid_key(0x28, true).expect("input over relay");
    let targets = client.refresh_targets().await.expect("RPC over relay");
    assert_eq!(targets.len(), 1);

    assert_eq!(
        non_full_violations.load(Ordering::SeqCst),
        0,
        "relay wire inspector detected forbidden non-Full-AEAD or plaintext frame!"
    );
    assert!(
        inspected_frames.load(Ordering::SeqCst) >= 6,
        "expected >= 6 full-AEAD frames inspected over relay, got {}",
        inspected_frames.load(Ordering::SeqCst)
    );

    client.disconnect();
    host_task.abort();
    relay_task.abort();
}
