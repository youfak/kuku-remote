//! 自建 WSS 升级失败后的 KRP-HTTP v1 适配器。上层仍然处理原来的 WS 帧和 KRP 握手。
use crate::ws::{self, WsFrame, WsStream};
use kuku_proto::RelayTransportCapabilities;
use reqwest::{Client, RequestBuilder, Response, Url, header::HeaderValue};
use std::{
    collections::HashSet,
    io,
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tokio::io::{AsyncReadExt, DuplexStream, ReadHalf, WriteHalf};

const MAX_BATCH: usize = 8 * 1024 * 1024;
const HEADER: usize = 13;
type Writer = tokio::sync::Mutex<WriteHalf<DuplexStream>>;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid KRP-HTTP response")
}

fn transport(err: reqwest::Error) -> io::Error {
    io::Error::other(err.without_url())
}

// HTTP 隧道按 (节点,完整会话 ID,角色) 复用。同进程的预热连接不能消费活跃流的消息。
struct Slot(String);
static SLOTS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

impl Slot {
    fn claim(key: String) -> io::Result<Self> {
        let mut busy = SLOTS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !busy.insert(key.clone()) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "HTTP relay lane already active",
            ));
        }
        Ok(Self(key))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(slots) = SLOTS.get() {
            slots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.0);
        }
    }
}

struct Tunnel {
    client: Client,
    root: Url,
    role: String,
    token: String,
    _slot: Slot,
}

impl Tunnel {
    fn new(target: &str, via_proxy: bool) -> io::Result<Self> {
        let mut url = Url::parse(target).map_err(|_| invalid())?;
        let secure = url.scheme() == "wss";
        if !(secure || (cfg!(test) && url.scheme() == "ws" && url.host_str() == Some("127.0.0.1")))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid());
        }
        let sid = url.path().strip_prefix("/v1/relay/").ok_or_else(invalid)?;
        if sid.is_empty()
            || sid.len() > 128
            || !sid
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        {
            return Err(invalid());
        }
        let param = |name: &str| {
            url.query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
                .ok_or_else(invalid)
        };
        let role = param("role")?;
        let token = param("token")?;
        if !matches!(role.as_str(), "host" | "controller") || !(8..=256).contains(&token.len()) {
            return Err(invalid());
        }
        let path = format!("/v1/relay-http/{sid}/");
        url.set_query(None);
        url.set_path(&path);
        url.set_scheme(if secure { "https" } else { "http" })
            .map_err(|_| invalid())?;
        let slot = Slot::claim(format!("{url}:{role}"))?;
        let mut builder = Client::builder()
            .tls_backend_preconfigured(ws::rustls_http_client_config()?)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(22));
        builder = if via_proxy {
            builder.proxy(reqwest::Proxy::custom(
                crate::system_proxy::resolve_http_proxy_for_url,
            ))
        } else {
            builder.no_proxy()
        };
        Ok(Self {
            client: builder.build().map_err(transport)?,
            root: url,
            role,
            token,
            _slot: slot,
        })
    }

    fn request(&self, op: &str, args: &[(&str, u64)]) -> io::Result<RequestBuilder> {
        let mut url = self.root.join(op).expect("fixed relay path");
        url.query_pairs_mut().append_pair("role", &self.role);
        for &(key, value) in args {
            url.query_pairs_mut().append_pair(key, &value.to_string());
        }
        let key = HeaderValue::from_str(&self.token)
            .ok()
            .filter(|_| self.token.is_ascii());
        if key.is_none() {
            url.query_pairs_mut().append_pair("token", &self.token);
        }
        let method = if op == "poll" { "GET" } else { "POST" };
        let proof = crate::session_pop::RelayProof::prepare(method, url.as_str(), &self.token)
            .map_err(|err| io::Error::new(io::ErrorKind::PermissionDenied, err))?;
        let mut req = if op == "poll" {
            self.client.get(url)
        } else {
            self.client.post(url)
        };
        if let Some(mut key) = key {
            key.set_sensitive(true);
            req = req.header("x-kuku-relay-key", key);
        }
        if let Some(proof) = proof {
            req = req.header("x-kuku-device-proof", proof.value());
        }
        Ok(req)
    }

    async fn poll(&self, ack: u64, wait: u64) -> io::Result<Response> {
        let r = self
            .request("poll", &[("ack", ack), ("wait_ms", wait)])?
            .timeout(Duration::from_millis(wait + 4500))
            .send()
            .await
            .map_err(transport)?;
        if r.status() != 200 {
            return Err(io::Error::other(format!("KRP-HTTP poll: {}", r.status())));
        }
        Ok(r)
    }

    async fn download(&self, mut response: Response, writer: &Writer) -> io::Result<()> {
        let mut ack = 0_u64;
        loop {
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(transport)? {
                if body.len() + chunk.len() > MAX_BATCH + HEADER {
                    return Err(invalid());
                }
                body.extend_from_slice(&chunk);
            }
            if body.is_empty() {
                return Err(invalid());
            }
            let mut rest = &body[..];
            while !rest.is_empty() {
                if rest.len() < HEADER {
                    return Err(invalid());
                }
                let kind = rest[0];
                let seq = u64::from_le_bytes(rest[1..9].try_into().unwrap());
                let len = u32::from_le_bytes(rest[9..13].try_into().unwrap()) as usize;
                if len > rest.len() - HEADER {
                    return Err(invalid());
                }
                let (payload, tail) = rest[HEADER..].split_at(len);
                rest = tail;
                match kind {
                    0 if len == 0 => continue,
                    255 if len == 0 => return Ok(()),
                    1 if seq > 0 && seq <= ack => continue,
                    1 if ack.checked_add(1) == Some(seq) => {
                        ws::write_ws_frame(&mut *writer.lock().await, 2, payload, false).await?;
                        ack = seq;
                    }
                    _ => return Err(invalid()),
                }
            }
            response = self.poll(ack, 15000).await?;
        }
    }

    async fn upload(&self, mut reader: ReadHalf<DuplexStream>, writer: &Writer) -> io::Result<()> {
        let mut buf = Vec::with_capacity(65536);
        let mut frag = None;
        let mut seq = 1_u64;
        loop {
            if reader.read_buf(&mut buf).await? == 0 {
                return Ok(());
            }
            let mut batch = Vec::new();
            while let Some(frame) = ws::try_pop_ws_frame_stateful(&mut buf, &mut frag)? {
                match frame {
                    WsFrame::Close(_) => return Ok(()),
                    WsFrame::Ping(data) => {
                        ws::write_ws_frame(&mut *writer.lock().await, 10, &data, false).await?
                    }
                    WsFrame::Pong(_) => (),
                    WsFrame::Text(_) => return Err(invalid()),
                    WsFrame::Binary(data) => {
                        if data.len() + HEADER > MAX_BATCH {
                            return Err(invalid());
                        }
                        if batch.len() + HEADER + data.len() > MAX_BATCH {
                            self.send_batch(seq, std::mem::take(&mut batch)).await?;
                            seq += 1;
                        }
                        batch.push(1);
                        batch.extend_from_slice(&0_u64.to_le_bytes());
                        batch.extend_from_slice(&(data.len() as u32).to_le_bytes());
                        batch.extend_from_slice(&data);
                    }
                }
            }
            if !batch.is_empty() {
                self.send_batch(seq, batch).await?;
                seq += 1;
            }
        }
    }

    async fn send_batch(&self, seq: u64, data: Vec<u8>) -> io::Result<()> {
        let res = self
            .request("up", &[("seq", seq)])?
            .header("content-type", "application/octet-stream")
            .body(data)
            .send()
            .await
            .map_err(transport)?;
        if res.status() != 204 {
            return Err(io::Error::other(format!(
                "KRP-HTTP upload: {}",
                res.status()
            )));
        }
        Ok(())
    }
}

pub(super) async fn connect(
    target: &str,
    via_proxy: bool,
) -> io::Result<(WsStream, Vec<u8>, Option<RelayTransportCapabilities>)> {
    let tunnel = Tunnel::new(target, via_proxy)?;
    let initial = tunnel.poll(0, 0).await?;
    let mut caps: RelayTransportCapabilities = initial
        .headers()
        .get("x-kuku-relay-caps")
        .and_then(|v| serde_json::from_slice(v.as_bytes()).ok())
        .filter(|c: &RelayTransportCapabilities| c.supports_http_tunnel)
        .ok_or_else(invalid)?;
    // 该适配器没有可复用的 TCP 对端地址和 UDP 快速通道。
    caps.supports_udp_fast = false;
    caps.supports_raw_stream = false;
    let (application, bridge) = tokio::io::duplex(256 * 1024);
    tokio::spawn(async move {
        let (reader, writer) = tokio::io::split(bridge);
        let writer = tokio::sync::Mutex::new(writer);
        let result = tokio::select! {
            r = tunnel.upload(reader, &writer) => r,
            r = tunnel.download(initial, &writer) => r,
        };
        if let Err(e) = result {
            tracing::debug!("KRP-HTTP channel ended: {e}");
        }
        drop(writer);
        if let Ok(req) = tunnel.request("close", &[]) {
            let _ = req.timeout(Duration::from_secs(2)).send().await;
        }
    });
    Ok((WsStream::HttpTunnel(application), Vec::new(), Some(caps)))
}

#[cfg(test)]
#[path = "http_relay_test.rs"]
mod tests;
