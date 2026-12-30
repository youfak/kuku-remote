//! Tier-0 Security Tests (Gap #4): Unified Browser App SSO PKCE S256 Handshake,
//! desktop wakeup TCP listener, concurrent poll serialization (`sso_poll_lock`),
//! completed-state single-consumption caching, and cancellation teardown.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use kuku_proto::cloud::{
    CloudAppSsoPollRequest, CloudAppSsoPollResponse, CloudAppSsoStartRequest,
    CloudAppSsoStartResponse, CloudLoginResponse, DeviceMeshLease, DeviceTrustMode,
};
use kuku_proto::{EntitlementPolicy, RemoteNodeKind, sha256_hex_str};
use kuku_remote::now_epoch_ms;
use kuku_remote_backend::RemoteAppState;
use kuku_remote_backend::app_sso::{
    cancel_app_sso_flow, poll_app_sso_flow, start_app_sso_flow,
};
use kuku_remote_backend::ui_port::UiPort;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct RecordingUiPort {
    events: Mutex<Vec<String>>,
    shown: AtomicUsize,
}

impl RecordingUiPort {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            shown: AtomicUsize::new(0),
        }
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

impl UiPort for RecordingUiPort {
    fn emit_json(&self, event: &str, _payload: serde_json::Value) {
        self.events.lock().unwrap().push(event.to_owned());
    }
    fn request_exit(&self, _code: i32) {}
    fn show_main_window(&self, _section: Option<&str>) {
        self.shown.fetch_add(1, Ordering::SeqCst);
    }
}

struct MockSsoServerState {
    captured_challenge: Mutex<Option<String>>,
    captured_loopback_port: Mutex<Option<u16>>,
    poll_count: AtomicUsize,
    approve_on_poll_gte: usize,
    base_url: String,
}

async fn spawn_mock_sso_server(
    approve_on_poll_gte: usize,
) -> (Arc<MockSsoServerState>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let shared = Arc::new(MockSsoServerState {
        captured_challenge: Mutex::new(None),
        captured_loopback_port: Mutex::new(None),
        poll_count: AtomicUsize::new(0),
        approve_on_poll_gte,
        base_url: base_url.clone(),
    });
    let st = Arc::clone(&shared);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let st_conn = Arc::clone(&st);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 32_768];
                let mut total = 0usize;
                // Read HTTP headers + full Content-Length body deterministically.
                let mut content_length = 0usize;
                let mut header_end = None;
                loop {
                    let Ok(n) = sock.read(&mut buf[total..]).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    total += n;
                    if header_end.is_none()
                        && let Some(pos) = buf[..total].windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr_str.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(he) = header_end
                        && total >= he + content_length
                    {
                        break;
                    }
                }
                let Some(he) = header_end else { return };
                let req_line = String::from_utf8_lossy(&buf[..he])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned();
                let body = &buf[he..total.min(he + content_length)];

                let (status_line, resp_body) = if req_line.contains("/v1/auth/app-sso/start") {
                    let req: CloudAppSsoStartRequest = serde_json::from_slice(body).unwrap();
                    *st_conn.captured_challenge.lock().unwrap() =
                        Some(req.code_challenge_sha256.clone());
                    *st_conn.captured_loopback_port.lock().unwrap() = req.loopback_port;
                    let start_resp = CloudAppSsoStartResponse {
                        ticket_id: "tkt_pkce_001".into(),
                        verification_code: "ABC123".into(),
                        authorize_url: format!("{}/sso?ticket=tkt_pkce_001", st_conn.base_url),
                        control_origin: st_conn.base_url.clone(),
                        expires_at_ms: now_epoch_ms() + 300_000,
                        oauth_providers: Vec::new(),
                    };
                    ("200 OK", serde_json::to_string(&start_resp).unwrap())
                } else if req_line.contains("/v1/auth/app-sso/tkt_pkce_001/poll") {
                    let poll_req: CloudAppSsoPollRequest = serde_json::from_slice(body).unwrap();
                    let expected = st_conn
                        .captured_challenge
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_default();
                    let computed = sha256_hex_str(&poll_req.code_verifier);
                    if computed != expected {
                        (
                            "401 Unauthorized",
                            r#"{"error":"PKCE S256 mismatch"}"#.to_owned(),
                        )
                    } else {
                        let count = st_conn.poll_count.fetch_add(1, Ordering::SeqCst) + 1;
                        let resp = if count >= st_conn.approve_on_poll_gte {
                            CloudAppSsoPollResponse {
                                status: "approved".into(),
                                approved_email: Some("sso-user@gmail.com".into()),
                                approved_name: Some("SsoUser".into()),
                                trust_mode: DeviceTrustMode::Trusted,
                                idle_timeout_mins: 30,
                                login: Some(CloudLoginResponse {
                                    user_id: "usr_sso_1".into(),
                                    email: "sso-user@gmail.com".into(),
                                    display_name: "SsoUser".into(),
                                    avatar: String::new(),
                                    access_token: "ku_sso_token_12345".into(),
                                    refresh_token: String::new(),
                                    policy: EntitlementPolicy::default(),
                                    lease: DeviceMeshLease {
                                        lease_id: "lease_sso_1".into(),
                                        user_id: "usr_sso_1".into(),
                                        email: "sso-user@gmail.com".into(),
                                        device_id: poll_req.device_id.clone(),
                                        node_kind: RemoteNodeKind::MacOsDesktop,
                                        apk_flavor: None,
                                        display_name: "TestMac".into(),
                                        os_platform: "macos".into(),
                                        public_key_hex: "aa".repeat(32),
                                        policy: EntitlementPolicy::default(),
                                        issued_at_ms: now_epoch_ms(),
                                        expires_at_ms: now_epoch_ms() + 3_600_000,
                                        signature_hex: "00".repeat(64),
                                    },
                                }),
                            }
                        } else {
                            CloudAppSsoPollResponse {
                                status: "pending".into(),
                                approved_email: None,
                                approved_name: None,
                                trust_mode: DeviceTrustMode::Trusted,
                                idle_timeout_mins: 30,
                                login: None,
                            }
                        };
                        ("200 OK", serde_json::to_string(&resp).unwrap())
                    }
                } else {
                    ("404 Not Found", r#"{"error":"not found"}"#.to_owned())
                };

                let http_resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = sock.write_all(http_resp.as_bytes()).await;
                let _ = sock.flush().await;
            });
        }
    });
    (shared, handle)
}

#[tokio::test]
async fn app_sso_pkce_s256_wakeup_concurrent_poll_dedup_and_cancel() {
    let dir = std::env::temp_dir().join(format!(
        "kuku-app-sso-test-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let state = RemoteAppState::with_data_dir_headless_mcp(dir.clone());
    let ui = Arc::new(RecordingUiPort::new());
    state.set_ui_port(Arc::clone(&ui) as Arc<dyn UiPort>);

    let (srv_state, srv_handle) = spawn_mock_sso_server(2).await;

    // 1. Start SSO flow against local mock cloud server.
    let started = start_app_sso_flow(&state, None, Some(srv_state.base_url.clone()), None)
        .await
        .expect("start_app_sso_flow");
    assert_eq!(started.ticket_id, "tkt_pkce_001");
    assert_eq!(started.status, "pending");
    assert_eq!(started.verification_code, "ABC123");

    // Verify PKCE challenge is 64-char SHA-256 hex and loopback wakeup listener bound.
    let challenge = srv_state
        .captured_challenge
        .lock()
        .unwrap()
        .clone()
        .expect("server must receive code_challenge_sha256");
    assert_eq!(challenge.len(), 64);
    assert!(challenge.bytes().all(|b| b.is_ascii_hexdigit()));

    let wakeup_port = srv_state
        .captured_loopback_port
        .lock()
        .unwrap()
        .expect("desktop start_app_sso_flow must bind loopback wakeup port");

    // 2. Hit local wakeup listener -> returns 200 {"ok":true} and emits `app-sso-wakeup`.
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let wake_resp = http
        .get(format!("http://127.0.0.1:{wakeup_port}/wakeup"))
        .send()
        .await
        .expect("wakeup listener reachable");
    assert_eq!(wake_resp.status(), reqwest::StatusCode::OK);
    let wake_body = wake_resp.text().await.unwrap();
    assert!(wake_body.contains("\"ok\":true"));

    // 3. First poll returns pending (server verifies PKCE S256 match!).
    let p1 = poll_app_sso_flow(&state, "tkt_pkce_001")
        .await
        .expect("first poll");
    assert_eq!(p1.status, "pending");
    assert!(p1.session.is_none());

    // 4. Concurrent polls (2nd & 3rd) MUST serialize via `sso_poll_lock`:
    //    exactly ONE hits the server to transition pending->approved, and the other
    //    returns the cached Completed view without double-consuming the server ticket!
    let (r_a, r_b) = tokio::join!(
        poll_app_sso_flow(&state, "tkt_pkce_001"),
        poll_app_sso_flow(&state, "tkt_pkce_001"),
    );
    let va = r_a.expect("concurrent poll A");
    let vb = r_b.expect("concurrent poll B");
    assert_eq!(va.status, "approved");
    assert_eq!(vb.status, "approved");
    assert_eq!(va.approved_email.as_deref(), Some("sso-user@gmail.com"));
    assert_eq!(vb.approved_email.as_deref(), Some("sso-user@gmail.com"));
    assert_eq!(
        srv_state.poll_count.load(Ordering::SeqCst),
        2,
        "second concurrent poll must return cached Completed view instead of hitting server a 3rd time"
    );

    // UI received account-sso-approved event and window show call.
    let events = ui.events();
    assert!(events.iter().any(|e| e == "account-sso-approved"));
    assert!(ui.shown.load(Ordering::SeqCst) >= 1);

    // 5. Starting a new flow then cancelling it transitions poll to `cancelled`.
    let _started2 = start_app_sso_flow(&state, None, Some(srv_state.base_url.clone()), None)
        .await
        .expect("start second flow");
    cancel_app_sso_flow();
    let after_cancel = poll_app_sso_flow(&state, "tkt_pkce_001")
        .await
        .expect("poll after cancel");
    assert_eq!(after_cancel.status, "cancelled");

    srv_handle.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
