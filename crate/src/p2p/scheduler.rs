//! Five-class strict-priority + deficit weighted-fair outbound `FrameScheduler` (`p2p::scheduler`).
//!
//! Prevents head-of-line (HOL) blocking across coexisting remote tools (`-L` TCP port mapping,
//! `-D` SOCKS5 proxy, `kuku-mux` PTY terminal, file transfer, microphone uplink, system audio,
//! H.264/HEVC video, and `KuKu-GFX` lossless tile patches) over shared single-stream transports:
//! - **`P0` (Critical Liveness & Session Migration, strict `< 1ms`)**: `Ping`/`Pong`/`Close`,
//!   E2EE handshake, `PATH_CHALLENGE` (`0x0201`), `PATH_RESPONSE` (`0x0202`), `PATH_COMMIT`
//!   (`0x0203`), `UDP_STATE_SYNC` (`0x0204`), `Hello` / `Welcome` / `SubmitAuth`.
//! - **`P1` (Real-Time Input & Media Feedback, strict priority)**: Mouse/keyboard/touch/scroll/
//!   gamepad (`0x01..=0x0D`), `OP_INPUT_ACK`, `OP_TERM_SIGNAL` (`0x23` `Ctrl+C`), `OP_VIDEO_ACK`
//!   (`0x11`), `OP_CURSOR_SHAPE_SYNC` (`0x12`).
//! - **`P2` (Interactive Control RPCs, Audio & Small Terminal, WFQ quantum `24 KiB`)**: Control
//!   JSON-RPC (`SetStreamQuality`, virtual display, portmap open/close), system audio (`0x13`),
//!   microphone uplink (`0x14`), `OP_TUNNEL_ACK` (`0x31`), `OP_TUNNEL_CLOSE` (`0x32`), and
//!   small terminal payloads (`OP_TERM_DATA <= 4 KiB`).
//! - **`P3` (Real-Time Video & Preemptible `KuKu-GFX` Tiles, WFQ quantum `32 KiB`)**:
//!   `OP_VIDEO_FRAME` (`0x10`) and preemptible `KuKu-GFX` tile batches (`0x70` `0x0102`/`0x0104`
//!   where newer epochs automatically overwrite stale unsent batches).
//! - **`P4` (Bulk Background Transfers, WFQ quantum `16 KiB` + automatic `<= 16 KiB` slicing)**:
//!   Port-mapping / SOCKS5 `OP_TUNNEL_DATA` (`0x30`, sliced into `<= 16 KiB` fair quanta),
//!   large terminal output (`OP_TERM_DATA > 4 KiB`), and pipelined file transfer chunks
//!   (`0x70` `0x0020` / `UploadPackageChunk` / `DownloadChunk`).

use std::collections::VecDeque;

use kuku_proto::wire::EXT_ID_FILE_CHUNK_V1;
use kuku_proto::{
    EXT_ENVELOPE_HEADER_LEN, EXT_ID_GFX_CURSOR_BITMAP_V1, EXT_ID_GFX_TILE_PATCH_BATCH_V1,
    EXT_ID_GFX_TILE_PATCH_BATCH_V2, EXT_ID_PATH_CHALLENGE_V1, EXT_ID_PATH_COMMIT_V1,
    EXT_ID_PATH_RESPONSE_V1, EXT_ID_UDP_STATE_SYNC_V1, OP_AUDIO_FRAME, OP_AUDIO_UPLINK_FRAME,
    OP_CURSOR_SHAPE_SYNC, OP_EXT_ENVELOPE, OP_INPUT_ACK, OP_INPUT_GAMEPAD, OP_INPUT_HID_KEY,
    OP_INPUT_MULTITOUCH, OP_INPUT_NAV_ACTION, OP_INPUT_POINTER_MOUSE, OP_INPUT_RELEASE_ALL,
    OP_INPUT_TARGET_BIND, OP_INPUT_TEXT_COMMIT, OP_INPUT_TRACKPAD_GESTURE, OP_INPUT_WHEEL_SCROLL,
    OP_QOS_TELEMETRY, OP_TERM_ACK, OP_TERM_DATA, OP_TERM_RESIZE, OP_TERM_SIGNAL, OP_TUNNEL_ACK,
    OP_TUNNEL_CLOSE, OP_TUNNEL_DATA, OP_VIDEO_ACK, OP_VIDEO_FRAME,
};

/// Maximum payload slice (`16 KiB`) for a single `P4` `OP_TUNNEL_DATA` frame so bulk port-mapping
/// or SOCKS5 downloads yield back to `P0`/`P1`/`P2` every `<= 16 KiB` (~3ms even on a 40 Mbps link,
/// `< 1ms` on LAN).
pub const MAX_FAIR_TUNNEL_QUANTUM_BYTES: usize = 16 * 1024;

const WFQ_QUANTUM_P2: usize = 24 * 1024;
const WFQ_QUANTUM_P3: usize = 32 * 1024;
const WFQ_QUANTUM_P4: usize = 16 * 1024;
const MAX_DEFICIT_ACCUM: usize = 64 * 1024;

/// Five-tier scheduling priority class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FramePriorityClass {
    /// Strict highest priority (`Ping`/`Pong`/`Close`, E2EE handshake, path migration `0x0201..=0x0204`).
    P0Critical = 0,
    /// Strict interactive input & feedback (`0x01..=0x0D`, `OP_INPUT_ACK`, `OP_TERM_SIGNAL`, `OP_VIDEO_ACK`).
    P1InteractiveInput = 1,
    /// Control RPCs, audio (`0x13`/`0x14`), small PTY (`<= 4 KiB`), tunnel flow ACKs (`0x31`/`0x32`).
    P2ControlAndAudio = 2,
    /// Real-time video (`0x10`) and preemptible `KuKu-GFX` tile batches (`0x0102`/`0x0104`).
    P3RealtimeMedia = 3,
    /// Bulk background streams (`OP_TUNNEL_DATA` `0x30`, large PTY `> 4 KiB`, file transfer chunks).
    P4BulkTransfer = 4,
}

/// Classifies an unsealed KRP binary frame (`plain`) into its exact [`FramePriorityClass`].
pub fn classify_binary_frame(plain: &[u8]) -> FramePriorityClass {
    let Some(&op) = plain.first() else {
        return FramePriorityClass::P2ControlAndAudio;
    };
    match op {
        OP_INPUT_MULTITOUCH
        | OP_INPUT_HID_KEY
        | OP_INPUT_NAV_ACTION
        | OP_INPUT_TEXT_COMMIT
        | OP_INPUT_GAMEPAD
        | OP_INPUT_POINTER_MOUSE
        | OP_INPUT_WHEEL_SCROLL
        | OP_CURSOR_SHAPE_SYNC
        | OP_INPUT_ACK
        | OP_INPUT_RELEASE_ALL
        | OP_INPUT_TRACKPAD_GESTURE
        | OP_INPUT_TARGET_BIND
        | 0x0D
        | OP_VIDEO_ACK
        | OP_TERM_SIGNAL => FramePriorityClass::P1InteractiveInput,

        OP_QOS_TELEMETRY
        | OP_AUDIO_FRAME
        | OP_AUDIO_UPLINK_FRAME
        | OP_TERM_DATA
        | OP_TERM_RESIZE
        | OP_TERM_ACK
        | OP_TUNNEL_ACK => FramePriorityClass::P2ControlAndAudio,

        OP_VIDEO_FRAME => FramePriorityClass::P3RealtimeMedia,

        // Keep `OP_TUNNEL_CLOSE` (EOF/RST) in the exact same `P4BulkTransfer` FIFO queue as
        // `OP_TUNNEL_DATA` so an EOF packet never overtakes trailing tunnel payload slices!
        OP_TUNNEL_DATA | OP_TUNNEL_CLOSE => FramePriorityClass::P4BulkTransfer,

        OP_EXT_ENVELOPE if plain.len() >= EXT_ENVELOPE_HEADER_LEN => {
            let ext_id = u16::from_le_bytes([plain[2], plain[3]]);
            match ext_id {
                EXT_ID_PATH_CHALLENGE_V1
                | EXT_ID_PATH_RESPONSE_V1
                | EXT_ID_PATH_COMMIT_V1
                | EXT_ID_UDP_STATE_SYNC_V1 => FramePriorityClass::P0Critical,
                EXT_ID_GFX_CURSOR_BITMAP_V1 => FramePriorityClass::P1InteractiveInput,
                EXT_ID_GFX_TILE_PATCH_BATCH_V1 | EXT_ID_GFX_TILE_PATCH_BATCH_V2 => {
                    FramePriorityClass::P3RealtimeMedia
                }
                EXT_ID_FILE_CHUNK_V1 => FramePriorityClass::P4BulkTransfer,
                _ => FramePriorityClass::P2ControlAndAudio,
            }
        }

        _ => FramePriorityClass::P2ControlAndAudio,
    }
}

/// Splits an oversized `OP_TUNNEL_DATA` (`0x30`, `[0x30, stream_id_le_u32, payload...]`) binary
/// packet into `<= max_quantum` slices while preserving the exact 5-byte stream header on every
/// slice so large port-mapping / SOCKS5 reads never cause head-of-line blocking.
pub fn slice_oversized_tunnel_data(pkt: Vec<u8>, max_quantum: usize) -> Vec<Vec<u8>> {
    let quantum = max_quantum.max(1024);
    if pkt.len() <= 5 + quantum || pkt.first().copied() != Some(OP_TUNNEL_DATA) {
        return vec![pkt];
    }
    let hdr: [u8; 5] = [pkt[0], pkt[1], pkt[2], pkt[3], pkt[4]];
    let body = &pkt[5..];
    let mut slices = Vec::with_capacity(body.len().div_ceil(quantum));
    for chunk in body.chunks(quantum) {
        let mut part = Vec::with_capacity(5 + chunk.len());
        part.extend_from_slice(&hdr);
        part.extend_from_slice(chunk);
        slices.push(part);
    }
    slices
}

#[derive(Debug)]
struct QueuedFrame<T> {
    approx_bytes: usize,
    item: T,
}

/// Generic 5-class strict-priority (`P0`, `P1`) + deficit weighted-fair (`P2`, `P3`, `P4`)
/// frame scheduler with optional single-slot preemptible `P3` tile-batch replacement.
pub struct FrameScheduler<T> {
    q_p0: VecDeque<QueuedFrame<T>>,
    q_p1: VecDeque<QueuedFrame<T>>,
    q_p2: VecDeque<QueuedFrame<T>>,
    q_p3: VecDeque<QueuedFrame<T>>,
    preemptible_p3_tile: Option<(u64, usize, T)>,
    q_p4: VecDeque<QueuedFrame<T>>,
    pending_close: Option<T>,
    deficits: [usize; 3], // [P2, P3, P4]
    rr_cursor: usize,     // 0 -> P2, 1 -> P3, 2 -> P4
    queued_bytes: usize,
}

impl<T> Default for FrameScheduler<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> FrameScheduler<T> {
    pub fn new() -> Self {
        Self {
            q_p0: VecDeque::with_capacity(16),
            q_p1: VecDeque::with_capacity(64),
            q_p2: VecDeque::with_capacity(64),
            q_p3: VecDeque::with_capacity(16),
            preemptible_p3_tile: None,
            q_p4: VecDeque::with_capacity(128),
            pending_close: None,
            deficits: [0; 3],
            rr_cursor: 0,
            queued_bytes: 0,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.q_p0.is_empty()
            && self.q_p1.is_empty()
            && self.q_p2.is_empty()
            && self.q_p3.is_empty()
            && self.preemptible_p3_tile.is_none()
            && self.q_p4.is_empty()
            && self.pending_close.is_none()
    }

    #[inline]
    pub fn queued_bytes(&self) -> usize {
        self.queued_bytes
    }

    /// Enqueues `item` into `class` with estimated wire cost `approx_bytes`.
    pub fn push(&mut self, class: FramePriorityClass, approx_bytes: usize, item: T) {
        let cost = approx_bytes.max(1);
        self.queued_bytes = self.queued_bytes.saturating_add(cost);
        let entry = QueuedFrame {
            approx_bytes: cost,
            item,
        };
        match class {
            FramePriorityClass::P0Critical => self.q_p0.push_back(entry),
            FramePriorityClass::P1InteractiveInput => self.q_p1.push_back(entry),
            FramePriorityClass::P2ControlAndAudio => self.q_p2.push_back(entry),
            FramePriorityClass::P3RealtimeMedia => self.q_p3.push_back(entry),
            FramePriorityClass::P4BulkTransfer => self.q_p4.push_back(entry),
        }
    }

    /// Enqueues a `P1` interactive input frame, optionally coalescing `item` in-place into the
    /// tail of `q_p1` when `try_merge_tail(penultimate, tail, &item)` returns `true`.
    ///
    /// Passing `penultimate` lets pointer-mouse coalescers preserve exact button-press /
    /// button-release transition coordinates (only coalescing when `penultimate` and `tail`
    /// already share the same mode & button mask), while keeping `q_p1` bounded during dense
    /// 250–1000Hz drag/scroll bursts.
    pub fn push_p1_coalescing<F>(&mut self, approx_bytes: usize, item: T, mut try_merge_tail: F)
    where
        F: FnMut(Option<&T>, &mut T, &T) -> bool,
    {
        let cost = approx_bytes.max(1);
        let q_len = self.q_p1.len();
        if q_len >= 1 {
            let merged = if q_len >= 2 {
                let (head_slice, tail_slice) = self.q_p1.as_mut_slices();
                if tail_slice.len() >= 2 {
                    let tlen = tail_slice.len();
                    let (left, right) = tail_slice.split_at_mut(tlen - 1);
                    try_merge_tail(Some(&left[tlen - 2].item), &mut right[0].item, &item)
                } else if tail_slice.len() == 1 {
                    let penult = head_slice.last().map(|f| &f.item);
                    try_merge_tail(penult, &mut tail_slice[0].item, &item)
                } else {
                    let hlen = head_slice.len();
                    let (left, right) = head_slice.split_at_mut(hlen - 1);
                    try_merge_tail(Some(&left[hlen - 2].item), &mut right[0].item, &item)
                }
            } else if let Some(back) = self.q_p1.back_mut() {
                try_merge_tail(None, &mut back.item, &item)
            } else {
                false
            };
            if merged {
                if let Some(back) = self.q_p1.back_mut() {
                    self.queued_bytes = self
                        .queued_bytes
                        .saturating_sub(back.approx_bytes)
                        .saturating_add(cost);
                    back.approx_bytes = cost;
                }
                return;
            }
        }
        self.push(FramePriorityClass::P1InteractiveInput, cost, item);
    }

    /// Repeatedly inspects the front of `q_p1` and coalesces consecutive compatible `P1` frames
    /// into `head` using `try_merge(head, next)`. Stops as soon as `q_p1` is empty or `try_merge`
    /// returns `false`, preserving exact ordering of clicks, releases, keyboard events, and all
    /// non-coalescible frames.
    pub fn coalesce_p1_front_into<F>(&mut self, head: &mut T, mut try_merge: F) -> usize
    where
        F: FnMut(&mut T, &T) -> bool,
    {
        let mut merged = 0usize;
        while let Some(front) = self.q_p1.front() {
            if try_merge(head, &front.item) {
                if let Some(popped) = self.q_p1.pop_front() {
                    self.queued_bytes = self.queued_bytes.saturating_sub(popped.approx_bytes);
                    merged += 1;
                }
            } else {
                break;
            }
        }
        merged
    }

    /// Stores or replaces the single-slot preemptible `P3` `KuKu-GFX` tile batch whenever `epoch`
    /// is newer than or equal to any unsent batch, preventing stale tile accumulation on slow links.
    pub fn set_preemptible_p3_tile(&mut self, epoch: u64, approx_bytes: usize, item: T) -> bool {
        let cost = approx_bytes.max(1);
        if let Some((cur_epoch, prev_cost, _)) = &self.preemptible_p3_tile {
            if epoch < *cur_epoch {
                return false;
            }
            self.queued_bytes = self.queued_bytes.saturating_sub(*prev_cost);
        }
        self.queued_bytes = self.queued_bytes.saturating_add(cost);
        self.preemptible_p3_tile = Some((epoch, cost, item));
        true
    }

    /// Latches a session-closing barrier item (`Close`) that will be popped strictly AFTER all
    /// previously queued `P0..P4` frames have flushed (preserving `Text(Error)` -> `Close` causality).
    pub fn request_close(&mut self, close_item: T) {
        if self.pending_close.is_none() {
            self.pending_close = Some(close_item);
        }
    }

    /// Pops the next frame according to strict priority (`P0`, then `P1`) followed by deficit
    /// weighted-fair round-robin across `P2` (`24 KiB`), `P3` (`32 KiB`), and `P4` (`16 KiB`).
    pub fn pop_next(&mut self) -> Option<(FramePriorityClass, T)> {
        if let Some(f) = self.q_p0.pop_front() {
            self.queued_bytes = self.queued_bytes.saturating_sub(f.approx_bytes);
            return Some((FramePriorityClass::P0Critical, f.item));
        }
        if let Some(f) = self.q_p1.pop_front() {
            self.queued_bytes = self.queued_bytes.saturating_sub(f.approx_bytes);
            return Some((FramePriorityClass::P1InteractiveInput, f.item));
        }

        if self.q_p2.is_empty()
            && self.q_p3.is_empty()
            && self.preemptible_p3_tile.is_none()
            && self.q_p4.is_empty()
        {
            return self
                .pending_close
                .take()
                .map(|c| (FramePriorityClass::P0Critical, c));
        }

        let quanta = [WFQ_QUANTUM_P2, WFQ_QUANTUM_P3, WFQ_QUANTUM_P4];
        // Up to 2 passes: pass 0 adds quantum and serves within deficit; pass 1 guarantees work
        // conservation when the head packet exceeds a single quantum (e.g. an IDR frame).
        for force_serve in [false, true] {
            for offset in 0..3 {
                let idx = (self.rr_cursor + offset) % 3;
                let has_work = match idx {
                    0 => !self.q_p2.is_empty(),
                    1 => !self.q_p3.is_empty() || self.preemptible_p3_tile.is_some(),
                    _ => !self.q_p4.is_empty(),
                };
                if !has_work {
                    self.deficits[idx] = 0;
                    continue;
                }
                if !force_serve {
                    self.deficits[idx] = self.deficits[idx]
                        .saturating_add(quanta[idx])
                        .min(MAX_DEFICIT_ACCUM);
                }
                let head_cost = match idx {
                    0 => self.q_p2.front().map_or(0, |f| f.approx_bytes),
                    1 => self
                        .q_p3
                        .front()
                        .map(|f| f.approx_bytes)
                        .or_else(|| self.preemptible_p3_tile.as_ref().map(|(_, c, _)| *c))
                        .unwrap_or(0),
                    _ => self.q_p4.front().map_or(0, |f| f.approx_bytes),
                };
                if force_serve || self.deficits[idx] >= head_cost {
                    self.deficits[idx] = self.deficits[idx].saturating_sub(head_cost);
                    self.rr_cursor = (idx + 1) % 3;
                    return match idx {
                        0 => {
                            let f = self.q_p2.pop_front().expect("checked non-empty");
                            self.queued_bytes = self.queued_bytes.saturating_sub(f.approx_bytes);
                            Some((FramePriorityClass::P2ControlAndAudio, f.item))
                        }
                        1 => {
                            if let Some(f) = self.q_p3.pop_front() {
                                self.queued_bytes =
                                    self.queued_bytes.saturating_sub(f.approx_bytes);
                                Some((FramePriorityClass::P3RealtimeMedia, f.item))
                            } else {
                                let (_, cost, item) =
                                    self.preemptible_p3_tile.take().expect("checked tile");
                                self.queued_bytes = self.queued_bytes.saturating_sub(cost);
                                Some((FramePriorityClass::P3RealtimeMedia, item))
                            }
                        }
                        _ => {
                            let f = self.q_p4.pop_front().expect("checked non-empty");
                            self.queued_bytes = self.queued_bytes.saturating_sub(f.approx_bytes);
                            Some((FramePriorityClass::P4BulkTransfer, f.item))
                        }
                    };
                }
            }
        }
        None
    }

    /// Drains all queued items in priority order (used during seamless in-session `PATH_COMMIT`
    /// transport leg cutover so zero bytes are lost!).
    pub fn drain_all(&mut self) -> Vec<(FramePriorityClass, T)> {
        let mut out = Vec::new();
        while let Some(pair) = self.pop_next() {
            out.push(pair);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use kuku_proto::PathChallengeFrame;

    use super::*;

    #[test]
    fn p0_and_p1_strictly_preempt_saturated_p4_bulk_tunnels_and_wfq_prevents_p2_starvation() {
        let mut sched: FrameScheduler<&'static str> = FrameScheduler::new();

        // Saturate P4 with 32 x 16 KiB bulk port-mapping chunks (512 KiB backlog) + P3 video.
        for _ in 0..32 {
            sched.push(
                FramePriorityClass::P4BulkTransfer,
                MAX_FAIR_TUNNEL_QUANTUM_BYTES,
                "p4-tunnel-16k",
            );
        }
        sched.push(FramePriorityClass::P3RealtimeMedia, 24 * 1024, "p3-video");
        sched.push(FramePriorityClass::P2ControlAndAudio, 512, "p2-rpc-audio");
        // Arrive late: P1 mouse/Ctrl+C and P0 Ping/PathChallenge!
        sched.push(FramePriorityClass::P1InteractiveInput, 11, "p1-mouse");
        sched.push(FramePriorityClass::P0Critical, 8, "p0-pong");

        // P0 and P1 MUST pop at index 0 and index 1 with ZERO wait behind the 512 KiB P4 backlog!
        assert_eq!(
            sched.pop_next(),
            Some((FramePriorityClass::P0Critical, "p0-pong"))
        );
        assert_eq!(
            sched.pop_next(),
            Some((FramePriorityClass::P1InteractiveInput, "p1-mouse"))
        );
        // Next must be P2 control/audio (WFQ cursor starts at P2 with 24 KiB quantum >= 512B)!
        assert_eq!(
            sched.pop_next(),
            Some((FramePriorityClass::P2ControlAndAudio, "p2-rpc-audio"))
        );
        // Next must be P3 video (32 KiB quantum >= 24 KiB) BEFORE draining all 32 P4 chunks!
        assert_eq!(
            sched.pop_next(),
            Some((FramePriorityClass::P3RealtimeMedia, "p3-video"))
        );

        // Preemptible P3 KuKu-GFX tile slot overwrites stale epoch 10 with newer epoch 11.
        assert!(sched.set_preemptible_p3_tile(10, 8192, "tile-stale-10"));
        assert!(sched.set_preemptible_p3_tile(11, 4096, "tile-fresh-11"));
        assert!(!sched.set_preemptible_p3_tile(9, 4096, "tile-ancient-9"));

        let mut popped_fresh_tile_at = None;
        for step in 0..6 {
            if let Some((_, label)) = sched.pop_next()
                && label == "tile-fresh-11"
            {
                popped_fresh_tile_at = Some(step);
                break;
            }
        }
        assert!(
            popped_fresh_tile_at.is_some(),
            "fresh P3 tile batch must interleave promptly instead of waiting behind 32 P4 chunks"
        );
    }

    #[test]
    fn binary_classifier_and_tunnel_slicer_preserve_exact_wire_framing() {
        let mut big_tunnel = Vec::with_capacity(5 + 40_000);
        big_tunnel.push(OP_TUNNEL_DATA);
        big_tunnel.extend_from_slice(&42u32.to_le_bytes());
        for i in 0..40_000usize {
            big_tunnel.push((i & 0xFF) as u8);
        }
        assert_eq!(
            classify_binary_frame(&big_tunnel),
            FramePriorityClass::P4BulkTransfer
        );

        let parts = slice_oversized_tunnel_data(big_tunnel.clone(), MAX_FAIR_TUNNEL_QUANTUM_BYTES);
        assert_eq!(parts.len(), 3);
        let mut reassembled = Vec::new();
        for p in &parts {
            assert!(p.len() <= 5 + MAX_FAIR_TUNNEL_QUANTUM_BYTES);
            assert_eq!(p[0], OP_TUNNEL_DATA);
            assert_eq!(u32::from_le_bytes([p[1], p[2], p[3], p[4]]), 42);
            reassembled.extend_from_slice(&p[5..]);
        }
        assert_eq!(reassembled, &big_tunnel[5..]);

        // Path migration frames inside 0x70 OP_EXT_ENVELOPE classify as P0Critical!
        let tid = [0x5Au8; 32];
        let chal = PathChallengeFrame::signed(&tid, 1, 2, [7u8; 16], 0, 128);
        let wire = chal.encode_ext_packet().unwrap();
        assert_eq!(
            classify_binary_frame(&wire),
            FramePriorityClass::P0Critical
        );
    }

    #[test]
    fn p1_coalescing_preserves_button_transitions_keyboard_order_and_wheel_sum() {
        let mk_mouse = |rel: u8, buttons: u8, x: i32, y: i32| -> Vec<u8> {
            let mut b = Vec::with_capacity(11);
            b.push(OP_INPUT_POINTER_MOUSE);
            b.push(rel);
            b.push(buttons);
            b.extend_from_slice(&x.to_le_bytes());
            b.extend_from_slice(&y.to_le_bytes());
            b
        };
        let mk_wheel = |line_units: u8, dx: f32, dy: f32| -> Vec<u8> {
            let mut b = Vec::with_capacity(11);
            b.push(OP_INPUT_WHEEL_SCROLL);
            b.push(line_units);
            b.extend_from_slice(&dx.to_le_bytes());
            b.extend_from_slice(&dy.to_le_bytes());
            b.push(0);
            b
        };
        let key_down = vec![OP_INPUT_HID_KEY, 0x04, 1];

        let mut sched: FrameScheduler<Vec<u8>> = FrameScheduler::new();
        let push_p1 = |s: &mut FrameScheduler<Vec<u8>>, pkt: Vec<u8>| {
            let len = pkt.len();
            s.push_p1_coalescing(len, pkt, |penult, tail, next| {
                if tail.len() == 11
                    && tail[0] == OP_INPUT_POINTER_MOUSE
                    && penult.is_some_and(|p| {
                        p.len() == 11
                            && p[0] == OP_INPUT_POINTER_MOUSE
                            && p[1] == tail[1]
                            && p[2] == tail[2]
                    })
                {
                    return crate::client::try_coalesce_pointer_mouse(tail, next);
                }
                if tail.first().copied() == Some(OP_INPUT_WHEEL_SCROLL) {
                    return crate::client::try_coalesce_wheel_scroll(tail, next);
                }
                false
            });
        };

        // Drag start (100,100) + 4 drag moves + keyboard press + 2 more drag moves + release.
        push_p1(&mut sched, mk_mouse(0, 0, 50, 50));
        push_p1(&mut sched, mk_mouse(0, 1, 100, 100)); // button down!
        push_p1(&mut sched, mk_mouse(0, 1, 110, 100));
        push_p1(&mut sched, mk_mouse(0, 1, 120, 100));
        push_p1(&mut sched, mk_mouse(0, 1, 130, 100));
        push_p1(&mut sched, mk_mouse(0, 1, 140, 100));
        push_p1(&mut sched, key_down.clone());
        push_p1(&mut sched, mk_mouse(0, 1, 150, 100));
        push_p1(&mut sched, mk_mouse(0, 1, 160, 100));
        push_p1(&mut sched, mk_mouse(0, 0, 160, 100)); // button up!
        push_p1(&mut sched, mk_wheel(0, 0.0, -30.0));
        push_p1(&mut sched, mk_wheel(0, 0.0, -45.0));
        push_p1(&mut sched, mk_wheel(0, 0.0, -25.0));

        let mut sent = Vec::new();
        let mut last_state: Option<(u8, u8)> = None;
        while let Some((_, mut pkt)) = sched.pop_next() {
            if pkt.len() == 11 && pkt[0] == OP_INPUT_POINTER_MOUSE {
                let st = (pkt[1], pkt[2]);
                let coalescible = last_state == Some(st);
                last_state = Some(st);
                if coalescible {
                    sched.coalesce_p1_front_into(&mut pkt, |head, next| {
                        crate::client::try_coalesce_pointer_mouse(head, next)
                    });
                }
            } else if pkt.first().copied() == Some(OP_INPUT_WHEEL_SCROLL) {
                sched.coalesce_p1_front_into(&mut pkt, |head, next| {
                    crate::client::try_coalesce_wheel_scroll(head, next)
                });
            }
            sent.push(pkt);
        }

        assert_eq!(sched.queued_bytes(), 0);
        // Exact sequence: hover(50,50), down(100,100), single coalesced drag(140,100),
        // key_down, single coalesced drag(160,100), up(160,100), single coalesced wheel(-100.0).
        assert_eq!(sent.len(), 7, "expected 7 frames, got {}", sent.len());
        assert_eq!(sent[0], mk_mouse(0, 0, 50, 50));
        assert_eq!(sent[1], mk_mouse(0, 1, 100, 100));
        assert_eq!(sent[2], mk_mouse(0, 1, 140, 100));
        assert_eq!(sent[3], key_down);
        assert_eq!(sent[4], mk_mouse(0, 1, 160, 100));
        assert_eq!(sent[5], mk_mouse(0, 0, 160, 100));
        assert_eq!(sent[6], mk_wheel(0, 0.0, -100.0));
    }
}
