use std::collections::HashMap;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

use crate::ws::{WsFrame, try_pop_ws_frame, write_ws_frame};

const LIMIT: Duration = Duration::from_secs(5);
const KEY: &str = "example-test-key";
const POLL_HEADERS: &str = concat!(
    "Content-Type: application/octet-stream\r\n",
    r#"X-Kuku-Relay-Caps: {"protocol_version":2,"max_parallel_lanes":8,"supports_raw_stream":false,"supports_udp_fast":false,"supports_diag_speedtest":false,"supports_http_tunnel":true,"socket_buf_mb":0}"#,
    "\r\n"
);

fn target(listener: &TcpListener) -> String {
    let addr = listener.local_addr().unwrap();
    format!("ws://{addr}/v1/relay/demo?role=controller&token={KEY}")
}

struct Request {
    socket: TcpStream,
    route: String,
    query: HashMap<String, String>,
    body: Vec<u8>,
}

impl Request {
    async fn accept(listener: &TcpListener) -> Self {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let (route, query) = line
            .strip_suffix(" HTTP/1.1\r\n")
            .unwrap()
            .split_once('?')
            .unwrap();
        assert!(!line.contains(KEY));
        let route = route.to_owned();
        let query: HashMap<_, _> = query
            .split('&')
            .map(|pair| {
                let (k, v) = pair.split_once('=').unwrap();
                (k.to_owned(), v.to_owned())
            })
            .collect();
        assert_eq!(query["role"], "controller");
        assert!(!query.contains_key("token"));

        let mut length = 0;
        let mut authenticated = false;
        loop {
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            } else if name.eq_ignore_ascii_case("x-kuku-relay-key") {
                assert_eq!(value.trim(), KEY);
                authenticated = true;
            }
        }
        assert!(authenticated);
        assert!(length <= 1024);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        Self {
            socket: reader.into_inner(),
            route,
            query,
            body,
        }
    }

    async fn probe(listener: &TcpListener) -> Self {
        let probe = Self::accept(listener).await;
        assert_eq!(probe.route, "GET /v1/relay-http/demo/poll");
        assert_eq!(probe.query["ack"], "0");
        assert_eq!(probe.query["wait_ms"], "0");
        probe
    }

    async fn reply(mut self, status: &str, headers: &str, body: &[u8]) {
        let head = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n",
            body.len()
        );
        self.socket.write_all(head.as_bytes()).await.unwrap();
        self.socket.write_all(body).await.unwrap();
    }
}

#[tokio::test]
async fn tunnel_transfers_binary_frames_acks_and_closes_on_drop() {
    timeout(LIMIT, async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (acked, wait_for_ack) = tokio::sync::oneshot::channel();
        let destination = target(&listener);
        crate::cloud::register_trusted_self_hosted_ws_urls([&destination]);
        let server = async {
            // 本地模拟不允许 Upgrade 的反代，要求走真实的 WS 连接入口，而非直接调用适配器。
            let (mut proxy, _) = listener.accept().await.unwrap();
            let mut lines = BufReader::new(&mut proxy).lines();
            assert!(
                lines
                    .next_line()
                    .await
                    .unwrap()
                    .unwrap()
                    .starts_with("GET /v1/relay/demo?")
            );
            while let Some(line) = lines.next_line().await.unwrap() {
                if line.is_empty() {
                    break;
                }
            }
            proxy
                .write_all(b"HTTP/1.1 426 Upgrade Required\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            Request::probe(&listener)
                .await
                .reply("200 OK", POLL_HEADERS, &[0; 13])
                .await;

            // 长轮询和上行请求可以任意顺序到达；先收齐两者再回包。
            let first = Request::accept(&listener).await;
            let second = Request::accept(&listener).await;
            let (poll, up) = if first.route.starts_with("GET ") {
                (first, second)
            } else {
                (second, first)
            };
            assert_eq!(poll.route, "GET /v1/relay-http/demo/poll");
            assert_eq!(poll.query["ack"], "0");
            assert!(poll.query["wait_ms"].parse::<u64>().unwrap() > 0);
            assert_eq!(up.route, "POST /v1/relay-http/demo/up");
            assert_eq!(up.query["seq"], "1");
            // 上行按请求 seq 排序，帧内 8 字节序号由服务端忽略。
            assert_eq!(up.body[0], 1);
            assert_eq!(&up.body[9..], &[3, 0, 0, 0, 0x7f, 1, 2]);
            up.reply("204 No Content", "", &[]).await;
            let frame = [1, 1, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0x7f, 3, 4];
            poll.reply("200 OK", POLL_HEADERS, &frame).await;

            // 不回复这次长轮询，确保 Drop 不会等到轮询超时才发 close。
            let pending = Request::accept(&listener).await;
            assert_eq!(pending.route, "GET /v1/relay-http/demo/poll");
            assert_eq!(pending.query["ack"], "1");
            acked.send(()).unwrap();
            let close = Request::accept(&listener).await;
            assert_eq!(close.route, "POST /v1/relay-http/demo/close");
            close.reply("204 No Content", "", &[]).await;
        };
        let client = async {
            let (mut stream, mut buf, caps) =
                crate::ws::client_ws_connect_with_caps(&destination, "/krp")
                    .await
                    .unwrap();
            let caps = caps.unwrap();
            assert!(caps.supports_http_tunnel);
            assert!(!caps.supports_raw_stream);
            assert!(buf.is_empty());
            write_ws_frame(&mut stream, 0x2, &[0x7f, 1, 2], true)
                .await
                .unwrap();
            loop {
                assert_ne!(stream.read_buf(&mut buf).await.unwrap(), 0);
                if let Some(frame) = try_pop_ws_frame(&mut buf).unwrap() {
                    assert_eq!(frame, WsFrame::Binary(vec![0x7f, 3, 4]));
                    break;
                }
            }
            wait_for_ack.await.unwrap();
            drop(stream);
        };
        tokio::join!(server, client);
    })
    .await
    .expect("HTTP 隧道双向收发或关闭超时");
}

#[tokio::test]
async fn tunnel_rejects_forbidden_and_does_not_follow_redirects() {
    timeout(LIMIT, async {
        for (status, headers) in [
            ("403 Forbidden", ""),
            ("307 Temporary Redirect", "Location: /redirected\r\n"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = target(&listener);
            let mut replied = false;
            let server = async {
                Request::probe(&listener)
                    .await
                    .reply(status, headers, &[])
                    .await;
                replied = true;
                listener.accept().await.unwrap();
            };
            tokio::select! {
                result = super::connect(&url, false) => {
                    let err = result.err().expect("握手应拒绝非成功响应");
                    assert!(!err.to_string().contains(KEY));
                }
                _ = server => panic!("不应在 {status} 后重试或跟随重定向"),
            }
            assert!(replied, "客户端没有收到握手响应");
        }
    })
    .await
    .expect("等待 HTTP 隧道握手失败超时");
}
