//! SEAM-3: Scripted in-process Mock Cloud HTTP + WS `/v1/signal` & `/v1/mesh/relay/session`
//! server for deterministic 502/EOF/403/reconnect/socket-leak regression testing.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use kuku_remote::ws::{accept_ws_upgrade_with_leftover, write_ws_frame};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalStep {
    Http502,
    AcceptThenEof,
    AcceptAndHold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayApiMode {
    Always502,
    Always403OfficialRequired,
    First403Then200,
}

pub struct MockCloudServer {
    pub base_url: String,
    pub signal_attempts: Arc<AtomicUsize>,
    pub active_signal_conns: Arc<AtomicUsize>,
    pub relay_attempts: Arc<AtomicUsize>,
    stop_tx: watch::Sender<bool>,
}

impl MockCloudServer {
    pub async fn spawn(signal_script: Vec<SignalStep>, relay_mode: RelayApiMode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock cloud");
        let port = listener.local_addr().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let script = Arc::new(Mutex::new(VecDeque::from(signal_script)));
        let signal_attempts = Arc::new(AtomicUsize::new(0));
        let active_signal_conns = Arc::new(AtomicUsize::new(0));
        let relay_attempts = Arc::new(AtomicUsize::new(0));
        let (stop_tx, mut stop_rx) = watch::channel(false);

        let sa = Arc::clone(&signal_attempts);
        let ac = Arc::clone(&active_signal_conns);
        let ra = Arc::clone(&relay_attempts);
        let sc = Arc::clone(&script);
        let conn_stop_rx = stop_tx.subscribe();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else {
                            break;
                        };
                        let sa = Arc::clone(&sa);
                        let ac = Arc::clone(&ac);
                        let ra = Arc::clone(&ra);
                        let sc = Arc::clone(&sc);
                        let mut cstop = conn_stop_rx.clone();
                        tokio::spawn(async move {
                            let mut peek = [0u8; 2048];
                            let n = match stream.peek(&mut peek).await {
                                Ok(n) if n > 0 => n,
                                _ => return,
                            };
                            let req_head = String::from_utf8_lossy(&peek[..n]);
                            if req_head.starts_with("GET /v1/signal") {
                                sa.fetch_add(1, Ordering::SeqCst);
                                let step = sc
                                    .lock()
                                    .ok()
                                    .and_then(|mut q| q.pop_front())
                                    .unwrap_or(SignalStep::AcceptAndHold);
                                match step {
                                    SignalStep::Http502 => {
                                        let mut drain = [0u8; 2048];
                                        let _ = stream.read(&mut drain).await;
                                        let _ = stream
                                            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 11\r\nConnection: close\r\n\r\n502 gateway")
                                            .await;
                                    }
                                    SignalStep::AcceptThenEof => {
                                        if let Ok((_, mut ws, _)) =
                                            accept_ws_upgrade_with_leftover(stream).await
                                        {
                                            let _ = ws.shutdown().await;
                                        }
                                    }
                                    SignalStep::AcceptAndHold => {
                                        if let Ok((_, mut ws, _)) =
                                            accept_ws_upgrade_with_leftover(stream).await
                                        {
                                            ac.fetch_add(1, Ordering::SeqCst);
                                            let reg_reply = serde_json::json!({
                                                "type": "registered",
                                                "payload": {
                                                    "device_id": "tc056-dev",
                                                    "policy": kuku_proto::EntitlementPolicy::default(),
                                                    "nodes": []
                                                }
                                            })
                                            .to_string();
                                            let mut sent_registered = false;
                                            let mut buf = [0u8; 4096];
                                            loop {
                                                tokio::select! {
                                                    _ = cstop.changed() => {
                                                        if *cstop.borrow() {
                                                            break;
                                                        }
                                                    }
                                                    r = ws.read(&mut buf) => {
                                                        match r {
                                                            Ok(0) | Err(_) => break,
                                                            Ok(_) => {
                                                                if !sent_registered {
                                                                    sent_registered = true;
                                                                    let _ = write_ws_frame(&mut ws, 0x1, reg_reply.as_bytes(), false).await;
                                                                } else {
                                                                    let _ = write_ws_frame(&mut ws, 0xA, b"ok", false).await;
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            ac.fetch_sub(1, Ordering::SeqCst);
                                        }
                                    }
                                }
                            } else if req_head.starts_with("POST /v1/mesh/relay/session") {
                                let attempt = ra.fetch_add(1, Ordering::SeqCst) + 1;
                                let mut drain = [0u8; 4096];
                                let _ = stream.read(&mut drain).await;
                                match relay_mode {
                                    RelayApiMode::Always502 => {
                                        let _ = stream
                                            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 3\r\nConnection: close\r\n\r\n502")
                                            .await;
                                    }
                                    RelayApiMode::Always403OfficialRequired => {
                                        let body = r#"{"error":"OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY"}"#;
                                        let resp = format!(
                                            "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                            body.len(),
                                            body
                                        );
                                        let _ = stream.write_all(resp.as_bytes()).await;
                                    }
                                    RelayApiMode::First403Then200 => {
                                        if attempt == 1 {
                                            let body = r#"{"error":"OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY"}"#;
                                            let resp = format!(
                                                "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                                body.len(),
                                                body
                                            );
                                            let _ = stream.write_all(resp.as_bytes()).await;
                                        } else {
                                            let ticket = kuku_proto::RelaySessionTicket {
                                                session_id: "s-ok".into(),
                                                target_device_id: "host-1".into(),
                                                relay_ws_url: "ws://127.0.0.1:9/v1/relay/s-ok".into(),
                                                relay_https_url: None,
                                                controller_token: "tok".into(),
                                                host_token: "host-tok".into(),
                                                policy: kuku_proto::EntitlementPolicy::default(),
                                                created_at_ms: 1_700_000_000_000,
                                                relay_node_id: None,
                                                official_verified: true,
                                                max_parallel_lanes: None,
                                                standby_candidates: Vec::new(),
                                                ext: Default::default(),
                                            };
                                            let body = serde_json::to_string(&ticket).unwrap();
                                            let resp = format!(
                                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                                body.len(),
                                                body
                                            );
                                            let _ = stream.write_all(resp.as_bytes()).await;
                                        }
                                    }
                                }
                            } else {
                                let mut drain = [0u8; 2048];
                                let _ = stream.read(&mut drain).await;
                                let _ = stream
                                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 3\r\nConnection: close\r\n\r\n502")
                                    .await;
                            }
                        });
                    }
                }
            }
        });

        Self {
            base_url,
            signal_attempts,
            active_signal_conns,
            relay_attempts,
            stop_tx,
        }
    }

    pub fn shutdown(&self) {
        let _ = self.stop_tx.send(true);
    }
}
