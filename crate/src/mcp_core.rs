//! Dual-Layer Safe MCP Protocol & Execution Engine (`docs/11` §§8–13).
//!
//! Implements the architectural contract of the *AI Remote Desktop & Terminal MCP Framework*:
//! - **Layer 1 (`McpAdapterEngine`)**: JSON-RPC 2.0 protocol surface, 41 model-visible `kuku_*`
//!   tool schemas with mandatory MCP `annotations` (`readOnlyHint`, `destructiveHint`,
//!   `openWorldHint`), **zero password/PIN fields in any model-visible schema**, session-level
//!   `instructions`, `SnapshotToken` lifecycle (30s fast TTL + 300s elastic `dhash64` renewal +
//!   `epoch` invalidation + adaptive `FRAME_STALE`), 5-step coordinate back-projection,
//!   `IdemStore` (128 entries / 5m TTL + 4-state outcome + `dirty` flag), Human-in-the-Loop
//!   tri-modal control triad (`view | background | operate × paused × holder` with sliding `ttl_ms`
//!   leases and NO model-callable resume tool), `<= 512 KiB` / depth `<= 32` / `<= 32` in-flight
//!   fail-closed guards, and scrubbed append-only `mcp_audit.jsonl`.
//! - **Layer 2 (`McpBackendHost` / `KrpExecutor`)**: Native execution trait bridging into live
//!   `KrpRemoteClient` sessions (persistent PTY multiplexer, `exec_command`, chunked file transfer,
//!   on-demand PNG/RGBA snapshot encoding, and KRP mouse/keyboard/sequence injection with `0x09`
//!   `OP_INPUT_ACK` confirmation).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use kuku_core::TouchSlotCommand;
use kuku_proto::{
    InputAckStatus, KnownUserPaths, KrpInputPacket, KrpRpcMessage, KrpRpcRequest, ParsedKeyAction,
    RemoteNodeKind, RemoteTargetSummary, TermSignalCode, parse_key_chord,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::client::KrpRemoteClient;
use crate::cloud::now_epoch_ms;
use crate::pty::strip_ansi_for_incremental;
use crate::pty::vt::VtScreenBuffer;
use crate::ws::{base64_decode, base64_encode};

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
pub const DEFAULT_REMOTE_MCP_PORT: u16 = 17581;
pub const MAX_MCP_REQUEST_BYTES: usize = 512 * 1024;
pub const MAX_MCP_JSON_DEPTH: usize = 32;
pub const MAX_MCP_IN_FLIGHT: usize = 32;
pub const MAX_MCP_CONCURRENT_SESSIONS: usize = 8;
pub const MAX_MCP_TEXT_INPUT_BYTES: usize = 16 * 1024;
pub const MAX_MCP_CLIPBOARD_WRITE_BYTES: usize = 64 * 1024;
pub const MAX_MCP_CLIPBOARD_READ_BYTES: usize = 128 * 1024;

const SNAPSHOT_FAST_TTL_MS: u64 = 30_000;
const SNAPSHOT_ELASTIC_MAX_TTL_MS: u64 = 300_000;
const SNAPSHOT_ELASTIC_MAX_HAMMING: u32 = 5;
const MAX_CACHED_SNAPSHOTS: usize = 64;
const IDEM_TTL_MS: u64 = 5 * 60 * 1000;
const MAX_IDEM_ENTRIES: usize = 128;
const MAX_MCP_AUDIT_LOG_BYTES: u64 = 5 * 1024 * 1024;
const ACTION_SEQUENCE_HARD_TIMEOUT_MS: u64 = 25_000;

static AUDIT_FILE_WRITE_LOCK: Mutex<()> = Mutex::new(());

pub const MCP_SESSION_INSTRUCTIONS: &str = "\
1. Capabilities First: Call `kuku_capabilities` before operating a newly connected host; never guess whether GUI capture, input ack, or file write is enabled.\n\
2. Prefer Terminal & Background Mode Over GUI: Whenever a task can be completed via `kuku_exec_command`, `kuku_term_*`, `kuku_fs_*`, or `kuku_tunnel_*`, prefer `mode=\"background\"` over GUI clicks (zero human mouse/screen disruption, lower latency, deterministic exit codes).\n\
3. Explicit Tri-Modal Control Mode: Sessions start in `view` mode. Call `kuku_set_mode` with `mode=\"background\"` for terminal/FS/tunnel work or `mode=\"operate\"` for GUI mouse/keyboard control (optionally with sliding `ttl_ms`), and return to `mode=\"view\"` once done.\n\
4. Snapshot Token Discipline: Every `kuku_pointer_action`, `kuku_scroll`, or coordinate-based `kuku_action_sequence` MUST reference a `snapshot_token` from `kuku_screen_capture` (0ms fast check <= 30s, automatic perceptual `dhash64` renewal up to 300s). On `FRAME_STALE`, `SNAPSHOT_CHANGED_SINCE_TOKEN`, or `SNAPSHOT_EPOCH_CHANGED`, inspect the updated screen first.\n\
5. Idempotency & Dirty Side-Effects: Pass an optional `idem_key` on mutating calls when deduplicating retries (auto-generated if omitted). If an error returns `dirty: true` or `IDEM_INDETERMINATE_DIRTY`, STOP automatic retries immediately and inspect terminal/screen state before deciding next steps.\n\
6. Zero Secrets in Tool Arguments: NEVER ask the user to type passwords, PINs, or API tokens into chat or tool parameters. Call `kuku_open_panel` so the user completes authentication inside the trusted KuKu Remote UI.\n\
7. Respect Human Takeover: If any call returns `PAUSED_BY_HUMAN`, stop operating immediately, explain what you were doing, and wait for the human user to resume in the KuKu Remote UI (no model tool can unpause).\n\
8. Background Long Tasks: For builds, servers, or interactive AI CLIs (`claude`, `codex`, `gemini`), use persistent `kuku_term_open` + `kuku_term_write` + `kuku_term_read` (`incremental=true`) instead of huge `timeout_ms` values.\n\
9. Small Bounded Sequences: Keep `kuku_action_sequence` to 1..=8 deterministic steps and re-observe screen state after navigation or dialog transitions.\n\
10. SSH / Console Terminal Typing: Inside GUI SSH/console terminals (Xshell, PuTTY, MobaXterm, SecureCRT, bash, vim) where `Ctrl+V` inserts literal `^V` (`quoted-insert`) or `KEYEVENTF_UNICODE` can be mishandled, prefer `kuku_paste_text(shortcut=\"shift_insert\")` / `kuku_paste_text(shortcut=\"ctrl_shift_v\")` for multi-line or CJK text, or `kuku_keyboard_type(method=\"hid\")` for pure ASCII commands.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpControlMode {
    View,
    Background,
    Operate,
}

impl McpControlMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Background => "background",
            Self::Operate => "operate",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "view" => Some(Self::View),
            "background" => Some(Self::Background),
            "operate" => Some(Self::Operate),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpControlHolder {
    None,
    Agent,
    Human,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpSessionTriad {
    pub mode: McpControlMode,
    pub paused: bool,
    pub holder: McpControlHolder,
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_lease_remaining_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_mode: Option<McpControlMode>,
}

impl Default for McpSessionTriad {
    fn default() -> Self {
        Self {
            mode: McpControlMode::View,
            paused: false,
            holder: McpControlHolder::None,
            epoch: 1,
            mode_lease_remaining_ms: None,
            fallback_mode: None,
        }
    }
}

#[derive(Debug, Clone)]
struct McpModeLease {
    deadline: Instant,
    ttl_ms: u64,
    fallback_mode: McpControlMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdemDeliveryState {
    Acked,
    Delivered,
    NotDelivered,
    Indeterminate,
}

fn canonicalize_json_without_idem_at_depth(val: &Value, depth: usize) -> Value {
    match val {
        Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                if depth == 0 && k == "idem_key" {
                    continue;
                }
                sorted.insert(k.clone(), canonicalize_json_without_idem_at_depth(v, depth + 1));
            }
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|v| canonicalize_json_without_idem_at_depth(v, depth + 1))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn canonicalize_json_without_idem(val: &Value) -> Value {
    canonicalize_json_without_idem_at_depth(val, 0)
}

pub fn compute_canonical_args_digest(tool_name: &str, args: &Value) -> [u8; 32] {
    let canonical = canonicalize_json_without_idem(args);
    let mut hasher = Sha256::new();
    hasher.update(tool_name.as_bytes());
    hasher.update(b":");
    if let Ok(bytes) = serde_json::to_vec(&canonical) {
        hasher.update(&bytes);
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

#[derive(Debug, Clone)]
enum IdemEntryPhase {
    InFlight {
        claim_token: u64,
    },
    Completed {
        state: IdemDeliveryState,
        dirty: bool,
        cached_payload: Value,
    },
}

#[derive(Debug, Clone)]
struct IdemEntry {
    args_digest: [u8; 32],
    phase: IdemEntryPhase,
    recorded_at_ms: u64,
}

#[derive(Default)]
pub struct McpIdemStore {
    entries: Mutex<VecDeque<(String, IdemEntry)>>,
    next_claim_token: AtomicU64,
}

pub(crate) struct IdemClaimGuard<'a> {
    store: &'a McpIdemStore,
    key: String,
    claim_token: u64,
    finalized: bool,
}

impl IdemClaimGuard<'_> {
    pub(crate) fn complete(
        mut self,
        state: IdemDeliveryState,
        dirty: bool,
        payload: Value,
    ) {
        self.finalized = true;
        self.store
            .finalize_claim(&self.key, self.claim_token, state, dirty, payload);
    }
}

impl Drop for IdemClaimGuard<'_> {
    fn drop(&mut self) {
        if !self.finalized {
            self.store.finalize_claim(
                &self.key,
                self.claim_token,
                IdemDeliveryState::Indeterminate,
                true,
                Value::Null,
            );
        }
    }
}

pub(crate) enum IdemClaimOutcome<'a> {
    Claimed(IdemClaimGuard<'a>),
    ReplaySuccess(Value),
    Conflict,
    BusyInFlight,
    IndeterminateDirty { dirty: bool },
}

impl McpIdemStore {
    /// Atomically claims `key` for in-flight execution or returns the cached / conflict outcome (`docs/11` §8.2):
    /// - `InFlight` + same `args_digest` -> `BusyInFlight` (`BUSY`, `retryable: true, dirty: false`)
    /// - Any entry + different `args_digest` -> `Conflict` (`IDEM_CONFLICT`, `dirty: false`)
    /// - `Completed(Acked | Delivered)` -> `ReplaySuccess`
    /// - `Completed(Indeterminate)` -> `IndeterminateDirty`
    /// - Fresh or `Completed(NotDelivered)` -> transitions atomically to `InFlight` wrapped in `IdemClaimGuard`
    pub(crate) fn claim(
        &self,
        key: &str,
        args_digest: [u8; 32],
        now_ms: u64,
    ) -> IdemClaimOutcome<'_> {
        let claim_token = self.next_claim_token.fetch_add(1, Ordering::Relaxed) + 1;
        let mut q = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        q.retain(|(_, rec)| {
            matches!(rec.phase, IdemEntryPhase::InFlight { .. })
                || now_ms.saturating_sub(rec.recorded_at_ms) <= IDEM_TTL_MS
        });

        if let Some((_, existing)) = q.iter_mut().find(|(k, _)| k == key) {
            if existing.args_digest != args_digest {
                return IdemClaimOutcome::Conflict;
            }
            return match &existing.phase {
                IdemEntryPhase::InFlight { .. } => IdemClaimOutcome::BusyInFlight,
                IdemEntryPhase::Completed {
                    state: IdemDeliveryState::Acked | IdemDeliveryState::Delivered,
                    cached_payload,
                    ..
                } => IdemClaimOutcome::ReplaySuccess(cached_payload.clone()),
                IdemEntryPhase::Completed {
                    state: IdemDeliveryState::Indeterminate,
                    dirty,
                    ..
                } => IdemClaimOutcome::IndeterminateDirty { dirty: *dirty },
                IdemEntryPhase::Completed {
                    state: IdemDeliveryState::NotDelivered,
                    ..
                } => {
                    existing.phase = IdemEntryPhase::InFlight { claim_token };
                    existing.recorded_at_ms = now_ms;
                    IdemClaimOutcome::Claimed(IdemClaimGuard {
                        store: self,
                        key: key.to_owned(),
                        claim_token,
                        finalized: false,
                    })
                }
            };
        }

        if q.len() >= MAX_IDEM_ENTRIES {
            if let Some(idx) = q
                .iter()
                .position(|(_, e)| matches!(e.phase, IdemEntryPhase::Completed { .. }))
            {
                q.remove(idx);
            } else {
                q.pop_front();
            }
        }
        q.push_back((
            key.to_owned(),
            IdemEntry {
                args_digest,
                phase: IdemEntryPhase::InFlight { claim_token },
                recorded_at_ms: now_ms,
            },
        ));
        IdemClaimOutcome::Claimed(IdemClaimGuard {
            store: self,
            key: key.to_owned(),
            claim_token,
            finalized: false,
        })
    }

    fn finalize_claim(
        &self,
        key: &str,
        claim_token: u64,
        state: IdemDeliveryState,
        dirty: bool,
        payload: Value,
    ) {
        let Ok(mut q) = self.entries.lock() else {
            return;
        };
        let now_ms = now_epoch_ms();
        if let Some((_, existing)) = q.iter_mut().find(|(k, rec)| {
            k == key
                && matches!(
                    rec.phase,
                    IdemEntryPhase::InFlight { claim_token: tok } if tok == claim_token
                )
        }) {
            existing.phase = IdemEntryPhase::Completed {
                state,
                dirty,
                cached_payload: payload,
            };
            existing.recorded_at_ms = now_ms;
        }
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut q) = self.entries.lock() {
            q.clear();
        }
    }
}

#[derive(Debug, Clone)]
pub struct SnapshotMeta {
    pub token: String,
    pub host_id: String,
    pub target_id: String,
    pub epoch: u64,
    pub snapshot_w: u32,
    pub snapshot_h: u32,
    pub crop_x: u32,
    pub crop_y: u32,
    pub crop_w: u32,
    pub crop_h: u32,
    pub monitor_w: u32,
    pub monitor_h: u32,
    pub frame_seq: u32,
    pub refresh_hz: u32,
    pub dhash64: Option<u64>,
    pub origin_dhash64: Option<u64>,
    pub captured_at_ms: u64,
    pub first_issued_at: Instant,
    pub issued_at: Instant,
}

pub type SnapshotTokenMeta = SnapshotMeta;

impl SnapshotMeta {
    pub fn is_cropped(&self) -> bool {
        self.crop_x > 0
            || self.crop_y > 0
            || self.crop_w < self.monitor_w
            || self.crop_h < self.monitor_h
    }

    pub fn age_ms(&self, now_ms: u64) -> u64 {
        (self.issued_at.elapsed().as_millis() as u64)
            .max(now_ms.saturating_sub(self.captured_at_ms))
    }

    pub fn is_hard_expired(&self, now_ms: u64) -> bool {
        self.first_issued_at.elapsed() > Duration::from_millis(SNAPSHOT_ELASTIC_MAX_TTL_MS)
            || self.age_ms(now_ms) > SNAPSHOT_ELASTIC_MAX_TTL_MS
    }
}

#[derive(Default)]
pub struct McpSnapshotStore {
    items: Mutex<VecDeque<SnapshotMeta>>,
}

impl McpSnapshotStore {
    pub fn insert(&self, meta: SnapshotMeta) {
        if let Ok(mut q) = self.items.lock() {
            let now = now_epoch_ms();
            q.retain(|m| !m.is_hard_expired(now) && m.token != meta.token);
            if q.len() >= MAX_CACHED_SNAPSHOTS {
                q.pop_front();
            }
            q.push_back(meta);
        }
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut q) = self.items.lock() {
            q.clear();
        }
    }

    /// Looks up `token` strictly scoped by `(host_id, target_id, epoch)`.
    pub fn get_by_token(
        &self,
        token: &str,
        expected_host_id: &str,
        expected_target_id: &str,
        expected_epoch: u64,
    ) -> Option<SnapshotMeta> {
        let now = now_epoch_ms();
        let trimmed = token.trim();
        self.items.lock().ok().and_then(|mut q| {
            q.retain(|m| !m.is_hard_expired(now));
            q.iter()
                .find(|m| {
                    m.token == trimmed
                        && m.host_id == expected_host_id
                        && m.target_id == expected_target_id
                        && m.epoch == expected_epoch
                })
                .cloned()
        })
    }

    /// Renews an existing token's `issued_at` & `captured_at_ms` in-place after perceptual `dhash64` verification,
    /// keeping `first_issued_at` (hard 300s ceiling) and `origin_dhash64` (anti-drift anchor) strictly immutable.
    pub fn renew_in_place(
        &self,
        token: &str,
        expected_host_id: &str,
        expected_target_id: &str,
        expected_epoch: u64,
        refreshed_dhash64: Option<u64>,
    ) -> Option<SnapshotMeta> {
        let trimmed = token.trim();
        let mut q = self.items.lock().ok()?;
        let found = q.iter_mut().find(|m| {
            m.token == trimmed
                && m.host_id == expected_host_id
                && m.target_id == expected_target_id
                && m.epoch == expected_epoch
        })?;
        if found.first_issued_at.elapsed() > Duration::from_millis(SNAPSHOT_ELASTIC_MAX_TTL_MS) {
            return None;
        }
        found.issued_at = Instant::now();
        found.captured_at_ms = now_epoch_ms();
        if let Some(dh) = refreshed_dhash64 {
            found.dhash64 = Some(dh);
        }
        Some(found.clone())
    }

    pub fn validate(
        &self,
        token: &str,
        expected_host_id: &str,
        expected_target_id: &str,
        current_epoch: u64,
        now_ms: u64,
        live_frame_age_and_p95: Option<(u64, u64)>,
    ) -> Result<SnapshotMeta, McpStructuredError> {
        let (meta, needs_renewal) = self.lookup_for_elastic_validation(
            token,
            expected_host_id,
            expected_target_id,
            current_epoch,
            now_ms,
            live_frame_age_and_p95,
        )?;
        if needs_renewal {
            return Err(McpStructuredError::new(
                "SNAPSHOT_TOKEN_EXPIRED",
                "snapshot_token exceeded 30s fast TTL; call kuku_screen_capture for a fresh view",
                false,
                false,
            ));
        }
        Ok(meta)
    }

    /// Returns `Ok((meta, needs_elastic_dhash_renewal))`:
    /// - `0..=30_000ms` (with `first_issued_at <= 300s`): `Ok((meta, false))` (0ms cost)
    /// - `30_001..=300_000ms` with `origin_dhash64.is_some()` and `first_issued_at <= 300s`: `Ok((meta, true))`
    /// - `> 300_000ms` (or `first_issued_at > 300s`, or `> 30_000ms` without `dhash64`): `Err(SNAPSHOT_TOKEN_EXPIRED / SNAPSHOT_TOKEN_UNKNOWN)`
    pub fn lookup_for_elastic_validation(
        &self,
        token: &str,
        expected_host_id: &str,
        expected_target_id: &str,
        current_epoch: u64,
        now_ms: u64,
        live_frame_age_and_p95: Option<(u64, u64)>,
    ) -> Result<(SnapshotMeta, bool), McpStructuredError> {
        let trimmed = token.trim();
        let mut q = self.items.lock().map_err(|_| {
            McpStructuredError::new("INTERNAL_ERROR", "snapshot lock poisoned", false, false)
        })?;
        let hard_expired_match = q.iter().any(|m| {
            m.token == trimmed
                && m.first_issued_at.elapsed() > Duration::from_millis(SNAPSHOT_ELASTIC_MAX_TTL_MS)
        });
        q.retain(|m| !m.is_hard_expired(now_ms));
        if hard_expired_match {
            return Err(McpStructuredError::new(
                "SNAPSHOT_TOKEN_EXPIRED",
                "snapshot_token exceeded 300s hard lifetime ceiling; call kuku_screen_capture for a fresh view",
                false,
                false,
            ));
        }
        let Some(found) = q.iter().find(|m| m.token == trimmed).cloned() else {
            return Err(McpStructuredError::new(
                "SNAPSHOT_TOKEN_UNKNOWN",
                "snapshot_token is unknown or expired (> 300s); call kuku_screen_capture first",
                false,
                false,
            ));
        };
        drop(q);
        if found.host_id != expected_host_id || found.target_id != expected_target_id {
            return Err(McpStructuredError::new(
                "SNAPSHOT_TARGET_MISMATCH",
                "snapshot_token belongs to a different host_id or target_id",
                false,
                false,
            ));
        }
        if found.epoch != current_epoch {
            return Err(McpStructuredError::new(
                "SNAPSHOT_EPOCH_CHANGED",
                "display resolution or session epoch changed since snapshot was captured; re-capture screen",
                false,
                false,
            ));
        }
        if let Some((live_age_ms, p95_ms)) = live_frame_age_and_p95 {
            let stale_limit_ms = (p95_ms.saturating_mul(3)).clamp(1_000, 5_000);
            if live_age_ms > stale_limit_ms {
                return Err(McpStructuredError::new(
                    "FRAME_STALE",
                    format!(
                        "live stream frame age {live_age_ms}ms exceeds adaptive freshness threshold {stale_limit_ms}ms; re-capture first"
                    ),
                    true,
                    false,
                ));
            }
        }
        let age_ms = found.age_ms(now_ms);
        if age_ms <= SNAPSHOT_FAST_TTL_MS {
            return Ok((found, false));
        }
        if found.origin_dhash64.or(found.dhash64).is_some()
            && age_ms <= SNAPSHOT_ELASTIC_MAX_TTL_MS
        {
            return Ok((found, true));
        }
        Err(McpStructuredError::new(
            "SNAPSHOT_TOKEN_EXPIRED",
            "snapshot_token exceeded TTL and cannot be perceptually renewed; call kuku_screen_capture for a fresh view",
            false,
            false,
        ))
    }
}

/// Single authoritative 5-step coordinate back-projection chain (`docs/11` §8.3.1):
/// `snapshot px -> crop rect px -> monitor source px -> monitor clamp -> KRP 0..65535 norm`.
pub fn project_snapshot_coord_to_remote_norm(
    meta: &SnapshotMeta,
    x: f64,
    y: f64,
) -> Result<(i32, i32, u32, u32), McpStructuredError> {
    if !x.is_finite()
        || !y.is_finite()
        || x < 0.0
        || y < 0.0
        || x >= meta.snapshot_w.max(1) as f64
        || y >= meta.snapshot_h.max(1) as f64
    {
        let msg = if meta.is_cropped() {
            format!(
                "coordinate ({x}, {y}) falls outside cropped snapshot bounds {}x{} (crop_rect={},{} {}x{} on {}x{} monitor); pass coordinates relative to the cropped image or set coord_space='monitor' to address full-monitor coordinates",
                meta.snapshot_w,
                meta.snapshot_h,
                meta.crop_x,
                meta.crop_y,
                meta.crop_w,
                meta.crop_h,
                meta.monitor_w,
                meta.monitor_h
            )
        } else {
            format!(
                "coordinate ({x}, {y}) falls outside snapshot bounds {}x{}",
                meta.snapshot_w, meta.snapshot_h
            )
        };
        return Err(McpStructuredError::new(
            "COORD_OUT_OF_BOUNDS",
            msg,
            false,
            false,
        ));
    }
    let scale_x = (meta.crop_w.max(1) as f64) / (meta.snapshot_w.max(1) as f64);
    let scale_y = (meta.crop_h.max(1) as f64) / (meta.snapshot_h.max(1) as f64);
    let src_x = (meta.crop_x as f64 + x * scale_x).floor() as i64;
    let src_y = (meta.crop_y as f64 + y * scale_y).floor() as i64;
    let clamped_x = src_x.clamp(0, meta.monitor_w.saturating_sub(1) as i64) as u32;
    let clamped_y = src_y.clamp(0, meta.monitor_h.saturating_sub(1) as i64) as u32;
    let denom_w = meta.monitor_w.saturating_sub(1).max(1) as u64;
    let denom_h = meta.monitor_h.saturating_sub(1).max(1) as u64;
    let norm_x = (((clamped_x as u64) * 65_535 + denom_w / 2) / denom_w).min(65_535) as i32;
    let norm_y = (((clamped_y as u64) * 65_535 + denom_h / 2) / denom_h).min(65_535) as i32;
    Ok((norm_x, norm_y, clamped_x, clamped_y))
}

/// Projects `(x, y)` in either `"snapshot"` space (default, honoring `crop_rect`) or `"monitor"`
/// space (`0..monitor_w × 0..monitor_h` directly, ignoring `crop_rect`).
pub fn project_coord_with_space(
    meta: &SnapshotMeta,
    x: f64,
    y: f64,
    coord_space: &str,
) -> Result<(i32, i32, u32, u32), McpStructuredError> {
    match coord_space.trim() {
        "" | "snapshot" => project_snapshot_coord_to_remote_norm(meta, x, y),
        "monitor" => {
            if !x.is_finite()
                || !y.is_finite()
                || x < 0.0
                || y < 0.0
                || x >= meta.monitor_w.max(1) as f64
                || y >= meta.monitor_h.max(1) as f64
            {
                return Err(McpStructuredError::new(
                    "COORD_OUT_OF_BOUNDS",
                    format!(
                        "coordinate ({x}, {y}) falls outside monitor bounds {}x{} (coord_space='monitor')",
                        meta.monitor_w, meta.monitor_h
                    ),
                    false,
                    false,
                ));
            }
            let clamped_x = (x.floor() as i64)
                .clamp(0, meta.monitor_w.saturating_sub(1) as i64) as u32;
            let clamped_y = (y.floor() as i64)
                .clamp(0, meta.monitor_h.saturating_sub(1) as i64) as u32;
            let denom_w = meta.monitor_w.saturating_sub(1).max(1) as u64;
            let denom_h = meta.monitor_h.saturating_sub(1).max(1) as u64;
            let norm_x =
                (((clamped_x as u64) * 65_535 + denom_w / 2) / denom_w).min(65_535) as i32;
            let norm_y =
                (((clamped_y as u64) * 65_535 + denom_h / 2) / denom_h).min(65_535) as i32;
            Ok((norm_x, norm_y, clamped_x, clamped_y))
        }
        other => Err(McpStructuredError::new(
            "INVALID_ARGUMENT",
            format!("coord_space must be 'snapshot' or 'monitor', got '{other}'"),
            false,
            false,
        )),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpStructuredError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub dirty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl McpStructuredError {
    pub fn new(code: &str, message: impl Into<String>, retryable: bool, dirty: bool) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            retryable,
            dirty,
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn from_backend_err(raw: &str, dirty: bool) -> Self {
        let trimmed = raw.trim();
        let upper = trimmed.to_ascii_uppercase();
        let lower = trimmed.to_ascii_lowercase();

        if upper.starts_with("AUTH_HOST_KEY_MISMATCH") || upper.starts_with("HOST_IDENTITY_MISMATCH") {
            return Self::new("HOST_IDENTITY_MISMATCH", trimmed, false, false);
        }

        // Pre-execution policy, capability, argument, and bounds rejections NEVER mutate remote state (`dirty = false`!)
        for known in [
            "INVALID_ARGUMENT",
            "MCP_SCOPE_DENIED",
            "CAPABILITY_UNSUPPORTED",
            "AGENT_SHIELD_PAUSED",
            "PATH_TRAVERSAL_FORBIDDEN",
            "FILESYSTEM_SCOPE_DENIED",
            "HOST_SCREEN_LOCKED",
            "COORD_OUT_OF_BOUNDS",
            "SESSION_TERMINAL_LIMIT",
            "SESSION_LIMIT",
            "FILE_NOT_FOUND",
            "E2EE_REQUIRED",
        ] {
            if upper.starts_with(known) {
                return Self::new(known, trimmed, false, false);
            }
        }
        if upper.starts_with("PERM_") || upper.starts_with("MODE_") || upper.starts_with("PLATFORM_") {
            let prefix_end = upper
                .find(|c: char| !(c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()))
                .unwrap_or(upper.len());
            let code = &upper[..prefix_end];
            if !code.is_empty() {
                return Self::new(code, trimmed, false, false);
            }
        }
        if lower.starts_with("unsupported ") || lower.contains(": unsupported ") {
            return Self::new("INVALID_ARGUMENT", trimmed, false, false);
        }

        // Strict auth matching: only explicit prefixes or exact KRP handshake rejection strings
        // (NEVER raw `.contains("pin")` or `.contains("auth")` which misclassified `/var/log/auth.log` / `spinning.log`!).
        if upper.starts_with("AUTH_FAILED") {
            return Self::new("AUTH_FAILED", trimmed, false, false);
        }
        if upper.starts_with("CREDENTIAL_REQUIRED")
            || upper.starts_with("AUTH_REQUIRED")
            || upper.starts_with("PIN_OR_TOKEN_REQUIRED")
            || upper.starts_with("UNAUTHORIZED:")
            || upper == "UNAUTHORIZED"
            || upper.starts_with("UNAUTHORIZED OR INVALID SECURITY PIN")
            || trimmed.starts_with("安全码或连接密码")
            || trimmed.starts_with("请输入安全码或连接密码")
            || trimmed.starts_with("被控端未设置安全码或连接密码")
        {
            return Self::new("CREDENTIAL_REQUIRED", trimmed, false, false);
        }

        if lower == "disconnected"
            || lower == "remote connection closed"
            || lower.starts_with("connection closed")
            || lower.starts_with("websocket closed")
            || lower.contains("connection reset")
            || lower.contains("broken pipe")
        {
            return Self::new("SESSION_LOST", trimmed, true, dirty);
        }
        Self::new("EXECUTION_FAILED", trimmed, false, dirty)
    }

    pub fn to_mcp_tool_result(&self) -> Value {
        let mut err_obj = json!({
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
            "dirty": self.dirty,
        });
        if let Some(ref det) = self.details
            && let Some(map) = err_obj.as_object_mut()
        {
            map.insert("details".to_owned(), det.clone());
        }
        let mut payload = json!({
            "ok": false,
            "error": err_obj,
        });
        if let Some(ref det) = self.details
            && let (Some(p_map), Some(d_map)) = (payload.as_object_mut(), det.as_object())
        {
            if let Some(dym) = d_map.get("did_you_mean") {
                p_map.insert("did_you_mean".to_owned(), dym.clone());
            }
            if let Some(stok) = d_map.get("snapshot_token") {
                p_map.insert("snapshot_token".to_owned(), stok.clone());
            }
        }
        json!({
            "isError": true,
            "content": [{
                "type": "text",
                "text": serde_json::to_string_pretty(&payload).unwrap_or_else(|_| self.message.clone()),
            }],
            "structuredContent": payload,
        })
    }
}

/// Host environment adapter implemented by `kuku-remote/src-tauri`, HarmonyOS, official `kuku` CLI, or unit-test harnesses.
pub trait McpBackendHost: Send + Sync + 'static {
    fn data_dir(&self) -> PathBuf;
    fn refresh_known_devices(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
    fn list_known_devices(&self) -> Vec<Value>;
    fn get_connected_client(&self, host_id: &str) -> Option<Arc<KrpRemoteClient>>;
    fn list_connected_clients(&self) -> Vec<Arc<KrpRemoteClient>>;
    fn open_trusted_ui_panel(&self, panel: &str, host_id: Option<&str>) -> Result<String, String>;
    fn connect_authorized_device(
        &self,
        host_id_or_addr: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Arc<KrpRemoteClient>, McpStructuredError>> + Send + '_>>;
    fn disconnect_device(&self, host_id: &str) -> Result<(), String>;
}

struct AttachedMcpTerm {
    term_num: u16,
    read_cursor_chars: usize,
    raw_accum: Vec<u8>,
    vt: VtScreenBuffer,
}

struct InFlightGuard<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

fn is_global_pause_host_id(host_id: &str) -> bool {
    let trimmed = host_id.trim();
    trimmed.is_empty() || trimmed == "__global__" || trimmed == "*"
}

pub struct McpAdapterEngine {
    host: Arc<dyn McpBackendHost>,
    triads: RwLock<HashMap<String, McpSessionTriad>>,
    mode_leases: Mutex<HashMap<String, McpModeLease>>,
    bound_hosts: RwLock<HashSet<String>>,
    last_active_host_id: Mutex<Option<String>>,
    last_target_geometry: Mutex<HashMap<(String, String), (u32, u32)>>,
    last_framebuffer_geometry: Mutex<HashMap<(String, String), (u32, u32)>>,
    allow_agent_operate: AtomicBool,
    global_human_paused: AtomicBool,
    snapshots: McpSnapshotStore,
    idem: McpIdemStore,
    attached_terms: Mutex<HashMap<(String, String), AttachedMcpTerm>>,
    in_flight: AtomicUsize,
    next_snap_seq: AtomicU64,
}

impl McpAdapterEngine {
    pub fn new(host: Arc<dyn McpBackendHost>) -> Arc<Self> {
        let persisted_policy = crate::vault::load_mcp_local_policy(&host.data_dir());
        let mut initial_triads = HashMap::new();
        if persisted_policy.global_paused {
            initial_triads.insert(
                "__global__".to_owned(),
                McpSessionTriad {
                    mode: McpControlMode::View,
                    paused: true,
                    holder: McpControlHolder::Human,
                    epoch: 1,
                    mode_lease_remaining_ms: None,
                    fallback_mode: None,
                },
            );
        }
        Arc::new(Self {
            host,
            triads: RwLock::new(initial_triads),
            mode_leases: Mutex::new(HashMap::new()),
            bound_hosts: RwLock::new(HashSet::new()),
            last_active_host_id: Mutex::new(None),
            last_target_geometry: Mutex::new(HashMap::new()),
            last_framebuffer_geometry: Mutex::new(HashMap::new()),
            allow_agent_operate: AtomicBool::new(persisted_policy.allow_agent_operate),
            global_human_paused: AtomicBool::new(persisted_policy.global_paused),
            snapshots: McpSnapshotStore::default(),
            idem: McpIdemStore::default(),
            attached_terms: Mutex::new(HashMap::new()),
            in_flight: AtomicUsize::new(0),
            next_snap_seq: AtomicU64::new(1),
        })
    }

    /// Returns `true` when MCP holds an active bound session, non-view mode, or attached PTY on `host_id`
    /// (used by GUI standalone stage window close guard so closing video windows never kills MCP sessions).
    pub fn has_active_bound_session(&self, host_id: &str) -> bool {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self
            .bound_hosts
            .read()
            .ok()
            .is_some_and(|set| set.contains(trimmed))
        {
            return true;
        }
        let per_host_active = self
            .triads
            .read()
            .ok()
            .and_then(|m| m.get(trimmed).cloned())
            .is_some_and(|t| t.mode != McpControlMode::View || t.paused);
        if per_host_active {
            return true;
        }
        self.attached_terms
            .lock()
            .ok()
            .is_some_and(|m| m.keys().any(|(hid, _)| hid == trimmed))
    }

    fn mark_host_bound(&self, host_id: &str) {
        if let Ok(mut set) = self.bound_hosts.write() {
            set.insert(host_id.to_owned());
        }
        if let Ok(mut last) = self.last_active_host_id.lock() {
            *last = Some(host_id.to_owned());
        }
    }

    pub fn unmark_host_bound(&self, host_id: &str) {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut set) = self.bound_hosts.write() {
            set.remove(trimmed);
        }
        if let Ok(mut last) = self.last_active_host_id.lock()
            && last.as_deref() == Some(trimmed)
        {
            *last = None;
        }
        if let Ok(mut leases) = self.mode_leases.lock() {
            leases.remove(trimmed);
        }
        if let Ok(mut map) = self.triads.write() {
            let entry = map.entry(trimmed.to_owned()).or_default();
            entry.mode = McpControlMode::View;
            entry.mode_lease_remaining_ms = None;
            entry.fallback_mode = None;
            entry.holder = if entry.paused {
                McpControlHolder::Human
            } else {
                McpControlHolder::None
            };
            entry.epoch = entry.epoch.saturating_add(1);
        }
        if let Ok(mut terms) = self.attached_terms.lock() {
            terms.retain(|(hid, _), _| hid != trimmed);
        }
    }

    /// Wipes all bound MCP sessions, control leases, attached PTY cursors, snapshots, and idempotency records
    /// (called on account sign-out / temporary session expiry).
    pub fn reset_all_sessions(&self) {
        if let Ok(mut set) = self.bound_hosts.write() {
            set.clear();
        }
        if let Ok(mut last) = self.last_active_host_id.lock() {
            *last = None;
        }
        if let Ok(mut leases) = self.mode_leases.lock() {
            leases.clear();
        }
        if let Ok(mut terms) = self.attached_terms.lock() {
            terms.clear();
        }
        if let Ok(mut geom) = self.last_target_geometry.lock() {
            geom.clear();
        }
        if let Ok(mut fb) = self.last_framebuffer_geometry.lock() {
            fb.clear();
        }
        self.snapshots.clear();
        self.idem.clear();
        let global_paused = self.global_human_paused.load(Ordering::SeqCst);
        if let Ok(mut map) = self.triads.write() {
            for (k, entry) in map.iter_mut() {
                entry.mode = McpControlMode::View;
                entry.mode_lease_remaining_ms = None;
                entry.fallback_mode = None;
                entry.epoch = entry.epoch.saturating_add(1);
                if k == "__global__" && global_paused {
                    entry.paused = true;
                    entry.holder = McpControlHolder::Human;
                } else {
                    entry.paused = false;
                    entry.holder = McpControlHolder::None;
                }
            }
            map.retain(|k, _| k == "__global__" && global_paused);
        }
    }

    fn persist_local_policy(&self) {
        let data_dir = self.host.data_dir();
        if data_dir.as_os_str().is_empty() {
            return;
        }
        let allow_op = self.allow_agent_operate.load(Ordering::SeqCst);
        let global_paused = self.global_human_paused.load(Ordering::SeqCst);
        crate::vault::with_migrate_lock(&data_dir, || {
            let mut pol = crate::vault::load_mcp_local_policy(&data_dir);
            pol.allow_agent_operate = allow_op;
            pol.global_paused = global_paused;
            let _ = crate::vault::save_mcp_local_policy(&data_dir, &pol);
        });
    }

    /// Evaluates the host's live `McpSessionTriad`, automatically downgrading expired sliding `ttl_ms`
    /// leases to `fallback_mode` and optionally refreshing the sliding lease deadline on active calls.
    fn effective_triad_and_lease(
        &self,
        host_id: &str,
        refresh_sliding: bool,
    ) -> (McpSessionTriad, Option<u64>) {
        let global_paused = self.global_human_paused.load(Ordering::SeqCst);
        let mut expired_fallback: Option<McpControlMode> = None;
        let mut remaining_opt: Option<u64> = None;
        let mut active_fallback_opt: Option<McpControlMode> = None;

        if let Ok(mut leases) = self.mode_leases.lock()
            && let Some(lease) = leases.get_mut(host_id)
        {
            let now = Instant::now();
            if now >= lease.deadline {
                expired_fallback = Some(lease.fallback_mode);
                leases.remove(host_id);
            } else {
                if refresh_sliding {
                    lease.deadline = now + Duration::from_millis(lease.ttl_ms);
                }
                let rem = lease
                    .deadline
                    .saturating_duration_since(now)
                    .as_millis() as u64;
                remaining_opt = Some(rem);
                active_fallback_opt = Some(lease.fallback_mode);
            }
        }

        if let Some(fb_mode) = expired_fallback
            && let Ok(mut map) = self.triads.write()
        {
            let entry = map.entry(host_id.to_owned()).or_default();
            entry.mode = fb_mode;
            entry.mode_lease_remaining_ms = None;
            entry.fallback_mode = None;
            if !entry.paused && !global_paused {
                entry.holder = if fb_mode == McpControlMode::View {
                    McpControlHolder::None
                } else {
                    McpControlHolder::Agent
                };
            }
        }

        let mut triad = self
            .triads
            .read()
            .ok()
            .and_then(|m| m.get(host_id).cloned())
            .unwrap_or_default();
        triad.mode_lease_remaining_ms = remaining_opt;
        triad.fallback_mode = active_fallback_opt;
        if global_paused || triad.paused {
            triad.paused = true;
            triad.holder = McpControlHolder::Human;
        }
        (triad, remaining_opt)
    }

    /// Applies an explicit `mode` + optional sliding `ttl_ms` + `fallback_mode` (`"view" | "background"`, default `"view"`).
    fn apply_control_mode_and_lease(
        &self,
        host_id: &str,
        next_mode: McpControlMode,
        ttl_ms_opt: Option<u64>,
        fallback_mode_opt: Option<McpControlMode>,
    ) -> Result<McpSessionTriad, McpStructuredError> {
        if self.global_human_paused.load(Ordering::SeqCst) {
            return Err(McpStructuredError::new(
                "PAUSED_BY_HUMAN",
                "all MCP sessions are globally paused by human user; wait for human resume in KuKu Remote UI",
                false,
                false,
            ));
        }
        if matches!(next_mode, McpControlMode::Background | McpControlMode::Operate)
            && !self.ui_allow_agent_operate()
        {
            return Err(McpStructuredError::new(
                "PERM_VIEW_ONLY",
                "human user locked this controller to View-Only mode in KuKu Remote settings; agent cannot self-elevate to background or operate",
                false,
                false,
            ));
        }
        let fallback_mode = fallback_mode_opt.unwrap_or(McpControlMode::View);
        if fallback_mode == McpControlMode::Operate {
            return Err(McpStructuredError::new(
                "INVALID_ARGUMENT",
                "fallback_mode must be 'view' or 'background' (never 'operate')",
                false,
                false,
            ));
        }

        {
            let mut map = self
                .triads
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let entry = map.entry(host_id.to_owned()).or_default();
            if self.global_human_paused.load(Ordering::SeqCst) || entry.paused {
                return Err(McpStructuredError::new(
                    "PAUSED_BY_HUMAN",
                    "session is paused by human user; wait for human resume in KuKu Remote UI",
                    false,
                    false,
                ));
            }
            entry.mode = next_mode;
            entry.holder = if next_mode == McpControlMode::View {
                McpControlHolder::None
            } else {
                McpControlHolder::Agent
            };
        }

        if let Ok(mut leases) = self.mode_leases.lock() {
            if let Some(ttl) = ttl_ms_opt.filter(|&t| t > 0)
                && next_mode != McpControlMode::View
            {
                let clamped_ttl = ttl.clamp(100, 24 * 60 * 60 * 1000);
                leases.insert(
                    host_id.to_owned(),
                    McpModeLease {
                        deadline: Instant::now() + Duration::from_millis(clamped_ttl),
                        ttl_ms: clamped_ttl,
                        fallback_mode,
                    },
                );
            } else {
                leases.remove(host_id);
            }
        }

        Ok(self.effective_triad_and_lease(host_id, false).0)
    }

    /// App-only (`ui_*`) control hook: human pauses or resumes AI operation on `host_id`
    /// (or globally when `host_id` is `""`, `"__global__"`, or `"*"`).
    /// Immediately releases any held pointer/keyboard/touch inputs when `paused == true` (`docs/11` §8.4).
    pub fn ui_set_human_pause(&self, host_id: &str, paused: bool) -> McpSessionTriad {
        if is_global_pause_host_id(host_id) {
            self.global_human_paused.store(paused, Ordering::SeqCst);
            self.persist_local_policy();
            let connected = if paused {
                self.host.list_connected_clients()
            } else {
                Vec::new()
            };
            {
                let mut map = self
                    .triads
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                map.entry("__global__".to_owned()).or_default();
                for (k, entry) in map.iter_mut() {
                    entry.epoch = entry.epoch.saturating_add(1);
                    if k == "__global__" {
                        entry.paused = paused;
                        entry.holder = if paused {
                            McpControlHolder::Human
                        } else {
                            McpControlHolder::None
                        };
                    } else if !paused {
                        entry.paused = false;
                        if entry.holder == McpControlHolder::Human {
                            entry.holder = if entry.mode == McpControlMode::View {
                                McpControlHolder::None
                            } else {
                                McpControlHolder::Agent
                            };
                        }
                    }
                }
                if !paused {
                    map.retain(|k, entry| {
                        k != "__global__"
                            && (entry.paused
                                || entry.mode != McpControlMode::View
                                || entry.holder != McpControlHolder::None)
                    });
                }
            }
            if paused {
                for cli in connected {
                    cli.release_held_inputs_now();
                }
            }
            self.append_audit(
                "ui_set_human_pause",
                Some("__global__"),
                json!({ "paused": paused, "global": true }),
            );
            return self.triad_for("__global__");
        }

        let mut cleared_global = false;
        if !paused && self.global_human_paused.swap(false, Ordering::SeqCst) {
            cleared_global = true;
            self.persist_local_policy();
        }
        {
            let mut map = self
                .triads
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if cleared_global {
                for (k, entry) in map.iter_mut() {
                    entry.epoch = entry.epoch.saturating_add(1);
                    if k == "__global__" || k == host_id {
                        entry.paused = false;
                        if entry.holder == McpControlHolder::Human {
                            entry.holder = if entry.mode == McpControlMode::View {
                                McpControlHolder::None
                            } else {
                                McpControlHolder::Agent
                            };
                        }
                    }
                }
                map.retain(|k, entry| {
                    k != "__global__"
                        && (entry.paused
                            || entry.mode != McpControlMode::View
                            || entry.holder != McpControlHolder::None)
                });
            } else {
                let entry = map.entry(host_id.to_owned()).or_default();
                entry.paused = paused;
                entry.epoch = entry.epoch.saturating_add(1);
                if paused {
                    entry.holder = McpControlHolder::Human;
                } else if entry.holder == McpControlHolder::Human {
                    entry.holder = if entry.mode == McpControlMode::View {
                        McpControlHolder::None
                    } else {
                        McpControlHolder::Agent
                    };
                }
            }
        }
        if paused
            && let Some(cli) = self.host.get_connected_client(host_id)
        {
            cli.release_held_inputs_now();
        }
        self.append_audit("ui_set_human_pause", Some(host_id), json!({ "paused": paused }));
        self.triad_for(host_id)
    }

    /// App-only (`ui_*`) policy hook: locks or unlocks whether MCP agents may enter `background` / `operate` mode.
    pub fn ui_set_allow_agent_operate(&self, allow: bool) {
        self.allow_agent_operate.store(allow, Ordering::SeqCst);
        self.persist_local_policy();
        if !allow {
            if let Ok(mut leases) = self.mode_leases.lock() {
                leases.clear();
            }
            if let Ok(mut map) = self.triads.write() {
                for entry in map.values_mut() {
                    if matches!(entry.mode, McpControlMode::Operate | McpControlMode::Background) {
                        entry.mode = McpControlMode::View;
                        entry.mode_lease_remaining_ms = None;
                        entry.fallback_mode = None;
                        if entry.holder == McpControlHolder::Agent {
                            entry.holder = McpControlHolder::None;
                        }
                        entry.epoch = entry.epoch.saturating_add(1);
                    }
                }
            }
            for cli in self.host.list_connected_clients() {
                cli.release_held_inputs_now();
            }
        }
        self.append_audit("ui_set_allow_agent_operate", None, json!({ "allow": allow }));
    }

    pub fn ui_allow_agent_operate(&self) -> bool {
        self.allow_agent_operate.load(Ordering::SeqCst)
    }

    pub fn ui_global_human_paused(&self) -> bool {
        self.global_human_paused.load(Ordering::SeqCst)
    }

    /// Returns all active/paused host control states for the Human-in-the-Loop UI banner.
    pub fn ui_list_control_states(&self) -> Vec<Value> {
        let global_paused = self.global_human_paused.load(Ordering::SeqCst);
        let mut seen = HashSet::new();
        let mut host_ids: Vec<String> = Vec::new();
        if global_paused && seen.insert("__global__".to_owned()) {
            host_ids.push("__global__".to_owned());
        }
        if let Ok(map) = self.triads.read() {
            for k in map.keys() {
                if seen.insert(k.clone()) {
                    host_ids.push(k.clone());
                }
            }
        }
        let mut out = Vec::new();
        for hid in host_ids {
            let (t, rem_ms) = self.effective_triad_and_lease(&hid, false);
            let show_entry = if hid == "__global__" {
                t.paused
            } else if global_paused {
                // Avoid stacking redundant per-host paused banners for idle View-mode hosts
                // while a global pause banner is already displayed.
                t.mode != McpControlMode::View
            } else {
                t.paused || t.mode != McpControlMode::View || t.holder != McpControlHolder::None
            };
            if show_entry {
                out.push(json!({
                    "host_id": hid,
                    "mode": t.mode,
                    "mode_lease_remaining_ms": rem_ms,
                    "paused": t.paused,
                    "holder": t.holder,
                    "epoch": t.epoch,
                }));
            }
        }
        out
    }

    pub fn ui_bump_epoch(&self, host_id: &str) {
        if let Ok(mut map) = self.triads.write() {
            let entry = map.entry(host_id.to_owned()).or_default();
            entry.epoch = entry.epoch.saturating_add(1);
        }
    }

    pub fn triad_for(&self, host_id: &str) -> McpSessionTriad {
        self.effective_triad_and_lease(host_id, false).0
    }

    fn check_operate_triad(triad: McpSessionTriad) -> Result<McpSessionTriad, McpStructuredError> {
        if triad.paused {
            return Err(McpStructuredError::new(
                "PAUSED_BY_HUMAN",
                "human user paused AI operation on this host; wait for human resume in KuKu Remote UI",
                false,
                false,
            ));
        }
        match triad.mode {
            McpControlMode::Operate => Ok(triad),
            McpControlMode::Background => Err(McpStructuredError::new(
                "MODE_BACKGROUND_NO_GUI",
                "session is in 'background' mode to avoid disturbing the human user's mouse, keyboard, clipboard, or screen; call kuku_set_mode(mode='operate') if GUI control is intended",
                false,
                false,
            )),
            McpControlMode::View => Err(McpStructuredError::new(
                "MODE_VIEW_ONLY",
                "session is currently in 'view' mode; call kuku_set_mode with mode='operate' first",
                false,
                false,
            )),
        }
    }

    /// Enforces `"operate"` mode for GUI/clipboard/power tools (`MODE_BACKGROUND_NO_GUI` when in `"background"`,
    /// `MODE_VIEW_ONLY` when in `"view"`).
    fn require_operate_mode(&self, host_id: &str) -> Result<McpSessionTriad, McpStructuredError> {
        let (triad, _) = self.effective_triad_and_lease(host_id, true);
        Self::check_operate_triad(triad)
    }

    /// Re-verifies `"operate"` mode on intermediate drag/sequence ticks without re-sliding an expiring `ttl_ms` lease.
    fn require_operate_mode_active_step(
        &self,
        host_id: &str,
    ) -> Result<McpSessionTriad, McpStructuredError> {
        let (triad, _) = self.effective_triad_and_lease(host_id, false);
        Self::check_operate_triad(triad)
    }

    /// Enforces `"background"` OR `"operate"` mode for non-disruptive terminal, exec, FS write/download, and TCP tunnel tools.
    fn require_background_or_operate_mode(
        &self,
        host_id: &str,
    ) -> Result<McpSessionTriad, McpStructuredError> {
        let (triad, _) = self.effective_triad_and_lease(host_id, true);
        if triad.paused {
            return Err(McpStructuredError::new(
                "PAUSED_BY_HUMAN",
                "human user paused AI operation on this host; wait for human resume in KuKu Remote UI",
                false,
                false,
            ));
        }
        if matches!(triad.mode, McpControlMode::Background | McpControlMode::Operate) {
            return Ok(triad);
        }
        Err(McpStructuredError::new(
            "MODE_VIEW_ONLY",
            "session is currently in 'view' mode; call kuku_set_mode with mode='background' (or mode='operate') first",
            false,
            false,
        ))
    }

    /// Supports optional per-call `lease_mode?: "background" | "operate"` on `kuku_exec_command` and
    /// `kuku_fs_upload`, temporarily elevating for that single non-paused call if `allow_agent_operate`
    /// permits while leaving the host's resting mode unchanged afterwards.
    fn require_background_or_operate_with_call_lease(
        &self,
        host_id: &str,
        args: &Value,
    ) -> Result<McpSessionTriad, McpStructuredError> {
        if let Some(raw_lease) = args
            .get("lease_mode")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let lease_mode = match raw_lease {
                "background" => McpControlMode::Background,
                "operate" => McpControlMode::Operate,
                other => {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        format!("lease_mode must be 'background' or 'operate', got '{other}'"),
                        false,
                        false,
                    ));
                }
            };
            let triad = self.require_not_paused(host_id)?;
            if !self.ui_allow_agent_operate() {
                return Err(McpStructuredError::new(
                    "PERM_VIEW_ONLY",
                    "human user locked this controller to View-Only mode in KuKu Remote settings; per-call lease_mode cannot elevate",
                    false,
                    false,
                ));
            }
            let mut elevated = triad;
            if elevated.mode == McpControlMode::View {
                elevated.mode = lease_mode;
                elevated.holder = McpControlHolder::Agent;
            }
            return Ok(elevated);
        }
        self.require_background_or_operate_mode(host_id)
    }

    fn require_not_paused(&self, host_id: &str) -> Result<McpSessionTriad, McpStructuredError> {
        let triad = self.triad_for(host_id);
        if triad.paused {
            return Err(McpStructuredError::new(
                "PAUSED_BY_HUMAN",
                "human user paused AI access on this host",
                false,
                false,
            ));
        }
        Ok(triad)
    }

    async fn resolve_client_and_target(
        &self,
        args: &Value,
    ) -> Result<(Arc<KrpRemoteClient>, RemoteTargetSummary), McpStructuredError> {
        let host_id_opt = args
            .get("host_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let client = if let Some(hid) = host_id_opt {
            match self.host.get_connected_client(hid) {
                Some(c) if c.is_connected() => c,
                _ => match self.host.connect_authorized_device(hid).await {
                    Ok(reconnected) if reconnected.is_connected() => {
                        self.ui_bump_epoch(&reconnected.host_id);
                        reconnected
                    }
                    _ => {
                        return Err(McpStructuredError::new(
                            "HOST_NOT_CONNECTED",
                            format!("host '{hid}' is not connected; call kuku_connect first"),
                            false,
                            false,
                        ));
                    }
                },
            }
        } else {
            let mut all = self.host.list_connected_clients();
            all.retain(|c| c.is_connected());
            if all.len() == 1 {
                all.remove(0)
            } else if all.is_empty() {
                let last_hid = self
                    .last_active_host_id
                    .lock()
                    .ok()
                    .and_then(|g| g.clone());
                if let Some(ref hid) = last_hid
                    && let Ok(reconnected) = self.host.connect_authorized_device(hid).await
                    && reconnected.is_connected()
                {
                    self.ui_bump_epoch(&reconnected.host_id);
                    reconnected
                } else {
                    return Err(McpStructuredError::new(
                        "HOST_NOT_CONNECTED",
                        "no remote host is currently connected; call kuku_list_devices and kuku_connect",
                        false,
                        false,
                    ));
                }
            } else {
                // Multiple connected hosts: keep strict AMBIGUOUS_HOST safety!
                return Err(McpStructuredError::new(
                    "AMBIGUOUS_HOST",
                    "multiple hosts are connected; specify 'host_id' explicitly",
                    false,
                    false,
                ));
            }
        };

        if !client.is_connected() {
            if let Ok(reconnected) = self.host.connect_authorized_device(&client.host_id).await
                && reconnected.is_connected()
            {
                self.ui_bump_epoch(&reconnected.host_id);
                return self.finish_resolving_target(reconnected, args);
            }
            return Err(McpStructuredError::new(
                "SESSION_LOST",
                format!("connection to host '{}' was lost", client.host_id),
                true,
                false,
            ));
        }

        self.finish_resolving_target(client, args)
    }

    fn finish_resolving_target(
        &self,
        client: Arc<KrpRemoteClient>,
        args: &Value,
    ) -> Result<(Arc<KrpRemoteClient>, RemoteTargetSummary), McpStructuredError> {
        self.mark_host_bound(&client.host_id);
        let targets = client.cached_targets();
        let target_id_opt = args
            .get("target_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let chosen = if let Some(tid) = target_id_opt {
            targets.into_iter().find(|t| t.id == tid).ok_or_else(|| {
                McpStructuredError::new(
                    "TARGET_NOT_FOUND",
                    format!("target '{tid}' not found on host '{}'", client.host_id),
                    false,
                    false,
                )
            })?
        } else {
            targets.into_iter().next().ok_or_else(|| {
                McpStructuredError::new(
                    "TARGET_NOT_FOUND",
                    format!("host '{}' exposed zero targets", client.host_id),
                    false,
                    false,
                )
            })?
        };
        if let Ok(mut geom) = self.last_target_geometry.lock() {
            let key = (client.host_id.clone(), chosen.id.clone());
            if let Some(&prev_res) = geom.get(&key) {
                if prev_res != chosen.resolution {
                    geom.insert(key, chosen.resolution);
                    self.ui_bump_epoch(&client.host_id);
                }
            } else {
                geom.insert(key, chosen.resolution);
            }
        }
        Ok((client, chosen))
    }

    fn write_audit_record(&self, mut line_obj: Value) {
        let dir = self.host.data_dir();
        if dir.as_os_str().is_empty() {
            return;
        }
        line_obj = redact_sensitive_audit_value(&line_obj);
        let Ok(mut line) = serde_json::to_string(&line_obj) else {
            return;
        };
        line.push('\n');
        let _guard = AUDIT_FILE_WRITE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("mcp_audit.jsonl");
        let cur_len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if cur_len.saturating_add(line.len() as u64) > MAX_MCP_AUDIT_LOG_BYTES {
            let rotated = dir.join("mcp_audit.jsonl.1");
            let _ = std::fs::remove_file(&rotated);
            let _ = std::fs::rename(&path, &rotated);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&rotated, std::fs::Permissions::from_mode(0o600));
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            if let Ok(mut f) = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&path)
            {
                let _ = f.write_all(line.as_bytes());
            }
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        #[cfg(not(unix))]
        {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
                let _ = f.write_all(line.as_bytes());
            }
        }
    }

    fn append_audit(&self, tool_or_event: &str, host_id: Option<&str>, summary: Value) {
        let safe_summary_val = redact_sensitive_audit_value(&summary);
        let scrubbed = serde_json::to_string(&safe_summary_val).unwrap_or_default();
        let ts = now_epoch_ms();
        self.write_audit_record(json!({
            "ts": ts,
            "ts_ms": ts,
            "tool": tool_or_event,
            "op": tool_or_event,
            "host_id": host_id,
            "idem_key": Value::Null,
            "ok": true,
            "error_code": Value::Null,
            "delivery_state": IdemDeliveryState::Acked,
            "dirty": false,
            "summary": scrubbed.chars().take(300).collect::<String>(),
        }));
    }

    #[allow(clippy::too_many_arguments)]
    fn append_tool_call_audit(
        &self,
        tool_name: &str,
        host_id: Option<&str>,
        idem_key: Option<&str>,
        ok: bool,
        error_code: Option<&str>,
        delivery_state: IdemDeliveryState,
        dirty: bool,
    ) {
        let ts = now_epoch_ms();
        let summary = if ok {
            format!("ok=true state={delivery_state:?}")
        } else {
            format!(
                "ok=false code={} dirty={dirty}",
                error_code.unwrap_or("EXECUTION_FAILED")
            )
        };
        self.write_audit_record(json!({
            "ts": ts,
            "ts_ms": ts,
            "tool": tool_name,
            "op": tool_name,
            "host_id": host_id,
            "idem_key": idem_key,
            "ok": ok,
            "error_code": error_code,
            "delivery_state": delivery_state,
            "dirty": dirty,
            "summary": summary,
        }));
    }

    fn infer_audit_host_id(&self, args: &Value, payload_opt: Option<&Value>) -> Option<String> {
        if let Some(h) = args
            .get("host_id")
            .or_else(|| args.get("addr"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(h.to_owned());
        }
        if let Some(h) = payload_opt
            .and_then(|p| p.get("host_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(h.to_owned());
        }
        let connected = self.host.list_connected_clients();
        if connected.len() == 1 {
            return Some(connected[0].host_id.clone());
        }
        self.last_active_host_id
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    /// Validates raw JSON-RPC payload size (`<= 512 KiB`), nesting depth (`<= 32`), and in-flight
    /// concurrency (`<= 32` -> `BUSY`), then dispatches the MCP JSON-RPC request.
    pub async fn handle_raw_jsonrpc_bytes(&self, raw: &[u8]) -> Result<Option<Value>, McpStructuredError> {
        if raw.len() > MAX_MCP_REQUEST_BYTES {
            return Err(McpStructuredError::new(
                "MESSAGE_TOO_LARGE",
                format!("MCP request exceeds {} KiB hard limit", MAX_MCP_REQUEST_BYTES / 1024),
                false,
                false,
            ));
        }
        if check_json_depth(raw, MAX_MCP_JSON_DEPTH).is_err() {
            return Err(McpStructuredError::new(
                "INVALID_ARGUMENT",
                format!("JSON nesting depth exceeds {MAX_MCP_JSON_DEPTH}"),
                false,
                false,
            ));
        }
        let parsed: Value = serde_json::from_slice(raw).map_err(|e| {
            McpStructuredError::new(
                "SESSION_LOST",
                format!("JSON stream parse error (fail-closed): {e}"),
                false,
                false,
            )
        })?;
        Ok(self.handle_jsonrpc_value(parsed).await)
    }

    pub async fn handle_jsonrpc_value(&self, msg: Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let Some(method) = msg.get("method").and_then(|v| v.as_str()) else {
            return id.map(|req_id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": -32600, "message": "Invalid JSON-RPC request" }
                })
            });
        };

        // Notifications (no `id`) produce no response object
        if id.is_none() || method.starts_with("notifications/") {
            return None;
        }
        let req_id = id.unwrap_or(Value::Null);

        let prev = self.in_flight.fetch_add(1, Ordering::SeqCst);
        let _in_flight_guard = InFlightGuard {
            counter: &self.in_flight,
        };
        if prev >= MAX_MCP_IN_FLIGHT {
            let busy = McpStructuredError::new(
                "BUSY",
                format!("exceeded {MAX_MCP_IN_FLIGHT} concurrent in-flight MCP requests"),
                true,
                false,
            );
            if method == "tools/call" {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": busy.to_mcp_tool_result(),
                }));
            }
            return Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32000,
                    "message": format!("{}: {}", busy.code, busy.message),
                    "data": busy,
                },
            }));
        }

        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "kuku-remote-mcp",
                        "version": kuku_proto::app_display_version(),
                    },
                    "instructions": MCP_SESSION_INSTRUCTIONS,
                }
            }),
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "tools": build_mcp_tool_definitions(),
                }
            }),
            "tools/call" => {
                let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                if name.starts_with("ui_") {
                    let err = McpStructuredError::new(
                        "UI_NAMESPACE_FORBIDDEN",
                        "ui_* methods are reserved exclusively for the local human UI and cannot be called by models",
                        false,
                        false,
                    );
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": err.to_mcp_tool_result(),
                    })
                } else {
                    let tool_res = self.dispatch_tool_call(name, args).await;
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": tool_res,
                    })
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };

        Some(response)
    }

    async fn dispatch_tool_call(&self, name: &str, args: Value) -> Value {
        let t0 = Instant::now();
        let should_audit = should_audit_mcp_tool(name);
        let caller_idem = args
            .get("idem_key")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("{name}:{s}"));
        let idem_key = if caller_idem.is_some() {
            caller_idem
        } else if is_mutating_mcp_tool(name) {
            Some(format!("{name}:auto-{}", uuid::Uuid::new_v4()))
        } else {
            None
        };
        let args_digest = compute_canonical_args_digest(name, &args);

        let mut claim_guard: Option<IdemClaimGuard<'_>> = None;
        if let Some(ref ik) = idem_key {
            match self.idem.claim(ik, args_digest, now_epoch_ms()) {
                IdemClaimOutcome::Claimed(guard) => {
                    claim_guard = Some(guard);
                }
                IdemClaimOutcome::Conflict => {
                    let err = McpStructuredError::new(
                        "IDEM_CONFLICT",
                        "reused idem_key with different tool arguments; generate a fresh idem_key for new parameters",
                        false,
                        false,
                    );
                    if should_audit {
                        let hid = self.infer_audit_host_id(&args, None);
                        self.append_tool_call_audit(
                            name,
                            hid.as_deref(),
                            Some(ik.as_str()),
                            false,
                            Some(&err.code),
                            IdemDeliveryState::NotDelivered,
                            false,
                        );
                    }
                    return err.to_mcp_tool_result();
                }
                IdemClaimOutcome::BusyInFlight => {
                    let err = McpStructuredError::new(
                        "BUSY",
                        "duplicate idem_key request is currently in flight",
                        true,
                        false,
                    );
                    if should_audit {
                        let hid = self.infer_audit_host_id(&args, None);
                        self.append_tool_call_audit(
                            name,
                            hid.as_deref(),
                            Some(ik.as_str()),
                            false,
                            Some(&err.code),
                            IdemDeliveryState::NotDelivered,
                            false,
                        );
                    }
                    return err.to_mcp_tool_result();
                }
                IdemClaimOutcome::ReplaySuccess(mut replayed) => {
                    if let Some(obj) = replayed.as_object_mut() {
                        obj.insert("replayed".to_owned(), json!(true));
                    }
                    if should_audit {
                        let hid = self.infer_audit_host_id(&args, Some(&replayed));
                        self.append_tool_call_audit(
                            name,
                            hid.as_deref(),
                            Some(ik.as_str()),
                            true,
                            None,
                            IdemDeliveryState::Acked,
                            false,
                        );
                    }
                    return wrap_ok_tool_result(replayed);
                }
                IdemClaimOutcome::IndeterminateDirty { dirty } => {
                    let err = McpStructuredError::new(
                        "IDEM_INDETERMINATE_DIRTY",
                        "previous call with this idem_key ended in indeterminate state with dirty=true; inspect state before retrying with a fresh idem_key",
                        false,
                        dirty,
                    );
                    if should_audit {
                        let hid = self.infer_audit_host_id(&args, None);
                        self.append_tool_call_audit(
                            name,
                            hid.as_deref(),
                            Some(ik.as_str()),
                            false,
                            Some(&err.code),
                            IdemDeliveryState::Indeterminate,
                            dirty,
                        );
                    }
                    return err.to_mcp_tool_result();
                }
            }
        }

        let res = self.execute_tool_inner(name, &args, t0).await;
        match res {
            Ok((payload, state)) => {
                if let Some(guard) = claim_guard {
                    guard.complete(state, false, payload.clone());
                }
                if should_audit {
                    let hid = self.infer_audit_host_id(&args, Some(&payload));
                    self.append_tool_call_audit(
                        name,
                        hid.as_deref(),
                        idem_key.as_deref(),
                        true,
                        None,
                        state,
                        false,
                    );
                }
                wrap_ok_tool_result(payload)
            }
            Err(err) => {
                let st = if err.dirty {
                    IdemDeliveryState::Indeterminate
                } else {
                    IdemDeliveryState::NotDelivered
                };
                if let Some(guard) = claim_guard {
                    guard.complete(st, err.dirty, Value::Null);
                }
                if should_audit {
                    let hid = self.infer_audit_host_id(&args, None);
                    self.append_tool_call_audit(
                        name,
                        hid.as_deref(),
                        idem_key.as_deref(),
                        false,
                        Some(&err.code),
                        st,
                        err.dirty,
                    );
                }
                err.to_mcp_tool_result()
            }
        }
    }

    async fn execute_tool_inner(
        &self,
        name: &str,
        args: &Value,
        t0: Instant,
    ) -> Result<(Value, IdemDeliveryState), McpStructuredError> {
        let validate_ms = t0.elapsed().as_millis() as u64;

        if is_sensitive_or_mutating_mcp_tool(name) {
            let (client, _) = self.resolve_client_and_target(args).await?;
            if !client.is_e2ee() {
                return Err(McpStructuredError::new(
                    "E2EE_REQUIRED",
                    format!("tool '{name}' requires an end-to-end encrypted KRP session"),
                    false,
                    false,
                ));
            }
        }

        match name {
            // ==================== 1. Connection & Session Governance (6) ====================
            "kuku_list_devices" => {
                self.host.refresh_known_devices().await;
                let raw_devices = self.host.list_known_devices();
                let mut devices = Vec::with_capacity(raw_devices.len());
                for mut dev in raw_devices {
                    if let Some(obj) = dev.as_object_mut() {
                        let hid = obj
                            .get("host_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_owned();
                        let connected_cli = if hid.is_empty() {
                            None
                        } else {
                            self.host.get_connected_client(&hid).filter(|c| c.is_connected())
                        };
                        if connected_cli.is_some() {
                            obj.insert("connected".to_owned(), json!(true));
                        }
                        let live_known_paths = connected_cli.as_ref().and_then(|c| {
                            c.cached_targets()
                                .into_iter()
                                .find_map(|t| t.capabilities.terminal.and_then(|tc| tc.known_paths))
                        });
                        self.enrich_device_session_fields(&hid, live_known_paths.as_ref(), obj);
                    }
                    devices.push(dev);
                }
                Ok((json!({ "ok": true, "devices": devices }), IdemDeliveryState::Acked))
            }
            "kuku_connect" => {
                let host_ref = args
                    .get("host_id")
                    .or_else(|| args.get("addr"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        McpStructuredError::new(
                            "INVALID_ARGUMENT",
                            "kuku_connect requires 'host_id'",
                            false,
                            false,
                        )
                    })?;
                let requested_mode_opt = match args
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(raw) => Some(McpControlMode::parse(raw).ok_or_else(|| {
                        McpStructuredError::new(
                            "INVALID_ARGUMENT",
                            "mode must be 'view', 'background', or 'operate'",
                            false,
                            false,
                        )
                    })?),
                    None => None,
                };
                let fallback_mode_opt = parse_optional_fallback_mode(args)?;
                if fallback_mode_opt == Some(McpControlMode::Operate) {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "fallback_mode must be 'view' or 'background' (never 'operate')",
                        false,
                        false,
                    ));
                }
                let ttl_ms_opt = args.get("ttl_ms").and_then(|v| v.as_u64());
                let _ = self.require_not_paused(host_ref)?;
                if matches!(
                    requested_mode_opt,
                    Some(McpControlMode::Background | McpControlMode::Operate)
                ) && !self.ui_allow_agent_operate()
                {
                    return Err(McpStructuredError::new(
                        "PERM_VIEW_ONLY",
                        "human user locked this controller to View-Only mode in KuKu Remote settings; agent cannot connect in background or operate mode",
                        false,
                        false,
                    ));
                }

                let client = self.host.connect_authorized_device(host_ref).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                self.ui_bump_epoch(&client.host_id);
                self.mark_host_bound(&client.host_id);
                if let Some(next_mode) = requested_mode_opt {
                    let _ = self.apply_control_mode_and_lease(
                        &client.host_id,
                        next_mode,
                        ttl_ms_opt,
                        fallback_mode_opt,
                    )?;
                }
                let (triad, rem_ms) = self.effective_triad_and_lease(&client.host_id, false);
                let targets = client.cached_targets();
                let known_paths = targets
                    .iter()
                    .find_map(|t| t.capabilities.terminal.as_ref().and_then(|tc| tc.known_paths.clone()));
                Ok((
                    json!({
                        "ok": true,
                        "host_id": client.host_id,
                        "host_name": client.current_host_name(),
                        "host_platform": client.host_platform,
                        "transport_kind": client.active_transport_kind(),
                        "rtt_ms": client.live_rtt_ms(),
                        "host_identity_pubkey_hex": client.host_identity_pubkey_hex,
                        "mode": triad.mode,
                        "mode_lease_remaining_ms": rem_ms,
                        "session_state": triad,
                        "known_paths": known_paths,
                        "targets": targets,
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_disconnect" => {
                let (client, _) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                let hid = client.host_id.clone();
                self.unmark_host_bound(&hid);
                self.host
                    .disconnect_device(&hid)
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                Ok((json!({ "ok": true, "host_id": hid }), IdemDeliveryState::Acked))
            }
            "kuku_capabilities" => {
                let wait_for = args
                    .get("wait_for")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(5_000)
                    .clamp(100, 15_000);

                if wait_for == Some("connected") {
                    let deadline =
                        tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
                    while self.resolve_client_and_target(args).await.is_err()
                        && tokio::time::Instant::now() < deadline
                    {
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                    }
                }

                let (client, target) = self.resolve_client_and_target(args).await?;
                let mut wait_satisfied = wait_for.is_none();
                if let Some(cond) = wait_for {
                    let deadline =
                        tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
                    loop {
                        match cond {
                            "connected" => {
                                wait_satisfied = client.is_connected();
                            }
                            "resumed" => {
                                wait_satisfied = !self.triad_for(&client.host_id).paused;
                            }
                            "bell" => {
                                if let Ok(list) = client.list_terminals(&target.id).await {
                                    wait_satisfied = list.iter().any(|s| s.bell_pending);
                                }
                            }
                            _ => {
                                return Err(McpStructuredError::new(
                                    "INVALID_ARGUMENT",
                                    "wait_for must be 'connected', 'resumed', or 'bell'",
                                    false,
                                    false,
                                ));
                            }
                        }
                        if wait_satisfied || tokio::time::Instant::now() >= deadline {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                    }
                }

                let (triad, rem_ms) = self.effective_triad_and_lease(&client.host_id, false);
                let known_paths = target
                    .capabilities
                    .terminal
                    .as_ref()
                    .and_then(|tc| tc.known_paths.clone());
                Ok((
                    json!({
                        "ok": true,
                        "host_id": client.host_id,
                        "host_name": client.current_host_name(),
                        "target_id": target.id,
                        "resolution": target.resolution,
                        "refresh_rate": target.refresh_rate,
                        "mode": triad.mode,
                        "mode_lease_remaining_ms": rem_ms,
                        "session_state": triad,
                        "known_paths": known_paths,
                        "allow_agent_operate": self.ui_allow_agent_operate(),
                        "wait_satisfied": wait_satisfied,
                        "capabilities": target.capabilities,
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_set_mode" => {
                let (client, _) = self.resolve_client_and_target(args).await?;
                let next_mode_str = args
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let next_mode = McpControlMode::parse(next_mode_str).ok_or_else(|| {
                    McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "mode must be 'view', 'background', or 'operate'",
                        false,
                        false,
                    )
                })?;
                let ttl_ms_opt = args.get("ttl_ms").and_then(|v| v.as_u64());
                let fallback_mode_opt = parse_optional_fallback_mode(args)?;
                let snapshot = self.apply_control_mode_and_lease(
                    &client.host_id,
                    next_mode,
                    ttl_ms_opt,
                    fallback_mode_opt,
                )?;
                let rem_ms = snapshot.mode_lease_remaining_ms;
                Ok((
                    json!({
                        "ok": true,
                        "host_id": client.host_id,
                        "mode": snapshot.mode,
                        "mode_lease_remaining_ms": rem_ms,
                        "session_state": snapshot,
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_open_panel" => {
                let panel = args
                    .get("panel")
                    .and_then(|v| v.as_str())
                    .unwrap_or("devices");
                let host_id = args.get("host_id").and_then(|v| v.as_str());
                let detail = self
                    .host
                    .open_trusted_ui_panel(panel, host_id)
                    .map_err(|e| McpStructuredError::new("UI_UNAVAILABLE", e, false, false))?;
                Ok((
                    json!({ "ok": true, "panel": panel, "detail": detail }),
                    IdemDeliveryState::Acked,
                ))
            }

            // ==================== 2. Terminal & Command Execution (8) ====================
            "kuku_exec_command" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_with_call_lease(&client.host_id, args)?;
                check_target_mcp_scope(&target, "terminal_exec")?;
                let command = args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        McpStructuredError::new(
                            "INVALID_ARGUMENT",
                            "command must be a non-empty string",
                            false,
                            false,
                        )
                    })?;
                let cmd_args = parse_optional_string_vec(args, "args")?;
                let stdin_opt = args
                    .get("stdin")
                    .or_else(|| args.get("stdin_script"))
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let env_map = parse_optional_env_map(args, "env")?;
                let shell = args.get("shell").and_then(|v| v.as_str()).map(str::to_owned);
                let cwd = args.get("cwd").and_then(|v| v.as_str()).map(str::to_owned);
                let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64());
                let max_output_bytes = args
                    .get("max_output_bytes")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.clamp(1024, 2 * 1024 * 1024) as u32);
                let ipc_start = Instant::now();
                let res = client
                    .exec_command_ext(
                        &target.id,
                        command,
                        cmd_args,
                        stdin_opt,
                        shell,
                        cwd,
                        env_map,
                        timeout_ms,
                        max_output_bytes,
                        true,
                    )
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                let ipc_ms = ipc_start.elapsed().as_millis() as u64;
                Ok((
                    json!({
                        "ok": true,
                        "exit_code": res.exit_code,
                        "timed_out": res.timed_out,
                        "stdout": res.stdout,
                        "stderr": res.stderr,
                        "truncated": res.truncated,
                        "duration_ms": res.duration_ms,
                        "timing_ms": {
                            "validate": validate_ms,
                            "ipc": ipc_ms,
                            "inject": res.duration_ms,
                            "settle": 0,
                            "total": t0.elapsed().as_millis() as u64,
                        }
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_term_list" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                let sessions = client
                    .list_terminals(&target.id)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                Ok((
                    json!({ "ok": true, "sessions": sessions }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_term_open" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "terminal_exec")?;
                let title = args
                    .get("title")
                    .or_else(|| args.get("custom_title"))
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let shell = args.get("shell").and_then(|v| v.as_str()).map(str::to_owned);
                let cwd = args.get("cwd").and_then(|v| v.as_str()).map(str::to_owned);
                let env_map = parse_optional_env_map(args, "env")?;
                let cols = args
                    .get("cols")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(120)
                    .clamp(20, 400) as u16;
                let rows = args
                    .get("rows")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(36)
                    .clamp(6, 200) as u16;
                let persistent = args
                    .get("persistent")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let (summary, term_num, hydrate_mode, initial_bytes) = if env_map.is_empty() {
                    client
                        .open_terminal(&target.id, title, shell, cols, rows, cwd, persistent, true)
                        .await
                        .map_err(|e| McpStructuredError::from_backend_err(&e, false))?
                } else {
                    let resp = client
                        .call_rpc(
                            KrpRpcRequest::OpenTerminal {
                                target_id: target.id.clone(),
                                custom_title: title,
                                shell,
                                cols,
                                rows,
                                cwd,
                                env: env_map,
                                persistent,
                                mcp_origin: true,
                            },
                            15,
                        )
                        .await
                        .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                    match resp {
                        KrpRpcMessage::TerminalAttached {
                            summary,
                            term_num,
                            hydrate_mode,
                            payload_base64,
                            ..
                        } => {
                            let payload = base64_decode(&payload_base64).unwrap_or_default();
                            (summary, term_num, hydrate_mode, payload)
                        }
                        KrpRpcMessage::Error { message, .. } => {
                            return Err(McpStructuredError::from_backend_err(&message, false));
                        }
                        other => {
                            return Err(McpStructuredError::new(
                                "EXECUTION_FAILED",
                                format!("unexpected open_terminal reply: {other:?}"),
                                false,
                                false,
                            ));
                        }
                    }
                };
                if let Ok(mut map) = self.attached_terms.lock() {
                    let mut vt = VtScreenBuffer::new(cols, rows);
                    if !initial_bytes.is_empty() {
                        vt.feed(&initial_bytes);
                    }
                    map.insert(
                        (client.host_id.clone(), summary.term_id.clone()),
                        AttachedMcpTerm {
                            term_num,
                            read_cursor_chars: 0,
                            raw_accum: initial_bytes,
                            vt,
                        },
                    );
                }
                Ok((
                    json!({
                        "ok": true,
                        "session": summary,
                        "hydrate_mode": hydrate_mode,
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_term_write" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "terminal_exec")?;
                let term_id = required_str(args, "term_id")?;
                let input = required_str(args, "input")?;
                if input.len() > MAX_MCP_TEXT_INPUT_BYTES {
                    return Err(McpStructuredError::new(
                        "MESSAGE_TOO_LARGE",
                        format!("terminal input exceeds {} KiB cap", MAX_MCP_TEXT_INPUT_BYTES / 1024),
                        false,
                        false,
                    ));
                }
                let post_wait_ms = args
                    .get("wait_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                    .min(5_000);
                let term_num = self
                    .ensure_mcp_term_attached(&client, &target.id, term_id)
                    .await?;
                let inject_t0 = Instant::now();
                client
                    .send_terminal_input(term_num, input.as_bytes())
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                let inject_ms = inject_t0.elapsed().as_millis() as u64;
                let mut observed_output = String::new();
                if post_wait_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(post_wait_ms)).await;
                    let (chunk, _, _) = client.drain_terminal_output(term_num);
                    if !chunk.is_empty()
                        && let Ok(mut map) = self.attached_terms.lock()
                        && let Some(entry) =
                            map.get_mut(&(client.host_id.clone(), term_id.to_owned()))
                    {
                        entry.vt.feed(&chunk);
                        entry.raw_accum.extend_from_slice(&chunk);
                        if entry.raw_accum.len() > 256 * 1024 {
                            let drop_n = entry.raw_accum.len() - 256 * 1024;
                            let dropped_chars =
                                strip_ansi_for_incremental(&entry.raw_accum[..drop_n])
                                    .chars()
                                    .count();
                            entry.raw_accum.drain(..drop_n);
                            entry.read_cursor_chars =
                                entry.read_cursor_chars.saturating_sub(dropped_chars);
                        }
                        let stripped = strip_ansi_for_incremental(&entry.raw_accum);
                        let chars: Vec<char> = stripped.chars().collect();
                        let start = entry.read_cursor_chars.min(chars.len());
                        observed_output = chars[start..].iter().collect();
                        entry.read_cursor_chars = chars.len();
                    }
                }
                Ok((
                    json!({
                        "ok": true,
                        "term_id": term_id,
                        "bytes_written": input.len(),
                        "confirmation": "delivered",
                        "observed_change": !observed_output.is_empty(),
                        "observed_output": observed_output,
                        "timing_ms": {
                            "validate": validate_ms,
                            "ipc": inject_ms,
                            "inject": inject_ms,
                            "settle": post_wait_ms,
                            "total": t0.elapsed().as_millis() as u64,
                        }
                    }),
                    IdemDeliveryState::Delivered,
                ))
            }
            "kuku_term_read" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                check_target_mcp_scope(&target, "terminal_exec")?;
                let term_id = required_str(args, "term_id")?;
                let screen_snapshot = args
                    .get("screen_snapshot")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let scrollback_lines = args
                    .get("scrollback_lines")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(40)
                    .min(500) as usize;
                let incremental = args
                    .get("incremental")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(!screen_snapshot);
                let wait_ms = args
                    .get("wait_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(120)
                    .min(5_000);
                let term_num = self
                    .ensure_mcp_term_attached(&client, &target.id, term_id)
                    .await?;
                if wait_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                }
                let (chunk, latest_offset, exit_info) = client.drain_terminal_output(term_num);
                let mut plain_out = String::new();
                if let Ok(mut map) = self.attached_terms.lock()
                    && let Some(entry) = map.get_mut(&(client.host_id.clone(), term_id.to_owned()))
                {
                    if !chunk.is_empty() {
                        entry.vt.feed(&chunk);
                        entry.raw_accum.extend_from_slice(&chunk);
                        if entry.raw_accum.len() > 256 * 1024 {
                            let drop_n = entry.raw_accum.len() - 256 * 1024;
                            let dropped_chars =
                                strip_ansi_for_incremental(&entry.raw_accum[..drop_n])
                                    .chars()
                                    .count();
                            entry.raw_accum.drain(..drop_n);
                            entry.read_cursor_chars =
                                entry.read_cursor_chars.saturating_sub(dropped_chars);
                        }
                    }
                    if screen_snapshot {
                        plain_out = entry.vt.render_plain_text(scrollback_lines);
                    } else {
                        let stripped = strip_ansi_for_incremental(&entry.raw_accum);
                        if incremental {
                            let chars: Vec<char> = stripped.chars().collect();
                            let start = entry.read_cursor_chars.min(chars.len());
                            plain_out = chars[start..].iter().collect();
                            entry.read_cursor_chars = chars.len();
                        } else {
                            plain_out = stripped;
                        }
                    }
                }
                Ok((
                    json!({
                        "ok": true,
                        "term_id": term_id,
                        "mode": if screen_snapshot { "vt_snapshot" } else if incremental { "incremental" } else { "full_ring" },
                        "text": plain_out,
                        "latest_offset": latest_offset,
                        "exited": exit_info.as_ref().map(|(code, reason)| json!({ "exit_code": code, "reason": reason })),
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_term_signal" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "terminal_exec")?;
                let term_id = required_str(args, "term_id")?;
                let sig_str = required_str(args, "signal")?;
                let term_num = self
                    .ensure_mcp_term_attached(&client, &target.id, term_id)
                    .await?;
                if sig_str.eq_ignore_ascii_case("eof") {
                    client
                        .send_terminal_input(term_num, &[0x04])
                        .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                } else {
                    let sig = TermSignalCode::from_name(sig_str).ok_or_else(|| {
                        McpStructuredError::new(
                            "INVALID_ARGUMENT",
                            format!("unsupported signal '{sig_str}'"),
                            false,
                            false,
                        )
                    })?;
                    client
                        .send_terminal_signal(term_num, sig)
                        .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                }
                Ok((
                    json!({ "ok": true, "term_id": term_id, "signal": sig_str }),
                    IdemDeliveryState::Delivered,
                ))
            }
            "kuku_term_resize" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "terminal_exec")?;
                let term_id = required_str(args, "term_id")?;
                let cols_raw = args.get("cols").and_then(|v| v.as_u64()).ok_or_else(|| {
                    McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "kuku_term_resize requires integer 'cols' (20..=400)",
                        false,
                        false,
                    )
                })?;
                let rows_raw = args.get("rows").and_then(|v| v.as_u64()).ok_or_else(|| {
                    McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "kuku_term_resize requires integer 'rows' (6..=200)",
                        false,
                        false,
                    )
                })?;
                if !(20..=400).contains(&cols_raw) || !(6..=200).contains(&rows_raw) {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        format!("cols ({cols_raw}) must be 20..=400 and rows ({rows_raw}) must be 6..=200"),
                        false,
                        false,
                    ));
                }
                let cols = cols_raw as u16;
                let rows = rows_raw as u16;
                let term_num = self
                    .ensure_mcp_term_attached(&client, &target.id, term_id)
                    .await?;
                client
                    .send_terminal_resize(term_num, cols, rows, 0, 0)
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                if let Ok(mut map) = self.attached_terms.lock()
                    && let Some(entry) = map.get_mut(&(client.host_id.clone(), term_id.to_owned()))
                {
                    entry.vt.resize(cols, rows);
                }
                Ok((
                    json!({ "ok": true, "term_id": term_id, "cols": cols, "rows": rows }),
                    IdemDeliveryState::Delivered,
                ))
            }
            "kuku_term_close" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "terminal_exec")?;
                let term_id = required_str(args, "term_id")?;
                let force_kill = args
                    .get("force_kill")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let remaining = client
                    .close_terminal(&target.id, term_id, force_kill)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                if let Ok(mut map) = self.attached_terms.lock() {
                    map.remove(&(client.host_id.clone(), term_id.to_owned()));
                }
                Ok((
                    json!({ "ok": true, "closed_term_id": term_id, "remaining_sessions": remaining }),
                    IdemDeliveryState::Acked,
                ))
            }

            // ==================== 3. Filesystem, Tunnels & System Telemetry (12) ====================
            "kuku_fs_list" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                check_target_mcp_scope(&target, "file_read")?;
                let path = args.get("path").and_then(|v| v.as_str());
                let listing = client
                    .list_files_with_origin(&target.id, path, true)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                Ok((json!({ "ok": true, "listing": listing }), IdemDeliveryState::Acked))
            }
            "kuku_fs_stat" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                check_target_mcp_scope(&target, "file_read")?;
                let path = required_str(args, "path")?;
                let entry_opt = client
                    .stat_file_with_origin(&target.id, path, true)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                Ok((
                    json!({
                        "ok": true,
                        "path": path,
                        "exists": entry_opt.is_some(),
                        "entry": entry_opt,
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_fs_mkdir" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "file_write")?;
                let path = required_str(args, "path")?;
                client
                    .create_dir_with_origin(&target.id, path, true)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                Ok((
                    json!({ "ok": true, "path": path }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_fs_delete" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "file_write")?;
                let path = required_str(args, "path")?;
                client
                    .delete_file_with_origin(&target.id, path, true)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                Ok((
                    json!({ "ok": true, "path": path, "deleted": true }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_fs_read_text" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                check_target_mcp_scope(&target, "file_read")?;
                let remote_path = required_str(args, "path")?;
                let max_bytes = args
                    .get("max_bytes")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(256 * 1024)
                    .min(2 * 1024 * 1024) as usize;
                let tmp_dir = self.create_private_mcp_tmp_subdir()?;
                let dl_res = client
                    .download_remote_file_to_dir_with_origin(&target.id, remote_path, &tmp_dir, true)
                    .await;
                let (saved_path, total_bytes) = match dl_res {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = std::fs::remove_dir_all(&tmp_dir);
                        return Err(McpStructuredError::from_backend_err(&e, false));
                    }
                };
                let bytes = std::fs::read(&saved_path).unwrap_or_default();
                let _ = std::fs::remove_dir_all(&tmp_dir);
                if bytes[..bytes.len().min(8192)].contains(&0) {
                    return Err(McpStructuredError::new(
                        "BINARY_FILE_REJECTED",
                        "target file appears to be binary (contains NUL bytes); use kuku_fs_download instead of kuku_fs_read_text",
                        false,
                        false,
                    ));
                }
                let truncated = bytes.len() > max_bytes;
                let text = String::from_utf8_lossy(&bytes[..bytes.len().min(max_bytes)]).into_owned();
                Ok((
                    json!({
                        "ok": true,
                        "path": remote_path,
                        "total_bytes": total_bytes,
                        "truncated": truncated,
                        "content": text,
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_fs_write_text" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "file_write")?;
                let remote_path = required_str(args, "path")?;
                let content = args
                    .get("content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        McpStructuredError::new("INVALID_ARGUMENT", "missing 'content'", false, false)
                    })?;
                if content.len() > 256 * 1024 {
                    return Err(McpStructuredError::new(
                        "MESSAGE_TOO_LARGE",
                        "kuku_fs_write_text is capped at 256 KiB; use kuku_fs_upload for larger files",
                        false,
                        false,
                    ));
                }
                let (dest_dir_opt, fname) = split_remote_dest_dir_and_filename(remote_path)?;
                let tmp_dir = self.create_private_mcp_tmp_subdir()?;
                let local_file = tmp_dir.join(&fname);
                if let Err(e) = crate::vault::atomic_write_bytes(&local_file, content.as_bytes()) {
                    let _ = std::fs::remove_dir_all(&tmp_dir);
                    return Err(McpStructuredError::new(
                        "IO_ERROR",
                        format!("temp write failed: {e}"),
                        false,
                        false,
                    ));
                }
                let res = client
                    .upload_and_push_file_as_with_origin(
                        &local_file,
                        &target.id,
                        dest_dir_opt.as_deref(),
                        Some(&fname),
                        true,
                    )
                    .await;
                let _ = std::fs::remove_dir_all(&tmp_dir);
                let (pushed_path, dedup) =
                    res.map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                Ok((
                    json!({ "ok": true, "path": pushed_path, "bytes_written": content.len(), "dedup_hit": dedup }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_fs_upload" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_with_call_lease(&client.host_id, args)?;
                check_target_mcp_scope(&target, "file_write")?;
                let local_path_str = required_str(args, "local_path")?;
                let local_path = self.validate_local_mcp_transfer_path(local_path_str, false)?;
                let remote_path_opt = args
                    .get("remote_path")
                    .or_else(|| args.get("path"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let (pushed_path, dedup) = if let Some(rp) = remote_path_opt {
                    let treats_as_dir = rp.ends_with('/')
                        || rp.ends_with('\\')
                        || rp == "."
                        || rp == "~"
                        || client
                            .stat_file_with_origin(&target.id, rp, true)
                            .await
                            .ok()
                            .flatten()
                            .is_some_and(|e| e.is_dir);
                    if treats_as_dir {
                        let clean_dir = if rp == "." { None } else { Some(rp) };
                        client
                            .upload_and_push_file_as_with_origin(
                                &local_path,
                                &target.id,
                                clean_dir,
                                None,
                                true,
                            )
                            .await
                            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?
                    } else {
                        let (dest_dir_opt, custom_name) = split_remote_dest_dir_and_filename(rp)?;
                        client
                            .upload_and_push_file_as_with_origin(
                                &local_path,
                                &target.id,
                                dest_dir_opt.as_deref(),
                                Some(&custom_name),
                                true,
                            )
                            .await
                            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?
                    }
                } else {
                    let dest_dir = args
                        .get("remote_dir")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    client
                        .upload_and_push_file_as_with_origin(
                            &local_path,
                            &target.id,
                            dest_dir,
                            None,
                            true,
                        )
                        .await
                        .map_err(|e| McpStructuredError::from_backend_err(&e, true))?
                };
                Ok((
                    json!({ "ok": true, "remote_path": pushed_path, "dedup_hit": dedup }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_fs_download" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "file_read")?;
                let remote_path = args
                    .get("remote_path")
                    .or_else(|| args.get("path"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        McpStructuredError::new(
                            "INVALID_ARGUMENT",
                            "kuku_fs_download requires 'remote_path' (or 'path')",
                            false,
                            false,
                        )
                    })?;
                let local_path_opt = args
                    .get("local_path")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let local_dir_opt = args
                    .get("local_dir")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                let (saved_path, bytes) = if let Some(lp_raw) = local_path_opt {
                    let lp = self.validate_local_mcp_transfer_path(lp_raw, true)?;
                    if lp.is_dir() || lp_raw.ends_with('/') || lp_raw.ends_with('\\') {
                        client
                            .download_remote_file_to_dir_with_origin(&target.id, remote_path, &lp, true)
                            .await
                            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?
                    } else {
                        client
                            .download_remote_file_to_path_with_origin(&target.id, remote_path, &lp, true)
                            .await
                            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?
                    }
                } else if let Some(ld_raw) = local_dir_opt {
                    let local_dir = self.validate_local_mcp_transfer_path(ld_raw, true)?;
                    client
                        .download_remote_file_to_dir_with_origin(&target.id, remote_path, &local_dir, true)
                        .await
                        .map_err(|e| McpStructuredError::from_backend_err(&e, true))?
                } else {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "kuku_fs_download requires either 'local_dir' or 'local_path'",
                        false,
                        false,
                    ));
                };
                Ok((
                    json!({ "ok": true, "local_path": saved_path, "bytes": bytes }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_export_diag_logs" => {
                let (client, _target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                let include_crash_reports = args
                    .get("include_crash_reports")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let out_path_opt = match args.get("output_path") {
                    None | Some(Value::Null) => None,
                    Some(v) => {
                        let raw = v.as_str().map(str::trim).unwrap_or("");
                        if raw.is_empty() {
                            return Err(McpStructuredError::new(
                                "INVALID_ARGUMENT",
                                "output_path must be a non-empty string",
                                false,
                                false,
                            ));
                        }
                        Some(raw)
                    }
                };
                // Pre-validate output_path before issuing the remote RPC so bad paths fail fast.
                let validated_out = if let Some(raw_out) = out_path_opt {
                    let lp = self.validate_local_mcp_transfer_path(raw_out, true)?;
                    let treat_as_dir =
                        lp.is_dir() || raw_out.ends_with('/') || raw_out.ends_with('\\');
                    Some((lp, treat_as_dir))
                } else {
                    None
                };
                let bundle = client
                    .export_remote_diagnostic_logs(include_crash_reports)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                #[cfg_attr(not(unix), allow(unused_variables))]
                let used_default_tmp_dir = validated_out.is_none();
                let dest_path = match validated_out {
                    Some((lp, true)) => lp.join(&bundle.file_name),
                    Some((lp, false)) => lp,
                    None => std::env::temp_dir()
                        .join("kuku-diag-exports")
                        .join(&bundle.file_name),
                };
                let write_dest = dest_path.clone();
                let zip_bytes = bundle.zip_bytes;
                let zip_size_bytes = zip_bytes.len() as u64;
                tokio::task::spawn_blocking(move || -> Result<(), McpStructuredError> {
                    if let Some(parent) = write_dest.parent() {
                        #[cfg(unix)]
                        if used_default_tmp_dir
                            && let Ok(meta) = std::fs::symlink_metadata(parent)
                            && meta.file_type().is_symlink()
                        {
                            return Err(McpStructuredError::new(
                                "IO_ERROR",
                                format!(
                                    "refusing to write diagnostic zip into symlinked directory {}",
                                    parent.display()
                                ),
                                false,
                                false,
                            ));
                        }
                        std::fs::create_dir_all(parent).map_err(|e| {
                            McpStructuredError::new(
                                "IO_ERROR",
                                format!("failed to create directory {}: {e}", parent.display()),
                                false,
                                false,
                            )
                        })?;
                        #[cfg(unix)]
                        if used_default_tmp_dir {
                            use std::os::unix::fs::PermissionsExt;
                            let _ = std::fs::set_permissions(
                                parent,
                                std::fs::Permissions::from_mode(0o700),
                            );
                        }
                    }
                    let tmp_name = format!(
                        ".{}.tmp.{}.{}",
                        write_dest
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("diag.zip"),
                        std::process::id(),
                        uuid::Uuid::new_v4().simple()
                    );
                    let tmp_path = write_dest.with_file_name(tmp_name);
                    let write_res = (|| -> std::io::Result<()> {
                        use std::io::Write;
                        #[cfg(unix)]
                        let mut f = {
                            use std::os::unix::fs::OpenOptionsExt;
                            std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .mode(0o600)
                                .open(&tmp_path)?
                        };
                        #[cfg(not(unix))]
                        let mut f = std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&tmp_path)?;
                        f.write_all(&zip_bytes)?;
                        f.sync_all()?;
                        drop(f);
                        std::fs::rename(&tmp_path, &write_dest)?;
                        Ok(())
                    })();
                    if let Err(e) = write_res {
                        let _ = std::fs::remove_file(&tmp_path);
                        return Err(McpStructuredError::new(
                            "IO_ERROR",
                            format!("failed to write diagnostic zip {}: {e}", write_dest.display()),
                            false,
                            false,
                        ));
                    }
                    Ok(())
                })
                .await
                .map_err(|e| {
                    McpStructuredError::new(
                        "IO_ERROR",
                        format!("diagnostic zip write task failed: {e}"),
                        false,
                        false,
                    )
                })??;
                Ok((
                    json!({
                        "ok": true,
                        "host_id": client.host_id,
                        "zip_path": dest_path.to_string_lossy(),
                        "file_name": bundle.file_name,
                        "size_bytes": zip_size_bytes,
                        "entries_count": bundle.entries_count,
                        "total_lines": bundle.total_lines,
                        "warn_error_count": bundle.warn_error_count,
                        "host_version": bundle.host_version,
                        "host_os": bundle.host_os,
                        "host_arch": bundle.host_arch,
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_tunnel_open" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                check_target_mcp_scope(&target, "terminal_exec")?;
                let mode = match args.get("mode") {
                    None | Some(Value::Null) => "tcp",
                    Some(v) => v
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            McpStructuredError::new(
                                "INVALID_ARGUMENT",
                                "mode must be 'tcp' or 'socks5'",
                                false,
                                false,
                            )
                        })?,
                };
                if mode != "tcp" && mode != "socks5" {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        format!("unsupported tunnel mode '{mode}'; expected 'tcp' or 'socks5'"),
                        false,
                        false,
                    ));
                }
                let local_port_u64 = args.get("local_port").and_then(|v| v.as_u64()).unwrap_or(0);
                if local_port_u64 > 65_535 {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "local_port must be in 0..=65535",
                        false,
                        false,
                    ));
                }
                let raw_bind_ip = args
                    .get("bind_ip")
                    .and_then(|v| v.as_str())
                    .unwrap_or("127.0.0.1");
                let bind_ip = normalize_loopback_bind_ip(raw_bind_ip).map_err(|msg| {
                    McpStructuredError::new("INVALID_ARGUMENT", msg, false, false)
                })?;
                let label = args
                    .get("label")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let ttl_secs = args.get("ttl_secs").and_then(|v| v.as_u64());
                let (pf_mode, eff_remote_host, eff_remote_port) = if mode == "socks5" {
                    (
                        crate::client::PortForwardMode::Socks5,
                        "socks5-dynamic",
                        0u16,
                    )
                } else {
                    let remote_host = required_str(args, "remote_host")?;
                    let remote_port_u64 = args
                        .get("remote_port")
                        .and_then(|v| v.as_u64())
                        .filter(|&p| (1..=65_535).contains(&p))
                        .ok_or_else(|| {
                            McpStructuredError::new(
                                "INVALID_ARGUMENT",
                                "remote_port must be an integer in 1..=65535",
                                false,
                                false,
                            )
                        })?;
                    (
                        crate::client::PortForwardMode::Tcp,
                        remote_host,
                        remote_port_u64 as u16,
                    )
                };
                let info = Box::pin(client.open_local_port_forward_ext(
                    &target.id,
                    &bind_ip,
                    local_port_u64 as u16,
                    eff_remote_host,
                    eff_remote_port,
                    label,
                    ttl_secs,
                    pf_mode,
                    crate::client::TunnelOrigin::Mcp,
                    32,
                    None,
                ))
                .await
                .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                Ok((
                    json!({ "ok": true, "tunnel": info }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_tunnel_list" => {
                let host_id_opt = args
                    .get("host_id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let tunnels = if host_id_opt.is_some() {
                    let (client, _) = self.resolve_client_and_target(args).await?;
                    if !client.is_e2ee() {
                        return Err(McpStructuredError::new(
                            "E2EE_REQUIRED",
                            "tool 'kuku_tunnel_list' requires an end-to-end encrypted KRP session",
                            false,
                            false,
                        ));
                    }
                    let _ = self.require_not_paused(&client.host_id)?;
                    client.list_local_port_forwards()
                } else {
                    let mut clients = self.host.list_connected_clients();
                    clients.retain(|c| c.is_connected());
                    if clients.is_empty() {
                        let (client, _) = self.resolve_client_and_target(args).await?;
                        if !client.is_e2ee() {
                            return Err(McpStructuredError::new(
                                "E2EE_REQUIRED",
                                "tool 'kuku_tunnel_list' requires an end-to-end encrypted KRP session",
                                false,
                                false,
                            ));
                        }
                        client.list_local_port_forwards()
                    } else {
                        let mut out = Vec::new();
                        for c in clients {
                            if !c.is_e2ee() {
                                return Err(McpStructuredError::new(
                                    "E2EE_REQUIRED",
                                    "tool 'kuku_tunnel_list' requires an end-to-end encrypted KRP session",
                                    false,
                                    false,
                                ));
                            }
                            out.extend(c.list_local_port_forwards());
                        }
                        out
                    }
                };
                Ok((
                    json!({ "ok": true, "tunnels": tunnels }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_tunnel_close" => {
                let tunnel_id_opt = args
                    .get("tunnel_id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let close_all = args
                    .get("all")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if tunnel_id_opt.is_none() && !close_all {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "kuku_tunnel_close requires either 'tunnel_id' or 'all': true",
                        false,
                        false,
                    ));
                }
                let (client, _) = self.resolve_client_and_target(args).await?;
                let _ = self.require_background_or_operate_mode(&client.host_id)?;
                let closed_count = client.close_local_port_forward(if close_all {
                    None
                } else {
                    tunnel_id_opt
                });
                Ok((
                    json!({ "ok": true, "closed_count": closed_count }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_system_state" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                let telemetry = client
                    .get_system_telemetry(&target.id)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                let (triad, rem_ms) = self.effective_triad_and_lease(&client.host_id, false);
                let known_paths = target
                    .capabilities
                    .terminal
                    .as_ref()
                    .and_then(|tc| tc.known_paths.clone());
                Ok((
                    json!({
                        "ok": true,
                        "host_id": client.host_id,
                        "target_id": target.id,
                        "mode": triad.mode,
                        "mode_lease_remaining_ms": rem_ms,
                        "session_state": triad,
                        "known_paths": known_paths,
                        "telemetry": telemetry,
                    }),
                    IdemDeliveryState::Acked,
                ))
            }

            // ==================== 4. Screen Observation & GUI Computer-Use (15) ====================
            "kuku_screen_capture" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let triad = self.require_not_paused(&client.host_id)?;
                if target.capabilities.node_kind == RemoteNodeKind::LinuxServer
                    || target.resolution.0 == 0
                {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "target is a headless server with zero graphical display; use kuku_exec_command or kuku_term_*",
                        false,
                        false,
                    ));
                }
                check_target_mcp_scope(&target, "screen_capture")?;
                let max_edge = args
                    .get("max_edge")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1280)
                    .clamp(320, 2560) as u32;
                let raw_crop_opt = parse_optional_crop_rect(args)?;
                let parent_tok_opt = args
                    .get("parent_snapshot_token")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                let crop_opt = if let Some(raw_rect) = raw_crop_opt {
                    Some(
                        self.resolve_capture_crop_rect(
                            &client,
                            &target,
                            triad.epoch,
                            raw_rect,
                            parent_tok_opt,
                        )
                        .await?,
                    )
                } else {
                    None
                };

                let wait_change_ms = args
                    .get("wait_change_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                    .min(5_000);
                let baseline_hash_opt = args
                    .get("baseline_snapshot_token")
                    .and_then(|v| v.as_str())
                    .and_then(|tok| {
                        self.snapshots
                            .get_by_token(tok, &client.host_id, &target.id, triad.epoch)
                    })
                    .and_then(|m| m.dhash64);

                let poll_started = Instant::now();
                let (mut meta, mut b64) = self
                    .capture_and_issue_snapshot(&client, &target, max_edge, crop_opt)
                    .await?;
                let reference_hash = baseline_hash_opt.or(meta.dhash64);
                let mut changed: Option<bool> = baseline_hash_opt
                    .zip(meta.dhash64)
                    .map(|(h0, h1)| h0 != h1);
                let mut hamming_distance: Option<u32> = baseline_hash_opt
                    .zip(meta.dhash64)
                    .map(|(h0, h1)| (h0 ^ h1).count_ones());

                if wait_change_ms > 0 && changed != Some(true) {
                    let deadline = tokio::time::Instant::now()
                        + std::time::Duration::from_millis(wait_change_ms);
                    changed = Some(false);
                    hamming_distance = Some(0);
                    while tokio::time::Instant::now() < deadline {
                        tokio::time::sleep(std::time::Duration::from_millis(110)).await;
                        let _ = self.require_not_paused(&client.host_id)?;
                        let (next_meta, next_b64) = self
                            .capture_and_issue_snapshot(&client, &target, max_edge, crop_opt)
                            .await?;
                        meta = next_meta;
                        b64 = next_b64;
                        if let (Some(h0), Some(h1)) = (reference_hash, meta.dhash64) {
                            let dist = (h0 ^ h1).count_ones();
                            hamming_distance = Some(dist);
                            if dist >= 1 {
                                changed = Some(true);
                                break;
                            }
                        }
                    }
                }

                let scale_x = (meta.crop_w.max(1) as f64) / (meta.snapshot_w.max(1) as f64);
                let scale_y = (meta.crop_h.max(1) as f64) / (meta.snapshot_h.max(1) as f64);
                let mut structured = json!({
                    "ok": true,
                    "snapshot_token": meta.token,
                    "epoch": meta.epoch,
                    "width": meta.snapshot_w,
                    "height": meta.snapshot_h,
                    "monitor_width": meta.monitor_w,
                    "monitor_height": meta.monitor_h,
                    "monitor_size": [meta.monitor_w, meta.monitor_h],
                    "snapshot_size": [meta.snapshot_w, meta.snapshot_h],
                    "crop_rect": {
                        "x": meta.crop_x,
                        "y": meta.crop_y,
                        "width": meta.crop_w,
                        "height": meta.crop_h,
                    },
                    "scale": [scale_x, scale_y],
                    "frame_seq": meta.frame_seq,
                    "dhash64_hex": meta.dhash64.map(|d| format!("{d:016x}")),
                    "waited_ms": poll_started.elapsed().as_millis() as u64,
                    "mime_type": "image/png",
                    "image_base64": b64,
                });
                if let Some(ch) = changed {
                    structured["changed"] = json!(ch);
                }
                if let Some(hd) = hamming_distance {
                    structured["hamming_distance"] = json!(hd);
                }
                Ok((structured, IdemDeliveryState::Acked))
            }
            "kuku_pointer_action" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let triad = self.require_operate_mode(&client.host_id)?;
                check_gui_input_capable(&target)?;
                let token = required_str(args, "snapshot_token")?;
                let x = required_f64(args, "x")?;
                let y = required_f64(args, "y")?;
                let coord_space = args
                    .get("coord_space")
                    .and_then(|v| v.as_str())
                    .unwrap_or("snapshot");
                let action = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("click");
                if !matches!(action, "click" | "double_click" | "drag" | "move" | "down" | "up") {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        format!("unsupported pointer action '{action}'"),
                        false,
                        false,
                    ));
                }
                let button_mask: u8 = match args.get("button").and_then(|v| v.as_str()).unwrap_or("left") {
                    "right" => 0x02,
                    "middle" => 0x04,
                    _ => 0x01,
                };
                let (snap, auto_renewed) = self
                    .validate_or_elastic_renew_snapshot(
                        &client,
                        &target,
                        token,
                        triad.epoch,
                    )
                    .await?;
                let (nx, ny, src_x, src_y) = project_coord_with_space(&snap, x, y, coord_space)?;
                let drag_dest = if action == "drag" {
                    let tx = required_f64(args, "to_x")?;
                    let ty = required_f64(args, "to_y")?;
                    Some(project_coord_with_space(&snap, tx, ty, coord_space)?)
                } else {
                    None
                };
                let duration_ms = args
                    .get("duration_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(220)
                    .clamp(60, 3_000);

                let inject_start = Instant::now();
                let ack_baseline_seq = if let Some((to_nx, to_ny, _, _)) = drag_dest {
                    self.dispatch_drag_or_swipe_primitive(
                        &client,
                        &target,
                        button_mask,
                        nx,
                        ny,
                        to_nx,
                        to_ny,
                        duration_ms,
                    )
                    .await?
                } else {
                    dispatch_pointer_or_touch_primitive(&client, &target, action, button_mask, nx, ny).await?
                };
                let (delivery_state, inject_ms) =
                    await_optional_input_ack(&client, ack_baseline_seq, inject_start).await?;

                let mut resp = json!({
                    "ok": true,
                    "confirmation": delivery_state,
                    "screen_changed": "unknown",
                    "mapped_monitor_px": [src_x, src_y],
                });
                if auto_renewed {
                    resp["token_auto_renewed"] = json!(true);
                }
                if let Some((_, _, dst_src_x, dst_src_y)) = drag_dest {
                    resp["mapped_to_monitor_px"] = json!([dst_src_x, dst_src_y]);
                }
                let settle_ms = self
                    .apply_optional_post_observation(
                        args,
                        &client,
                        &target,
                        Some(&snap),
                        &mut resp,
                    )
                    .await?;
                resp["timing_ms"] = json!({
                    "validate": validate_ms,
                    "ipc": inject_ms,
                    "inject": inject_ms,
                    "settle": settle_ms,
                    "total": t0.elapsed().as_millis() as u64,
                });
                Ok((resp, delivery_state))
            }
            "kuku_scroll" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let triad = self.require_operate_mode(&client.host_id)?;
                check_gui_input_capable(&target)?;
                let token = required_str(args, "snapshot_token")?;
                let x = required_f64(args, "x")?;
                let y = required_f64(args, "y")?;
                let coord_space = args
                    .get("coord_space")
                    .and_then(|v| v.as_str())
                    .unwrap_or("snapshot");
                let unit = args
                    .get("unit")
                    .and_then(|v| v.as_str())
                    .unwrap_or("pixels")
                    .trim();
                let unit_scale: f64 = match unit {
                    "" | "pixels" => 1.0,
                    "ticks" => 120.0,
                    other => {
                        return Err(McpStructuredError::new(
                            "INVALID_ARGUMENT",
                            format!("unit must be 'pixels' or 'ticks', got '{other}'"),
                            false,
                            false,
                        ));
                    }
                };
                let default_dy = if unit == "ticks" { -1.0 } else { -120.0 };
                let dx = (args
                    .get("dx")
                    .or_else(|| args.get("delta_x"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0)
                    * unit_scale) as f32;
                let dy = (args
                    .get("dy")
                    .or_else(|| args.get("delta_y"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(default_dy)
                    * unit_scale) as f32;
                let (snap, auto_renewed) = self
                    .validate_or_elastic_renew_snapshot(
                        &client,
                        &target,
                        token,
                        triad.epoch,
                    )
                    .await?;
                let (nx, ny, src_x, src_y) = project_coord_with_space(&snap, x, y, coord_space)?;
                client
                    .send_input_now(&KrpInputPacket::PointerMouse {
                        relative: false,
                        buttons: 0,
                        x_or_dx: nx,
                        y_or_dy: ny,
                    })
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                // Capture `prev_ack_seq` AFTER the cursor move right before `WheelScroll` to avoid move ACK race!
                let prev_ack_seq = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
                let inject_start = Instant::now();
                client
                    .send_input_now(&KrpInputPacket::WheelScroll {
                        line_units: false,
                        dx,
                        dy,
                        phase_flags: 0,
                    })
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                let (delivery_state, _) =
                    await_optional_input_ack(&client, prev_ack_seq, inject_start).await?;
                let mut resp = json!({
                    "ok": true,
                    "confirmation": delivery_state,
                    "screen_changed": "unknown",
                    "mapped_monitor_px": [src_x, src_y],
                    "effective_delta_px": [dx, dy],
                });
                if auto_renewed {
                    resp["token_auto_renewed"] = json!(true);
                }
                let _ = self
                    .apply_optional_post_observation(args, &client, &target, Some(&snap), &mut resp)
                    .await?;
                Ok((resp, delivery_state))
            }
            "kuku_keyboard_type" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let triad = self.require_operate_mode(&client.host_id)?;
                check_gui_input_capable(&target)?;
                let text = required_str(args, "text")?;
                let method = args
                    .get("method")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unicode")
                    .trim();
                let base_snap = args
                    .get("snapshot_token")
                    .or_else(|| args.get("baseline_snapshot_token"))
                    .and_then(|v| v.as_str())
                    .and_then(|tok| {
                        self.snapshots
                            .get_by_token(tok, &client.host_id, &target.id, triad.epoch)
                    });
                match method {
                    "" | "unicode" => {
                        if text.len() > MAX_MCP_TEXT_INPUT_BYTES {
                            return Err(McpStructuredError::new(
                                "MESSAGE_TOO_LARGE",
                                format!(
                                    "text input exceeds {} KiB cap",
                                    MAX_MCP_TEXT_INPUT_BYTES / 1024
                                ),
                                false,
                                false,
                            ));
                        }
                        client.ensure_input_target_bound(Some(&target.id));
                        let chunks = chunk_str_by_chars(text, 256);
                        let mut delivery_state = IdemDeliveryState::Delivered;
                        for chunk in chunks {
                            let prev_ack_seq =
                                client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
                            let inject_start = Instant::now();
                            let min_wait_ms =
                                (100u64.saturating_add((chunk.chars().count() as u64).saturating_mul(6)))
                                    .clamp(100, 2_500);
                            client
                                .send_text_commit(chunk)
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                            let (chunk_state, _) = await_optional_input_ack_with_floor(
                                &client,
                                prev_ack_seq,
                                inject_start,
                                min_wait_ms,
                            )
                            .await?;
                            delivery_state = chunk_state;
                        }
                        let mut resp = json!({
                            "ok": true,
                            "method": "unicode",
                            "chars_typed": text.chars().count(),
                            "confirmation": delivery_state,
                        });
                        let _ = self
                            .apply_optional_post_observation(
                                args,
                                &client,
                                &target,
                                base_snap.as_ref(),
                                &mut resp,
                            )
                            .await?;
                        Ok((resp, delivery_state))
                    }
                    "hid" => {
                        if text.len() > MAX_MCP_TEXT_INPUT_BYTES {
                            return Err(McpStructuredError::new(
                                "MESSAGE_TOO_LARGE",
                                format!(
                                    "text input exceeds {} KiB cap",
                                    MAX_MCP_TEXT_INPUT_BYTES / 1024
                                ),
                                false,
                                false,
                            ));
                        }
                        let mut keystrokes: Vec<(u16, u8)> = Vec::with_capacity(text.len());
                        let mut chars = text.chars().peekable();
                        while let Some(ch) = chars.next() {
                            if ch == '\r' && chars.peek() == Some(&'\n') {
                                let _ = chars.next();
                            }
                            let Some(pair) = ascii_char_to_usb_hid(ch) else {
                                return Err(McpStructuredError::new(
                                    "INVALID_ARGUMENT",
                                    format!(
                                        "method='hid' supports printable ASCII and Enter/Tab/Backspace only (got U+{:04X}); use kuku_paste_text with shortcut='shift_insert' for SSH/console terminals or shortcut='auto' for desktop apps",
                                        ch as u32
                                    ),
                                    false,
                                    false,
                                ));
                            };
                            keystrokes.push(pair);
                        }
                        client.ensure_input_target_bound(Some(&target.id));
                        let mut delivery_state = IdemDeliveryState::Delivered;
                        let last_idx = keystrokes.len().saturating_sub(1);
                        for (idx, (usage, mods)) in keystrokes.iter().copied().enumerate() {
                            let prev_ack_seq = if idx == last_idx {
                                client.latest_input_ack().map(|(s, _)| s).unwrap_or(0)
                            } else {
                                0
                            };
                            let inject_start = Instant::now();
                            send_hid_chord_packets(&client, mods, usage)?;
                            if idx == last_idx {
                                let (final_state, _) = await_optional_input_ack(
                                    &client,
                                    prev_ack_seq,
                                    inject_start,
                                )
                                .await?;
                                delivery_state = final_state;
                            } else {
                                tokio::time::sleep(Duration::from_millis(2)).await;
                            }
                        }
                        let mut resp = json!({
                            "ok": true,
                            "method": "hid",
                            "chars_typed": text.chars().count(),
                            "confirmation": delivery_state,
                        });
                        let _ = self
                            .apply_optional_post_observation(
                                args,
                                &client,
                                &target,
                                base_snap.as_ref(),
                                &mut resp,
                            )
                            .await?;
                        Ok((resp, delivery_state))
                    }
                    "clipboard_ctrl_v" | "clipboard_shift_insert" | "clipboard_ctrl_shift_v" => {
                        let shortcut = match method {
                            "clipboard_shift_insert" => "shift_insert",
                            "clipboard_ctrl_shift_v" => "ctrl_shift_v",
                            _ => "ctrl_v",
                        };
                        let (mut resp, state) = self
                            .execute_clipboard_paste(
                                &client,
                                &target,
                                text,
                                "preserve",
                                shortcut,
                                80,
                                false,
                                false,
                            )
                            .await?;
                        resp["method"] = json!(method);
                        resp["chars_typed"] = json!(text.chars().count());
                        let _ = self
                            .apply_optional_post_observation(
                                args,
                                &client,
                                &target,
                                base_snap.as_ref(),
                                &mut resp,
                            )
                            .await?;
                        Ok((resp, state))
                    }
                    other => Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        format!(
                            "method must be 'unicode', 'hid', 'clipboard_ctrl_v', 'clipboard_shift_insert', or 'clipboard_ctrl_shift_v', got '{other}'"
                        ),
                        false,
                        false,
                    )),
                }
            }
            "kuku_paste_text" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let triad = self.require_operate_mode(&client.host_id)?;
                check_gui_input_capable(&target)?;
                let text = required_str(args, "text")?;
                let line_ending = args
                    .get("line_ending")
                    .and_then(|v| v.as_str())
                    .unwrap_or("preserve")
                    .trim();
                let shortcut = args
                    .get("shortcut")
                    .and_then(|v| v.as_str())
                    .unwrap_or("auto")
                    .trim();
                let sync_delay_ms = args
                    .get("sync_delay_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(80)
                    .min(2_000);
                let restore_clipboard = args
                    .get("restore_clipboard")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let press_enter = args
                    .get("press_enter")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let base_snap = args
                    .get("baseline_snapshot_token")
                    .or_else(|| args.get("snapshot_token"))
                    .and_then(|v| v.as_str())
                    .and_then(|tok| {
                        self.snapshots
                            .get_by_token(tok, &client.host_id, &target.id, triad.epoch)
                    });
                let (mut resp, state) = self
                    .execute_clipboard_paste(
                        &client,
                        &target,
                        text,
                        line_ending,
                        shortcut,
                        sync_delay_ms,
                        restore_clipboard,
                        press_enter,
                    )
                    .await?;
                let _ = self
                    .apply_optional_post_observation(
                        args,
                        &client,
                        &target,
                        base_snap.as_ref(),
                        &mut resp,
                    )
                    .await?;
                Ok((resp, state))
            }
            "kuku_keyboard_key" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let triad = self.require_operate_mode(&client.host_id)?;
                check_gui_input_capable(&target)?;
                let combo = required_str(args, "key")?;
                let extra_modifiers = parse_optional_string_vec(args, "modifiers")?;
                let base_snap = args
                    .get("snapshot_token")
                    .and_then(|v| v.as_str())
                    .and_then(|tok| {
                        self.snapshots
                            .get_by_token(tok, &client.host_id, &target.id, triad.epoch)
                    });
                let (detail, delivery_state) =
                    dispatch_parsed_key_chord(&client, &target.id, combo, &extra_modifiers).await?;
                let mut resp = json!({
                    "ok": true,
                    "key": combo,
                    "detail": detail,
                    "confirmation": delivery_state,
                });
                let _ = self
                    .apply_optional_post_observation(args, &client, &target, base_snap.as_ref(), &mut resp)
                    .await?;
                Ok((resp, delivery_state))
            }
            "kuku_action_sequence" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let triad = self.require_operate_mode(&client.host_id)?;
                check_gui_input_capable(&target)?;
                let coord_space = args
                    .get("coord_space")
                    .and_then(|v| v.as_str())
                    .unwrap_or("snapshot");
                let steps = args
                    .get("steps")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| {
                        McpStructuredError::new(
                            "INVALID_ARGUMENT",
                            "steps must be an array of 1..=8 actions",
                            false,
                            false,
                        )
                    })?;
                if steps.is_empty() || steps.len() > 8 {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "kuku_action_sequence requires between 1 and 8 steps",
                        false,
                        false,
                    ));
                }
                let (snap_opt, auto_renewed) = if let Some(tok) =
                    args.get("snapshot_token").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty())
                {
                    let (m, renewed) = self
                        .validate_or_elastic_renew_snapshot(
                            &client,
                            &target,
                            tok,
                            triad.epoch,
                        )
                        .await?;
                    (Some(m), renewed)
                } else {
                    (None, false)
                };
                // Static pre-validation before executing step 0 (`docs/11` §3.2 & §10.2)
                let mut total_text_bytes = 0usize;
                let mut total_wait_ms = 0u64;
                for (idx, step) in steps.iter().enumerate() {
                    let kind = step.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                    if !matches!(
                        kind,
                        "click" | "double_click" | "drag" | "scroll" | "type" | "key" | "wait"
                    ) {
                        return Err(McpStructuredError::new(
                            "ACTION_SEQUENCE_INVALID",
                            format!("step[{idx}] has unsupported or hold-open kind '{kind}'"),
                            false,
                            false,
                        ));
                    }
                    let step_space = step
                        .get("coord_space")
                        .and_then(|v| v.as_str())
                        .unwrap_or(coord_space);
                    if matches!(kind, "click" | "double_click" | "drag" | "scroll") {
                        let Some(ref snap) = snap_opt else {
                            return Err(McpStructuredError::new(
                                "SNAPSHOT_REQUIRED",
                                format!("{kind} steps inside kuku_action_sequence require snapshot_token"),
                                false,
                                false,
                            ));
                        };
                        let sx = required_f64(step, "x")?;
                        let sy = required_f64(step, "y")?;
                        let _ = project_coord_with_space(snap, sx, sy, step_space)?;
                        if kind == "drag" {
                            let tx = required_f64(step, "to_x")?;
                            let ty = required_f64(step, "to_y")?;
                            let _ = project_coord_with_space(snap, tx, ty, step_space)?;
                        }
                    } else if kind == "type" {
                        let txt = step.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        total_text_bytes = total_text_bytes.saturating_add(txt.len());
                        if total_text_bytes > MAX_MCP_TEXT_INPUT_BYTES {
                            return Err(McpStructuredError::new(
                                "MESSAGE_TOO_LARGE",
                                "sequence total text exceeds 16 KiB limit",
                                false,
                                false,
                            ));
                        }
                    } else if kind == "key" {
                        let k = required_str(step, "key")?;
                        let step_mods = parse_optional_string_vec(step, "modifiers")?;
                        let _ = parse_key_chord(k, &step_mods).map_err(|msg| {
                            McpStructuredError::new("INVALID_ARGUMENT", msg, false, false)
                        })?;
                    } else if kind == "wait" {
                        total_wait_ms = total_wait_ms.saturating_add(
                            step.get("ms").and_then(|v| v.as_u64()).unwrap_or(100),
                        );
                        if total_wait_ms > 8_000 {
                            return Err(McpStructuredError::new(
                                "ACTION_SEQUENCE_INVALID",
                                "sequence total planned wait exceeds 8,000ms limit",
                                false,
                                false,
                            ));
                        }
                    }
                }

                let mut completed_steps = 0usize;
                let mut began_step = false;
                let seq_exec = tokio::time::timeout(
                    Duration::from_millis(ACTION_SEQUENCE_HARD_TIMEOUT_MS),
                    async {
                        for step in steps {
                            if let Err(mut mode_err) =
                                self.require_operate_mode_active_step(&client.host_id)
                            {
                                client.release_held_inputs_now();
                                mode_err.dirty = completed_steps > 0;
                                return Err(mode_err);
                            }
                            let kind = step.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                            let step_space = step
                                .get("coord_space")
                                .and_then(|v| v.as_str())
                                .unwrap_or(coord_space);
                            began_step = true;
                            match kind {
                                "click" | "double_click" => {
                                    let snap = snap_opt.as_ref().ok_or_else(|| {
                                        McpStructuredError::new(
                                            "SNAPSHOT_TOKEN_REQUIRED",
                                            "coordinate step requires snapshot_token",
                                            false,
                                            completed_steps > 0,
                                        )
                                    })?;
                                    let (nx, ny, _, _) = project_coord_with_space(
                                        snap,
                                        step["x"].as_f64().unwrap_or(0.0),
                                        step["y"].as_f64().unwrap_or(0.0),
                                        step_space,
                                    )?;
                                    let _ = dispatch_pointer_or_touch_primitive(
                                        &client, &target, kind, 0x01, nx, ny,
                                    )
                                    .await
                                    .map_err(|mut e| {
                                        e.dirty = completed_steps > 0 || e.dirty;
                                        e
                                    })?;
                                }
                                "drag" => {
                                    let snap = snap_opt.as_ref().ok_or_else(|| {
                                        McpStructuredError::new(
                                            "SNAPSHOT_TOKEN_REQUIRED",
                                            "drag step requires snapshot_token",
                                            false,
                                            completed_steps > 0,
                                        )
                                    })?;
                                    let (nx, ny, _, _) = project_coord_with_space(
                                        snap,
                                        step["x"].as_f64().unwrap_or(0.0),
                                        step["y"].as_f64().unwrap_or(0.0),
                                        step_space,
                                    )?;
                                    let (to_nx, to_ny, _, _) = project_coord_with_space(
                                        snap,
                                        step["to_x"].as_f64().unwrap_or(0.0),
                                        step["to_y"].as_f64().unwrap_or(0.0),
                                        step_space,
                                    )?;
                                    let dur = step
                                        .get("ms")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(200)
                                        .clamp(60, 2_000);
                                    let _ = self
                                        .dispatch_drag_or_swipe_primitive(
                                            &client, &target, 0x01, nx, ny, to_nx, to_ny, dur,
                                        )
                                        .await
                                        .map_err(|mut e| {
                                            e.dirty = completed_steps > 0 || e.dirty;
                                            e
                                        })?;
                                }
                                "scroll" => {
                                    let snap = snap_opt.as_ref().ok_or_else(|| {
                                        McpStructuredError::new(
                                            "SNAPSHOT_TOKEN_REQUIRED",
                                            "scroll step requires snapshot_token",
                                            false,
                                            completed_steps > 0,
                                        )
                                    })?;
                                    let (nx, ny, _, _) = project_coord_with_space(
                                        snap,
                                        step["x"].as_f64().unwrap_or(0.0),
                                        step["y"].as_f64().unwrap_or(0.0),
                                        step_space,
                                    )?;
                                    let dx = step
                                        .get("dx")
                                        .or_else(|| step.get("delta_x"))
                                        .and_then(|v| v.as_f64())
                                        .unwrap_or(0.0) as f32;
                                    let dy = step
                                        .get("dy")
                                        .or_else(|| step.get("delta_y"))
                                        .and_then(|v| v.as_f64())
                                        .unwrap_or(-120.0) as f32;
                                    client
                                        .send_input_now(&KrpInputPacket::PointerMouse {
                                            relative: false,
                                            buttons: 0,
                                            x_or_dx: nx,
                                            y_or_dy: ny,
                                        })
                                        .map_err(|e| {
                                            McpStructuredError::from_backend_err(
                                                &e,
                                                completed_steps > 0,
                                            )
                                        })?;
                                    client
                                        .send_input_now(&KrpInputPacket::WheelScroll {
                                            line_units: false,
                                            dx,
                                            dy,
                                            phase_flags: 0,
                                        })
                                        .map_err(|e| {
                                            McpStructuredError::from_backend_err(&e, true)
                                        })?;
                                }
                                "type" => {
                                    let txt = step.get("text").and_then(|v| v.as_str()).unwrap_or("");
                                    client.ensure_input_target_bound(Some(&target.id));
                                    client.send_text_commit(txt).map_err(|e| {
                                        McpStructuredError::from_backend_err(&e, true)
                                    })?;
                                }
                                "key" => {
                                    let k = step.get("key").and_then(|v| v.as_str()).unwrap_or("");
                                    let step_mods = parse_optional_string_vec(step, "modifiers")?;
                                    let _ = dispatch_parsed_key_chord(&client, &target.id, k, &step_mods)
                                        .await
                                        .map_err(|mut e| {
                                            e.dirty = completed_steps > 0 || e.dirty;
                                            e
                                        })?;
                                }
                                "wait" => {
                                    let ms = step
                                        .get("ms")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(100)
                                        .min(3_000);
                                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                                }
                                _ => {}
                            }
                            completed_steps += 1;
                            began_step = false;
                        }
                        Ok::<(), McpStructuredError>(())
                    },
                )
                .await;

                match seq_exec {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => return Err(err),
                    Err(_) => {
                        client.release_held_inputs_now();
                        return Err(McpStructuredError::new(
                            "TIMEOUT",
                            format!(
                                "kuku_action_sequence exceeded {}ms hard timeout after {} steps",
                                ACTION_SEQUENCE_HARD_TIMEOUT_MS, completed_steps
                            ),
                            true,
                            completed_steps > 0 || began_step,
                        ));
                    }
                }
                let mut resp = json!({
                    "ok": true,
                    "completed_steps": completed_steps,
                    "screen_changed": "unknown",
                });
                if auto_renewed {
                    resp["token_auto_renewed"] = json!(true);
                }
                let _ = self
                    .apply_optional_post_observation(
                        args,
                        &client,
                        &target,
                        snap_opt.as_ref(),
                        &mut resp,
                    )
                    .await?;
                Ok((resp, IdemDeliveryState::Delivered))
            }
            "kuku_clipboard_get" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                if !target.capabilities.transfer.clipboard_sync {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "target does not support system clipboard sync",
                        false,
                        false,
                    ));
                }
                let text = client
                    .get_clipboard(&target.id)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                let truncated = text.len() > MAX_MCP_CLIPBOARD_READ_BYTES;
                let safe_text = if truncated {
                    let mut end = MAX_MCP_CLIPBOARD_READ_BYTES;
                    while !text.is_char_boundary(end) && end > 0 {
                        end -= 1;
                    }
                    text[..end].to_owned()
                } else {
                    text
                };
                Ok((
                    json!({ "ok": true, "text": safe_text, "truncated": truncated }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_clipboard_set" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_operate_mode(&client.host_id)?;
                if !target.capabilities.transfer.clipboard_sync {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "target does not support system clipboard sync",
                        false,
                        false,
                    ));
                }
                let text = required_str(args, "text")?;
                if text.len() > MAX_MCP_CLIPBOARD_WRITE_BYTES {
                    return Err(McpStructuredError::new(
                        "MESSAGE_TOO_LARGE",
                        format!(
                            "clipboard write exceeds {} KiB limit",
                            MAX_MCP_CLIPBOARD_WRITE_BYTES / 1024
                        ),
                        false,
                        false,
                    ));
                }
                client
                    .set_clipboard(&target.id, text)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                Ok((
                    json!({ "ok": true, "chars": text.chars().count() }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_ui_tree" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                if target.capabilities.node_kind == RemoteNodeKind::LinuxServer
                    || target.resolution.0 == 0
                {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "headless server has no GUI semantic tree; use kuku_exec_command or kuku_term_*",
                        false,
                        false,
                    ));
                }
                check_target_mcp_scope(&target, "screen_capture")?;
                let supports_a11y = target
                    .capabilities
                    .mcp
                    .as_ref()
                    .map(|m| m.supports_a11y_tree)
                    .unwrap_or(false);
                if !supports_a11y {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "target does not expose semantic accessibility tree (supports_a11y_tree=false); use kuku_screen_capture or terminal tools",
                        false,
                        false,
                    ));
                }
                let max_depth = args
                    .get("max_depth")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(8)
                    .clamp(1, 12) as u8;
                let max_nodes = args
                    .get("max_nodes")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(128)
                    .clamp(8, 256) as u16;
                let clickable_only = args
                    .get("clickable_only")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let query_opt = args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());

                let (root_window, mon_w, mon_h, raw_nodes, truncated) = client
                    .inspect_ui_tree(&target.id, max_depth, max_nodes, clickable_only, true)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;

                let (safe_mon_w, safe_mon_h) =
                    resolve_ui_tree_coord_dims(mon_w, mon_h, target.resolution);
                let triad = self.triad_for(&client.host_id);
                let seq = self.next_snap_seq.fetch_add(1, Ordering::Relaxed);
                let token = format!(
                    "snap_{}_{}",
                    seq,
                    &uuid::Uuid::new_v4().simple().to_string()[..12]
                );
                let now_inst = Instant::now();
                let meta = SnapshotMeta {
                    token: token.clone(),
                    host_id: client.host_id.clone(),
                    target_id: target.id.clone(),
                    epoch: triad.epoch,
                    snapshot_w: safe_mon_w,
                    snapshot_h: safe_mon_h,
                    crop_x: 0,
                    crop_y: 0,
                    crop_w: safe_mon_w,
                    crop_h: safe_mon_h,
                    monitor_w: safe_mon_w,
                    monitor_h: safe_mon_h,
                    frame_seq: client.frames.latest_seq().unwrap_or(1),
                    refresh_hz: target.refresh_rate.max(30),
                    dhash64: None,
                    origin_dhash64: None,
                    captured_at_ms: now_epoch_ms(),
                    first_issued_at: now_inst,
                    issued_at: now_inst,
                };
                self.snapshots.insert(meta);

                let mut enriched_nodes = Vec::with_capacity(raw_nodes.len());
                for n in raw_nodes {
                    if let Some(ref q) = query_opt {
                        let hit = n.title.to_ascii_lowercase().contains(q)
                            || n.value.to_ascii_lowercase().contains(q)
                            || n.role.to_ascii_lowercase().contains(q);
                        if !hit {
                            continue;
                        }
                    }
                    let [bx, by, bw, bh] = n.bounds;
                    let cx = (i64::from(bx) + i64::from(bw.max(0)) / 2)
                        .clamp(0, safe_mon_w.saturating_sub(1) as i64) as u32;
                    let cy = (i64::from(by) + i64::from(bh.max(0)) / 2)
                        .clamp(0, safe_mon_h.saturating_sub(1) as i64) as u32;
                    enriched_nodes.push(json!({
                        "id": n.id,
                        "role": n.role,
                        "title": n.title,
                        "value": n.value,
                        "bounds": n.bounds,
                        "center": [cx, cy],
                        "enabled": n.enabled,
                        "focused": n.focused,
                        "clickable": n.clickable,
                        "depth": n.depth,
                    }));
                }

                Ok((
                    json!({
                        "ok": true,
                        "snapshot_token": token,
                        "epoch": triad.epoch,
                        "root_window": root_window,
                        "monitor_width": safe_mon_w,
                        "monitor_height": safe_mon_h,
                        "count": enriched_nodes.len(),
                        "truncated": truncated,
                        "nodes": enriched_nodes,
                    }),
                    IdemDeliveryState::Acked,
                ))
            }
            "kuku_capture_displays" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                if target.capabilities.node_kind == RemoteNodeKind::LinuxServer
                    || target.resolution.0 == 0
                {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "headless server has no graphical displays; use kuku_exec_command or kuku_term_*",
                        false,
                        false,
                    ));
                }
                check_target_mcp_scope(&target, "screen_capture")?;
                let max_edge = args
                    .get("max_edge")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(640)
                    .clamp(320, 2560) as u32;
                let include_thumbnails = args
                    .get("include_thumbnails")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let modes = client.list_display_modes(&target.id).await.ok();
                let (meta, b64) = self
                    .capture_and_issue_snapshot(&client, &target, max_edge, None)
                    .await?;
                let displays: Vec<Value> = client
                    .cached_targets()
                    .into_iter()
                    .map(|t| {
                        json!({
                            "target_id": t.id,
                            "name": t.name,
                            "resolution": t.resolution,
                            "refresh_rate": t.refresh_rate,
                            "node_kind": t.capabilities.node_kind,
                        })
                    })
                    .collect();
                let mut payload = json!({
                    "ok": true,
                    "snapshot_token": meta.token,
                    "epoch": meta.epoch,
                    "width": meta.snapshot_w,
                    "height": meta.snapshot_h,
                    "monitor_width": meta.monitor_w,
                    "monitor_height": meta.monitor_h,
                    "monitor_size": [meta.monitor_w, meta.monitor_h],
                    "snapshot_size": [meta.snapshot_w, meta.snapshot_h],
                    "displays": displays,
                    "display_modes": modes,
                });
                if include_thumbnails {
                    payload["mime_type"] = json!("image/png");
                    payload["image_base64"] = json!(b64);
                }
                Ok((payload, IdemDeliveryState::Acked))
            }
            "kuku_wait_ui" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_not_paused(&client.host_id)?;
                if target.capabilities.node_kind == RemoteNodeKind::LinuxServer
                    || target.resolution.0 == 0
                {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "headless server has no GUI semantic tree",
                        false,
                        false,
                    ));
                }
                check_target_mcp_scope(&target, "screen_capture")?;
                let supports_a11y = target
                    .capabilities
                    .mcp
                    .as_ref()
                    .map(|m| m.supports_a11y_tree)
                    .unwrap_or(false);
                if !supports_a11y {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "target does not expose semantic accessibility tree (supports_a11y_tree=false)",
                        false,
                        false,
                    ));
                }
                let sel_text = args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                let sel_res = args
                    .get("resource_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                let sel_desc = args
                    .get("content_desc")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                if sel_text.is_none() && sel_res.is_none() && sel_desc.is_none() {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "kuku_wait_ui requires at least one selector: 'text', 'resource_id', or 'content_desc'",
                        false,
                        false,
                    ));
                }
                let wait_absent = args
                    .get("state")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case("absent"));
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(5_000)
                    .clamp(200, 30_000);
                let poll_ms = args
                    .get("poll_interval_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(250)
                    .clamp(100, 2_000);
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
                loop {
                    let _ = self.require_not_paused(&client.host_id)?;
                    let (root_window, mon_w, mon_h, raw_nodes, _truncated) = client
                        .inspect_ui_tree(&target.id, 8, 192, false, true)
                        .await
                        .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                    let (safe_mon_w, safe_mon_h) =
                        resolve_ui_tree_coord_dims(mon_w, mon_h, target.resolution);
                    let matched = raw_nodes.iter().find(|n| {
                        let t_ok = sel_text.as_ref().is_none_or(|q| {
                            n.title.to_ascii_lowercase().contains(q)
                                || n.value.to_ascii_lowercase().contains(q)
                        });
                        let r_ok = sel_res
                            .as_ref()
                            .is_none_or(|q| n.id.to_ascii_lowercase().contains(q));
                        let d_ok = sel_desc.as_ref().is_none_or(|q| {
                            n.title.to_ascii_lowercase().contains(q)
                                || n.role.to_ascii_lowercase().contains(q)
                                || n.value.to_ascii_lowercase().contains(q)
                        });
                        t_ok && r_ok && d_ok
                    });
                    if wait_absent && matched.is_none() {
                        return Ok((
                            json!({
                                "ok": true,
                                "state": "absent",
                                "root_window": root_window,
                                "elapsed_ms": t0.elapsed().as_millis() as u64,
                            }),
                            IdemDeliveryState::Acked,
                        ));
                    }
                    if !wait_absent
                        && let Some(n) = matched
                    {
                        let triad = self.triad_for(&client.host_id);
                        let seq = self.next_snap_seq.fetch_add(1, Ordering::Relaxed);
                        let token = format!(
                            "snap_{}_{}",
                            seq,
                            &uuid::Uuid::new_v4().simple().to_string()[..12]
                        );
                        let now_inst = Instant::now();
                        self.snapshots.insert(SnapshotMeta {
                            token: token.clone(),
                            host_id: client.host_id.clone(),
                            target_id: target.id.clone(),
                            epoch: triad.epoch,
                            snapshot_w: safe_mon_w,
                            snapshot_h: safe_mon_h,
                            crop_x: 0,
                            crop_y: 0,
                            crop_w: safe_mon_w,
                            crop_h: safe_mon_h,
                            monitor_w: safe_mon_w,
                            monitor_h: safe_mon_h,
                            frame_seq: client.frames.latest_seq().unwrap_or(1),
                            refresh_hz: target.refresh_rate.max(30),
                            dhash64: None,
                            origin_dhash64: None,
                            captured_at_ms: now_epoch_ms(),
                            first_issued_at: now_inst,
                            issued_at: now_inst,
                        });
                        let [bx, by, bw, bh] = n.bounds;
                        let cx = (i64::from(bx) + i64::from(bw.max(0)) / 2)
                            .clamp(0, safe_mon_w.saturating_sub(1) as i64) as u32;
                        let cy = (i64::from(by) + i64::from(bh.max(0)) / 2)
                            .clamp(0, safe_mon_h.saturating_sub(1) as i64) as u32;
                        return Ok((
                            json!({
                                "ok": true,
                                "state": "present",
                                "snapshot_token": token,
                                "epoch": triad.epoch,
                                "root_window": root_window,
                                "elapsed_ms": t0.elapsed().as_millis() as u64,
                                "node": {
                                    "id": n.id,
                                    "role": n.role,
                                    "title": n.title,
                                    "value": n.value,
                                    "bounds": n.bounds,
                                    "center": [cx, cy],
                                    "clickable": n.clickable,
                                }
                            }),
                            IdemDeliveryState::Acked,
                        ));
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(McpStructuredError::new(
                            "TIMEOUT",
                            format!("kuku_wait_ui timed out after {timeout_ms}ms"),
                            true,
                            false,
                        ));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(poll_ms)).await;
                }
            }
            "kuku_semantic_act" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let triad = self.require_operate_mode(&client.host_id)?;
                if target.capabilities.node_kind == RemoteNodeKind::LinuxServer
                    || target.resolution.0 == 0
                {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "headless server has no GUI semantic tree",
                        false,
                        false,
                    ));
                }
                check_target_mcp_scope(&target, "gui_input")?;
                let supports_a11y = target
                    .capabilities
                    .mcp
                    .as_ref()
                    .map(|m| m.supports_a11y_tree)
                    .unwrap_or(false);
                if !supports_a11y {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "target does not expose semantic accessibility tree (supports_a11y_tree=false)",
                        false,
                        false,
                    ));
                }
                if let Some(snap_tok) = args
                    .get("snapshot_token")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let _ = self
                        .validate_or_elastic_renew_snapshot(
                            &client,
                            &target,
                            snap_tok,
                            triad.epoch,
                        )
                        .await?;
                }
                let action = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("tap")
                    .trim()
                    .to_ascii_lowercase();
                let sel_text = args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                let sel_res = args
                    .get("resource_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                let sel_desc = args
                    .get("content_desc")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                if sel_text.is_none() && sel_res.is_none() && sel_desc.is_none() {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        "kuku_semantic_act requires at least one selector: 'text', 'resource_id', or 'content_desc'",
                        false,
                        false,
                    ));
                }
                let (_, mon_w, mon_h, raw_nodes, _) = client
                    .inspect_ui_tree(&target.id, 8, 192, false, true)
                    .await
                    .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                let (safe_mon_w, safe_mon_h) =
                    resolve_ui_tree_coord_dims(mon_w, mon_h, target.resolution);
                let found = raw_nodes
                    .into_iter()
                    .find(|n| {
                        let t_ok = sel_text.as_ref().is_none_or(|q| {
                            n.title.to_ascii_lowercase().contains(q)
                                || n.value.to_ascii_lowercase().contains(q)
                        });
                        let r_ok = sel_res
                            .as_ref()
                            .is_none_or(|q| n.id.to_ascii_lowercase().contains(q));
                        let d_ok = sel_desc.as_ref().is_none_or(|q| {
                            n.title.to_ascii_lowercase().contains(q)
                                || n.role.to_ascii_lowercase().contains(q)
                                || n.value.to_ascii_lowercase().contains(q)
                        });
                        t_ok && r_ok && d_ok
                    })
                    .ok_or_else(|| {
                        McpStructuredError::new(
                            "UI_NODE_NOT_FOUND",
                            "no UI node matched the provided selector",
                            true,
                            false,
                        )
                    })?;
                let [bx, by, bw, bh] = found.bounds;
                let cx = (i64::from(bx) + i64::from(bw.max(0)) / 2)
                    .clamp(0, safe_mon_w.saturating_sub(1) as i64) as u32;
                let cy = (i64::from(by) + i64::from(bh.max(0)) / 2)
                    .clamp(0, safe_mon_h.saturating_sub(1) as i64) as u32;
                let nx = ((cx as f64 / safe_mon_w as f64) * 65535.0).round() as i32;
                let ny = ((cy as f64 / safe_mon_h as f64) * 65535.0).round() as i32;
                let is_touch = matches!(
                    target.capabilities.node_kind,
                    RemoteNodeKind::AndroidDevice | RemoteNodeKind::KukuVmInstance | RemoteNodeKind::HarmonyOsMobile
                );

                match action.as_str() {
                    "tap" | "click" => {
                        if is_touch {
                            client
                                .send_input_now(&KrpInputPacket::Multitouch {
                                    normalized: true,
                                    slots: vec![TouchSlotCommand {
                                        slot: 0,
                                        tracking_id: 1,
                                        x: nx.max(0) as u32,
                                        y: ny.max(0) as u32,
                                        pressure: 512,
                                    }],
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                            tokio::time::sleep(std::time::Duration::from_millis(35)).await;
                            client
                                .send_input_now(&KrpInputPacket::Multitouch {
                                    normalized: true,
                                    slots: vec![TouchSlotCommand {
                                        slot: 0,
                                        tracking_id: -1,
                                        x: nx.max(0) as u32,
                                        y: ny.max(0) as u32,
                                        pressure: 0,
                                    }],
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        } else {
                            client
                                .send_input_now(&KrpInputPacket::PointerMouse {
                                    relative: false,
                                    buttons: 1,
                                    x_or_dx: nx,
                                    y_or_dy: ny,
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                            client
                                .send_input_now(&KrpInputPacket::PointerMouse {
                                    relative: false,
                                    buttons: 0,
                                    x_or_dx: nx,
                                    y_or_dy: ny,
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        }
                    }
                    "long_press" => {
                        let hold_ms = args
                            .get("duration_ms")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(650)
                            .clamp(250, 3_000);
                        if is_touch {
                            client
                                .send_input_now(&KrpInputPacket::Multitouch {
                                    normalized: true,
                                    slots: vec![TouchSlotCommand {
                                        slot: 0,
                                        tracking_id: 1,
                                        x: nx.max(0) as u32,
                                        y: ny.max(0) as u32,
                                        pressure: 512,
                                    }],
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                            tokio::time::sleep(std::time::Duration::from_millis(hold_ms)).await;
                            client
                                .send_input_now(&KrpInputPacket::Multitouch {
                                    normalized: true,
                                    slots: vec![TouchSlotCommand {
                                        slot: 0,
                                        tracking_id: -1,
                                        x: nx.max(0) as u32,
                                        y: ny.max(0) as u32,
                                        pressure: 0,
                                    }],
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        } else {
                            client
                                .send_input_now(&KrpInputPacket::PointerMouse {
                                    relative: false,
                                    buttons: 1,
                                    x_or_dx: nx,
                                    y_or_dy: ny,
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                            tokio::time::sleep(std::time::Duration::from_millis(hold_ms)).await;
                            client
                                .send_input_now(&KrpInputPacket::PointerMouse {
                                    relative: false,
                                    buttons: 0,
                                    x_or_dx: nx,
                                    y_or_dy: ny,
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        }
                    }
                    "type" => {
                        let input_text = required_str(args, "input_text")?;
                        if input_text.len() > MAX_MCP_TEXT_INPUT_BYTES {
                            return Err(McpStructuredError::new(
                                "MESSAGE_TOO_LARGE",
                                "input_text exceeds maximum allowed length",
                                false,
                                false,
                            ));
                        }
                        if is_touch {
                            client
                                .send_input_now(&KrpInputPacket::Multitouch {
                                    normalized: true,
                                    slots: vec![TouchSlotCommand {
                                        slot: 0,
                                        tracking_id: 1,
                                        x: nx.max(0) as u32,
                                        y: ny.max(0) as u32,
                                        pressure: 512,
                                    }],
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                            client
                                .send_input_now(&KrpInputPacket::Multitouch {
                                    normalized: true,
                                    slots: vec![TouchSlotCommand {
                                        slot: 0,
                                        tracking_id: -1,
                                        x: nx.max(0) as u32,
                                        y: ny.max(0) as u32,
                                        pressure: 0,
                                    }],
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        } else {
                            client
                                .send_input_now(&KrpInputPacket::PointerMouse {
                                    relative: false,
                                    buttons: 1,
                                    x_or_dx: nx,
                                    y_or_dy: ny,
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                            client
                                .send_input_now(&KrpInputPacket::PointerMouse {
                                    relative: false,
                                    buttons: 0,
                                    x_or_dx: nx,
                                    y_or_dy: ny,
                                })
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                        client.ensure_input_target_bound(Some(&target.id));
                        client
                            .send_text_commit(input_text)
                            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                    }
                    other => {
                        return Err(McpStructuredError::new(
                            "INVALID_ARGUMENT",
                            format!("unsupported semantic action '{other}'; expected tap|click|long_press|type"),
                            false,
                            false,
                        ));
                    }
                }
                Ok((
                    json!({
                        "ok": true,
                        "action": action,
                        "node_id": found.id,
                        "node_title": found.title,
                        "center": [cx, cy],
                    }),
                    IdemDeliveryState::Delivered,
                ))
            }
            "kuku_release_inputs" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_operate_mode(&client.host_id)?;
                if target.capabilities.node_kind == RemoteNodeKind::LinuxServer {
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "headless server has no GUI input device to release",
                        false,
                        false,
                    ));
                }
                client.release_held_inputs_now();
                Ok((
                    json!({ "ok": true, "released": true, "host_id": client.host_id }),
                    IdemDeliveryState::Delivered,
                ))
            }
            "kuku_system_act" => {
                let (client, target) = self.resolve_client_and_target(args).await?;
                let _ = self.require_operate_mode(&client.host_id)?;
                let action = required_str(args, "action")?.trim().to_ascii_lowercase();
                if !matches!(
                    action.as_str(),
                    "home" | "back" | "recents" | "lock_screen" | "ctrl_alt_del" | "sleep" | "hibernate"
                ) {
                    return Err(McpStructuredError::new(
                        "INVALID_ARGUMENT",
                        format!(
                            "unsupported system action '{action}'; expected home|back|recents|lock_screen|ctrl_alt_del|sleep|hibernate"
                        ),
                        false,
                        false,
                    ));
                }
                if target.capabilities.node_kind == RemoteNodeKind::LinuxServer {
                    if matches!(action.as_str(), "sleep" | "hibernate") {
                        check_target_mcp_scope(&target, "terminal_exec")?;
                        let _ = client
                            .send_key_combo(&target.id, &action)
                            .await
                            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        return Ok((
                            json!({ "ok": true, "action": action, "host_id": client.host_id }),
                            IdemDeliveryState::Delivered,
                        ));
                    }
                    return Err(McpStructuredError::new(
                        "CAPABILITY_UNSUPPORTED",
                        "headless server supports only 'sleep' and 'hibernate' system actions",
                        false,
                        false,
                    ));
                }
                check_target_mcp_scope(&target, "gui_input")?;
                let is_mobile_target = matches!(
                    target.capabilities.node_kind,
                    RemoteNodeKind::AndroidDevice | RemoteNodeKind::KukuVmInstance | RemoteNodeKind::HarmonyOsMobile
                );
                match action.as_str() {
                    "home" => {
                        if is_mobile_target {
                            client
                                .send_nav_action(kuku_proto::NavActionCode::Home)
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        } else {
                            let _ = client
                                .send_key_combo(&target.id, "show_desktop")
                                .await
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        }
                    }
                    "back" => {
                        if is_mobile_target {
                            client
                                .send_nav_action(kuku_proto::NavActionCode::Back)
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        } else {
                            let _ = dispatch_parsed_key_chord(&client, &target.id, "escape", &[]).await?;
                        }
                    }
                    "recents" => {
                        if is_mobile_target {
                            client
                                .send_nav_action(kuku_proto::NavActionCode::Recents)
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        } else {
                            let _ = client
                                .send_key_combo(&target.id, "mission_control")
                                .await
                                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                        }
                    }
                    "lock_screen" | "ctrl_alt_del" | "sleep" | "hibernate" => {
                        let _ = client
                            .send_key_combo(&target.id, &action)
                            .await
                            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                    }
                    _ => {}
                }
                Ok((
                    json!({ "ok": true, "action": action, "host_id": client.host_id }),
                    IdemDeliveryState::Delivered,
                ))
            }
            unknown => {
                if let Some(suggestion) = suggest_closest_mcp_tool(unknown) {
                    Err(McpStructuredError::new(
                        "UNKNOWN_TOOL",
                        format!("unknown MCP tool '{unknown}'; did you mean '{suggestion}'?"),
                        false,
                        false,
                    )
                    .with_details(json!({ "did_you_mean": suggestion })))
                } else {
                    Err(McpStructuredError::new(
                        "UNKNOWN_TOOL",
                        format!("unknown MCP tool '{unknown}'"),
                        false,
                        false,
                    ))
                }
            }
        }
    }

    fn enrich_device_session_fields(
        &self,
        host_id: &str,
        live_known_paths: Option<&KnownUserPaths>,
        obj: &mut serde_json::Map<String, Value>,
    ) {
        let (triad, rem_ms) = if host_id.is_empty() {
            (McpSessionTriad::default(), None)
        } else {
            self.effective_triad_and_lease(host_id, false)
        };
        obj.insert("mode".to_owned(), json!(triad.mode));
        obj.insert("mode_lease_remaining_ms".to_owned(), json!(rem_ms));
        obj.insert("session_state".to_owned(), json!(triad));
        if let Some(kp) = live_known_paths {
            obj.insert("known_paths".to_owned(), json!(kp));
        } else if !obj.contains_key("known_paths") {
            let from_targets = obj
                .get("targets")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter().find_map(|t| {
                        t.get("capabilities")
                            .and_then(|c| c.get("terminal"))
                            .and_then(|tc| tc.get("known_paths"))
                            .filter(|kp| !kp.is_null())
                            .cloned()
                    })
                })
                .unwrap_or(Value::Null);
            obj.insert("known_paths".to_owned(), from_targets);
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_clipboard_paste(
        &self,
        client: &Arc<KrpRemoteClient>,
        target: &RemoteTargetSummary,
        raw_text: &str,
        line_ending: &str,
        shortcut: &str,
        sync_delay_ms: u64,
        restore_clipboard: bool,
        press_enter: bool,
    ) -> Result<(Value, IdemDeliveryState), McpStructuredError> {
        if !target.capabilities.transfer.clipboard_sync {
            return Err(McpStructuredError::new(
                "CAPABILITY_UNSUPPORTED",
                "target does not support system clipboard sync; use kuku_keyboard_type with method='unicode'",
                false,
                false,
            ));
        }
        let normalized_text = match line_ending {
            "" | "preserve" => raw_text.to_owned(),
            "lf" => raw_text.replace("\r\n", "\n").replace('\r', "\n"),
            "crlf" => raw_text
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\n', "\r\n"),
            other => {
                return Err(McpStructuredError::new(
                    "INVALID_ARGUMENT",
                    format!("line_ending must be 'preserve', 'lf', or 'crlf', got '{other}'"),
                    false,
                    false,
                ));
            }
        };
        if normalized_text.len() > MAX_MCP_CLIPBOARD_WRITE_BYTES {
            return Err(McpStructuredError::new(
                "MESSAGE_TOO_LARGE",
                format!(
                    "paste text exceeds {} KiB clipboard limit; use kuku_fs_write_text for larger payloads",
                    MAX_MCP_CLIPBOARD_WRITE_BYTES / 1024
                ),
                false,
                false,
            ));
        }
        let (resolved_shortcut_name, chord_str) = match shortcut {
            "" | "auto" => {
                if target.capabilities.node_kind == RemoteNodeKind::MacOsDesktop {
                    ("cmd_v", "cmd+v")
                } else {
                    ("ctrl_v", "ctrl+v")
                }
            }
            "ctrl_v" => ("ctrl_v", "ctrl+v"),
            "cmd_v" => ("cmd_v", "cmd+v"),
            "shift_insert" => ("shift_insert", "shift+insert"),
            "ctrl_shift_v" => ("ctrl_shift_v", "ctrl+shift+v"),
            other => {
                return Err(McpStructuredError::new(
                    "INVALID_ARGUMENT",
                    format!(
                        "shortcut must be 'auto', 'ctrl_v', 'cmd_v', 'shift_insert', or 'ctrl_shift_v', got '{other}'"
                    ),
                    false,
                    false,
                ));
            }
        };

        let prior_clipboard = if restore_clipboard {
            client.get_clipboard(&target.id).await.ok()
        } else {
            None
        };

        client
            .set_clipboard(&target.id, &normalized_text)
            .await
            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;

        if sync_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(sync_delay_ms)).await;
        }

        let (_, mut delivery_state) =
            dispatch_parsed_key_chord(client, &target.id, chord_str, &[]).await?;

        if press_enter {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let (_, enter_state) =
                dispatch_parsed_key_chord(client, &target.id, "enter", &[]).await?;
            delivery_state = enter_state;
        }

        let mut did_restore = false;
        if let Some(prev) = prior_clipboard {
            tokio::time::sleep(Duration::from_millis(150)).await;
            did_restore = client.set_clipboard(&target.id, &prev).await.is_ok();
        }

        Ok((
            json!({
                "ok": true,
                "chars_pasted": normalized_text.chars().count(),
                "shortcut": resolved_shortcut_name,
                "sync_delay_ms": sync_delay_ms,
                "restored_clipboard": did_restore,
                "pressed_enter": press_enter,
                "confirmation": delivery_state,
            }),
            delivery_state,
        ))
    }

    async fn resolve_capture_crop_rect(
        &self,
        client: &Arc<KrpRemoteClient>,
        target: &RemoteTargetSummary,
        current_epoch: u64,
        raw_rect: kuku_proto::CropRect,
        parent_token_opt: Option<&str>,
    ) -> Result<kuku_proto::CropRect, McpStructuredError> {
        let key = (client.host_id.clone(), target.id.clone());
        let cached_fb_geom = self
            .last_framebuffer_geometry
            .lock()
            .ok()
            .and_then(|g| g.get(&key).copied());

        if let Some(parent_tok) = parent_token_opt {
            let (parent, _) = self.snapshots.lookup_for_elastic_validation(
                parent_tok,
                &client.host_id,
                &target.id,
                current_epoch,
                now_epoch_ms(),
                None,
            )?;
            if raw_rect.x >= parent.snapshot_w || raw_rect.y >= parent.snapshot_h {
                return Err(McpStructuredError::new(
                    "COORD_OUT_OF_BOUNDS",
                    format!(
                        "rect origin ({}, {}) falls outside parent_snapshot_token '{}' dimensions {}x{}",
                        raw_rect.x, raw_rect.y, parent_tok, parent.snapshot_w, parent.snapshot_h
                    ),
                    false,
                    false,
                ));
            }
            let sx = (parent.crop_w.max(1) as f64) / (parent.snapshot_w.max(1) as f64);
            let sy = (parent.crop_h.max(1) as f64) / (parent.snapshot_h.max(1) as f64);
            let mut mx = (parent.crop_x as f64 + raw_rect.x as f64 * sx).floor().max(0.0) as u32;
            let mut my = (parent.crop_y as f64 + raw_rect.y as f64 * sy).floor().max(0.0) as u32;
            let mut mw = ((raw_rect.width as f64 * sx).round() as u32)
                .max(1)
                .min(parent.monitor_w.saturating_sub(mx))
                .max(1);
            let mut mh = ((raw_rect.height as f64 * sy).round() as u32)
                .max(1)
                .min(parent.monitor_h.saturating_sub(my))
                .max(1);

            // If parent came from logical AX UI tree (e.g. macOS Retina 1440x900 logical vs 2880x1800 framebuffer),
            // probe or use cached framebuffer dimensions so `rect` maps accurately to physical capture pixels!
            let fb_dims = if let Some(fb) = cached_fb_geom {
                Some(fb)
            } else if parent.dhash64.is_none() {
                self.capture_and_issue_snapshot_inner(client, target, 320, None, false)
                    .await
                    .ok()
                    .map(|(m, _)| (m.monitor_w, m.monitor_h))
            } else {
                None
            };
            if let Some((fb_w, fb_h)) = fb_dims
                && (fb_w != parent.monitor_w || fb_h != parent.monitor_h)
                && parent.monitor_w > 0
                && parent.monitor_h > 0
            {
                let rx = fb_w as f64 / parent.monitor_w as f64;
                let ry = fb_h as f64 / parent.monitor_h as f64;
                mx = ((mx as f64 * rx).round() as u32).min(fb_w.saturating_sub(1));
                my = ((my as f64 * ry).round() as u32).min(fb_h.saturating_sub(1));
                mw = ((mw as f64 * rx).round() as u32)
                    .max(1)
                    .min(fb_w.saturating_sub(mx))
                    .max(1);
                mh = ((mh as f64 * ry).round() as u32)
                    .max(1)
                    .min(fb_h.saturating_sub(my))
                    .max(1);
            }
            return Ok(kuku_proto::CropRect {
                x: mx,
                y: my,
                width: mw,
                height: mh,
            });
        }

        // If no prior framebuffer snapshot was ever captured on this target, the caller only had
        // `target.resolution` (which may be logical points on macOS Retina). Probe framebuffer geometry once
        // and auto-scale logical rects when framebuffer size differs from `target.resolution`.
        if cached_fb_geom.is_none()
            && target.resolution.0 > 0
            && target.resolution.1 > 0
            && let Ok((probe_meta, _)) = self
                .capture_and_issue_snapshot_inner(client, target, 320, None, false)
                .await
        {
            let (tw, th) = target.resolution;
            let (fb_w, fb_h) = (probe_meta.monitor_w, probe_meta.monitor_h);
            if (fb_w != tw || fb_h != th)
                && raw_rect.x.saturating_add(raw_rect.width) <= tw
                && raw_rect.y.saturating_add(raw_rect.height) <= th
            {
                let rx = fb_w as f64 / tw as f64;
                let ry = fb_h as f64 / th as f64;
                let mx = ((raw_rect.x as f64 * rx).round() as u32).min(fb_w.saturating_sub(1));
                let my = ((raw_rect.y as f64 * ry).round() as u32).min(fb_h.saturating_sub(1));
                let mw = ((raw_rect.width as f64 * rx).round() as u32)
                    .max(1)
                    .min(fb_w.saturating_sub(mx))
                    .max(1);
                let mh = ((raw_rect.height as f64 * ry).round() as u32)
                    .max(1)
                    .min(fb_h.saturating_sub(my))
                    .max(1);
                return Ok(kuku_proto::CropRect {
                    x: mx,
                    y: my,
                    width: mw,
                    height: mh,
                });
            }
        }

        Ok(raw_rect)
    }

    /// Validates `snapshot_token` at 0ms cost within `0..=30_000ms`, or performs elastic perceptual
    /// `dhash64` verification within `30_001..=300_000ms` (strictly capped at `first_issued_at <= 300s`):
    /// - Compares against immutable `origin_dhash64` so gradual pixel drift cannot accumulate across renewals.
    /// - Always verifies the exact `meta.is_cropped()` region regardless of `coord_space`.
    /// - Re-verifies live triad (`!paused`, `epoch == current_epoch`) and monitor geometry before renewing.
    async fn validate_or_elastic_renew_snapshot(
        &self,
        client: &Arc<KrpRemoteClient>,
        target: &RemoteTargetSummary,
        token: &str,
        current_epoch: u64,
    ) -> Result<(SnapshotMeta, bool), McpStructuredError> {
        let (meta, needs_renewal) = self.snapshots.lookup_for_elastic_validation(
            token,
            &client.host_id,
            &target.id,
            current_epoch,
            now_epoch_ms(),
            client.live_stream_frame_age_and_p95_ms(),
        )?;
        if !needs_renewal {
            return Ok((meta, false));
        }
        if meta.first_issued_at.elapsed() > Duration::from_millis(SNAPSHOT_ELASTIC_MAX_TTL_MS) {
            return Err(McpStructuredError::new(
                "SNAPSHOT_TOKEN_EXPIRED",
                "snapshot_token exceeded 300s hard lifetime ceiling; call kuku_screen_capture for a fresh view",
                false,
                false,
            ));
        }
        let origin_hash = meta.origin_dhash64.or(meta.dhash64).ok_or_else(|| {
            McpStructuredError::new(
                "SNAPSHOT_TOKEN_EXPIRED",
                "snapshot_token exceeded 30s fast TTL; call kuku_screen_capture for a fresh view",
                false,
                false,
            )
        })?;

        let verify_crop = if meta.is_cropped() {
            Some(kuku_proto::CropRect {
                x: meta.crop_x,
                y: meta.crop_y,
                width: meta.crop_w,
                height: meta.crop_h,
            })
        } else {
            None
        };
        let (verify_meta, _) = self
            .capture_and_issue_snapshot_inner(client, target, 640, verify_crop, false)
            .await?;

        let (live_triad, _) = self.effective_triad_and_lease(&client.host_id, false);
        if live_triad.paused {
            return Err(McpStructuredError::new(
                "PAUSED_BY_HUMAN",
                "human user paused AI operation during snapshot verification",
                false,
                false,
            ));
        }
        if live_triad.epoch != current_epoch
            || verify_meta.monitor_w != meta.monitor_w
            || verify_meta.monitor_h != meta.monitor_h
        {
            return Err(McpStructuredError::new(
                "SNAPSHOT_EXPIRED",
                "display resolution or session epoch changed during snapshot verification; call kuku_screen_capture for a fresh view",
                false,
                false,
            ));
        }

        if let Some(new_hash) = verify_meta.dhash64 {
            let dist = (origin_hash ^ new_hash).count_ones();
            if dist <= SNAPSHOT_ELASTIC_MAX_HAMMING
                && let Some(renewed) = self.snapshots.renew_in_place(
                    &meta.token,
                    &client.host_id,
                    &target.id,
                    current_epoch,
                    Some(new_hash),
                )
            {
                return Ok((renewed, true));
            }
            self.snapshots.insert(verify_meta.clone());
            return Err(McpStructuredError::new(
                "SNAPSHOT_CHANGED_SINCE_TOKEN",
                format!(
                    "screen changed perceptually since snapshot_token '{}' was captured (dhash64 hamming_distance={} > {}); inspect or retry with the new snapshot_token",
                    meta.token, dist, SNAPSHOT_ELASTIC_MAX_HAMMING
                ),
                true,
                false,
            )
            .with_details(json!({
                "previous_snapshot_token": meta.token,
                "snapshot_token": verify_meta.token,
                "hamming_distance": dist,
                "snapshot_size": [verify_meta.snapshot_w, verify_meta.snapshot_h],
                "monitor_size": [verify_meta.monitor_w, verify_meta.monitor_h],
                "crop_rect": {
                    "x": verify_meta.crop_x,
                    "y": verify_meta.crop_y,
                    "width": verify_meta.crop_w,
                    "height": verify_meta.crop_h,
                },
            })));
        }

        Err(McpStructuredError::new(
            "SNAPSHOT_TOKEN_EXPIRED",
            "snapshot_token exceeded 30s TTL and verification frame produced no perceptual hash; call kuku_screen_capture",
            false,
            false,
        ))
    }

    async fn ensure_mcp_term_attached(
        &self,
        client: &Arc<KrpRemoteClient>,
        target_id: &str,
        term_id: &str,
    ) -> Result<u16, McpStructuredError> {
        if let Ok(map) = self.attached_terms.lock()
            && let Some(existing) = map.get(&(client.host_id.clone(), term_id.to_owned())) {
                return Ok(existing.term_num);
            }
        // Pass `cols = 0, rows = 0` so MCP co-attaching preserves the human GUI's PTY geometry!
        let (summary, term_num, _, initial) = client
            .attach_terminal(target_id, term_id, 0, 0, None)
            .await
            .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
        if let Ok(mut map) = self.attached_terms.lock() {
            let mut vt = VtScreenBuffer::new(summary.cols.max(20), summary.rows.max(6));
            if !initial.is_empty() {
                vt.feed(&initial);
            }
            map.insert(
                (client.host_id.clone(), term_id.to_owned()),
                AttachedMcpTerm {
                    term_num,
                    read_cursor_chars: 0,
                    raw_accum: initial,
                    vt,
                },
            );
        }
        Ok(term_num)
    }

    async fn capture_and_issue_snapshot(
        &self,
        client: &Arc<KrpRemoteClient>,
        target: &RemoteTargetSummary,
        max_edge: u32,
        crop_opt: Option<kuku_proto::CropRect>,
    ) -> Result<(SnapshotMeta, String), McpStructuredError> {
        self.capture_and_issue_snapshot_inner(client, target, max_edge, crop_opt, true)
            .await
    }

    async fn capture_and_issue_snapshot_inner(
        &self,
        client: &Arc<KrpRemoteClient>,
        target: &RemoteTargetSummary,
        max_edge: u32,
        crop_opt: Option<kuku_proto::CropRect>,
        insert_token: bool,
    ) -> Result<(SnapshotMeta, String), McpStructuredError> {
        let (snap_w, snap_h, b64, mon_w, mon_h, frame_seq, dhash64) = match client
            .capture_snapshot_png_ex(&target.id, max_edge, crop_opt, true)
            .await
        {
            Ok(cap) => (
                cap.width,
                cap.height,
                cap.png_base64,
                cap.source_width.max(1),
                cap.source_height.max(1),
                if cap.frame_seq > 0 {
                    cap.frame_seq
                } else {
                    client.frames.latest_seq().unwrap_or(1)
                },
                cap.dhash64,
            ),
            Err(rpc_err)
                if rpc_err.contains("MCP_SCOPE_DENIED")
                    || rpc_err.contains("COORD_OUT_OF_BOUNDS")
                    || rpc_err.contains("INVALID_ARGUMENT") =>
            {
                return Err(McpStructuredError::from_backend_err(&rpc_err, false));
            }
            Err(_) => {
                if client.frames.latest().is_none() {
                    let _ = client.subscribe_stream(&target.id, 15).await;
                    let deadline =
                        tokio::time::Instant::now() + std::time::Duration::from_millis(600);
                    while client.frames.latest().is_none()
                        && tokio::time::Instant::now() < deadline
                    {
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    }
                    let _ = client.unsubscribe_stream().await;
                }
                let frame = client.frames.latest().ok_or_else(|| {
                    McpStructuredError::new(
                        "CAPTURE_UNAVAILABLE",
                        "no frame currently available from remote display",
                        true,
                        false,
                    )
                })?;
                let (roi_w, roi_h, cropped_owned) = if let Some(rect) = crop_opt {
                    let (cw, ch, cvec) =
                        crate::server::crop_rgba_subrect(&frame.rgba, frame.width, frame.height, rect)
                            .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
                    (cw, ch, Some(cvec))
                } else {
                    (frame.width, frame.height, None)
                };
                let roi_slice = cropped_owned.as_deref().unwrap_or(&frame.rgba);
                let dhash = crate::server::compute_rgba_dhash64(roi_slice, roi_w, roi_h);
                let mut cur_edge = max_edge;
                let (mut sw, mut sh, mut png_bytes) =
                    encode_downscaled_rgba_png(roi_slice, roi_w, roi_h, cur_edge)?;
                while png_bytes.len() > 2 * 1024 * 1024 && cur_edge > 320 {
                    cur_edge = ((cur_edge as u64 * 3) / 4).max(320) as u32;
                    let (nw, nh, next_png) =
                        encode_downscaled_rgba_png(roi_slice, roi_w, roi_h, cur_edge)?;
                    sw = nw;
                    sh = nh;
                    png_bytes = next_png;
                }
                (
                    sw,
                    sh,
                    base64_encode(&png_bytes),
                    frame.width,
                    frame.height,
                    frame.seq,
                    Some(dhash),
                )
            }
        };

        if let Ok(mut fb_geom) = self.last_framebuffer_geometry.lock() {
            let key = (client.host_id.clone(), target.id.clone());
            if let Some(&prev) = fb_geom.get(&key) {
                if prev != (mon_w, mon_h) {
                    fb_geom.insert(key, (mon_w, mon_h));
                    self.ui_bump_epoch(&client.host_id);
                }
            } else {
                fb_geom.insert(key, (mon_w, mon_h));
            }
        }

        let triad = self.triad_for(&client.host_id);
        let (crop_x, crop_y, crop_w, crop_h) = if let Some(rect) = crop_opt {
            let cx = rect.x.min(mon_w.saturating_sub(1));
            let cy = rect.y.min(mon_h.saturating_sub(1));
            let cw = rect.width.min(mon_w - cx).max(1);
            let ch = rect.height.min(mon_h - cy).max(1);
            (cx, cy, cw, ch)
        } else {
            (0, 0, mon_w, mon_h)
        };

        let seq = self.next_snap_seq.fetch_add(1, Ordering::Relaxed);
        let token = format!(
            "snap_{}_{}",
            seq,
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        let now_inst = Instant::now();
        let meta = SnapshotMeta {
            token,
            host_id: client.host_id.clone(),
            target_id: target.id.clone(),
            epoch: triad.epoch,
            snapshot_w: snap_w,
            snapshot_h: snap_h,
            crop_x,
            crop_y,
            crop_w,
            crop_h,
            monitor_w: mon_w,
            monitor_h: mon_h,
            frame_seq,
            refresh_hz: target.refresh_rate.max(30),
            dhash64,
            origin_dhash64: dhash64,
            captured_at_ms: now_epoch_ms(),
            first_issued_at: now_inst,
            issued_at: now_inst,
        };
        if insert_token {
            self.snapshots.insert(meta.clone());
        }
        Ok((meta, b64))
    }

    async fn apply_optional_post_observation(
        &self,
        args: &Value,
        client: &Arc<KrpRemoteClient>,
        target: &RemoteTargetSummary,
        base_snap: Option<&SnapshotMeta>,
        resp: &mut Value,
    ) -> Result<u64, McpStructuredError> {
        let observe_opt = args.get("observe_after_ms").and_then(|v| v.as_u64());
        let return_snapshot = args
            .get("return_snapshot")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if observe_opt.is_none() && !return_snapshot {
            return Ok(0);
        }
        let settle_ms = observe_opt.unwrap_or(160).min(3_000);
        if settle_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(settle_ms)).await;
        }
        let _ = self.require_not_paused(&client.host_id)?;
        let max_edge = args
            .get("max_edge")
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| {
                base_snap
                    .map(|s| u64::from(s.snapshot_w.max(s.snapshot_h).clamp(320, 2560)))
                    .unwrap_or(1280)
            })
            .clamp(320, 2560) as u32;
        let crop_opt = base_snap.and_then(|s| {
            if s.crop_x > 0 || s.crop_y > 0 || s.crop_w < s.monitor_w || s.crop_h < s.monitor_h {
                Some(kuku_proto::CropRect {
                    x: s.crop_x,
                    y: s.crop_y,
                    width: s.crop_w,
                    height: s.crop_h,
                })
            } else {
                None
            }
        });

        let (next_meta, next_b64) = self
            .capture_and_issue_snapshot(client, target, max_edge, crop_opt)
            .await?;
        resp["next_snapshot_token"] = json!(next_meta.token);
        resp["snapshot_width"] = json!(next_meta.snapshot_w);
        resp["snapshot_height"] = json!(next_meta.snapshot_h);
        resp["monitor_size"] = json!([next_meta.monitor_w, next_meta.monitor_h]);
        resp["crop_rect"] = json!({
            "x": next_meta.crop_x,
            "y": next_meta.crop_y,
            "width": next_meta.crop_w,
            "height": next_meta.crop_h,
        });
        if let (Some(h0), Some(h1)) = (base_snap.and_then(|s| s.dhash64), next_meta.dhash64) {
            let dist = (h0 ^ h1).count_ones();
            resp["screen_changed"] = json!(if dist >= 1 { "changed" } else { "unchanged" });
            resp["hamming_distance"] = json!(dist);
        } else if return_snapshot {
            resp["screen_changed"] = json!("captured");
        }
        if return_snapshot {
            resp["mime_type"] = json!("image/png");
            resp["image_base64"] = json!(next_b64);
        }
        Ok(settle_ms)
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_drag_or_swipe_primitive(
        &self,
        client: &Arc<KrpRemoteClient>,
        target: &RemoteTargetSummary,
        button_mask: u8,
        nx: i32,
        ny: i32,
        to_nx: i32,
        to_ny: i32,
        duration_ms: u64,
    ) -> Result<u64, McpStructuredError> {
        let steps = (duration_ms / 18).clamp(6, 28) as usize;
        let step_sleep = std::time::Duration::from_millis((duration_ms / steps as u64).max(5));
        let use_touch = target.capabilities.input.multitouch_slots > 0
            && !target.capabilities.input.relative_mouse
            && target.capabilities.desktop.is_none();

        if use_touch {
            let ux0 = nx.max(0) as u32;
            let uy0 = ny.max(0) as u32;
            client
                .send_input_now(&KrpInputPacket::Multitouch {
                    normalized: true,
                    slots: vec![TouchSlotCommand {
                        slot: 0,
                        tracking_id: 102,
                        x: ux0,
                        y: uy0,
                        pressure: 1000,
                    }],
                })
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            for i in 1..=steps {
                tokio::time::sleep(step_sleep).await;
                if let Err(mut mode_err) = self.require_operate_mode_active_step(&client.host_id) {
                    client.release_held_inputs_now();
                    mode_err.dirty = true;
                    return Err(mode_err);
                }
                let t = (i as f64) / (steps as f64);
                let cx = ((nx as f64) + ((to_nx - nx) as f64) * t).round().clamp(0.0, 65_535.0) as u32;
                let cy = ((ny as f64) + ((to_ny - ny) as f64) * t).round().clamp(0.0, 65_535.0) as u32;
                client
                    .send_input_now(&KrpInputPacket::Multitouch {
                        normalized: true,
                        slots: vec![TouchSlotCommand {
                            slot: 0,
                            tracking_id: 102,
                            x: cx,
                            y: cy,
                            pressure: 1000,
                        }],
                    })
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            }
            let pre_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
            client
                .send_input_now(&KrpInputPacket::Multitouch {
                    normalized: true,
                    slots: vec![TouchSlotCommand {
                        slot: 0,
                        tracking_id: -1,
                        x: to_nx.max(0) as u32,
                        y: to_ny.max(0) as u32,
                        pressure: 0,
                    }],
                })
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            return Ok(pre_ack);
        }

        // Desktop mouse drag: move -> button down -> interpolated drag moves -> button up
        client
            .send_input_now(&KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0,
                x_or_dx: nx,
                y_or_dy: ny,
            })
            .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;
        client
            .send_input_now(&KrpInputPacket::PointerMouse {
                relative: false,
                buttons: button_mask,
                x_or_dx: nx,
                y_or_dy: ny,
            })
            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
        for i in 1..=steps {
            tokio::time::sleep(step_sleep).await;
            if let Err(mut mode_err) = self.require_operate_mode_active_step(&client.host_id) {
                client.release_held_inputs_now();
                mode_err.dirty = true;
                return Err(mode_err);
            }
            let t = (i as f64) / (steps as f64);
            let cx = ((nx as f64) + ((to_nx - nx) as f64) * t).round().clamp(0.0, 65_535.0) as i32;
            let cy = ((ny as f64) + ((to_ny - ny) as f64) * t).round().clamp(0.0, 65_535.0) as i32;
            client
                .send_input_now(&KrpInputPacket::PointerMouse {
                    relative: false,
                    buttons: button_mask,
                    x_or_dx: cx,
                    y_or_dy: cy,
                })
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
        }
        let pre_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
        client
            .send_input_now(&KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0,
                x_or_dx: to_nx,
                y_or_dy: to_ny,
            })
            .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
        Ok(pre_ack)
    }

    fn create_private_mcp_tmp_subdir(&self) -> Result<PathBuf, McpStructuredError> {
        let data_dir = self.host.data_dir();
        if data_dir.as_os_str().is_empty() {
            return Err(McpStructuredError::new(
                "IO_ERROR",
                "MCP data directory is unavailable",
                false,
                false,
            ));
        }
        let base_tmp = data_dir.join("mcp_tmp");
        std::fs::create_dir_all(&base_tmp).map_err(|e| {
            McpStructuredError::new(
                "IO_ERROR",
                format!("failed to create mcp_tmp directory: {e}"),
                false,
                false,
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&base_tmp, std::fs::Permissions::from_mode(0o700));
        }
        let sub = base_tmp.join(uuid::Uuid::new_v4().simple().to_string());
        std::fs::create_dir_all(&sub).map_err(|e| {
            McpStructuredError::new(
                "IO_ERROR",
                format!("failed to create mcp_tmp session directory: {e}"),
                false,
                false,
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700));
        }
        Ok(sub)
    }

    /// Validates and canonicalizes a local file/directory path for `kuku_fs_upload` (`is_write = false`)
    /// or `kuku_fs_download` (`is_write = true`), defeating symlinks/dangling symlinks and blocking
    /// `<data_dir>` vault/session secrets plus sensitive credential/autostart directories.
    pub(crate) fn validate_local_mcp_transfer_path(
        &self,
        raw_path: &str,
        is_write: bool,
    ) -> Result<PathBuf, McpStructuredError> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err(McpStructuredError::new(
                "INVALID_ARGUMENT",
                "local path must be a non-empty string without NUL bytes",
                false,
                false,
            ));
        }
        let expanded = expand_local_home_and_env(trimmed);
        let p = PathBuf::from(&expanded);
        for comp in p.components() {
            if matches!(comp, std::path::Component::ParentDir) {
                return Err(McpStructuredError::new(
                    "PATH_TRAVERSAL_FORBIDDEN",
                    "local path must not contain '..'",
                    false,
                    false,
                ));
            }
        }
        let abs_p = if p.is_absolute() {
            p.clone()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&p))
                .unwrap_or_else(|_| p.clone())
        };

        let resolved = canonicalize_deepest_existing_ancestor(&abs_p)?;

        let data_dir = self.host.data_dir();
        if !data_dir.as_os_str().is_empty() {
            let resolved_data_dir =
                canonicalize_deepest_existing_ancestor(&data_dir).unwrap_or(data_dir.clone());
            if path_is_within_dir_case_aware(&resolved, &resolved_data_dir)
                || path_is_within_dir_case_aware(&abs_p, &data_dir)
            {
                return Err(McpStructuredError::new(
                    "FILESYSTEM_SCOPE_DENIED",
                    "access to KuKu Remote local vault/configuration data directory is forbidden via MCP file transfer",
                    false,
                    false,
                ));
            }
        }

        if is_sensitive_local_credential_or_autostart_path(&resolved)
            || is_sensitive_local_credential_or_autostart_path(&abs_p)
        {
            return Err(McpStructuredError::new(
                "FILESYSTEM_SCOPE_DENIED",
                "access to local SSH/GPG/AWS credentials or OS autostart directories is forbidden via MCP file transfer",
                false,
                false,
            ));
        }

        if !is_write && !resolved.is_file() {
            return Err(McpStructuredError::new(
                "FILE_NOT_FOUND",
                format!("local file does not exist: {}", p.display()),
                false,
                false,
            ));
        }

        Ok(resolved)
    }
}

fn wrap_ok_tool_result(payload: Value) -> Value {
    if let (Some("image/png"), Some(b64)) = (
        payload.get("mime_type").and_then(|v| v.as_str()),
        payload.get("image_base64").and_then(|v| v.as_str()),
    ) {
        let mut meta_only = payload.clone();
        if let Some(obj) = meta_only.as_object_mut() {
            obj.remove("image_base64");
        }
        return json!({
            "isError": false,
            "content": [
                {
                    "type": "text",
                    "text": serde_json::to_string_pretty(&meta_only).unwrap_or_default(),
                },
                {
                    "type": "image",
                    "data": b64,
                    "mimeType": "image/png",
                }
            ],
            "structuredContent": meta_only,
        });
    }
    json!({
        "isError": false,
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&payload).unwrap_or_default(),
        }],
        "structuredContent": payload,
    })
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, McpStructuredError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            McpStructuredError::new(
                "INVALID_ARGUMENT",
                format!("missing or empty required string argument '{key}'"),
                false,
                false,
            )
        })
}

fn required_f64(args: &Value, key: &str) -> Result<f64, McpStructuredError> {
    args.get(key)
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite())
        .ok_or_else(|| {
            McpStructuredError::new(
                "INVALID_ARGUMENT",
                format!("missing or non-finite numeric argument '{key}'"),
                false,
                false,
            )
        })
}

fn parse_optional_crop_rect(args: &Value) -> Result<Option<kuku_proto::CropRect>, McpStructuredError> {
    let Some(rect_val) = args.get("rect") else {
        return Ok(None);
    };
    if rect_val.is_null() {
        return Ok(None);
    }
    let obj = rect_val.as_object().ok_or_else(|| {
        McpStructuredError::new(
            "INVALID_ARGUMENT",
            "rect must be an object { x, y, width, height } in monitor pixels",
            false,
            false,
        )
    })?;
    let x = obj.get("x").and_then(|v| v.as_u64()).ok_or_else(|| {
        McpStructuredError::new("INVALID_ARGUMENT", "rect.x must be a non-negative integer", false, false)
    })? as u32;
    let y = obj.get("y").and_then(|v| v.as_u64()).ok_or_else(|| {
        McpStructuredError::new("INVALID_ARGUMENT", "rect.y must be a non-negative integer", false, false)
    })? as u32;
    let width = obj
        .get("width")
        .or_else(|| obj.get("w"))
        .and_then(|v| v.as_u64())
        .filter(|&w| w > 0)
        .ok_or_else(|| {
            McpStructuredError::new("INVALID_ARGUMENT", "rect.width must be > 0", false, false)
        })? as u32;
    let height = obj
        .get("height")
        .or_else(|| obj.get("h"))
        .and_then(|v| v.as_u64())
        .filter(|&h| h > 0)
        .ok_or_else(|| {
            McpStructuredError::new("INVALID_ARGUMENT", "rect.height must be > 0", false, false)
        })? as u32;
    Ok(Some(kuku_proto::CropRect {
        x,
        y,
        width,
        height,
    }))
}

fn check_target_mcp_scope(
    target: &RemoteTargetSummary,
    scope: &str,
) -> Result<(), McpStructuredError> {
    let Some(ref mcp) = target.capabilities.mcp else {
        return Ok(());
    };
    if !mcp.mcp_allowed {
        return Err(McpStructuredError::new(
            "MCP_SCOPE_DENIED",
            "controlled host has not enabled AI MCP control in Security Center",
            false,
            false,
        ));
    }
    let ok = match scope {
        "terminal_exec" => mcp.allow_terminal_exec,
        "file_read" => mcp.allow_file_read,
        "file_write" => mcp.allow_file_write,
        "screen_capture" => mcp.allow_screen_capture,
        "gui_input" => mcp.allow_gui_input,
        _ => true,
    };
    if !ok {
        return Err(McpStructuredError::new(
            "MCP_SCOPE_DENIED",
            format!("controlled host has not granted MCP permission '{scope}'"),
            false,
            false,
        ));
    }
    Ok(())
}

fn check_gui_input_capable(target: &RemoteTargetSummary) -> Result<(), McpStructuredError> {
    if target.capabilities.node_kind == RemoteNodeKind::LinuxServer || target.resolution.0 == 0 {
        return Err(McpStructuredError::new(
            "CAPABILITY_UNSUPPORTED",
            "headless Linux server does not support GUI pointer/keyboard injection; use kuku_term_* or kuku_exec_command",
            false,
            false,
        ));
    }
    check_target_mcp_scope(target, "gui_input")
}

async fn dispatch_pointer_or_touch_primitive(
    client: &Arc<KrpRemoteClient>,
    target: &RemoteTargetSummary,
    action: &str,
    button_mask: u8,
    nx: i32,
    ny: i32,
) -> Result<u64, McpStructuredError> {
    let use_touch = target.capabilities.input.multitouch_slots > 0
        && !target.capabilities.input.relative_mouse
        && target.capabilities.desktop.is_none();
    if use_touch {
        let ux = nx.max(0) as u32;
        let uy = ny.max(0) as u32;
        let tap_once = || async {
            client
                .send_input_now(&KrpInputPacket::Multitouch {
                    normalized: true,
                    slots: vec![TouchSlotCommand {
                        slot: 0,
                        tracking_id: 101,
                        x: ux,
                        y: uy,
                        pressure: 1000,
                    }],
                })
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            tokio::time::sleep(std::time::Duration::from_millis(28)).await;
            let pre_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
            client
                .send_input_now(&KrpInputPacket::Multitouch {
                    normalized: true,
                    slots: vec![TouchSlotCommand {
                        slot: 0,
                        tracking_id: -1,
                        x: ux,
                        y: uy,
                        pressure: 0,
                    }],
                })
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            Ok::<u64, McpStructuredError>(pre_ack)
        };
        return match action {
            "move" => Ok(client.latest_input_ack().map(|(s, _)| s).unwrap_or(0)),
            "down" => {
                let pre_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
                client
                    .send_input_now(&KrpInputPacket::Multitouch {
                        normalized: true,
                        slots: vec![TouchSlotCommand {
                            slot: 0,
                            tracking_id: 101,
                            x: ux,
                            y: uy,
                            pressure: 1000,
                        }],
                    })
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                Ok(pre_ack)
            }
            "up" => {
                let pre_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
                client
                    .send_input_now(&KrpInputPacket::Multitouch {
                        normalized: true,
                        slots: vec![TouchSlotCommand {
                            slot: 0,
                            tracking_id: -1,
                            x: ux,
                            y: uy,
                            pressure: 0,
                        }],
                    })
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                Ok(pre_ack)
            }
            "double_click" => {
                let _ = tap_once().await?;
                tokio::time::sleep(std::time::Duration::from_millis(45)).await;
                tap_once().await
            }
            _ => tap_once().await,
        };
    }

    let move_pkt = KrpInputPacket::PointerMouse {
        relative: false,
        buttons: 0,
        x_or_dx: nx,
        y_or_dy: ny,
    };
    let pre_move_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
    client
        .send_input_now(&move_pkt)
        .map_err(|e| McpStructuredError::from_backend_err(&e, false))?;

    match action {
        "move" => Ok(pre_move_ack),
        "down" => {
            let pre_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
            client
                .send_input_now(&KrpInputPacket::PointerMouse {
                    relative: false,
                    buttons: button_mask,
                    x_or_dx: nx,
                    y_or_dy: ny,
                })
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            Ok(pre_ack)
        }
        "up" => {
            let pre_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
            client
                .send_input_now(&KrpInputPacket::PointerMouse {
                    relative: false,
                    buttons: 0,
                    x_or_dx: nx,
                    y_or_dy: ny,
                })
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            Ok(pre_ack)
        }
        "double_click" => {
            let mut last_pre = pre_move_ack;
            for idx in 0..2 {
                client
                    .send_input_now(&KrpInputPacket::PointerMouse {
                        relative: false,
                        buttons: button_mask,
                        x_or_dx: nx,
                        y_or_dy: ny,
                    })
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                tokio::time::sleep(std::time::Duration::from_millis(24)).await;
                last_pre = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
                client
                    .send_input_now(&KrpInputPacket::PointerMouse {
                        relative: false,
                        buttons: 0,
                        x_or_dx: nx,
                        y_or_dy: ny,
                    })
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
                if idx == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(36)).await;
                }
            }
            Ok(last_pre)
        }
        _ => {
            client
                .send_input_now(&KrpInputPacket::PointerMouse {
                    relative: false,
                    buttons: button_mask,
                    x_or_dx: nx,
                    y_or_dy: ny,
                })
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let pre_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
            client
                .send_input_now(&KrpInputPacket::PointerMouse {
                    relative: false,
                    buttons: 0,
                    x_or_dx: nx,
                    y_or_dy: ny,
                })
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            Ok(pre_ack)
        }
    }
}

async fn await_optional_input_ack(
    client: &Arc<KrpRemoteClient>,
    prev_seq: u64,
    started: Instant,
) -> Result<(IdemDeliveryState, u64), McpStructuredError> {
    await_optional_input_ack_with_floor(client, prev_seq, started, 100).await
}

async fn await_optional_input_ack_with_floor(
    client: &Arc<KrpRemoteClient>,
    prev_seq: u64,
    started: Instant,
    min_wait_ms: u64,
) -> Result<(IdemDeliveryState, u64), McpStructuredError> {
    let base_wait_ms = (u64::from(client.handshake_rtt_ms).saturating_mul(2) + 80).clamp(100, 750);
    let wait_ms = base_wait_ms.max(min_wait_ms.min(2_500));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    while tokio::time::Instant::now() < deadline {
        if let Some((seq, pkt)) = client.latest_input_ack()
            && seq > prev_seq
        {
            return match pkt.status {
                InputAckStatus::Acked => Ok((
                    IdemDeliveryState::Acked,
                    started.elapsed().as_millis() as u64,
                )),
                InputAckStatus::RejectedPaused => Err(McpStructuredError::new(
                    "AGENT_SHIELD_PAUSED",
                    "remote host paused input injection",
                    false,
                    false,
                )),
                InputAckStatus::RejectedPermission => Err(McpStructuredError::new(
                    "PERM_ELEVATED_BLOCKED",
                    "remote OS blocked input injection (UAC secure desktop or missing accessibility permission)",
                    false,
                    false,
                )),
                InputAckStatus::Unsupported => Ok((
                    IdemDeliveryState::NotDelivered,
                    started.elapsed().as_millis() as u64,
                )),
            };
        }
        tokio::time::sleep(std::time::Duration::from_millis(8)).await;
    }
    Ok((
        IdemDeliveryState::Delivered,
        started.elapsed().as_millis() as u64,
    ))
}

fn parse_optional_fallback_mode(
    args: &Value,
) -> Result<Option<McpControlMode>, McpStructuredError> {
    let Some(raw) = args
        .get("fallback_mode")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    match raw {
        "view" => Ok(Some(McpControlMode::View)),
        "background" => Ok(Some(McpControlMode::Background)),
        other => Err(McpStructuredError::new(
            "INVALID_ARGUMENT",
            format!("fallback_mode must be 'view' or 'background', got '{other}'"),
            false,
            false,
        )),
    }
}

fn parse_optional_string_vec(
    args: &Value,
    key: &str,
) -> Result<Vec<String>, McpStructuredError> {
    let Some(val) = args.get(key) else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let arr = val.as_array().ok_or_else(|| {
        McpStructuredError::new(
            "INVALID_ARGUMENT",
            format!("'{key}' must be an array of strings"),
            false,
            false,
        )
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            McpStructuredError::new(
                "INVALID_ARGUMENT",
                format!("all elements of '{key}' must be strings"),
                false,
                false,
            )
        })?;
        out.push(s.to_owned());
    }
    Ok(out)
}

fn parse_optional_env_map(
    args: &Value,
    key: &str,
) -> Result<HashMap<String, String>, McpStructuredError> {
    let Some(val) = args.get(key) else {
        return Ok(HashMap::new());
    };
    if val.is_null() {
        return Ok(HashMap::new());
    }
    let obj = val.as_object().ok_or_else(|| {
        McpStructuredError::new(
            "INVALID_ARGUMENT",
            format!("'{key}' must be a JSON object mapping env var names to string values"),
            false,
            false,
        )
    })?;
    let mut out = HashMap::with_capacity(obj.len());
    for (k, v) in obj {
        let trimmed_k = k.trim();
        if trimmed_k.is_empty() || trimmed_k.contains('=') || trimmed_k.contains('\0') {
            return Err(McpStructuredError::new(
                "INVALID_ARGUMENT",
                format!("invalid environment variable name '{k}'"),
                false,
                false,
            ));
        }
        let s = match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => {
                return Err(McpStructuredError::new(
                    "INVALID_ARGUMENT",
                    format!("env['{k}'] must be a string"),
                    false,
                    false,
                ));
            }
        };
        out.insert(trimmed_k.to_owned(), s);
    }
    Ok(out)
}

/// Splits a remote file path into `(dest_dir_opt, filename)` without turning bare filenames like
/// `"hello.txt"` into `"/"`!
pub fn split_remote_dest_dir_and_filename(
    remote_path: &str,
) -> Result<(Option<String>, String), McpStructuredError> {
    let normalized = remote_path.trim().replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." || trimmed == "~" {
        return Err(McpStructuredError::new(
            "INVALID_ARGUMENT",
            format!("invalid remote file path '{remote_path}'"),
            false,
            false,
        ));
    }
    if trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        return Err(McpStructuredError::new(
            "INVALID_ARGUMENT",
            format!("remote file path '{remote_path}' names a drive root, not a file"),
            false,
            false,
        ));
    }
    if let Some((parent_raw, fname_raw)) = trimmed.rsplit_once('/') {
        let fname = fname_raw.trim();
        if fname.is_empty() || fname == "." || fname == ".." {
            return Err(McpStructuredError::new(
                "INVALID_ARGUMENT",
                format!("invalid filename in remote path '{remote_path}'"),
                false,
                false,
            ));
        }
        let dest_dir_opt = if parent_raw.is_empty() {
            Some("/".to_owned())
        } else if parent_raw == "." {
            None
        } else if parent_raw.len() == 2
            && parent_raw.as_bytes()[0].is_ascii_alphabetic()
            && parent_raw.as_bytes()[1] == b':'
        {
            Some(format!("{parent_raw}/"))
        } else {
            Some(parent_raw.to_owned())
        };
        Ok((dest_dir_opt, fname.to_owned()))
    } else {
        // Bare filename `"hello.txt"` -> `dest_dir = None` (uses remote host default home/shared dir, NEVER `"/"`!)
        Ok((None, trimmed.to_owned()))
    }
}

fn chunk_str_by_chars(text: &str, max_chars: usize) -> Vec<&str> {
    if text.is_empty() || max_chars == 0 {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut count = 0usize;
    for (idx, _) in text.char_indices() {
        if count == max_chars {
            chunks.push(&text[start..idx]);
            start = idx;
            count = 0;
        }
        count += 1;
    }
    if start < text.len() {
        chunks.push(&text[start..]);
    }
    chunks
}

fn ascii_char_to_usb_hid(ch: char) -> Option<(u16, u8)> {
    let shift = kuku_proto::HID_MOD_LSHIFT;
    let pair = match ch {
        '\r' | '\n' => (0x28, 0),
        '\t' => (0x2B, 0),
        '\x08' | '\x7f' => (0x2A, 0),
        ' ' => (0x2C, 0),
        'a'..='z' => (0x04 + u16::from(ch as u8 - b'a'), 0),
        'A'..='Z' => (0x04 + u16::from(ch.to_ascii_lowercase() as u8 - b'a'), shift),
        '1'..='9' => (0x1E + u16::from(ch as u8 - b'1'), 0),
        '0' => (0x27, 0),
        '!' => (0x1E, shift),
        '@' => (0x1F, shift),
        '#' => (0x20, shift),
        '$' => (0x21, shift),
        '%' => (0x22, shift),
        '^' => (0x23, shift),
        '&' => (0x24, shift),
        '*' => (0x25, shift),
        '(' => (0x26, shift),
        ')' => (0x27, shift),
        '-' => (0x2D, 0),
        '_' => (0x2D, shift),
        '=' => (0x2E, 0),
        '+' => (0x2E, shift),
        '[' => (0x2F, 0),
        '{' => (0x2F, shift),
        ']' => (0x30, 0),
        '}' => (0x30, shift),
        '\\' => (0x31, 0),
        '|' => (0x31, shift),
        ';' => (0x33, 0),
        ':' => (0x33, shift),
        '\'' => (0x34, 0),
        '"' => (0x34, shift),
        '`' => (0x35, 0),
        '~' => (0x35, shift),
        ',' => (0x36, 0),
        '<' => (0x36, shift),
        '.' => (0x37, 0),
        '>' => (0x37, shift),
        '/' => (0x38, 0),
        '?' => (0x38, shift),
        _ => return None,
    };
    Some(pair)
}

fn send_hid_chord_packets(
    client: &Arc<KrpRemoteClient>,
    modifiers: u8,
    usb_hid_usage: u16,
) -> Result<(), McpStructuredError> {
    let separate_mods = modifiers != 0 && !(0xE0..=0xE7).contains(&usb_hid_usage);
    if separate_mods {
        for bit in 0..8u8 {
            if (modifiers & (1u8 << bit)) != 0 {
                client
                    .send_input_now(&KrpInputPacket::HidKey {
                        usb_hid_usage: 0xE0 + u16::from(bit),
                        pressed: true,
                        modifiers,
                        lock_flags: 0,
                    })
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            }
        }
    }
    client
        .send_input_now(&KrpInputPacket::HidKey {
            usb_hid_usage,
            pressed: true,
            modifiers,
            lock_flags: 0,
        })
        .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
    client
        .send_input_now(&KrpInputPacket::HidKey {
            usb_hid_usage,
            pressed: false,
            modifiers,
            lock_flags: 0,
        })
        .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
    if separate_mods {
        for bit in (0..8u8).rev() {
            if (modifiers & (1u8 << bit)) != 0 {
                client
                    .send_input_now(&KrpInputPacket::HidKey {
                        usb_hid_usage: 0xE0 + u16::from(bit),
                        pressed: false,
                        modifiers: 0,
                        lock_flags: 0,
                    })
                    .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            }
        }
    }
    Ok(())
}

async fn dispatch_parsed_key_chord(
    client: &Arc<KrpRemoteClient>,
    target_id: &str,
    combo: &str,
    extra_modifiers: &[String],
) -> Result<(String, IdemDeliveryState), McpStructuredError> {
    let parsed = parse_key_chord(combo, extra_modifiers)
        .map_err(|msg| McpStructuredError::new("INVALID_ARGUMENT", msg, false, false))?;
    match parsed {
        ParsedKeyAction::SystemMacro(macro_name) => {
            let detail = client
                .send_key_combo(target_id, macro_name)
                .await
                .map_err(|e| McpStructuredError::from_backend_err(&e, true))?;
            Ok((detail, IdemDeliveryState::Acked))
        }
        ParsedKeyAction::HidChord {
            modifiers,
            usb_hid_usage,
            canonical,
        } => match client.send_key_combo(target_id, &canonical).await {
            Ok(detail) => Ok((detail, IdemDeliveryState::Acked)),
            Err(err_str) => {
                let lower = err_str.trim().to_ascii_lowercase();
                if lower.starts_with("unsupported ") || lower.contains(": unsupported ") {
                    let prev_ack = client.latest_input_ack().map(|(s, _)| s).unwrap_or(0);
                    let inject_start = Instant::now();
                    send_hid_chord_packets(client, modifiers, usb_hid_usage)?;
                    let (state, _) = await_optional_input_ack(client, prev_ack, inject_start).await?;
                    Ok((format!("hid_fallback:{canonical}"), state))
                } else {
                    Err(McpStructuredError::from_backend_err(&err_str, true))
                }
            }
        },
    }
}

fn expand_local_home_and_env(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "~"
        && let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
    {
        return home;
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
        && let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
    {
        return PathBuf::from(home).join(rest).to_string_lossy().into_owned();
    }
    if trimmed.len() >= 13 && trimmed[..13].eq_ignore_ascii_case("%userprofile%")
        && let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
    {
        let rest = trimmed[13..].trim_start_matches(['/', '\\']);
        if rest.is_empty() {
            return home;
        }
        return PathBuf::from(home).join(rest).to_string_lossy().into_owned();
    }
    trimmed.to_owned()
}

fn strip_windows_verbatim_prefix(p: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    p
}

/// Canonicalizes the deepest existing ancestor of `path` and re-attaches non-existing tail segments,
/// rejecting dangling symlinks along the path so symlink escapes to non-existent targets cannot bypass checks.
fn canonicalize_deepest_existing_ancestor(path: &Path) -> Result<PathBuf, McpStructuredError> {
    let mut cur: &Path = path;
    let mut tail_reverse: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canon) = std::fs::canonicalize(cur) {
            let mut rebuilt = strip_windows_verbatim_prefix(canon);
            for seg in tail_reverse.into_iter().rev() {
                rebuilt.push(seg);
            }
            return Ok(rebuilt);
        }
        if std::fs::symlink_metadata(cur)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(McpStructuredError::new(
                "FILESYSTEM_SCOPE_DENIED",
                format!(
                    "local transfer path traverses a broken or dangling symlink: {}",
                    cur.display()
                ),
                false,
                false,
            ));
        }
        let Some(name) = cur.file_name() else {
            return Ok(strip_windows_verbatim_prefix(path.to_path_buf()));
        };
        tail_reverse.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return Ok(strip_windows_verbatim_prefix(path.to_path_buf()));
        };
        if parent == cur {
            return Ok(strip_windows_verbatim_prefix(path.to_path_buf()));
        }
        cur = parent;
    }
}

fn path_is_within_dir_case_aware(candidate: &Path, protected_dir: &Path) -> bool {
    if candidate.starts_with(protected_dir) {
        return true;
    }
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        let cand_comps: Vec<String> = candidate
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        let prot_comps: Vec<String> = protected_dir
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        if !prot_comps.is_empty() && cand_comps.len() >= prot_comps.len() {
            return cand_comps[..prot_comps.len()] == prot_comps[..];
        }
    }
    false
}

fn is_sensitive_local_credential_or_autostart_path(path: &Path) -> bool {
    let lower_comps: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    for seg in &lower_comps {
        if matches!(seg.as_str(), ".ssh" | ".gnupg" | ".aws") {
            return true;
        }
    }
    for win in lower_comps.windows(2) {
        if win == ["library", "launchagents"]
            || win == ["library", "launchdaemons"]
            || win == [".config", "autostart"]
        {
            return true;
        }
    }
    for win in lower_comps.windows(3) {
        if win == [".config", "systemd", "user"] {
            return true;
        }
    }
    for win in lower_comps.windows(5) {
        if win == ["microsoft", "windows", "start menu", "programs", "startup"] {
            return true;
        }
    }
    false
}

pub fn normalize_loopback_bind_ip(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok("127.0.0.1".to_owned());
    }
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if unbracketed.eq_ignore_ascii_case("localhost") {
        return Ok("127.0.0.1".to_owned());
    }
    let ip = unbracketed
        .parse::<IpAddr>()
        .map_err(|_| format!("invalid bind_ip '{raw}'; expected loopback IP such as 127.0.0.1 or ::1"))?;
    if !ip.is_loopback() {
        return Err(format!(
            "non-loopback bind_ip '{raw}' is forbidden; bind_ip must be a loopback address (127.0.0.1 or ::1)"
        ));
    }
    Ok(ip.to_string())
}

fn is_sensitive_audit_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "snapshot_token"
            | "next_snapshot_token"
            | "parent_snapshot_token"
            | "baseline_snapshot_token"
            | "previous_snapshot_token"
    ) {
        return false;
    }
    if matches!(
        lower.as_str(),
        "authorization" | "credential" | "credentials" | "bearer"
    ) {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| {
            matches!(
                tok,
                "pin" | "pins" | "password" | "passwd" | "pwd" | "secret" | "secrets" | "token"
            )
        })
}

fn redact_sensitive_audit_value(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_audit_key(k) {
                    out.insert(k.clone(), Value::String("[REDACTED]".to_owned()));
                } else {
                    out.insert(k.clone(), redact_sensitive_audit_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(redact_sensitive_audit_value).collect()),
        Value::String(s) => {
            if s.contains("enc:v1:") || s.starts_with("Bearer ") || s.starts_with("bearer ") {
                Value::String("[REDACTED]".to_owned())
            } else {
                Value::String(s.clone())
            }
        }
        other => other.clone(),
    }
}

fn should_audit_mcp_tool(name: &str) -> bool {
    is_mutating_mcp_tool(name)
        || matches!(name, "kuku_connect" | "kuku_disconnect" | "kuku_set_mode")
}

#[allow(clippy::result_unit_err)]
pub fn check_json_depth(bytes: &[u8], max_depth: usize) -> Result<(), ()> {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    for &b in bytes {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > max_depth {
                    return Err(());
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    Ok(())
}

/// Minimal pure-Rust RGBA -> PNG encoder (zero external image crate needed) with aspect-preserving
/// box downscaling to `max_edge`.
fn encode_downscaled_rgba_png(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    max_edge: u32,
) -> Result<(u32, u32, Vec<u8>), McpStructuredError> {
    if src_w == 0 || src_h == 0 || src_rgba.len() < (src_w as usize) * (src_h as usize) * 4 {
        return Err(McpStructuredError::new(
            "CAPTURE_UNAVAILABLE",
            "invalid RGBA buffer dimensions",
            false,
            false,
        ));
    }
    let longest = src_w.max(src_h);
    let (dst_w, dst_h) = if longest > max_edge && max_edge > 0 {
        let ratio = (max_edge as f64) / (longest as f64);
        (
            ((src_w as f64 * ratio).round() as u32).max(1),
            ((src_h as f64 * ratio).round() as u32).max(1),
        )
    } else {
        (src_w, src_h)
    };

    let mut raw_scanlines = Vec::with_capacity((dst_h as usize) * (1 + (dst_w as usize) * 4));
    for dy in 0..dst_h {
        raw_scanlines.push(0u8); // PNG filter 0 (None)
        let sy = ((dy as u64 * src_h as u64) / dst_h as u64) as usize;
        for dx in 0..dst_w {
            let sx = ((dx as u64 * src_w as u64) / dst_w as u64) as usize;
            let off = (sy * (src_w as usize) + sx) * 4;
            raw_scanlines.extend_from_slice(&src_rgba[off..off + 4]);
        }
    }

    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw_scanlines)
        .map_err(|e| McpStructuredError::new("ENCODE_FAILED", e.to_string(), false, false))?;
    let idat = enc
        .finish()
        .map_err(|e| McpStructuredError::new("ENCODE_FAILED", e.to_string(), false, false))?;

    let mut png = Vec::with_capacity(64 + idat.len());
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&dst_w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&dst_h.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &idat);
    write_png_chunk(&mut png, b"IEND", &[]);
    Ok((dst_w, dst_h, png))
}

fn write_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut crc = 0xffff_ffffu32;
    for &b in tag.iter().chain(data.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

const ALL_CANONICAL_MCP_TOOLS: &[&str] = &[
    "kuku_list_devices",
    "kuku_connect",
    "kuku_disconnect",
    "kuku_capabilities",
    "kuku_set_mode",
    "kuku_open_panel",
    "kuku_exec_command",
    "kuku_term_list",
    "kuku_term_open",
    "kuku_term_write",
    "kuku_term_read",
    "kuku_term_signal",
    "kuku_term_resize",
    "kuku_term_close",
    "kuku_fs_list",
    "kuku_fs_stat",
    "kuku_fs_mkdir",
    "kuku_fs_delete",
    "kuku_fs_read_text",
    "kuku_fs_write_text",
    "kuku_fs_upload",
    "kuku_fs_download",
    "kuku_export_diag_logs",
    "kuku_tunnel_open",
    "kuku_tunnel_list",
    "kuku_tunnel_close",
    "kuku_system_state",
    "kuku_screen_capture",
    "kuku_pointer_action",
    "kuku_scroll",
    "kuku_keyboard_type",
    "kuku_paste_text",
    "kuku_keyboard_key",
    "kuku_action_sequence",
    "kuku_clipboard_get",
    "kuku_clipboard_set",
    "kuku_ui_tree",
    "kuku_capture_displays",
    "kuku_wait_ui",
    "kuku_semantic_act",
    "kuku_release_inputs",
    "kuku_system_act",
];

fn levenshtein_distance(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

pub fn suggest_closest_mcp_tool(unknown: &str) -> Option<&'static str> {
    let cleaned = unknown.trim().to_ascii_lowercase().replace('-', "_");
    if cleaned.is_empty() {
        return None;
    }
    let with_prefix = if cleaned.starts_with("kuku_") {
        cleaned.clone()
    } else {
        format!("kuku_{cleaned}")
    };
    match with_prefix.as_str() {
        "kuku_terminal_exec" | "kuku_exec" | "kuku_run" | "kuku_run_command" | "kuku_shell" => {
            return Some("kuku_exec_command");
        }
        "kuku_get_status" | "kuku_get_state" | "kuku_status" | "kuku_state" | "kuku_host_state" => {
            return Some("kuku_system_state");
        }
        "kuku_capture" | "kuku_screenshot" | "kuku_screen_shot" | "kuku_snap" => {
            return Some("kuku_screen_capture");
        }
        "kuku_click" | "kuku_mouse" | "kuku_tap" | "kuku_drag" => {
            return Some("kuku_pointer_action");
        }
        "kuku_type" | "kuku_type_text" => {
            return Some("kuku_keyboard_type");
        }
        "kuku_paste" => {
            return Some("kuku_paste_text");
        }
        "kuku_key" | "kuku_press_key" | "kuku_hotkey" | "kuku_shortcut" => {
            return Some("kuku_keyboard_key");
        }
        "kuku_port_forward" | "kuku_forward" | "kuku_tunnel" => {
            return Some("kuku_tunnel_open");
        }
        "kuku_ls" | "kuku_list_files" => {
            return Some("kuku_fs_list");
        }
        "kuku_stat" => {
            return Some("kuku_fs_stat");
        }
        "kuku_mkdir" => {
            return Some("kuku_fs_mkdir");
        }
        "kuku_rm" | "kuku_remove" | "kuku_delete" | "kuku_delete_file" => {
            return Some("kuku_fs_delete");
        }
        "kuku_devices" => {
            return Some("kuku_list_devices");
        }
        _ => {}
    }

    let mut best: Option<(&'static str, usize)> = None;
    for &candidate in ALL_CANONICAL_MCP_TOOLS {
        let dist = levenshtein_distance(&with_prefix, candidate);
        if best.is_none_or(|(_, best_d)| dist < best_d) {
            best = Some((candidate, dist));
        }
    }
    best.and_then(|(cand, dist)| if dist <= 6 { Some(cand) } else { None })
}

fn is_mutating_mcp_tool(name: &str) -> bool {
    matches!(
        name,
        "kuku_exec_command"
            | "kuku_term_open"
            | "kuku_term_write"
            | "kuku_term_signal"
            | "kuku_term_resize"
            | "kuku_term_close"
            | "kuku_fs_write_text"
            | "kuku_fs_upload"
            | "kuku_fs_download"
            | "kuku_fs_mkdir"
            | "kuku_fs_delete"
            | "kuku_tunnel_open"
            | "kuku_tunnel_close"
            | "kuku_clipboard_set"
            | "kuku_pointer_action"
            | "kuku_scroll"
            | "kuku_keyboard_type"
            | "kuku_paste_text"
            | "kuku_keyboard_key"
            | "kuku_action_sequence"
            | "kuku_semantic_act"
            | "kuku_release_inputs"
            | "kuku_system_act"
    )
}

fn is_sensitive_or_mutating_mcp_tool(name: &str) -> bool {
    is_mutating_mcp_tool(name)
        || matches!(
            name,
            "kuku_system_state"
                | "kuku_screen_capture"
                | "kuku_capture_displays"
                | "kuku_ui_tree"
                | "kuku_wait_ui"
                | "kuku_clipboard_get"
                | "kuku_fs_list"
                | "kuku_fs_stat"
                | "kuku_fs_read_text"
                | "kuku_export_diag_logs"
                | "kuku_term_list"
                | "kuku_term_read"
        )
}

fn tool_def(
    name: &str,
    description: &str,
    read_only: bool,
    destructive: bool,
    open_world: bool,
    mut properties: Value,
    required: &[&str],
) -> Value {
    if let Some(obj) = properties.as_object_mut() {
        obj.insert(
            "idem_key".to_owned(),
            json!({
                "type": "string",
                "description": "Optional idempotency key (cached 5m on mutating tools; auto-generated if omitted)."
            }),
        );
    }
    let req_vec: Vec<&str> = required
        .iter()
        .copied()
        .filter(|&r| r != "idem_key")
        .collect();
    json!({
        "name": name,
        "description": description,
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "openWorldHint": open_world,
        },
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": req_vec,
            "additionalProperties": false,
        }
    })
}

/// Complete 41-tool catalog (`docs/11` §10). Every single tool carries MCP `annotations`, accepts an
/// optional `idem_key` (never required), and ZERO tools accept passwords, PINs, or raw secrets in
/// their `inputSchema`!
pub fn build_mcp_tool_definitions() -> Vec<Value> {
    vec![
        // 1..=6: Connection & Session Governance (6)
        tool_def(
            "kuku_list_devices",
            "Lists known remote servers, desktops, phones, and VMs visible to KuKu Remote along with online status, control mode, lease remaining, known_paths, and capabilities.",
            true,
            false,
            false,
            json!({}),
            &[],
        ),
        tool_def(
            "kuku_connect",
            "Connects to an already-paired/authorized remote device by host_id with optional control mode ('view'|'background'|'operate') and sliding lease ('ttl_ms'). Never accepts PINs or passwords; if authentication is needed, returns CREDENTIAL_REQUIRED so you can call kuku_open_panel.",
            false,
            false,
            true,
            json!({
                "host_id": { "type": "string", "description": "Device host_id from kuku_list_devices" },
                "mode": { "type": "string", "enum": ["view", "background", "operate"] },
                "ttl_ms": { "type": "integer", "minimum": 100, "maximum": 86400000 },
                "fallback_mode": { "type": "string", "enum": ["view", "background"] }
            }),
            &["host_id"],
        ),
        tool_def(
            "kuku_disconnect",
            "Disconnects an active remote control connection while leaving persistent PTY sessions running on the remote host.",
            false,
            false,
            false,
            json!({
                "host_id": { "type": "string" }
            }),
            &[],
        ),
        tool_def(
            "kuku_capabilities",
            "Returns static node_kind, mode, lease state, known_paths, and live runtime MCP/terminal/screen permissions for the connected host, with optional bounded long-polling ('wait_for': 'connected'|'resumed'|'bell').",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "wait_for": { "type": "string", "enum": ["connected", "resumed", "bell"] },
                "timeout_ms": { "type": "integer", "minimum": 100, "maximum": 15000 }
            }),
            &[],
        ),
        tool_def(
            "kuku_set_mode",
            "Switches the MCP session between 'view' (read-only observation), 'background' (terminal/FS/tunnel work without disturbing the human user's mouse/screen), and 'operate' (full GUI + terminal actions), with optional sliding 'ttl_ms' lease. Cannot unpause a human-paused session.",
            false,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "mode": { "type": "string", "enum": ["view", "background", "operate"] },
                "ttl_ms": { "type": "integer", "minimum": 100, "maximum": 86400000, "description": "Optional sliding lease duration in ms before auto-downgrading to fallback_mode" },
                "fallback_mode": { "type": "string", "enum": ["view", "background"], "description": "Mode restored when ttl_ms expires (default 'view')" }
            }),
            &["mode"],
        ),
        tool_def(
            "kuku_open_panel",
            "Opens the local trusted KuKu Remote UI panel ('devices', 'pin_auth', 'permissions', or 'terminal') so the human user can enter credentials or grant permissions safely.",
            false,
            false,
            false,
            json!({
                "panel": { "type": "string", "enum": ["devices", "pin_auth", "permissions", "terminal"] },
                "host_id": { "type": "string" }
            }),
            &["panel"],
        ),
        // 7..=14: Terminal & Command Execution (8)
        tool_def(
            "kuku_exec_command",
            "Executes a non-interactive command on the remote host (allowed in 'background' and 'operate', or via single-call 'lease_mode') with optional argv 'args', UTF-8 'stdin', and 'env', returning exit_code, stdout, stderr, and timing_ms.",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "command": { "type": "string" },
                "args": { "type": "array", "items": { "type": "string" }, "description": "Optional argv array; bypasses shell quoting when shell is omitted" },
                "stdin": { "type": "string", "description": "Optional UTF-8 stdin payload piped to the process" },
                "stdin_script": { "type": "string", "description": "Alias for stdin" },
                "env": { "type": "object", "additionalProperties": { "type": "string" } },
                "shell": { "type": "string" },
                "cwd": { "type": "string" },
                "timeout_ms": { "type": "integer", "minimum": 100, "maximum": 300000 },
                "max_output_bytes": { "type": "integer", "minimum": 1024, "maximum": 2097152 },
                "lease_mode": { "type": "string", "enum": ["background", "operate"], "description": "Optional single-call temporary mode elevation" }
            }),
            &["command"],
        ),
        tool_def(
            "kuku_term_list",
            "Lists all concurrent persistent PTY terminal sessions (running, idle, and exited tombstones) on the remote host.",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" }
            }),
            &[],
        ),
        tool_def(
            "kuku_term_open",
            "Opens a new persistent interactive PTY terminal session on the remote host (allowed in 'background' and 'operate'; survives disconnects until natural exit or kuku_term_close).",
            false,
            false,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "title": { "type": "string" },
                "custom_title": { "type": "string" },
                "shell": { "type": "string" },
                "cwd": { "type": "string" },
                "env": { "type": "object", "additionalProperties": { "type": "string" } },
                "cols": { "type": "integer", "minimum": 20, "maximum": 400 },
                "rows": { "type": "integer", "minimum": 6, "maximum": 200 },
                "persistent": { "type": "boolean" }
            }),
            &[],
        ),
        tool_def(
            "kuku_term_write",
            "Writes stdin characters or key sequences (include '\\n' or '\\r' to submit, <= 16 KiB) to an open remote PTY session, with optional wait_ms post-observation.",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "term_id": { "type": "string" },
                "input": { "type": "string" },
                "wait_ms": { "type": "integer", "minimum": 0, "maximum": 5000 }
            }),
            &["term_id", "input"],
        ),
        tool_def(
            "kuku_term_read",
            "Reads ANSI-stripped plain text or clean headless VT screen grid ('screen_snapshot': true) from a remote PTY session.",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "term_id": { "type": "string" },
                "incremental": { "type": "boolean" },
                "screen_snapshot": { "type": "boolean" },
                "scrollback_lines": { "type": "integer", "minimum": 0, "maximum": 500 },
                "wait_ms": { "type": "integer", "minimum": 0, "maximum": 5000 }
            }),
            &["term_id"],
        ),
        tool_def(
            "kuku_term_signal",
            "Sends an out-of-band signal ('sigint', 'sigterm', 'sigkill', 'sigtstp', 'sighup', or 'eof') to the foreground process group of a remote PTY session.",
            false,
            true,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "term_id": { "type": "string" },
                "signal": { "type": "string", "enum": ["sigint", "sigterm", "sigkill", "sigtstp", "sighup", "eof"] }
            }),
            &["term_id", "signal"],
        ),
        tool_def(
            "kuku_term_resize",
            "Resizes an active remote PTY session's character grid (cols 20..=400, rows 6..=200).",
            false,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "term_id": { "type": "string" },
                "cols": { "type": "integer", "minimum": 20, "maximum": 400 },
                "rows": { "type": "integer", "minimum": 6, "maximum": 200 }
            }),
            &["term_id", "cols", "rows"],
        ),
        tool_def(
            "kuku_term_close",
            "Explicitly terminates a remote PTY session's process tree (or clears an exited tombstone).",
            false,
            true,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "term_id": { "type": "string" },
                "force_kill": { "type": "boolean" }
            }),
            &["term_id"],
        ),
        // 15..=26: Filesystem, Port Tunnels & System Telemetry (12)
        tool_def(
            "kuku_fs_list",
            "Lists files and directories inside the remote host's permitted filesystem scope.",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "path": { "type": "string" }
            }),
            &[],
        ),
        tool_def(
            "kuku_fs_stat",
            "Checks whether a remote path exists and returns its metadata (is_dir, size_bytes, modified_ms).",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "path": { "type": "string" }
            }),
            &["path"],
        ),
        tool_def(
            "kuku_fs_mkdir",
            "Creates a directory (and missing parent directories) on the remote host within its permitted filesystem scope.",
            false,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "path": { "type": "string" }
            }),
            &["path"],
        ),
        tool_def(
            "kuku_fs_delete",
            "Deletes a file or directory on the remote host within its permitted filesystem scope.",
            false,
            true,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "path": { "type": "string" }
            }),
            &["path"],
        ),
        tool_def(
            "kuku_fs_read_text",
            "Reads a UTF-8 text file from the remote host (capped at max_bytes, default 256 KiB).",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "path": { "type": "string" },
                "max_bytes": { "type": "integer", "minimum": 64, "maximum": 2097152 }
            }),
            &["path"],
        ),
        tool_def(
            "kuku_fs_write_text",
            "Writes UTF-8 text (<= 256 KiB) atomically to a file on the remote host. Bare filenames resolve to the remote user's default home/shared directory.",
            false,
            true,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "path": { "type": "string" },
                "content": { "type": "string" }
            }),
            &["path", "content"],
        ),
        tool_def(
            "kuku_fs_upload",
            "Uploads a local file (supports '~' and '%USERPROFILE%') to a remote directory ('remote_dir') or full destination path ('remote_path' / 'path') via SHA-256 deduplicated E2EE transfer.",
            false,
            true,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "local_path": { "type": "string" },
                "remote_dir": { "type": "string" },
                "remote_path": { "type": "string", "description": "Optional full destination file or directory path on the remote host" },
                "path": { "type": "string", "description": "Alias for remote_path" },
                "lease_mode": { "type": "string", "enum": ["background", "operate"] }
            }),
            &["local_path"],
        ),
        tool_def(
            "kuku_fs_download",
            "Downloads a file from the remote host ('remote_path' or 'path') into 'local_dir' or directly to 'local_path' (requires 'background' or 'operate' mode) and verifies SHA-256 integrity.",
            false,
            true,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "remote_path": { "type": "string" },
                "path": { "type": "string", "description": "Alias for remote_path" },
                "local_dir": { "type": "string" },
                "local_path": { "type": "string", "description": "Exact local destination file path (or directory)" }
            }),
            &[],
        ),
        tool_def(
            "kuku_export_diag_logs",
            "Exports redacted diagnostic logs (and optional crash reports for same-account sessions) from the connected remote host as a local .zip archive (requires 'background' or 'operate' mode).",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string", "description": "Optional target host ID (defaults to active connected host)" },
                "include_crash_reports": { "type": "boolean", "default": true, "description": "Include recent host crash reports when authorized (same-account sessions only)" },
                "output_path": { "type": "string", "description": "Optional local destination file or directory path; defaults to temp dir kuku-diag-exports/<file_name>" }
            }),
            &[],
        ),
        tool_def(
            "kuku_tunnel_open",
            "Opens a local loopback TCP port forward or SOCKS5 dynamic proxy (mode='socks5') over the E2EE KRP channel (allowed in 'background' and 'operate'; local_port=0 picks an ephemeral port; remote_host/remote_port are required for mode='tcp' and omitted for mode='socks5').",
            false,
            false,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "mode": { "type": "string", "enum": ["tcp", "socks5"], "description": "Tunnel mode: 'tcp' (default fixed port forward) or 'socks5' (local dynamic SOCKS5 proxy)" },
                "local_port": { "type": "integer", "minimum": 0, "maximum": 65535, "description": "Local TCP port to bind (0 selects an available ephemeral port)" },
                "bind_ip": { "type": "string", "description": "Local loopback bind IP (default '127.0.0.1'; must be loopback)" },
                "remote_host": { "type": "string", "description": "Target host reachable from the remote node (required when mode='tcp')" },
                "remote_port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Target TCP port (required when mode='tcp')" },
                "label": { "type": "string" },
                "ttl_secs": { "type": "integer", "minimum": 5, "maximum": 86400 }
            }),
            &[],
        ),
        tool_def(
            "kuku_tunnel_list",
            "Lists active E2EE local TCP port-forward tunnels and byte counters (allowed in 'view', 'background', and 'operate').",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" }
            }),
            &[],
        ),
        tool_def(
            "kuku_tunnel_close",
            "Closes a specific local TCP port-forward tunnel by 'tunnel_id' or all tunnels on the host ('all': true).",
            false,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "tunnel_id": { "type": "string" },
                "all": { "type": "boolean" }
            }),
            &[],
        ),
        tool_def(
            "kuku_system_state",
            "Returns structured CPU, memory, disk, uptime, active PTY count, lock-screen state, control mode, lease remaining, and known_paths from the remote host.",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" }
            }),
            &[],
        ),
        // 27..=41: Screen Observation & GUI Computer-Use (15)
        tool_def(
            "kuku_screen_capture",
            "Captures an on-demand PNG snapshot (<= 2 MiB) of a graphical remote target, returning monitor_size, snapshot_size, crop_rect, scale, and a snapshot_token (30s fast TTL + 300s elastic dhash64 renewal).",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "max_edge": { "type": "integer", "minimum": 320, "maximum": 2560 },
                "rect": {
                    "type": "object",
                    "description": "Optional region-of-interest crop {x, y, width, height} (monitor pixels by default, or parent snapshot pixels when parent_snapshot_token is set).",
                    "properties": {
                        "x": { "type": "integer", "minimum": 0 },
                        "y": { "type": "integer", "minimum": 0 },
                        "width": { "type": "integer", "minimum": 1 },
                        "height": { "type": "integer", "minimum": 1 }
                    },
                    "required": ["x", "y", "width", "height"]
                },
                "parent_snapshot_token": { "type": "string", "description": "Optional token whose snapshot coordinate space 'rect' is expressed in" },
                "wait_change_ms": { "type": "integer", "minimum": 0, "maximum": 5000 },
                "baseline_snapshot_token": { "type": "string" }
            }),
            &[],
        ),
        tool_def(
            "kuku_pointer_action",
            "Performs a coordinate-verified mouse or touch action ('click', 'double_click', 'drag', 'move', 'down', 'up') bound to snapshot_token in 'snapshot' (default) or 'monitor' coord_space.",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "snapshot_token": { "type": "string" },
                "x": { "type": "number" },
                "y": { "type": "number" },
                "to_x": { "type": "number", "description": "Destination X when action='drag'" },
                "to_y": { "type": "number", "description": "Destination Y when action='drag'" },
                "coord_space": { "type": "string", "enum": ["snapshot", "monitor"], "description": "Coordinate space for x/y/to_x/to_y (default 'snapshot')" },
                "duration_ms": { "type": "integer", "minimum": 60, "maximum": 3000 },
                "action": { "type": "string", "enum": ["click", "double_click", "drag", "move", "down", "up"] },
                "button": { "type": "string", "enum": ["left", "right", "middle"] },
                "observe_after_ms": { "type": "integer", "minimum": 0, "maximum": 3000 },
                "return_snapshot": { "type": "boolean" },
                "max_edge": { "type": "integer", "minimum": 320, "maximum": 2560 }
            }),
            &["snapshot_token", "x", "y"],
        ),
        tool_def(
            "kuku_scroll",
            "Scrolls the mouse wheel at (x, y). Sign convention: dy < 0 scrolls DOWN (content moves up), dy > 0 scrolls UP; dx < 0 scrolls RIGHT, dx > 0 scrolls LEFT. Supports unit='pixels' (default, 120px ≈ 1 notch) or unit='ticks'.",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "snapshot_token": { "type": "string" },
                "x": { "type": "number" },
                "y": { "type": "number" },
                "coord_space": { "type": "string", "enum": ["snapshot", "monitor"] },
                "dx": { "type": "number", "description": "Horizontal scroll (< 0 scrolls right, > 0 scrolls left)" },
                "dy": { "type": "number", "description": "Vertical scroll (< 0 scrolls down / content moves up, > 0 scrolls up; default -120 pixels or -1 tick)" },
                "delta_x": { "type": "number", "description": "Alias for dx" },
                "delta_y": { "type": "number", "description": "Alias for dy" },
                "unit": { "type": "string", "enum": ["pixels", "ticks"] },
                "observe_after_ms": { "type": "integer", "minimum": 0, "maximum": 3000 },
                "return_snapshot": { "type": "boolean" },
                "max_edge": { "type": "integer", "minimum": 320, "maximum": 2560 }
            }),
            &["snapshot_token", "x", "y"],
        ),
        tool_def(
            "kuku_keyboard_type",
            "Types Unicode text into the focused GUI window via direct Unicode commit (default), raw USB HID keystrokes ('hid', ASCII + Enter/Tab/Backspace — best for VM/X11/SSH consoles), or clipboard paste fallback ('clipboard_shift_insert' / 'clipboard_ctrl_shift_v' recommended for SSH terminals where Ctrl+V is quoted-insert).",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "text": { "type": "string" },
                "method": { "type": "string", "enum": ["unicode", "hid", "clipboard_ctrl_v", "clipboard_shift_insert", "clipboard_ctrl_shift_v"] },
                "snapshot_token": { "type": "string" },
                "baseline_snapshot_token": { "type": "string" },
                "observe_after_ms": { "type": "integer", "minimum": 0, "maximum": 3000 },
                "return_snapshot": { "type": "boolean" },
                "max_edge": { "type": "integer", "minimum": 320, "maximum": 2560 }
            }),
            &["text"],
        ),
        tool_def(
            "kuku_paste_text",
            "Pastes multi-line, code, or CJK text reliably via remote system clipboard + paste shortcut with configurable sync_delay_ms (solves nested RDP rdpclip.exe races), line_ending normalization, optional clipboard restoration, and optional Enter submit. For SSH/console terminals (Xshell, PuTTY, MobaXterm, bash, vim), pass shortcut='shift_insert' or 'ctrl_shift_v' (Ctrl+V inserts literal ^V).",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "text": { "type": "string" },
                "line_ending": { "type": "string", "enum": ["preserve", "lf", "crlf"] },
                "shortcut": { "type": "string", "enum": ["auto", "ctrl_v", "cmd_v", "shift_insert", "ctrl_shift_v"] },
                "sync_delay_ms": { "type": "integer", "minimum": 0, "maximum": 2000 },
                "restore_clipboard": { "type": "boolean" },
                "press_enter": { "type": "boolean" },
                "snapshot_token": { "type": "string" },
                "baseline_snapshot_token": { "type": "string" },
                "observe_after_ms": { "type": "integer", "minimum": 0, "maximum": 3000 },
                "return_snapshot": { "type": "boolean" },
                "max_edge": { "type": "integer", "minimum": 320, "maximum": 2560 }
            }),
            &["text"],
        ),
        tool_def(
            "kuku_keyboard_key",
            "Sends a pre-validated key or arbitrary modifier chord (e.g., 'ctrl+m', 'Ctrl+Shift+P', 'cmd_v', 'alt_f4', 'f11', 'enter') with automatic HidKey press+release fallback on older hosts.",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "key": { "type": "string" },
                "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional extra modifier names (e.g. ['ctrl', 'shift'])" },
                "snapshot_token": { "type": "string" },
                "observe_after_ms": { "type": "integer", "minimum": 0, "maximum": 3000 },
                "return_snapshot": { "type": "boolean" },
                "max_edge": { "type": "integer", "minimum": 320, "maximum": 2560 }
            }),
            &["key"],
        ),
        tool_def(
            "kuku_action_sequence",
            "Executes a statically pre-validated micro-batch of 1..=8 GUI steps ('click', 'double_click', 'drag', 'scroll', 'type', 'key', 'wait'). Stops immediately on error or human pause.",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "snapshot_token": { "type": "string" },
                "coord_space": { "type": "string", "enum": ["snapshot", "monitor"] },
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 8,
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": { "type": "string", "enum": ["click", "double_click", "drag", "scroll", "type", "key", "wait"] },
                            "x": { "type": "number" },
                            "y": { "type": "number" },
                            "to_x": { "type": "number" },
                            "to_y": { "type": "number" },
                            "coord_space": { "type": "string", "enum": ["snapshot", "monitor"] },
                            "dx": { "type": "number" },
                            "dy": { "type": "number" },
                            "delta_x": { "type": "number" },
                            "delta_y": { "type": "number" },
                            "text": { "type": "string" },
                            "key": { "type": "string" },
                            "modifiers": { "type": "array", "items": { "type": "string" } },
                            "ms": { "type": "integer", "minimum": 1, "maximum": 3000 }
                        },
                        "required": ["kind"]
                    }
                },
                "observe_after_ms": { "type": "integer", "minimum": 0, "maximum": 3000 },
                "return_snapshot": { "type": "boolean" },
                "max_edge": { "type": "integer", "minimum": 320, "maximum": 2560 }
            }),
            &["steps"],
        ),
        tool_def(
            "kuku_clipboard_get",
            "Reads plain text from the remote host's system GUI clipboard.",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" }
            }),
            &[],
        ),
        tool_def(
            "kuku_clipboard_set",
            "Writes plain text (<= 64 KiB) to the remote host's system GUI clipboard.",
            false,
            true,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "text": { "type": "string" }
            }),
            &["text"],
        ),
        tool_def(
            "kuku_ui_tree",
            "Queries the semantic accessibility / window UI tree (macOS AXUIElement, Windows Win32, KuKuVM Android uiautomator) with password fields redacted, issuing a snapshot_token and element 'center' coordinates.",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "query": { "type": "string", "description": "Optional case-insensitive filter matching role, title, or value" },
                "clickable_only": { "type": "boolean" },
                "max_depth": { "type": "integer", "minimum": 1, "maximum": 12 },
                "max_nodes": { "type": "integer", "minimum": 8, "maximum": 256 }
            }),
            &[],
        ),
        tool_def(
            "kuku_capture_displays",
            "Returns available display geometries/modes on the connected host and issues a fresh snapshot_token without dumping multi-MB raw base64 into JSON text (set include_thumbnails=true to receive an MCP image content block).",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "max_edge": { "type": "integer", "minimum": 320, "maximum": 2560 },
                "include_thumbnails": { "type": "boolean" }
            }),
            &[],
        ),
        tool_def(
            "kuku_wait_ui",
            "Polls the semantic accessibility UI tree until a node matching text, resource_id, or content_desc appears (state='present') or disappears (state='absent').",
            true,
            false,
            false,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "text": { "type": "string" },
                "resource_id": { "type": "string" },
                "content_desc": { "type": "string" },
                "state": { "type": "string", "enum": ["present", "absent"] },
                "timeout_ms": { "type": "integer", "minimum": 200, "maximum": 30000 },
                "poll_interval_ms": { "type": "integer", "minimum": 100, "maximum": 2000 }
            }),
            &[],
        ),
        tool_def(
            "kuku_semantic_act",
            "Resolves a UI node by text, resource_id, or content_desc in the live accessibility tree and dispatches tap, long_press, or type at its center with optional snapshot_token epoch guard.",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "action": { "type": "string", "enum": ["tap", "click", "long_press", "type"] },
                "text": { "type": "string" },
                "resource_id": { "type": "string" },
                "content_desc": { "type": "string" },
                "input_text": { "type": "string" },
                "duration_ms": { "type": "integer", "minimum": 250, "maximum": 3000 },
                "snapshot_token": { "type": "string" }
            }),
            &[],
        ),
        tool_def(
            "kuku_release_inputs",
            "Immediately releases all held mouse buttons, modifier keys, and active touch slots on the remote host.",
            false,
            false,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" }
            }),
            &[],
        ),
        tool_def(
            "kuku_system_act",
            "Dispatches a capability-checked OS system or power action ('home', 'back', 'recents', 'lock_screen', 'ctrl_alt_del', 'sleep', 'hibernate') on the remote target.",
            false,
            true,
            true,
            json!({
                "host_id": { "type": "string" },
                "target_id": { "type": "string" },
                "action": { "type": "string", "enum": ["home", "back", "recents", "lock_screen", "ctrl_alt_del", "sleep", "hibernate"] }
            }),
            &["action"],
        ),
    ]
}

/// Resolves the coordinate-space dimensions `(w, h)` for UI tree / Accessibility node bounds.
/// Prefers the host-reported `inspect_ui_tree` logical dimensions (`mon_w`/`mon_h > 0`) so macOS
/// Quartz logical coordinates (`1920x1080`) are never stretched 2x by physical HiDPI
/// `target.resolution` (`3840x2160`).
fn resolve_ui_tree_coord_dims(mon_w: u32, mon_h: u32, target_res: (u32, u32)) -> (u32, u32) {
    let w = if mon_w > 0 {
        mon_w
    } else {
        target_res.0.max(1)
    };
    let h = if mon_h > 0 {
        mon_h
    } else {
        target_res.1.max(1)
    };
    (w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyMcpHost {
        dir: PathBuf,
    }

    impl McpBackendHost for DummyMcpHost {
        fn data_dir(&self) -> PathBuf {
            self.dir.clone()
        }
        fn list_known_devices(&self) -> Vec<Value> {
            vec![json!({ "host_id": "srv-1", "node_kind": "linux_server" })]
        }
        fn get_connected_client(&self, _host_id: &str) -> Option<Arc<KrpRemoteClient>> {
            None
        }
        fn list_connected_clients(&self) -> Vec<Arc<KrpRemoteClient>> {
            Vec::new()
        }
        fn open_trusted_ui_panel(&self, panel: &str, _host_id: Option<&str>) -> Result<String, String> {
            Ok(format!("opened {panel}"))
        }
        fn connect_authorized_device(
            &self,
            _host_id_or_addr: &str,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Arc<KrpRemoteClient>, McpStructuredError>> + Send + '_>,
        > {
            Box::pin(async {
                Err(McpStructuredError::new(
                    "CREDENTIAL_REQUIRED",
                    "PIN required; call kuku_open_panel(panel='pin_auth')",
                    false,
                    false,
                ))
            })
        }
        fn disconnect_device(&self, _host_id: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn schema_security_gate_enforces_42_annotated_tools_universal_optional_idem_key_and_512k_limit() {
        let tools = build_mcp_tool_definitions();
        assert_eq!(tools.len(), 42, "must expose all 42 kuku_* tools");

        let forbidden_prop_names = ["pin", "security_pin", "password", "secret", "access_token"];
        for t in &tools {
            let name = t["name"].as_str().unwrap();
            assert!(name.starts_with("kuku_"), "unexpected tool namespace: {name}");
            assert!(t.get("annotations").is_some(), "{name} missing MCP annotations");
            let props = t["inputSchema"]["properties"].as_object().unwrap();
            assert!(
                props.contains_key("idem_key"),
                "tool {name} MUST accept optional 'idem_key' in properties to prevent additionalProperties=false rejections"
            );
            let reqs = t["inputSchema"]["required"].as_array().unwrap();
            assert!(
                !reqs.iter().any(|v| v == "idem_key"),
                "tool {name} must NOT require 'idem_key' (auto-generated when omitted)"
            );
            for bad in forbidden_prop_names {
                assert!(
                    !props.contains_key(bad),
                    "SECURITY VIOLATION: tool {name} must NEVER expose credential field '{bad}' to the model!"
                );
            }
        }

        let dir = std::env::temp_dir().join(format!("kuku-mcp-core-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let engine = McpAdapterEngine::new(Arc::new(DummyMcpHost { dir: dir.clone() }));

        // Calling a `ui_*` method via MCP `tools/call` MUST be rejected!
        let resp = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "ui_set_human_pause", "arguments": { "paused": false } }
            }))
            .await
            .unwrap();
        assert_eq!(resp["result"]["isError"], true);
        assert_eq!(
            resp["result"]["structuredContent"]["error"]["code"],
            "UI_NAMESPACE_FORBIDDEN"
        );

        // 300 KiB JSON-RPC payload (e.g. 256 KiB kuku_fs_write_text) MUST pass the 512 KiB request gate!
        let large_text = "A".repeat(256 * 1024);
        let valid_300k = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "kuku_fs_write_text",
                "arguments": { "host_id": "srv-1", "path": "big.txt", "content": large_text }
            }
        }))
        .unwrap();
        assert!(valid_300k.len() > 256 * 1024 && valid_300k.len() < MAX_MCP_REQUEST_BYTES);
        let ok_parse = engine.handle_raw_jsonrpc_bytes(&valid_300k).await.unwrap().unwrap();
        assert_ne!(
            ok_parse["result"]["structuredContent"]["error"]["code"],
            "MESSAGE_TOO_LARGE"
        );

        // Oversized > 512 KiB frame MUST fail with MESSAGE_TOO_LARGE
        let huge = vec![b' '; MAX_MCP_REQUEST_BYTES + 16];
        let err = engine.handle_raw_jsonrpc_bytes(&huge).await.unwrap_err();
        assert_eq!(err.code, "MESSAGE_TOO_LARGE");

        // Corrupt JSON MUST fail with SESSION_LOST (fail-closed)
        let bad = engine.handle_raw_jsonrpc_bytes(b"{corrupt").await.unwrap_err();
        assert_eq!(bad.code, "SESSION_LOST");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn five_step_snapshot_projection_coord_space_and_human_pause_triad_enforce_invariants() {
        let now_inst = Instant::now();
        let meta = SnapshotMeta {
            token: "snap_1".into(),
            host_id: "h1".into(),
            target_id: "display-0".into(),
            epoch: 3,
            snapshot_w: 300,
            snapshot_h: 200,
            crop_x: 1000,
            crop_y: 500,
            crop_w: 600,
            crop_h: 400,
            monitor_w: 2560,
            monitor_h: 1440,
            frame_seq: 10,
            refresh_hz: 60,
            dhash64: Some(0x1234_5678_9abc_def0),
            origin_dhash64: Some(0x1234_5678_9abc_def0),
            captured_at_ms: now_epoch_ms(),
            first_issued_at: now_inst,
            issued_at: now_inst,
        };

        // Cropped out-of-bounds in 'snapshot' space mentions coord_space='monitor' and has dirty=false
        let oob = project_coord_with_space(&meta, 1200.0, 600.0, "snapshot").unwrap_err();
        assert_eq!(oob.code, "COORD_OUT_OF_BOUNDS");
        assert!(!oob.dirty);
        assert!(oob.message.contains("coord_space='monitor'"));

        // Same coordinate in 'monitor' space maps directly to monitor (1200, 600) ignoring crop_rect!
        let (_, _, mx, my) = project_coord_with_space(&meta, 1200.0, 600.0, "monitor").unwrap();
        assert_eq!((mx, my), (1200, 600));

        // In 'snapshot' space, (150, 100) maps to crop_x + 150*2 = 1300, crop_y + 100*2 = 700
        let (_, _, sx, sy) = project_coord_with_space(&meta, 150.0, 100.0, "snapshot").unwrap();
        assert_eq!((sx, sy), (1300, 700));

        // Tri-modal background vs operate + sliding lease ttl_ms
        let dir = std::env::temp_dir().join(format!("kuku-mcp-triad-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let engine = McpAdapterEngine::new(Arc::new(DummyMcpHost { dir: dir.clone() }));
        assert_eq!(
            engine.require_operate_mode("h1").unwrap_err().code,
            "MODE_VIEW_ONLY"
        );
        let _ = engine
            .apply_control_mode_and_lease(
                "h1",
                McpControlMode::Background,
                Some(120),
                Some(McpControlMode::View),
            )
            .unwrap();
        assert!(engine.require_background_or_operate_mode("h1").is_ok());
        let bg_gui_err = engine.require_operate_mode("h1").unwrap_err();
        assert_eq!(bg_gui_err.code, "MODE_BACKGROUND_NO_GUI");
        assert!(!bg_gui_err.dirty);

        std::thread::sleep(Duration::from_millis(150));
        // Lease expired -> auto-downgraded back to fallback_mode ('view')!
        assert_eq!(engine.triad_for("h1").mode, McpControlMode::View);

        let paused_triad = engine.ui_set_human_pause("h1", true);
        assert!(paused_triad.paused);
        assert_eq!(paused_triad.holder, McpControlHolder::Human);
        assert_eq!(
            engine.require_operate_mode("h1").unwrap_err().code,
            "PAUSED_BY_HUMAN"
        );

        // Scoped get_by_token + Adaptive FRAME_STALE gate + IDEM_CONFLICT check
        let store = McpSnapshotStore::default();
        store.insert(meta.clone());
        assert!(store.get_by_token("snap_1", "h1", "display-0", 3).is_some());
        assert!(store.get_by_token("snap_1", "other-host", "display-0", 3).is_none());
        assert!(store.get_by_token("snap_1", "h1", "display-0", 4).is_none());
        assert!(
            store
                .validate("snap_1", "h1", "display-0", 3, now_epoch_ms(), Some((200, 33)))
                .is_ok()
        );
        assert_eq!(
            store
                .validate("snap_1", "h1", "display-0", 3, now_epoch_ms(), Some((1800, 33)))
                .unwrap_err()
                .code,
            "FRAME_STALE"
        );

        let idem = McpIdemStore::default();
        let d1 = compute_canonical_args_digest("kuku_exec_command", &json!({"command":"ls","idem_key":"k1"}));
        let d1_reordered = compute_canonical_args_digest("kuku_exec_command", &json!({"idem_key":"k99","command":"ls"}));
        let d2 = compute_canonical_args_digest("kuku_exec_command", &json!({"command":"rm -rf /","idem_key":"k1"}));
        assert_eq!(d1, d1_reordered);
        let IdemClaimOutcome::Claimed(g1) = idem.claim("kuku_exec_command:k1", d1, now_epoch_ms()) else {
            panic!("expected fresh claim");
        };
        g1.complete(IdemDeliveryState::Acked, false, json!({"ok":true}));
        assert!(matches!(
            idem.claim("kuku_exec_command:k1", d1, now_epoch_ms()),
            IdemClaimOutcome::ReplaySuccess(_)
        ));
        assert!(
            matches!(
                idem.claim("kuku_exec_command:k1", d2, now_epoch_ms()),
                IdemClaimOutcome::Conflict
            ),
            "mismatched args must trigger IDEM_CONFLICT"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn optional_idem_key_accurate_dirty_false_and_unknown_tool_did_you_mean() {
        let dir = std::env::temp_dir().join(format!("kuku-mcp-idem-opt-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let engine = McpAdapterEngine::new(Arc::new(DummyMcpHost { dir: dir.clone() }));

        // Mutating tool WITHOUT `idem_key` MUST auto-generate an idem_key and proceed to host check (NOT fail INVALID_ARGUMENT)!
        let auto_idem = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "kuku_exec_command",
                    "arguments": { "host_id": "srv-1", "command": "echo hi" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(auto_idem["result"]["isError"], true);
        assert_eq!(
            auto_idem["result"]["structuredContent"]["error"]["code"],
            "HOST_NOT_CONNECTED"
        );

        // Paths containing "auth" or "pin" MUST NEVER misclassify as CREDENTIAL_REQUIRED!
        let auth_log_err =
            McpStructuredError::from_backend_err("FILE_NOT_FOUND: /var/log/auth.log", true);
        assert_eq!(auth_log_err.code, "FILE_NOT_FOUND");
        assert!(!auth_log_err.dirty);

        let spin_err =
            McpStructuredError::from_backend_err("open failed: /tmp/spinning.log permission denied", false);
        assert_eq!(spin_err.code, "EXECUTION_FAILED");
        assert_ne!(spin_err.code, "CREDENTIAL_REQUIRED");

        // Pre-execution errors MUST force dirty = false even when caller passed dirty = true!
        for raw in [
            "INVALID_ARGUMENT: bad port",
            "MCP_SCOPE_DENIED: file_write disabled",
            "PERM_ELEVATED_BLOCKED: UAC desktop",
            "CAPABILITY_UNSUPPORTED: headless",
            "AGENT_SHIELD_PAUSED: local user paused",
            "PATH_TRAVERSAL_FORBIDDEN: ..",
            "FILESYSTEM_SCOPE_DENIED: outside home",
            "HOST_SCREEN_LOCKED: screen locked",
            "COORD_OUT_OF_BOUNDS: outside display",
            "unsupported key combo: ctrl_m",
        ] {
            let mapped = McpStructuredError::from_backend_err(raw, true);
            assert!(
                !mapped.dirty,
                "pre-execution error '{raw}' mapped to {} with dirty=true!",
                mapped.code
            );
        }

        // Bare filename split MUST resolve dest_dir = None (never "/")
        assert_eq!(
            split_remote_dest_dir_and_filename("hello.txt").unwrap(),
            (None, "hello.txt".to_owned())
        );
        assert_eq!(
            split_remote_dest_dir_and_filename("sub\\note.md").unwrap(),
            (Some("sub".to_owned()), "note.md".to_owned())
        );
        assert_eq!(
            split_remote_dest_dir_and_filename("C:\\note.md").unwrap(),
            (Some("C:/".to_owned()), "note.md".to_owned())
        );

        // UNKNOWN_TOOL fuzzy alias + Levenshtein did_you_mean
        assert_eq!(suggest_closest_mcp_tool("kuku_terminal_exec"), Some("kuku_exec_command"));
        assert_eq!(suggest_closest_mcp_tool("kuku_get_status"), Some("kuku_system_state"));
        assert_eq!(suggest_closest_mcp_tool("kuku_screenshot"), Some("kuku_screen_capture"));
        assert_eq!(suggest_closest_mcp_tool("kuku_port_forward"), Some("kuku_tunnel_open"));
        let unk = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": "kuku_screenshot", "arguments": {} }
            }))
            .await
            .unwrap();
        assert_eq!(unk["result"]["structuredContent"]["error"]["code"], "UNKNOWN_TOOL");
        assert_eq!(unk["result"]["structuredContent"]["did_you_mean"], "kuku_screen_capture");

        // Elastic 30s..300s lookup_for_elastic_validation + renew_in_place + local ~ / %USERPROFILE% expansion
        let store = McpSnapshotStore::default();
        let now_inst = Instant::now();
        let elastic_meta = SnapshotMeta {
            token: "snap_elastic_1".into(),
            host_id: "h1".into(),
            target_id: "display-0".into(),
            epoch: 3,
            snapshot_w: 640,
            snapshot_h: 360,
            crop_x: 0,
            crop_y: 0,
            crop_w: 1920,
            crop_h: 1080,
            monitor_w: 1920,
            monitor_h: 1080,
            frame_seq: 11,
            refresh_hz: 60,
            dhash64: Some(0xdead_beef_cafe_babe),
            origin_dhash64: Some(0xdead_beef_cafe_babe),
            captured_at_ms: now_epoch_ms().saturating_sub(45_000),
            first_issued_at: now_inst,
            issued_at: now_inst,
        };
        store.insert(elastic_meta);
        let (_, needs_renewal) = store
            .lookup_for_elastic_validation("snap_elastic_1", "h1", "display-0", 3, now_epoch_ms(), None)
            .expect("within 300s elastic window");
        assert!(needs_renewal, "45s token with dhash64 must trigger elastic renewal");
        let renewed = store
            .renew_in_place("snap_elastic_1", "h1", "display-0", 3, Some(0xdead_beef_cafe_babf))
            .expect("renew in place");
        assert_eq!(renewed.dhash64, Some(0xdead_beef_cafe_babf));
        assert_eq!(
            renewed.origin_dhash64,
            Some(0xdead_beef_cafe_babe),
            "origin_dhash64 must remain immutable across renewals"
        );
        let (_, needs_renewal_after) = store
            .lookup_for_elastic_validation("snap_elastic_1", "h1", "display-0", 3, now_epoch_ms(), None)
            .expect("valid after renewal");
        assert!(!needs_renewal_after, "renewed token must be back in 0ms fast window");

        if std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).is_ok() {
            let expanded = engine
                .validate_local_mcp_transfer_path("~/kuku_mcp_test_nonexistent.txt", true)
                .expect("tilde expansion");
            assert!(!expanded.to_string_lossy().starts_with('~'));
            let expanded_win = engine
                .validate_local_mcp_transfer_path("%USERPROFILE%/kuku_mcp_test.txt", true)
                .expect("USERPROFILE expansion");
            assert!(!expanded_win.to_string_lossy().to_ascii_lowercase().contains("%userprofile%"));
        }

        // kuku_list_devices must enrich every device item with mode, mode_lease_remaining_ms, session_state, known_paths
        let list_resp = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": { "name": "kuku_list_devices", "arguments": {} }
            }))
            .await
            .unwrap();
        let dev_item = &list_resp["result"]["structuredContent"]["devices"][0];
        assert_eq!(dev_item["mode"], "view");
        assert!(dev_item.get("mode_lease_remaining_ms").is_some());
        assert!(dev_item.get("session_state").is_some());
        assert!(dev_item.get("known_paths").is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn live_end_to_end_mcp_full_operational_capabilities() {
        use crate::pty::PtySessionManager;
        use crate::server::{RemoteHostBackend, spawn_krp_host_server};
        use kuku_proto::{
            McpTargetCapabilities, RemoteAppEntry, TargetCapabilities,
            TerminalTargetCapabilities, UiNodeSummary,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::sync::watch;

        struct LiveMcpE2eBackend {
            root: PathBuf,
            pty: PtySessionManager,
            clipboard: Mutex<String>,
            received_inputs: Mutex<Vec<String>>,
            received_combos: Mutex<Vec<String>>,
            frame_pattern: AtomicU64,
        }

        impl RemoteHostBackend for LiveMcpE2eBackend {
            fn host_identity(&self) -> (String, String, String) {
                ("mcp-e2e-host".into(), "McpE2eHost".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("654321")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "654321",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                self.root.join("staging")
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                let mut caps = TargetCapabilities::for_desktop_host(
                    kuku_proto::RemoteNodeKind::MacOsDesktop,
                    1,
                    60,
                );
                caps.terminal = Some(TerminalTargetCapabilities {
                    pty_backend: "unix_pty".into(),
                    default_shell: "sh".into(),
                    available_shells: vec!["sh".into()],
                    supports_session_persistence: true,
                    supports_exec_command: true,
                    supports_loopback_tunnel: true,
                    filesystem_scope: "user_home".into(),
                    mux_available: false,
                    mux_version: None,
                    supports_local_co_view: false,
                    supports_tcp_tunnel: true,
                    tcp_tunnel_scope: "routable".into(),
                    known_paths: Some(KnownUserPaths {
                        home: self.root.join("staging").to_string_lossy().into_owned(),
                        desktop: self.root.join("staging").to_string_lossy().into_owned(),
                        downloads: self.root.join("staging").to_string_lossy().into_owned(),
                        documents: None,
                        temp: std::env::temp_dir().to_string_lossy().into_owned(),
                    }),
                });
                caps.mcp = Some(McpTargetCapabilities {
                    mcp_allowed: true,
                    allow_terminal_exec: true,
                    allow_file_read: true,
                    allow_file_write: true,
                    allow_screen_capture: true,
                    allow_gui_input: true,
                    supports_a11y_tree: true,
                    supports_input_ack: true,
                    supports_system_lock: false,
                    supports_action_sequence: true,
                    supports_unlock_channel: false,
                    missing_permissions_hint: None,
                });
                vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: "Primary Display".into(),
                    status: "online".into(),
                    resolution: (1280, 720),
                    refresh_rate: 60,
                    android_api: None,
                    battery_percent: None,
                    capabilities: caps,
                }]
            }
            fn start_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
                Ok("c".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
                Ok(Vec::new())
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
                Some(42)
            }
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                let w = 640u32;
                let h = 360u32;
                let pat = self.frame_pattern.load(Ordering::Relaxed);
                let mut buf = vec![0u8; (w * h * 4) as usize];
                for y in 0..h {
                    for x in 0..w {
                        let idx = ((y * w + x) * 4) as usize;
                        if pat == 0 {
                            buf[idx] = (x & 0xff) as u8;
                            buf[idx + 1] = (y & 0xff) as u8;
                            buf[idx + 2] = 0x80;
                        } else {
                            // Dramatically different checkerboard pattern so dhash64 Hamming > 5!
                            let cell = (((x / 24) + (y / 18)) & 1) as u8 * 255;
                            buf[idx] = cell;
                            buf[idx + 1] = 255 - cell;
                            buf[idx + 2] = cell;
                        }
                        buf[idx + 3] = 0xff;
                    }
                }
                Some((w, h, 42, 60, Arc::new(buf)))
            }
            fn dispatch_input(&self, _: &str, pkt: KrpInputPacket) -> Result<(), String> {
                if let Ok(mut g) = self.received_inputs.lock() {
                    g.push(format!("{pkt:?}"));
                }
                Ok(())
            }
            fn send_key_combo(&self, _: &str, combo: &str) -> Result<String, String> {
                if let Ok(mut g) = self.received_combos.lock() {
                    g.push(combo.to_owned());
                }
                if combo == "ctrl_m" || combo == "ctrl+m" {
                    // Simulate older remote host lacking arbitrary chord support in send_key_combo
                    return Err(format!("unsupported key combo: {combo}"));
                }
                Ok(format!("sent:{combo}"))
            }
            fn pty_manager(&self) -> Option<&PtySessionManager> {
                Some(&self.pty)
            }
            fn allows_remote_terminal(&self) -> bool {
                true
            }
            fn check_mcp_permission(&self, _mcp_origin: bool, _scope: &str) -> Result<(), String> {
                Ok(())
            }
            fn get_clipboard(&self, _: &str) -> Result<String, String> {
                Ok(self.clipboard.lock().map(|g| g.clone()).unwrap_or_default())
            }
            fn set_clipboard(&self, _: &str, text: &str) -> Result<(), String> {
                if let Ok(mut g) = self.clipboard.lock() {
                    *g = text.to_owned();
                }
                Ok(())
            }
            fn inspect_ui_tree(
                &self,
                _: &str,
                _: u8,
                _: u16,
                _: bool,
            ) -> Result<(String, u32, u32, Vec<UiNodeSummary>, bool), String> {
                Ok((
                    "DemoApp".into(),
                    640,
                    360,
                    vec![UiNodeSummary {
                        id: "btn-ok".into(),
                        role: "button".into(),
                        title: "Confirm".into(),
                        value: String::new(),
                        bounds: [100, 120, 80, 32],
                        enabled: true,
                        focused: false,
                        clickable: true,
                        depth: 1,
                    }],
                    false,
                ))
            }
        }

        struct LiveMcpHost {
            dir: PathBuf,
            client: Mutex<Option<Arc<KrpRemoteClient>>>,
        }

        impl McpBackendHost for LiveMcpHost {
            fn data_dir(&self) -> PathBuf {
                self.dir.clone()
            }
            fn list_known_devices(&self) -> Vec<Value> {
                self.list_connected_clients()
                    .into_iter()
                    .map(|c| json!({ "host_id": c.host_id, "host_name": c.current_host_name(), "connected": true }))
                    .collect()
            }
            fn get_connected_client(&self, host_id: &str) -> Option<Arc<KrpRemoteClient>> {
                self.client
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .filter(|c| c.host_id == host_id && c.is_connected())
            }
            fn list_connected_clients(&self) -> Vec<Arc<KrpRemoteClient>> {
                self.client
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .filter(|c| c.is_connected())
                    .into_iter()
                    .collect()
            }
            fn open_trusted_ui_panel(&self, panel: &str, _: Option<&str>) -> Result<String, String> {
                Ok(format!("opened {panel}"))
            }
            fn connect_authorized_device(
                &self,
                _: &str,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<Arc<KrpRemoteClient>, McpStructuredError>> + Send + '_>,
            > {
                Box::pin(async {
                    self.client.lock().ok().and_then(|g| g.clone()).ok_or_else(|| {
                        McpStructuredError::new("HOST_NOT_FOUND", "not connected", false, false)
                    })
                })
            }
            fn disconnect_device(&self, _host_id: &str) -> Result<(), String> {
                if let Ok(mut g) = self.client.lock()
                    && let Some(c) = g.take()
                {
                    c.disconnect();
                }
                Ok(())
            }
        }

        let dir = std::env::temp_dir().join(format!("kuku-mcp-e2e-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(dir.join("staging"));
        let pty = PtySessionManager::with_mux_dir(dir.join("mux"));
        let backend = Arc::new(LiveMcpE2eBackend {
            root: dir.clone(),
            pty,
            clipboard: Mutex::new(String::new()),
            received_inputs: Mutex::new(Vec::new()),
            received_combos: Mutex::new(Vec::new()),
            frame_pattern: AtomicU64::new(0),
        });
        let (stop_tx, stop_rx) = watch::channel(false);
        let port = spawn_krp_host_server("127.0.0.1:0", Arc::clone(&backend) as Arc<dyn RemoteHostBackend>, stop_rx)
            .expect("spawn_krp_host_server");
        let client = match KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"),
            "McpE2eClient",
            "macos",
            Some("654321".into()),
            None,
        )
        .await
        {
            Ok(c) => c,
            Err(e) if e.contains("Operation not permitted") => {
                // Restricted macOS sandbox blocks loopback TCP sockets; skip live TCP socket portion cleanly.
                let _ = stop_tx.send(true);
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            Err(e) => panic!("connect loopback KRP host: {e}"),
        };

        let engine = McpAdapterEngine::new(Arc::new(LiveMcpHost {
            dir: dir.clone(),
            client: Mutex::new(Some(Arc::clone(&client))),
        }));

        let call = |id: u64, name: &str, arguments: Value| {
            let eng = Arc::clone(&engine);
            let name_owned = name.to_owned();
            Box::pin(async move {
                eng.handle_jsonrpc_value(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": { "name": name_owned, "arguments": arguments }
                }))
                .await
                .expect("jsonrpc response")
            })
        };

        // 1. initialize + notifications/initialized + tools/list (41 tools)
        let init = engine
            .handle_jsonrpc_value(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}))
            .await
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert!(
            engine
                .handle_jsonrpc_value(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
                .await
                .is_none()
        );
        let listed = engine
            .handle_jsonrpc_value(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
            .await
            .unwrap();
        assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 42);

        // 2. list_devices & capabilities enrich mode, mode_lease_remaining_ms, session_state, known_paths
        let devs = call(3, "kuku_list_devices", json!({})).await;
        assert_eq!(devs["result"]["isError"], false);
        let dev0 = &devs["result"]["structuredContent"]["devices"][0];
        assert_eq!(dev0["host_id"], "mcp-e2e-host");
        assert_eq!(dev0["mode"], "view");
        assert!(dev0["known_paths"]["home"].as_str().is_some());

        // 3. View-Only gate blocks exec unless per-call lease_mode='background' is passed!
        let blocked = call(
            4,
            "kuku_exec_command",
            json!({"host_id":"mcp-e2e-host","command":"echo hi"}),
        )
        .await;
        assert_eq!(blocked["result"]["isError"], true);
        assert_eq!(blocked["result"]["structuredContent"]["error"]["code"], "MODE_VIEW_ONLY");

        let leased_exec = call(
            401,
            "kuku_exec_command",
            json!({
                "host_id":"mcp-e2e-host",
                "command":"cat",
                "stdin":"LEASE_STDIN_OK",
                "lease_mode":"background"
            }),
        )
        .await;
        assert_eq!(leased_exec["result"]["isError"], false);
        assert_eq!(leased_exec["result"]["structuredContent"]["stdout"], "LEASE_STDIN_OK");
        // Resting mode remains 'view' after per-call lease_mode!
        assert_eq!(engine.triad_for("mcp-e2e-host").mode, McpControlMode::View);

        // Switch to 'background' mode: terminal/FS/tunnel succeed, GUI click blocked with MODE_BACKGROUND_NO_GUI!
        let bg_mode = call(
            402,
            "kuku_set_mode",
            json!({"host_id":"mcp-e2e-host","mode":"background","ttl_ms":60000}),
        )
        .await;
        assert_eq!(bg_mode["result"]["isError"], false);
        assert_eq!(bg_mode["result"]["structuredContent"]["mode"], "background");
        assert!(bg_mode["result"]["structuredContent"]["mode_lease_remaining_ms"].as_u64().is_some());

        let bg_gui_blocked = call(
            403,
            "kuku_keyboard_key",
            json!({"host_id":"mcp-e2e-host","key":"enter"}),
        )
        .await;
        assert_eq!(bg_gui_blocked["result"]["isError"], true);
        assert_eq!(
            bg_gui_blocked["result"]["structuredContent"]["error"]["code"],
            "MODE_BACKGROUND_NO_GUI"
        );
        assert_eq!(bg_gui_blocked["result"]["structuredContent"]["error"]["dirty"], false);

        // E2EE TCP port tunnel open / list / round-trip echo / close in 'background' mode!
        let echo_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = echo_listener.accept().await {
                let mut buf = [0u8; 64];
                if let Ok(n) = sock.read(&mut buf).await {
                    let _ = sock.write_all(&buf[..n]).await;
                }
            }
        });
        let tun_open = call(
            404,
            "kuku_tunnel_open",
            json!({"host_id":"mcp-e2e-host","remote_host":"127.0.0.1","remote_port":echo_port,"label":"e2e-echo"}),
        )
        .await;
        assert_eq!(tun_open["result"]["isError"], false, "tunnel_open failed: {tun_open}");
        let tun_id = tun_open["result"]["structuredContent"]["tunnel"]["tunnel_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let local_fwd_port = tun_open["result"]["structuredContent"]["tunnel"]["local_port"]
            .as_u64()
            .unwrap() as u16;
        let mut tun_sock = tokio::net::TcpStream::connect(("127.0.0.1", local_fwd_port))
            .await
            .unwrap();
        tun_sock.write_all(b"KUKU_TUNNEL_PING").await.unwrap();
        let mut pong = [0u8; 16];
        tun_sock.read_exact(&mut pong).await.unwrap();
        assert_eq!(&pong, b"KUKU_TUNNEL_PING");
        drop(tun_sock);

        let tun_list = call(405, "kuku_tunnel_list", json!({})).await;
        assert_eq!(tun_list["result"]["structuredContent"]["tunnels"].as_array().unwrap().len(), 1);
        let tun_close = call(
            406,
            "kuku_tunnel_close",
            json!({"host_id":"mcp-e2e-host","tunnel_id":tun_id}),
        )
        .await;
        assert_eq!(tun_close["result"]["structuredContent"]["closed_count"], 1);

        // SOCKS5 mode via kuku_tunnel_open (omitting remote_host/remote_port) + invalid mode guard
        let bad_mode = call(
            407,
            "kuku_tunnel_open",
            json!({"host_id":"mcp-e2e-host","mode":"udp"}),
        )
        .await;
        assert_eq!(bad_mode["result"]["isError"], true);
        assert_eq!(
            bad_mode["result"]["structuredContent"]["error"]["code"],
            "INVALID_ARGUMENT"
        );
        let socks_open = call(
            408,
            "kuku_tunnel_open",
            json!({"host_id":"mcp-e2e-host","mode":"socks5","label":"e2e-socks5"}),
        )
        .await;
        assert_eq!(socks_open["result"]["isError"], false, "socks5 open failed: {socks_open}");
        assert_eq!(
            socks_open["result"]["structuredContent"]["tunnel"]["mode"],
            "socks5"
        );
        let socks_id = socks_open["result"]["structuredContent"]["tunnel"]["tunnel_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let socks_close = call(
            409,
            "kuku_tunnel_close",
            json!({"host_id":"mcp-e2e-host","tunnel_id":socks_id}),
        )
        .await;
        assert_eq!(socks_close["result"]["structuredContent"]["closed_count"], 1);

        // Switch to 'operate' mode -> exec + idem replay + conflict
        let op_mode = call(5, "kuku_set_mode", json!({"host_id":"mcp-e2e-host","mode":"operate"})).await;
        assert_eq!(op_mode["result"]["isError"], false);

        let exec_ok = call(
            6,
            "kuku_exec_command",
            json!({
                "host_id":"mcp-e2e-host",
                "command":"sh",
                "args":["-c","echo \"$KUKU_CUSTOM_ENV\""],
                "env":{"KUKU_CUSTOM_ENV":"KUKU_MCP_E2E_OK"},
                "idem_key":"exec-1"
            }),
        )
        .await;
        assert_eq!(exec_ok["result"]["isError"], false);
        assert!(
            exec_ok["result"]["structuredContent"]["stdout"]
                .as_str()
                .unwrap_or("")
                .contains("KUKU_MCP_E2E_OK")
        );
        let exec_replay = call(
            7,
            "kuku_exec_command",
            json!({
                "host_id":"mcp-e2e-host",
                "command":"sh",
                "args":["-c","echo \"$KUKU_CUSTOM_ENV\""],
                "env":{"KUKU_CUSTOM_ENV":"KUKU_MCP_E2E_OK"},
                "idem_key":"exec-1"
            }),
        )
        .await;
        assert_eq!(exec_replay["result"]["structuredContent"]["replayed"], true);
        let exec_conflict = call(
            8,
            "kuku_exec_command",
            json!({"host_id":"mcp-e2e-host","command":"echo DIFFERENT","idem_key":"exec-1"}),
        )
        .await;
        assert_eq!(exec_conflict["result"]["isError"], true);
        assert_eq!(exec_conflict["result"]["structuredContent"]["error"]["code"], "IDEM_CONFLICT");

        // 4. Terminal open + GUI co-attach + resize + write/read + close
        let opened = call(
            9,
            "kuku_term_open",
            json!({"host_id":"mcp-e2e-host","cols":90,"rows":28,"custom_title":"e2e-pty","env":{"PTY_TAG":"E2E"}}),
        )
        .await;
        assert_eq!(opened["result"]["isError"], false);
        let term_id = opened["result"]["structuredContent"]["session"]["term_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (gui_sum, gui_term_num, _, _) = client
            .attach_terminal("display-0", &term_id, 90, 28, None)
            .await
            .expect("GUI co-attach");
        assert_eq!((gui_sum.cols, gui_sum.rows), (90, 28));

        let term_w = call(
            10,
            "kuku_term_write",
            json!({"host_id":"mcp-e2e-host","term_id":term_id,"input":"echo TERM_E2E_42\n","wait_ms":250}),
        )
        .await;
        assert_eq!(term_w["result"]["isError"], false);
        let term_r = call(
            11,
            "kuku_term_read",
            json!({"host_id":"mcp-e2e-host","term_id":term_id,"screen_snapshot":true,"wait_ms":150}),
        )
        .await;
        assert_eq!(term_r["result"]["isError"], false);
        assert!(
            term_r["result"]["structuredContent"]["text"]
                .as_str()
                .unwrap_or("")
                .contains("TERM_E2E_42")
        );
        assert!(client.send_terminal_input(gui_term_num, b"").is_ok());
        let resized = call(
            1101,
            "kuku_term_resize",
            json!({"host_id":"mcp-e2e-host","term_id":term_id,"cols":100,"rows":32}),
        )
        .await;
        assert_eq!(resized["result"]["isError"], false);
        let _ = call(
            12,
            "kuku_term_signal",
            json!({"host_id":"mcp-e2e-host","term_id":term_id,"signal":"sigint"}),
        )
        .await;
        let closed = call(
            13,
            "kuku_term_close",
            json!({"host_id":"mcp-e2e-host","term_id":term_id,"force_kill":true}),
        )
        .await;
        assert_eq!(closed["result"]["isError"], false);

        // 5. Filesystem bare-filename write, mkdir, stat, delete, read & list
        let bare_w = call(
            1401,
            "kuku_fs_write_text",
            json!({"host_id":"mcp-e2e-host","path":"bare_hello.txt","content":"bare-ok"}),
        )
        .await;
        assert_eq!(bare_w["result"]["isError"], false, "bare filename write failed: {bare_w}");
        let st_ok = call(
            1402,
            "kuku_fs_stat",
            json!({"host_id":"mcp-e2e-host","path":"bare_hello.txt"}),
        )
        .await;
        assert_eq!(st_ok["result"]["structuredContent"]["exists"], true);
        let del_ok = call(
            1403,
            "kuku_fs_delete",
            json!({"host_id":"mcp-e2e-host","path":"bare_hello.txt"}),
        )
        .await;
        assert_eq!(del_ok["result"]["isError"], false);
        let st_gone = call(
            1404,
            "kuku_fs_stat",
            json!({"host_id":"mcp-e2e-host","path":"bare_hello.txt"}),
        )
        .await;
        assert_eq!(st_gone["result"]["structuredContent"]["exists"], false);

        let mk_ok = call(
            1405,
            "kuku_fs_mkdir",
            json!({"host_id":"mcp-e2e-host","path":"nested/dir_a"}),
        )
        .await;
        assert_eq!(mk_ok["result"]["isError"], false);

        let fs_w = call(
            14,
            "kuku_fs_write_text",
            json!({"host_id":"mcp-e2e-host","path":"sub\\mcp_test.txt","content":"hello-mcp-fs"}),
        )
        .await;
        assert_eq!(fs_w["result"]["isError"], false);
        let fs_r = call(
            15,
            "kuku_fs_read_text",
            json!({"host_id":"mcp-e2e-host","path":"/sub/mcp_test.txt"}),
        )
        .await;
        assert_eq!(fs_r["result"]["isError"], false);
        assert_eq!(fs_r["result"]["structuredContent"]["content"], "hello-mcp-fs");
        let fs_l = call(
            16,
            "kuku_fs_list",
            json!({"host_id":"mcp-e2e-host","path":"/sub"}),
        )
        .await;
        assert_eq!(fs_l["result"]["isError"], false);

        // 6. Clipboard + kuku_paste_text (CRLF + restore_clipboard + press_enter) + kuku_keyboard_key HidKey fallback
        let _ = call(
            17,
            "kuku_clipboard_set",
            json!({"host_id":"mcp-e2e-host","text":"PRIOR_CLIP"}),
        )
        .await;
        let pasted = call(
            1801,
            "kuku_paste_text",
            json!({
                "host_id":"mcp-e2e-host",
                "text":"line1\nline2",
                "line_ending":"crlf",
                "sync_delay_ms":10,
                "restore_clipboard":true,
                "press_enter":true
            }),
        )
        .await;
        assert_eq!(pasted["result"]["isError"], false, "paste failed: {pasted}");
        assert_eq!(pasted["result"]["structuredContent"]["shortcut"], "cmd_v");
        assert_eq!(pasted["result"]["structuredContent"]["restored_clipboard"], true);
        let cb_g = call(18, "kuku_clipboard_get", json!({"host_id":"mcp-e2e-host"})).await;
        assert_eq!(cb_g["result"]["structuredContent"]["text"], "PRIOR_CLIP");

        // Invalid key chord pre-rejected before IPC with dirty=false
        let bad_key = call(
            1802,
            "kuku_keyboard_key",
            json!({"host_id":"mcp-e2e-host","key":"ctrl+nonexistent_key_xyz"}),
        )
        .await;
        assert_eq!(bad_key["result"]["isError"], true);
        assert_eq!(bad_key["result"]["structuredContent"]["error"]["code"], "INVALID_ARGUMENT");
        assert_eq!(bad_key["result"]["structuredContent"]["error"]["dirty"], false);

        // Arbitrary chord 'ctrl+m' triggers transparent HidKey fallback when older host returns "unsupported "
        let chord_fallback = call(
            1803,
            "kuku_keyboard_key",
            json!({"host_id":"mcp-e2e-host","key":"m","modifiers":["ctrl"]}),
        )
        .await;
        assert_eq!(chord_fallback["result"]["isError"], false, "chord fallback failed: {chord_fallback}");
        assert_eq!(
            chord_fallback["result"]["structuredContent"]["detail"],
            "hid_fallback:ctrl+m"
        );

        // kuku_keyboard_type method='hid' dispatches ASCII + Enter cleanly and rejects CJK before IPC
        let hid_ok = call(
            18031,
            "kuku_keyboard_type",
            json!({"host_id":"mcp-e2e-host","text":"ls -la\r\n","method":"hid"}),
        )
        .await;
        assert_eq!(hid_ok["result"]["isError"], false, "hid type failed: {hid_ok}");
        assert_eq!(hid_ok["result"]["structuredContent"]["method"], "hid");
        assert_eq!(hid_ok["result"]["structuredContent"]["chars_typed"], 8);

        let hid_cjk = call(
            18032,
            "kuku_keyboard_type",
            json!({"host_id":"mcp-e2e-host","text":"你好","method":"hid"}),
        )
        .await;
        assert_eq!(hid_cjk["result"]["isError"], true);
        assert_eq!(hid_cjk["result"]["structuredContent"]["error"]["code"], "INVALID_ARGUMENT");
        assert_eq!(hid_cjk["result"]["structuredContent"]["error"]["dirty"], false);

        // kuku_capture_displays must NOT dump raw png_base64 into JSON!
        let disp = call(1804, "kuku_capture_displays", json!({"host_id":"mcp-e2e-host"})).await;
        assert_eq!(disp["result"]["isError"], false);
        assert!(disp["result"]["structuredContent"].get("png_base64").is_none());
        assert!(disp["result"]["structuredContent"].get("image_base64").is_none());

        // 7. Screen capture metadata, parent_snapshot_token, coord_space='monitor', and elastic 30s..300s dhash64 renewal!
        client.subscribe_stream("display-0", 15).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        client.unsubscribe_stream().await.unwrap();
        let cap = call(
            19,
            "kuku_screen_capture",
            json!({"host_id":"mcp-e2e-host","max_edge":640,"rect":{"x":10,"y":10,"width":300,"height":200}}),
        )
        .await;
        assert_eq!(cap["result"]["isError"], false);
        assert_eq!(cap["result"]["structuredContent"]["monitor_size"], json!([640, 360]));
        assert_eq!(cap["result"]["structuredContent"]["snapshot_size"], json!([300, 200]));
        assert_eq!(
            cap["result"]["structuredContent"]["crop_rect"],
            json!({"x":10,"y":10,"width":300,"height":200})
        );
        let snap_tok = cap["result"]["structuredContent"]["snapshot_token"]
            .as_str()
            .unwrap()
            .to_owned();

        // Sub-crop using parent_snapshot_token
        let sub_cap = call(
            1901,
            "kuku_screen_capture",
            json!({
                "host_id":"mcp-e2e-host",
                "parent_snapshot_token":snap_tok,
                "rect":{"x":20,"y":30,"width":100,"height":80}
            }),
        )
        .await;
        assert_eq!(sub_cap["result"]["isError"], false);
        assert_eq!(
            sub_cap["result"]["structuredContent"]["crop_rect"],
            json!({"x":30,"y":40,"width":100,"height":80})
        );

        // coord_space='monitor' works even outside crop_rect!
        let mon_click = call(
            21,
            "kuku_pointer_action",
            json!({
                "host_id":"mcp-e2e-host",
                "snapshot_token":snap_tok,
                "coord_space":"monitor",
                "action":"click",
                "x":500,
                "y":300
            }),
        )
        .await;
        assert_eq!(mon_click["result"]["isError"], false, "monitor-space click failed: {mon_click}");
        assert_eq!(mon_click["result"]["structuredContent"]["mapped_monitor_px"], json!([500, 300]));

        // Simulate 45s elapsed on snap_tok -> unchanged screen auto-renews via dhash64!
        if let Ok(mut q) = engine.snapshots.items.lock()
            && let Some(entry) = q.iter_mut().find(|m| m.token == snap_tok)
        {
            entry.captured_at_ms = now_epoch_ms().saturating_sub(45_000);
        }
        let renewed_click = call(
            2101,
            "kuku_pointer_action",
            json!({
                "host_id":"mcp-e2e-host",
                "snapshot_token":snap_tok,
                "action":"click",
                "x":50,
                "y":50
            }),
        )
        .await;
        assert_eq!(renewed_click["result"]["isError"], false, "elastic dhash64 renewal failed: {renewed_click}");
        assert_eq!(renewed_click["result"]["structuredContent"]["token_auto_renewed"], true);

        // Now flip screen pixels + age 45s -> elastic dhash64 rejects with SNAPSHOT_CHANGED_SINCE_TOKEN + fresh token!
        backend.frame_pattern.store(1, Ordering::Relaxed);
        if let Ok(mut q) = engine.snapshots.items.lock()
            && let Some(entry) = q.iter_mut().find(|m| m.token == snap_tok)
        {
            entry.captured_at_ms = now_epoch_ms().saturating_sub(45_000);
        }
        let changed_err = call(
            2102,
            "kuku_pointer_action",
            json!({
                "host_id":"mcp-e2e-host",
                "snapshot_token":snap_tok,
                "action":"click",
                "x":50,
                "y":50
            }),
        )
        .await;
        assert_eq!(changed_err["result"]["isError"], true);
        assert_eq!(
            changed_err["result"]["structuredContent"]["error"]["code"],
            "SNAPSHOT_CHANGED_SINCE_TOKEN"
        );
        assert_eq!(changed_err["result"]["structuredContent"]["error"]["dirty"], false);
        assert!(changed_err["result"]["structuredContent"]["snapshot_token"].as_str().is_some());

        // Desktop 'recents' sends 'mission_control' and 'back' sends 'escape'
        let sys_rec = call(
            2301,
            "kuku_system_act",
            json!({"host_id":"mcp-e2e-host","action":"recents"}),
        )
        .await;
        assert_eq!(sys_rec["result"]["isError"], false);
        assert!(
            backend
                .received_combos
                .lock()
                .unwrap()
                .iter()
                .any(|c| c == "mission_control")
        );

        let disc = call(24, "kuku_disconnect", json!({"host_id":"mcp-e2e-host"})).await;
        assert_eq!(disc["result"]["isError"], false);
        assert_eq!(
            engine.triad_for("mcp-e2e-host").mode,
            McpControlMode::View,
            "kuku_disconnect must reset Operate mode back to View"
        );
        assert_eq!(
            engine.triad_for("mcp-e2e-host").holder,
            McpControlHolder::None
        );

        let _ = stop_tx.send(true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn global_pause_blocks_operate_background_and_persists_mcp_policy_json() {
        let dir = std::env::temp_dir().join(format!("kuku-mcp-gpause-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let engine = McpAdapterEngine::new(Arc::new(DummyMcpHost { dir: dir.clone() }));

        let _ = engine
            .apply_control_mode_and_lease("host-a", McpControlMode::Operate, Some(60_000), None)
            .expect("elevate host-a to operate");
        let ep_before = engine.triad_for("host-a").epoch;

        // Global Emergency Pause via "__global__" (what SettingsCenterView.tsx sends)
        let gp_triad = engine.ui_set_human_pause("__global__", true);
        assert!(gp_triad.paused);
        assert_eq!(gp_triad.holder, McpControlHolder::Human);
        assert!(engine.ui_global_human_paused());
        assert!(engine.triad_for("host-a").epoch > ep_before, "global pause must bump host epochs");
        assert!(engine.triad_for("host-a").paused);
        assert!(engine.triad_for("host-never-seen").paused);

        assert_eq!(
            engine.require_operate_mode("host-a").unwrap_err().code,
            "PAUSED_BY_HUMAN"
        );
        assert_eq!(
            engine
                .require_background_or_operate_mode("host-b")
                .unwrap_err()
                .code,
            "PAUSED_BY_HUMAN"
        );
        assert_eq!(
            engine
                .apply_control_mode_and_lease("host-b", McpControlMode::Background, None, None)
                .unwrap_err()
                .code,
            "PAUSED_BY_HUMAN"
        );

        // kuku_connect must fail BEFORE dialing when global_human_paused is true!
        let conn_blocked = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "kuku_connect",
                    "arguments": { "host_id": "srv-1", "mode": "background" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(
            conn_blocked["result"]["structuredContent"]["error"]["code"],
            "PAUSED_BY_HUMAN"
        );

        let states = engine.ui_list_control_states();
        assert!(
            states
                .iter()
                .any(|s| s["host_id"] == "__global__" && s["paused"] == true),
            "ui_list_control_states must expose __global__ paused entry"
        );
        assert!(
            states.iter().all(|s| s["paused"] == true),
            "all listed states must reflect paused=true while global pause is active"
        );

        // Policy persistence across engine restarts (0600 on Unix)
        engine.ui_set_allow_agent_operate(false);
        let policy_on_disk = crate::vault::load_mcp_local_policy(&dir);
        assert!(policy_on_disk.global_paused);
        assert!(!policy_on_disk.allow_agent_operate);
        assert!(policy_on_disk.gateway_enabled);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("mcp_policy.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let reloaded = McpAdapterEngine::new(Arc::new(DummyMcpHost { dir: dir.clone() }));
        assert!(reloaded.ui_global_human_paused());
        assert!(!reloaded.ui_allow_agent_operate());
        assert_eq!(
            reloaded
                .require_background_or_operate_mode("any-host")
                .unwrap_err()
                .code,
            "PAUSED_BY_HUMAN"
        );

        // Unpausing "__global__" restores per-host access (still governed by allow_agent_operate=false -> PERM_VIEW_ONLY)
        reloaded.ui_set_human_pause("__global__", false);
        assert!(!reloaded.ui_global_human_paused());
        assert_eq!(
            reloaded
                .apply_control_mode_and_lease("host-b", McpControlMode::Operate, None, None)
                .unwrap_err()
                .code,
            "PERM_VIEW_ONLY"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unmark_host_bound_and_disconnect_reset_operate_to_view_and_clear_lease_and_terms() {
        let dir = std::env::temp_dir().join(format!("kuku-mcp-disc-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let engine = McpAdapterEngine::new(Arc::new(DummyMcpHost { dir: dir.clone() }));

        engine.mark_host_bound("host-op");
        let elevated = engine
            .apply_control_mode_and_lease(
                "host-op",
                McpControlMode::Operate,
                Some(120_000),
                Some(McpControlMode::Background),
            )
            .expect("elevate to operate");
        assert_eq!(elevated.mode, McpControlMode::Operate);
        assert_eq!(elevated.holder, McpControlHolder::Agent);
        assert!(elevated.mode_lease_remaining_ms.is_some());
        let ep_before = elevated.epoch;

        engine.attached_terms.lock().unwrap().insert(
            ("host-op".into(), "term-1".into()),
            AttachedMcpTerm {
                term_num: 1,
                read_cursor_chars: 0,
                raw_accum: Vec::new(),
                vt: VtScreenBuffer::new(80, 24),
            },
        );
        engine.attached_terms.lock().unwrap().insert(
            ("host-other".into(), "term-2".into()),
            AttachedMcpTerm {
                term_num: 2,
                read_cursor_chars: 0,
                raw_accum: Vec::new(),
                vt: VtScreenBuffer::new(80, 24),
            },
        );
        assert!(engine.has_active_bound_session("host-op"));

        // Disconnect / unmark_host_bound must reset Operate -> View, holder -> None, bump epoch, clear lease & host's attached terms
        engine.unmark_host_bound("host-op");
        let after = engine.triad_for("host-op");
        assert_eq!(after.mode, McpControlMode::View);
        assert_eq!(after.holder, McpControlHolder::None);
        assert!(after.mode_lease_remaining_ms.is_none());
        assert!(after.epoch > ep_before);
        assert!(!engine.has_active_bound_session("host-op"));
        assert_eq!(engine.attached_terms.lock().unwrap().len(), 1);
        assert!(
            engine
                .attached_terms
                .lock()
                .unwrap()
                .contains_key(&("host-other".into(), "term-2".into()))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn idem_store_enforces_concurrent_inflight_busy_conflict_top_level_key_and_cancel_drop_dirty() {
        // 1. Nested "idem_key" inside payload (depth > 0) MUST NOT be stripped from digest!
        let d_env_a = compute_canonical_args_digest(
            "kuku_exec_command",
            &json!({ "command": "env", "idem_key": "top-1", "env": { "idem_key": "val-A" } }),
        );
        let d_env_b = compute_canonical_args_digest(
            "kuku_exec_command",
            &json!({ "command": "env", "idem_key": "top-2", "env": { "idem_key": "val-B" } }),
        );
        let d_env_a_same = compute_canonical_args_digest(
            "kuku_exec_command",
            &json!({ "command": "env", "idem_key": "top-999", "env": { "idem_key": "val-A" } }),
        );
        assert_eq!(d_env_a, d_env_a_same, "top-level idem_key must be ignored");
        assert_ne!(
            d_env_a, d_env_b,
            "nested idem_key at depth > 0 must remain part of canonical digest"
        );

        // 2. Concurrent InFlight claim with same digest -> BusyInFlight; different digest -> Conflict
        let store = McpIdemStore::default();
        let now = now_epoch_ms();
        let guard = match store.claim("kuku_exec_command:dup-1", d_env_a, now) {
            IdemClaimOutcome::Claimed(g) => g,
            _ => panic!("expected initial InFlight claim to succeed"),
        };
        assert!(
            matches!(
                store.claim("kuku_exec_command:dup-1", d_env_a, now),
                IdemClaimOutcome::BusyInFlight
            ),
            "concurrent duplicate request with same digest must return BusyInFlight"
        );
        assert!(
            matches!(
                store.claim("kuku_exec_command:dup-1", d_env_b, now),
                IdemClaimOutcome::Conflict
            ),
            "concurrent request reusing idem_key with different digest must return IDEM_CONFLICT"
        );

        // Finalize normally -> subsequent claim replays cached success
        guard.complete(IdemDeliveryState::Acked, false, json!({ "ok": true, "exit_code": 0 }));
        match store.claim("kuku_exec_command:dup-1", d_env_a, now) {
            IdemClaimOutcome::ReplaySuccess(v) => assert_eq!(v["exit_code"], 0),
            _ => panic!("expected ReplaySuccess after completion"),
        }

        // 3. Cancelled future dropping unfinalized IdemClaimGuard marks IndeterminateDirty (dirty=true)
        {
            let _dropped_guard = match store.claim("kuku_exec_command:cancelled-1", d_env_a, now) {
                IdemClaimOutcome::Claimed(g) => g,
                _ => panic!("expected claim"),
            };
        }
        match store.claim("kuku_exec_command:cancelled-1", d_env_a, now) {
            IdemClaimOutcome::IndeterminateDirty { dirty } => assert!(dirty),
            _ => panic!("dropped unfinalized claim must become IndeterminateDirty(dirty=true)"),
        }

        // 4. Hard 300s first_issued_at expiry on SnapshotMeta prevents infinite renewal chaining
        let snap_store = McpSnapshotStore::default();
        let expired_origin = Instant::now() - Duration::from_secs(305);
        snap_store.insert(SnapshotMeta {
            token: "snap_chained_expired".into(),
            host_id: "h1".into(),
            target_id: "display-0".into(),
            epoch: 1,
            snapshot_w: 640,
            snapshot_h: 360,
            crop_x: 0,
            crop_y: 0,
            crop_w: 640,
            crop_h: 360,
            monitor_w: 640,
            monitor_h: 360,
            frame_seq: 1,
            refresh_hz: 60,
            dhash64: Some(0x1111),
            origin_dhash64: Some(0x1111),
            captured_at_ms: now,
            first_issued_at: expired_origin,
            issued_at: Instant::now(),
        });
        let err = snap_store
            .lookup_for_elastic_validation("snap_chained_expired", "h1", "display-0", 1, now, None)
            .unwrap_err();
        assert_eq!(err.code, "SNAPSHOT_TOKEN_EXPIRED");
    }

    #[test]
    fn validate_local_mcp_transfer_path_blocks_data_dir_secrets_symlinks_and_sensitive_dirs() {
        let base = std::env::temp_dir().join(format!("kuku-mcp-pathsec-{}", uuid::Uuid::new_v4()));
        let data_dir = base.join("vault_data");
        let outside_dir = base.join("safe_workspace");
        let _ = std::fs::create_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&outside_dir);

        for secret_file in [
            ".host_pin_master.key",
            "hosts.json",
            "cloud_session.json",
            "controller_ed25519.key",
            ".mcp_token",
            "mcp_policy.json",
            "mcp_audit.jsonl",
        ] {
            let p = data_dir.join(secret_file);
            let _ = crate::vault::atomic_write_string(&p, "secret");
        }
        let safe_file = outside_dir.join("spinning.png");
        let _ = crate::vault::atomic_write_string(&safe_file, "pngdata");

        let engine = McpAdapterEngine::new(Arc::new(DummyMcpHost {
            dir: data_dir.clone(),
        }));

        // Safe workspace read & write succeed
        assert!(
            engine
                .validate_local_mcp_transfer_path(&safe_file.to_string_lossy(), false)
                .is_ok()
        );
        assert!(
            engine
                .validate_local_mcp_transfer_path(
                    &outside_dir.join("download_out.bin").to_string_lossy(),
                    true
                )
                .is_ok()
        );

        // Every <data_dir> file (read & write, existing & non-existing) MUST be hard-rejected!
        for secret_file in [
            ".host_pin_master.key",
            "hosts.json",
            "cloud_session.json",
            "controller_ed25519.key",
            ".mcp_token",
            "mcp_policy.json",
            "mcp_audit.jsonl",
            "future_secret.json",
        ] {
            let target = data_dir.join(secret_file).to_string_lossy().into_owned();
            let r_err = engine
                .validate_local_mcp_transfer_path(&target, false)
                .unwrap_err();
            assert_eq!(r_err.code, "FILESYSTEM_SCOPE_DENIED");
            assert!(!r_err.dirty);

            let w_err = engine
                .validate_local_mcp_transfer_path(&target, true)
                .unwrap_err();
            assert_eq!(w_err.code, "FILESYSTEM_SCOPE_DENIED");
            assert!(!w_err.dirty);
        }

        // Symlink escape from safe_workspace into <data_dir> MUST be defeated!
        #[cfg(unix)]
        {
            let link_to_secret = outside_dir.join("innocent_link.txt");
            std::os::unix::fs::symlink(data_dir.join(".mcp_token"), &link_to_secret).unwrap();
            let sym_err = engine
                .validate_local_mcp_transfer_path(&link_to_secret.to_string_lossy(), false)
                .unwrap_err();
            assert_eq!(sym_err.code, "FILESYSTEM_SCOPE_DENIED");

            let link_to_dir = outside_dir.join("dir_link");
            std::os::unix::fs::symlink(&data_dir, &link_to_dir).unwrap();
            let sym_write_err = engine
                .validate_local_mcp_transfer_path(
                    &link_to_dir.join("new_overwrite.json").to_string_lossy(),
                    true,
                )
                .unwrap_err();
            assert_eq!(sym_write_err.code, "FILESYSTEM_SCOPE_DENIED");
        }

        // Sensitive credential & autostart directories MUST be rejected
        for sensitive in [
            outside_dir.join(".ssh/authorized_keys"),
            outside_dir.join(".gnupg/secring.gpg"),
            outside_dir.join(".aws/credentials"),
            outside_dir.join("Library/LaunchAgents/com.evil.plist"),
            outside_dir.join("AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup/evil.bat"),
        ] {
            let err = engine
                .validate_local_mcp_transfer_path(&sensitive.to_string_lossy(), true)
                .unwrap_err();
            assert_eq!(err.code, "FILESYSTEM_SCOPE_DENIED");
        }

        // Non-loopback bind_ip rejected, empty defaults to 127.0.0.1
        assert_eq!(normalize_loopback_bind_ip("").unwrap(), "127.0.0.1");
        assert_eq!(normalize_loopback_bind_ip("localhost").unwrap(), "127.0.0.1");
        assert_eq!(normalize_loopback_bind_ip("[::1]").unwrap(), "::1");
        assert!(normalize_loopback_bind_ip("0.0.0.0").is_err());
        assert!(normalize_loopback_bind_ip("192.168.1.10").is_err());

        // Exact JSON key redaction preserves "spinning.png" while redacting real PIN keys
        let redacted = redact_sensitive_audit_value(&json!({
            "path": "spinning.png",
            "security_pin": "123456",
            "snapshot_token": "snap_1_abc"
        }));
        assert_eq!(redacted["path"], "spinning.png");
        assert_eq!(redacted["security_pin"], "[REDACTED]");
        assert_eq!(redacted["snapshot_token"], "snap_1_abc");

        // kuku_tunnel_open schema includes mode=["tcp","socks5"] and allows omitting remote_host/remote_port
        let tools = build_mcp_tool_definitions();
        let tun_schema = tools
            .into_iter()
            .find(|t| t.get("name").and_then(|n| n.as_str()) == Some("kuku_tunnel_open"))
            .expect("kuku_tunnel_open schema present");
        let mode_enum = tun_schema["inputSchema"]["properties"]["mode"]["enum"]
            .as_array()
            .unwrap();
        assert_eq!(mode_enum, &vec![json!("tcp"), json!("socks5")]);
        assert!(
            tun_schema["inputSchema"]["required"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn global_pause_emits_single_global_banner_for_idle_hosts_and_resume_clears_all_stuck_banners() {
        let dir = std::env::temp_dir().join(format!("kuku-mcp-banner-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let engine = McpAdapterEngine::new(Arc::new(DummyMcpHost { dir: dir.clone() }));

        // Simulate idle View-mode connected/known host + global pause
        engine.mark_host_bound("host-idle");
        let _ = engine.ui_set_human_pause("host-idle", true);
        let _ = engine.ui_set_human_pause("__global__", true);

        // Must emit only "__global__" (not duplicate idle host banner)
        let states = engine.ui_list_control_states();
        assert_eq!(states.len(), 1);
        assert_eq!(states[0]["host_id"], "__global__");
        assert_eq!(states[0]["paused"], true);

        // Resuming "__global__" must clear both "__global__" and any per-host paused entry
        let resumed = engine.ui_set_human_pause("__global__", false);
        assert!(!resumed.paused);
        assert!(!engine.ui_global_human_paused());
        assert!(engine.ui_list_control_states().is_empty());

        // Re-pause globally and resume via a specific host ID -> also clears global pause cleanly
        let _ = engine.ui_set_human_pause("__global__", true);
        let _ = engine.ui_set_human_pause("host-idle", true);
        assert_eq!(engine.ui_list_control_states().len(), 1);
        let host_resumed = engine.ui_set_human_pause("host-idle", false);
        assert!(!host_resumed.paused);
        assert!(!engine.ui_global_human_paused());
        assert!(engine.ui_list_control_states().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_ui_tree_coord_dims_preserves_logical_ax_bounds_under_hidpi() {
        assert_eq!(
            resolve_ui_tree_coord_dims(1920, 1080, (3840, 2160)),
            (1920, 1080)
        );
        assert_eq!(
            resolve_ui_tree_coord_dims(0, 0, (3840, 2160)),
            (3840, 2160)
        );
        assert_eq!(resolve_ui_tree_coord_dims(0, 1080, (3840, 2160)), (3840, 1080));
        assert_eq!(resolve_ui_tree_coord_dims(0, 0, (0, 0)), (1, 1));
    }

    #[test]
    fn ascii_hid_mapping_chunking_and_tool_schema_cover_text_input_paths() {
        // Every printable ASCII char (0x20..=0x7E) plus Enter/Tab/Backspace maps to a valid HID usage
        for byte in 0x20u8..=0x7Eu8 {
            let ch = byte as char;
            let mapped = ascii_char_to_usb_hid(ch);
            assert!(mapped.is_some(), "missing HID mapping for {ch:?} (0x{byte:02X})");
            let (usage, mods) = mapped.unwrap();
            assert!(usage > 0);
            if ch.is_ascii_uppercase() {
                assert_eq!(mods, kuku_proto::HID_MOD_LSHIFT);
            }
        }
        assert_eq!(ascii_char_to_usb_hid('\n'), Some((0x28, 0)));
        assert_eq!(ascii_char_to_usb_hid('\r'), Some((0x28, 0)));
        assert_eq!(ascii_char_to_usb_hid('\t'), Some((0x2B, 0)));
        assert_eq!(ascii_char_to_usb_hid('\x08'), Some((0x2A, 0)));
        assert_eq!(ascii_char_to_usb_hid('中'), None);
        assert_eq!(ascii_char_to_usb_hid('😀'), None);

        // Chunking never splits multi-byte UTF-8 CJK/emoji chars
        let mixed = "a中b😀cdef";
        let parts = chunk_str_by_chars(mixed, 3);
        assert_eq!(parts, vec!["a中b", "😀cd", "ef"]);
        assert_eq!(parts.concat(), mixed);
        assert!(chunk_str_by_chars("", 256).is_empty());

        // Tool schema includes 'hid' in kuku_keyboard_type.method.enum
        let defs = build_mcp_tool_definitions();
        let kb_tool = defs
            .iter()
            .find(|t| t["name"] == "kuku_keyboard_type")
            .expect("kuku_keyboard_type schema missing");
        let methods = kb_tool["inputSchema"]["properties"]["method"]["enum"]
            .as_array()
            .expect("method enum missing");
        assert!(methods.iter().any(|v| v == "hid"));
        assert!(methods.iter().any(|v| v == "unicode"));
        assert!(methods.iter().any(|v| v == "clipboard_shift_insert"));
    }
}
