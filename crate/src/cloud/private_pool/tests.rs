use super::*;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

const HOST: &str = "lab-host";
const KEY: &str = "fixture-standby-no-real-key";

fn peer() -> serde_json::Value {
    json!({
        "device_id":HOST, "peer_code":derive_peer_code(HOST), "online":true,
        "display_name":"Example", "os_platform":"linux", "node_kind":"linux_desktop",
        "krp_port":17690,"requires_pin":true, "last_seen_ms":12,
        "public_key_hex":"A1".repeat(32)
    })
}

#[test]
fn lookup_requires_matching_identity_and_bounds_load_hints() {
    let parse = |body| {
        parse_hit(
            SelfHostedRelayNode::default(),
            &derive_peer_code(HOST),
            serde_json::from_value(body).unwrap(),
            17,
        )
    };
    let hit = parse(json!({"ok":true,"peer":peer(),"relay_load_percent":81,"host_rtt_ms":19}))
        .unwrap()
        .unwrap();
    assert_eq!(hit.host_public_key_hex, Some("a1".repeat(32)));
    assert_eq!(
        (hit.rtt_ms, hit.load_percent, hit.host_rtt_ms),
        (17, Some(81), Some(19))
    );
    let no_hint = parse(json!({"ok":true,"peer":peer(),"relay_load_percent":101,"host_rtt_ms":-1}))
        .unwrap()
        .unwrap();
    assert!(no_hint.load_percent.is_none() && no_hint.host_rtt_ms.is_none());
    assert!(parse(json!({"ok":true})).unwrap().is_none());
    let mut mismatched = peer();
    mismatched["device_id"] = json!("unknown-host");
    assert!(parse(json!({"ok":true,"peer":mismatched})).is_err());
    let mut malformed = peer();
    malformed["public_key_hex"] = json!("xyz");
    assert!(parse(json!({"ok":true,"peer":malformed})).is_err());
}

#[test]
fn registration_and_heartbeat_expose_only_the_measured_latency() {
    let tel = RwLock::new(SelfHostedStandbyLiveState::default());
    assert!(rtt_ext(&tel).is_empty());
    tel.write().unwrap().rtt_ms = Some(21);
    assert_eq!(rtt_ext(&tel).get("relay_rtt_ms"), Some(&json!(21)));
    let hb = SelfHostedSignalEnvelope::Heartbeat {
        device_id: HOST.into(),
        lan_addrs: vec![],
        wan_addrs: vec![],
        targets: None,
    };
    let wire = heartbeat_json(&hb, &tel).unwrap();
    let value: serde_json::Value = serde_json::from_str(&wire).unwrap();
    assert_eq!(value["payload"]["relay_rtt_ms"], 21);
    assert!(serde_json::from_str::<SelfHostedSignalEnvelope>(&wire).is_ok());
}

async fn fixture() -> (TcpListener, SelfHostedRelayNode) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let node = SelfHostedRelayNode {
        ws_url: format!("ws://{}", socket.local_addr().unwrap()),
        access_token: Some(KEY.to_string()),
        ..Default::default()
    };
    register_trusted_self_hosted_ws_urls([&node.ws_url]);
    (socket, node)
}

async fn receive(socket: &TcpListener, response: String) -> (String, Vec<String>, Vec<u8>) {
    let (stream, _) = socket.accept().await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut lines = vec![];
    let mut length = 0;
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
        if line.trim().is_empty() {
            break;
        }
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap()
        }
        lines.push(line.trim_end().to_string());
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    reader
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .unwrap();
    (lines.remove(0), lines, body)
}

#[tokio::test]
async fn probe_sends_only_target_and_one_local_key_without_punch_side_effects() {
    let (socket, node) = fixture().await;
    let body = json!({"ok":true,"peer":peer()}).to_string();
    let server = tokio::spawn(async move {
        receive(
            &socket,
            format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
        .await
    });
    let code = derive_peer_code(HOST);
    let hit = probe_private_pool_peer(&node, &code)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(hit.device_id, HOST);
    assert_eq!(hit.node().ws_url, node.ws_url);
    let (line, headers, body) = server.await.unwrap();
    assert_eq!(line, "POST /v1/self-hosted/punch HTTP/1.1");
    assert!(
        headers
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&format!("x-kuku-relay-key: {KEY}")))
    );
    let data: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        data,
        json!({"target":code,"controller_device_id":"","controller_addrs":[]})
    );
}

#[tokio::test]
async fn pool_five_loopback_directories_choose_backup_when_best_goes_down() {
    let mut nodes = Vec::new();
    let mut servers = Vec::new();
    for i in 0..5 {
        let (socket, mut node) = fixture().await;
        node.id = format!("loopback-{i}");
        nodes.push(node);
        let body = json!({
            "ok":true, "peer":peer(), "host_rtt_ms": 10 + 300*i,
            "relay_load_percent": i*10
        })
        .to_string();
        servers.push(tokio::spawn(async move {
            let reply = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            // 首选服务在第一次应答后退出，不模拟客户端内部的失败分支。
            for _ in 0..if i == 0 { 1 } else { 2 } {
                let (line, _, _) = receive(&socket, reply.clone()).await;
                assert_eq!(line, "POST /v1/self-hosted/punch HTTP/1.1");
            }
        }));
    }
    let code = derive_peer_code(HOST);
    let first = crate::relay_pool::ranked(nodes.clone(), &code, Some(HOST))
        .await
        .unwrap();
    assert_eq!(first.len(), 5);
    assert_eq!(first[0].node().id, "loopback-0");
    servers.remove(0).await.unwrap();
    let next = crate::relay_pool::ranked(nodes, &code, Some(HOST))
        .await
        .unwrap();
    assert_eq!(next.len(), 4);
    assert_eq!(next[0].node().id, "loopback-1");
    for server in servers {
        server.await.unwrap();
    }
}

#[tokio::test]
async fn probe_blocks_redirect_and_checks_pin_before_sending_credentials() {
    let (socket, mut node) = fixture().await;
    let (other, _) = fixture().await;
    let addr = other.local_addr().unwrap();
    let (output, _) = tokio::join!(
        probe_private_pool_peer(&node, HOST),
        receive(
            &socket,
            format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{addr}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        )
    );
    assert!(matches!(output,Err(ref e) if e.contains("307") && !e.contains(KEY)));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), other.accept())
            .await
            .is_err()
    );

    node.server_pubkey_hex = Some("bc".repeat(32));
    let body = json!({"server_pubkey_hex":"ac".repeat(32)}).to_string();
    let (output, (line, headers, _)) = tokio::join!(
        probe_private_pool_peer(&node, HOST),
        receive(
            &socket,
            format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
        )
    );
    assert!(matches!(output,Err(ref e) if e.contains("mismatch")));
    assert_eq!(line, "GET /healthz HTTP/1.1");
    assert!(headers.iter().all(|h| !h.contains(KEY)));
}

#[tokio::test]
async fn shutdown_cancels_idle_slots_but_leaves_paired_sessions_alive() {
    let (stop, rx) = watch::channel(false);
    let (_paired, paired_rx) = oneshot::channel();
    let (notify, output) = oneshot::channel();
    stop.send(true).unwrap();
    run_slot(std::future::pending(), rx, paired_rx, notify)
        .await
        .unwrap();
    assert!(output.await.is_err());
    let (stop, rx) = watch::channel(false);
    let (paired, paired_rx) = oneshot::channel();
    let (notify, output) = oneshot::channel();
    let (finish, done) = oneshot::channel();
    let task = tokio::spawn(run_slot(
        async move {
            paired.send(()).unwrap();
            done.await.unwrap()
        },
        rx,
        paired_rx,
        notify,
    ));
    output.await.unwrap();
    stop.send(true).unwrap();
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    finish.send(Ok(())).unwrap();
    task.await.unwrap().unwrap();
}
