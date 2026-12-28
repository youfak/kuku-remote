//! SEAM-4: Local TCP transparent proxy spoofing & slowloris/half-open probe fixture.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy)]
pub enum ProxySpoofMode {
    SilentHang,
    Http200Fake,
    Http502ProxyError,
    NonKrpWs101,
    WrongHostProof,
}

pub struct MockTransparentProxy {
    pub addr: SocketAddr,
    stop_tx: watch::Sender<bool>,
}

impl MockTransparentProxy {
    pub async fn spawn(mode: ProxySpoofMode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock proxy");
        let addr = listener.local_addr().unwrap();
        let (stop_tx, mut stop_rx) = watch::channel(false);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((mut sock, _)) = accepted else {
                            break;
                        };
                        tokio::spawn(async move {
                            let mut buf = [0u8; 2048];
                            match mode {
                                ProxySpoofMode::SilentHang => {
                                    tokio::time::sleep(Duration::from_secs(5)).await;
                                }
                                ProxySpoofMode::Http200Fake => {
                                    let _ = sock.read(&mut buf).await;
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                                        .await;
                                }
                                ProxySpoofMode::Http502ProxyError => {
                                    let _ = sock.read(&mut buf).await;
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                                        .await;
                                }
                                ProxySpoofMode::NonKrpWs101 => {
                                    let _ = sock.read(&mut buf).await;
                                    let _ = sock
                                        .write_all(
                                            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: invalid_accept==\r\n\r\n",
                                        )
                                        .await;
                                }
                                ProxySpoofMode::WrongHostProof => {
                                    let n = sock.read(&mut buf).await.unwrap_or(0);
                                    let req = String::from_utf8_lossy(&buf[..n]);
                                    let key = req
                                        .lines()
                                        .find_map(|l| {
                                            let (k, v) = l.split_once(':')?;
                                            k.trim()
                                                .eq_ignore_ascii_case("sec-websocket-key")
                                                .then(|| v.trim().to_owned())
                                        })
                                        .unwrap_or_default();
                                    let accept = kuku_remote::ws::compute_ws_accept_key(&key);
                                    let resp = format!(
                                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nX-KuKu-Host-Proof: 0000000000000000000000000000000000000000000000000000000000000000\r\n\r\n"
                                    );
                                    let _ = sock.write_all(resp.as_bytes()).await;
                                }
                            }
                        });
                    }
                }
            }
        });
        Self { addr, stop_tx }
    }

    pub fn shutdown(&self) {
        let _ = self.stop_tx.send(true);
    }
}
