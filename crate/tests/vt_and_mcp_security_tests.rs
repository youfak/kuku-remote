//! Tier-0 & Tier-2 Security Tests (Gaps #5 & #10):
//! - Gap #10 (`pty/vt.rs`): Multi-byte UTF-8 split across chunks, CJK wide-char right-margin
//!   wrapping, oversized/unterminated CSI & OSC DoS protection, primary/alt screen restore,
//!   and scrollback eviction cap.
//! - Gap #5 (`mcp_core.rs`): Live loopback `KrpRemoteClient`-backed `McpAdapterEngine` verifying
//!   canonical tools (`kuku_set_mode`, `kuku_keyboard_key`, `kuku_clipboard_set`,
//!   `kuku_exec_command`, `kuku_tunnel_open`) with exact structured error codes (`MODE_VIEW_ONLY`,
//!   `PERM_VIEW_ONLY`, `PAUSED_BY_HUMAN`), positive control in `operate` mode,
//!   `normalize_loopback_bind_ip` anti-wildcard guard, `check_json_depth` nesting bomb cap,
//!   `split_remote_dest_dir_and_filename` path handling, and canonical args digest.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::fault_host::FaultHostBackend;
use kuku_proto::{
    ClipboardFileItem, DisplayModesSnapshot, KrpInputPacket, RemoteAppEntry, RemoteTargetSummary,
    VideoFrameCodec,
};
use kuku_remote::KrpRemoteClient;
use kuku_remote::mcp_core::{
    McpAdapterEngine, McpBackendHost, McpStructuredError, check_json_depth,
    compute_canonical_args_digest, normalize_loopback_bind_ip,
    split_remote_dest_dir_and_filename,
};
use kuku_remote::pty::vt::{VtScreenBuffer, char_cell_width};
use kuku_remote::server::{RemoteHostBackend, spawn_krp_host_server};
use serde_json::{Value, json};
use tokio::sync::watch;

// ============================================================================
// Part 1: `pty/vt.rs` Untrusted Terminal Stream & Wide-Char Safety Tests
// ============================================================================

#[test]
fn vt_screen_handles_split_utf8_cjk_wrapping_alt_screen_and_scrollback_cap() {
    let mut vt = VtScreenBuffer::new(10, 4);
    assert_eq!(vt.dimensions(), (10, 4));
    assert!(!vt.is_alt_screen());
    assert_eq!(char_cell_width('A'), 1);
    assert_eq!(char_cell_width('中'), 2);

    // Feed multi-byte UTF-8 ("你好世界") ONE BYTE AT A TIME across chunks -> must reassemble intact!
    let utf8_text = "你好世界";
    for &b in utf8_text.as_bytes() {
        vt.feed(&[b]);
    }
    let plain = vt.render_plain_text(0);
    assert!(
        plain.contains("你好世界"),
        "split-chunk UTF-8 CJK characters must reassemble without corruption: {plain:?}"
    );

    // Wide CJK character at column 9 of a 10-col screen must wrap cleanly to next line without panic.
    let mut wrap_vt = VtScreenBuffer::new(10, 3);
    wrap_vt.feed("123456789中".as_bytes());
    let wrap_txt = wrap_vt.render_plain_text(0);
    assert!(wrap_txt.contains("123456789"));
    assert!(wrap_txt.contains('中'));

    // Primary <-> Alt screen (`\x1b[?1049h` / `\x1b[?1049l`) preserves primary content cleanly.
    let mut alt_vt = VtScreenBuffer::new(20, 4);
    alt_vt.feed(b"PRIMARY_LINE_1");
    alt_vt.feed(b"\x1b[?1049hALT_CONTENT");
    assert!(alt_vt.is_alt_screen());
    assert!(alt_vt.render_plain_text(0).contains("ALT_CONTENT"));
    assert!(!alt_vt.render_plain_text(0).contains("PRIMARY_LINE_1"));

    alt_vt.feed(b"\x1b[?1049l");
    assert!(!alt_vt.is_alt_screen());
    assert!(
        alt_vt.render_plain_text(0).contains("PRIMARY_LINE_1"),
        "leaving alt screen must restore primary screen buffer"
    );

    // Scrollback cap evicts oldest lines deterministically.
    let mut sb_vt = VtScreenBuffer::new(20, 2);
    sb_vt.cap_scrollback(5);
    for i in 0..30 {
        sb_vt.feed(format!("line-{i:02}\r\n").as_bytes());
    }
    let rendered = sb_vt.render_plain_text(100);
    assert!(
        !rendered.contains("line-00"),
        "oldest lines beyond scrollback cap must be evicted"
    );
    assert!(rendered.contains("line-29"), "newest lines must be retained");
}

#[test]
fn vt_screen_survives_malformed_oversized_csi_osc_and_invalid_utf8_without_panic_or_bloat() {
    let mut vt = VtScreenBuffer::new(40, 10);

    // Extreme CSI repeat/cursor params (overflow trap)
    vt.feed(b"\x1b[999999999999;999999999999H\x1b[9999999999A\x1b[9999999999b");
    // Unterminated 128 KiB OSC title flood (memory DoS trap)
    let mut osc_flood = b"\x1b]0;".to_vec();
    osc_flood.extend(std::iter::repeat_n(b'X', 128 * 1024));
    vt.feed(&osc_flood);
    // Recover with BEL and normal text
    vt.feed(b"\x07RECOVERED_OK");
    // Invalid UTF-8 byte sequences
    vt.feed(&[0xFF, 0xFE, 0xC0, 0x80, 0xE0, 0x80, 0xAF]);
    vt.feed(b"_AFTER_BAD_UTF8");

    let text = vt.render_plain_text(0);
    assert!(text.contains("RECOVERED_OK") || text.contains("AFTER_BAD_UTF8"));
    let snap = vt.serialize_ansi_snapshot();
    assert!(
        snap.len() < 64 * 1024,
        "serialized VT snapshot must remain bounded after 128 KiB OSC flood"
    );
}

// ============================================================================
// Part 2: `mcp_core.rs` Safe MCP Gateway Security Boundaries
// ============================================================================

/// Thin wrapper around `FaultHostBackend` enabling full host-side MCP capability flags
/// (`mcp_allowed`, `allow_gui_input`, `allow_terminal_exec`, etc.) and counting dispatched inputs
/// so the positive control verifies real end-to-end key dispatch in `operate` mode.
struct McpCapableHostBackend {
    inner: Arc<FaultHostBackend>,
    dispatched_inputs: AtomicUsize,
}

impl McpCapableHostBackend {
    fn new(host_id: &str, pin: &str) -> Arc<Self> {
        Arc::new(Self {
            inner: FaultHostBackend::new(host_id, pin),
            dispatched_inputs: AtomicUsize::new(0),
        })
    }
}

impl RemoteHostBackend for McpCapableHostBackend {
    fn host_identity(&self) -> (String, String, String) {
        self.inner.host_identity()
    }
    fn requires_pin(&self) -> bool {
        self.inner.requires_pin()
    }
    fn verify_pin(&self, candidate: Option<&str>) -> bool {
        self.inner.verify_pin(candidate)
    }
    fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
        self.inner.verify_pin_channel_bound(tid, proof)
    }
    fn bound_account_user_id(&self) -> Option<String> {
        self.inner.bound_account_user_id()
    }
    fn staging_dir(&self) -> PathBuf {
        self.inner.staging_dir()
    }
    fn list_targets(&self) -> Vec<RemoteTargetSummary> {
        let mut targets = self.inner.list_targets();
        for t in &mut targets {
            if let Some(ref mut mcp) = t.capabilities.mcp {
                mcp.mcp_allowed = true;
                mcp.allow_gui_input = true;
                mcp.allow_terminal_exec = true;
                mcp.allow_file_read = true;
                mcp.allow_file_write = true;
                mcp.allow_screen_capture = true;
            }
        }
        targets
    }
    fn list_display_modes(&self, target_id: &str) -> Result<DisplayModesSnapshot, String> {
        self.inner.list_display_modes(target_id)
    }
    fn get_clipboard_bundle(
        &self,
        target_id: &str,
    ) -> Option<(Option<String>, Vec<ClipboardFileItem>, u64)> {
        self.inner.get_clipboard_bundle(target_id)
    }
    fn start_target(&self, target_id: &str) -> Result<(), String> {
        self.inner.start_target(target_id)
    }
    fn stop_target(&self, target_id: &str) -> Result<(), String> {
        self.inner.stop_target(target_id)
    }
    fn clone_target(&self, target_id: &str, new_name: Option<&str>) -> Result<String, String> {
        self.inner.clone_target(target_id, new_name)
    }
    fn list_apps(&self, target_id: &str) -> Result<Vec<RemoteAppEntry>, String> {
        self.inner.list_apps(target_id)
    }
    fn launch_app(
        &self,
        target_id: &str,
        package_name: &str,
        standalone: bool,
        orientation: Option<&str>,
    ) -> Result<String, String> {
        self.inner
            .launch_app(target_id, package_name, standalone, orientation)
    }
    fn install_staged_package(
        &self,
        target_id: &str,
        staged_path: &Path,
        launch_after: bool,
    ) -> Result<(Option<String>, String), String> {
        self.inner
            .install_staged_package(target_id, staged_path, launch_after)
    }
    fn latest_frame_seq(&self, target_id: &str) -> Option<u32> {
        self.inner.latest_frame_seq(target_id)
    }
    fn latest_rgba_frame(&self, target_id: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        self.inner.latest_rgba_frame(target_id)
    }
    fn has_native_h264_ring(&self, target_id: &str) -> bool {
        self.inner.has_native_h264_ring(target_id)
    }
    fn latest_video_frame(
        &self,
        target_id: &str,
        after_seq: u32,
    ) -> Option<(VideoFrameCodec, u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
        self.inner.latest_video_frame(target_id, after_seq)
    }
    fn request_h264_keyframe(&self, target_id: &str) {
        self.inner.request_h264_keyframe(target_id)
    }
    fn dispatch_input(&self, target_id: &str, packet: KrpInputPacket) -> Result<(), String> {
        self.dispatched_inputs.fetch_add(1, Ordering::SeqCst);
        self.inner.dispatch_input(target_id, packet)
    }
    fn send_key_combo(&self, _target_id: &str, combo: &str) -> Result<String, String> {
        self.dispatched_inputs.fetch_add(1, Ordering::SeqCst);
        Ok(format!("ok:{combo}"))
    }
}

struct LiveLoopbackMcpHost {
    dir: PathBuf,
    client: Arc<KrpRemoteClient>,
}

impl McpBackendHost for LiveLoopbackMcpHost {
    fn data_dir(&self) -> PathBuf {
        self.dir.clone()
    }
    fn list_known_devices(&self) -> Vec<Value> {
        vec![json!({
            "host_id": self.client.host_id,
            "host_name": self.client.current_host_name(),
            "connected": self.client.is_connected(),
        })]
    }
    fn get_connected_client(&self, host_id: &str) -> Option<Arc<KrpRemoteClient>> {
        if host_id == self.client.host_id {
            Some(Arc::clone(&self.client))
        } else {
            None
        }
    }
    fn list_connected_clients(&self) -> Vec<Arc<KrpRemoteClient>> {
        vec![Arc::clone(&self.client)]
    }
    fn open_trusted_ui_panel(&self, _panel: &str, _host_id: Option<&str>) -> Result<String, String> {
        Ok("opened".into())
    }
    fn connect_authorized_device(
        &self,
        host_id_or_addr: &str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Arc<KrpRemoteClient>, McpStructuredError>>
                + Send
                + '_,
        >,
    > {
        let client = Arc::clone(&self.client);
        let target = host_id_or_addr.to_owned();
        Box::pin(async move {
            if target == client.host_id {
                Ok(client)
            } else {
                Err(McpStructuredError::new(
                    "NOT_CONNECTED",
                    "unknown host",
                    false,
                    false,
                ))
            }
        })
    }
    fn disconnect_device(&self, _host_id: &str) -> Result<(), String> {
        Ok(())
    }
}

fn extract_mcp_error_code(resp: &Value) -> Option<String> {
    let text = resp["result"]["content"][0]["text"].as_str()?;
    let payload: Value = serde_json::from_str(text).ok()?;
    payload["error"]["code"].as_str().map(str::to_owned)
}

#[test]
fn mcp_security_helpers_enforce_loopback_bind_json_depth_and_canonical_digest() {
    // 1. Loopback bind IP whitelist: rejects 0.0.0.0, ::, LAN, public IPs; allows 127.0.0.1 / ::1.
    assert_eq!(normalize_loopback_bind_ip("").unwrap(), "127.0.0.1");
    assert_eq!(normalize_loopback_bind_ip("127.0.0.1").unwrap(), "127.0.0.1");
    assert_eq!(normalize_loopback_bind_ip("localhost").unwrap(), "127.0.0.1");
    assert_eq!(normalize_loopback_bind_ip("::1").unwrap(), "::1");
    for forbidden in ["0.0.0.0", "::", "192.168.1.10", "10.0.0.1", "8.8.8.8", "evil.com"] {
        assert!(
            normalize_loopback_bind_ip(forbidden).is_err(),
            "non-loopback bind IP '{forbidden}' must be rejected"
        );
    }

    // 2. JSON depth guard stops nesting-bomb DoS.
    let shallow = br#"{"a":{"b":{"c":1}}}"#;
    assert!(check_json_depth(shallow, 8).is_ok());
    let mut deep = vec![b'['; 40];
    deep.push(b'1');
    deep.extend(std::iter::repeat_n(b']', 40));
    assert!(
        check_json_depth(&deep, 32).is_err(),
        "40-level nested JSON must fail depth limit 32"
    );

    // 3. Canonical args digest ignores key ordering (prevents idempotency bypass) and distinguishes tools.
    let d1 = compute_canonical_args_digest("kuku_click", &json!({"x": 10, "y": 20}));
    let d2 = compute_canonical_args_digest("kuku_click", &json!({"y": 20, "x": 10}));
    let d3 = compute_canonical_args_digest("kuku_type", &json!({"x": 10, "y": 20}));
    assert_eq!(d1, d2);
    assert_ne!(d1, d3);

    // 4. Remote destination path splitting handles POSIX, Windows, bare filenames, and rejects invalid targets.
    let (dir_p, name_p) = split_remote_dest_dir_and_filename("/tmp/uploads/report.txt").unwrap();
    assert_eq!(dir_p.as_deref(), Some("/tmp/uploads"));
    assert_eq!(name_p, "report.txt");
    let (dir_w, name_w) =
        split_remote_dest_dir_and_filename(r"C:\Users\Admin\Desktop\app.zip").unwrap();
    assert_eq!(dir_w.as_deref(), Some("C:/Users/Admin/Desktop"));
    assert_eq!(name_w, "app.zip");
    let (dir_bare, name_bare) = split_remote_dest_dir_and_filename("hello.txt").unwrap();
    assert_eq!(dir_bare, None);
    assert_eq!(name_bare, "hello.txt");
    for invalid in ["", ".", "..", "~", "C:", "/tmp/..", "/tmp/."] {
        assert!(
            split_remote_dest_dir_and_filename(invalid).is_err(),
            "invalid remote file path '{invalid}' must be rejected"
        );
    }
}

#[tokio::test]
async fn mcp_adapter_view_mode_blocks_operate_tools_and_human_pause_interrupts_automation() {
    let dir = std::env::temp_dir().join(format!(
        "kuku-mcp-sec-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    // Spawn a real loopback KRP host with MCP capability flags enabled and connect a real
    // `KrpRemoteClient` so every tool call passes `resolve_client_and_target` and exercises
    // `require_operate_mode` / `check_operate_triad`!
    let backend = McpCapableHostBackend::new("host-mcp-1", "112233");
    backend.inner.push_idr_frame();
    let (stop_tx, stop_rx) = watch::channel(false);
    let port = spawn_krp_host_server("127.0.0.1:0", backend.clone(), stop_rx)
        .expect("spawn loopback fault host");
    let addr = format!("127.0.0.1:{port}");
    let client = KrpRemoteClient::connect(&addr, "ctrl-mcp-1", "macos", Some("112233".into()), None)
        .await
        .expect("connect loopback client");

    let engine = McpAdapterEngine::new(Arc::new(LiveLoopbackMcpHost {
        dir: dir.clone(),
        client: Arc::clone(&client),
    }));

    // 1. Default session mode is `view` (read-only).
    assert_eq!(engine.triad_for("host-mcp-1").mode.as_str(), "view");

    // Disable global agent operate permission -> canonical `kuku_set_mode(mode="operate")`
    // MUST fail with exact structured error code `PERM_VIEW_ONLY`!
    engine.ui_set_allow_agent_operate(false);
    assert!(!engine.ui_allow_agent_operate());
    let deny_resp = engine
        .handle_jsonrpc_value(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "kuku_set_mode",
                "arguments": {
                    "host_id": "host-mcp-1",
                    "mode": "operate",
                    "ttl_ms": 60000
                }
            }
        }))
        .await
        .expect("jsonrpc response");
    assert_eq!(deny_resp["result"]["isError"], json!(true));
    assert_eq!(
        extract_mcp_error_code(&deny_resp).as_deref(),
        Some("PERM_VIEW_ONLY"),
        "locked View-Only controller must reject kuku_set_mode with PERM_VIEW_ONLY: {deny_resp}"
    );
    assert_eq!(engine.triad_for("host-mcp-1").mode.as_str(), "view");

    // 2. Even with `ui_allow_agent_operate == true`, while session remains in `view` mode,
    //    ALL canonical mutating tools (`kuku_keyboard_key`, `kuku_clipboard_set`,
    //    `kuku_exec_command`, `kuku_tunnel_open`) MUST fail with exact code `MODE_VIEW_ONLY`!
    engine.ui_set_allow_agent_operate(true);
    for (id, tool_name, args) in [
        (
            2,
            "kuku_keyboard_key",
            json!({"host_id": "host-mcp-1", "key": "Enter"}),
        ),
        (
            3,
            "kuku_clipboard_set",
            json!({"host_id": "host-mcp-1", "text": "injected"}),
        ),
        (
            4,
            "kuku_exec_command",
            json!({"host_id": "host-mcp-1", "command": "id"}),
        ),
        (
            5,
            "kuku_tunnel_open",
            json!({"host_id": "host-mcp-1", "local_port": 18080, "remote_port": 80}),
        ),
    ] {
        let resp = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": tool_name,
                    "arguments": args
                }
            }))
            .await
            .expect("jsonrpc response");
        assert_eq!(
            resp["result"]["isError"],
            json!(true),
            "tool {tool_name} must be blocked in view mode: {resp}"
        );
        assert_eq!(
            extract_mcp_error_code(&resp).as_deref(),
            Some("MODE_VIEW_ONLY"),
            "tool {tool_name} must specifically fail with MODE_VIEW_ONLY (not UNKNOWN_TOOL/NOT_CONNECTED): {resp}"
        );
    }

    // 3. Positive control: switching to `operate` mode succeeds (`isError != true`) and
    //    allows `kuku_keyboard_key` to dispatch input cleanly (`isError != true`)!
    let enter_op = engine
        .handle_jsonrpc_value(json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "kuku_set_mode",
                "arguments": {
                    "host_id": "host-mcp-1",
                    "mode": "operate",
                    "ttl_ms": 60000
                }
            }
        }))
        .await
        .expect("jsonrpc response");
    assert_ne!(
        enter_op["result"]["isError"],
        json!(true),
        "kuku_set_mode(operate) must succeed when allowed and unpaused: {enter_op}"
    );
    assert_eq!(engine.triad_for("host-mcp-1").mode.as_str(), "operate");

    let key_ok = engine
        .handle_jsonrpc_value(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "kuku_keyboard_key",
                "arguments": {
                    "host_id": "host-mcp-1",
                    "key": "Enter"
                }
            }
        }))
        .await
        .expect("jsonrpc response");
    assert_ne!(
        key_ok["result"]["isError"],
        json!(true),
        "positive control: kuku_keyboard_key must succeed in operate mode: {key_ok}"
    );
    assert!(
        backend.dispatched_inputs.load(Ordering::SeqCst) > 0,
        "positive control must actually dispatch keyboard input to host"
    );

    // 4. Per-host human pause immediately interrupts active `operate` mode -> exact `PAUSED_BY_HUMAN`!
    let paused = engine.ui_set_human_pause("host-mcp-1", true);
    assert!(paused.paused);
    let paused_key = engine
        .handle_jsonrpc_value(json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "kuku_keyboard_key",
                "arguments": {
                    "host_id": "host-mcp-1",
                    "key": "Enter"
                }
            }
        }))
        .await
        .expect("jsonrpc response");
    assert_eq!(paused_key["result"]["isError"], json!(true));
    assert_eq!(
        extract_mcp_error_code(&paused_key).as_deref(),
        Some("PAUSED_BY_HUMAN"),
        "per-host human pause must interrupt kuku_keyboard_key with PAUSED_BY_HUMAN: {paused_key}"
    );

    // 5. Global human pause blocks `kuku_set_mode(operate)` with exact `PAUSED_BY_HUMAN`!
    engine.ui_set_human_pause("host-mcp-1", false);
    let global_paused = engine.ui_set_human_pause("__global__", true);
    assert!(global_paused.paused);
    assert!(engine.ui_global_human_paused());
    let global_resp = engine
        .handle_jsonrpc_value(json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "kuku_set_mode",
                "arguments": {
                    "host_id": "host-mcp-1",
                    "mode": "operate",
                    "ttl_ms": 60000
                }
            }
        }))
        .await
        .expect("jsonrpc response");
    assert_eq!(global_resp["result"]["isError"], json!(true));
    assert_eq!(
        extract_mcp_error_code(&global_resp).as_deref(),
        Some("PAUSED_BY_HUMAN"),
        "global human pause must block kuku_set_mode with PAUSED_BY_HUMAN: {global_resp}"
    );

    client.disconnect();
    let _ = stop_tx.send(true);
    let _ = std::fs::remove_dir_all(&dir);
}
