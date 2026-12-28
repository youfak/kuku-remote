//! 实时控制和文件传输共享连接时，只在文件生产端让出带宽，不暂停公共写循环。
use super::{ClientPipelineTelemetry, KrpRemoteClient, LatestRemoteFrameStore};
use std::sync::atomic::Ordering;
use std::time::Duration;

impl KrpRemoteClient {
    /// 本连接已接纳的视频载荷（字节），含副屏和图块，不含音频、文件、协议头。
    pub fn pool_video_bytes(&self) -> u64 {
        self.accepted_video_bytes.load(Ordering::Relaxed)
    }

    pub(super) fn note_video_payload(&self, bytes: usize) {
        self.accepted_video_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub(super) async fn interactive_file_chunk_limit(&self, max: usize) -> usize {
        let now = self.session_started_at.elapsed().as_millis() as u64;
        let last = self.last_input_sent_ms.load(Ordering::Relaxed);
        let typing = last > 0 && now.saturating_sub(last) < 800;
        let viewing = self.is_stream_subscribed()
            || self
                .extra_slot_subs
                .lock()
                .is_ok_and(|slots| !slots.is_empty());
        if !typing && !viewing {
            return max;
        }
        let (limit, pause_ms) =
            file_window(max, typing, self.live_rtt_ms(), self.pipeline_telemetry());
        if pause_ms > 0 {
            tokio::time::sleep(Duration::from_millis(pause_ms)).await;
        }
        limit
    }
}

fn file_window(max: usize, typing: bool, rtt: u32, stats: ClientPipelineTelemetry) -> (usize, u64) {
    // 编解码耗时不等于网络拥塞。避免仅因 CPU 忙而给文件传输限速。
    let severe = rtt >= 250 || stats.pacer_ms >= 100.0 || stats.rtx_debt_kb >= 256;
    let busy = rtt >= 140 || stats.pacer_ms >= 45.0 || stats.rtx_debt_kb >= 64;
    match (severe, busy, typing) {
        (true, _, _) => (max.min(16 * 1024), 20),
        (_, true, true) => (max.min(24 * 1024), 12),
        (_, true, false) => (max.min(48 * 1024), 6),
        (_, _, true) if rtt >= 50 => (max.min(64 * 1024), 0),
        _ => (max, 0),
    }
}

impl LatestRemoteFrameStore {
    /// 旧 GOP 只能在收到新关键帧之后跳过。对长时间积压的连续预测帧提前请求
    /// IDR，等待期间保留完整参考链，避免拖慢另一个共用此帧环的查看器。
    pub(crate) fn needs_catch_up_keyframe(&self, after: u32) -> bool {
        if after == 0 {
            return false;
        }
        let Ok(queue) = self.h264_queue.lock() else {
            return false;
        };
        let Some((tail, received)) = queue.back() else {
            return false;
        };
        if tail.seq.saturating_sub(after) < 8 || received.elapsed() > Duration::from_millis(200) {
            return false;
        }
        let Some((first, arrival)) = queue.iter().find(|(frame, _)| frame.seq > after) else {
            return false;
        };
        first.seq == after.wrapping_add(1)
            && received.saturating_duration_since(*arrival) >= Duration::from_millis(450)
            && !queue
                .iter()
                .any(|(frame, _)| frame.keyframe && frame.seq > after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_backlog_preserves_prediction_chain_until_new_idr() {
        use super::super::EncodedH264Frame;
        use std::sync::Arc;
        let store = LatestRemoteFrameStore::default();
        let frame = |seq, keyframe| EncodedH264Frame {
            width: 1280,
            height: 720,
            seq,
            rotation_deg: 0,
            keyframe,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, if keyframe { 0x65 } else { 0x41 }]),
        };
        for seq in 1..=10 {
            store.store_h264(frame(seq, seq == 1));
        }
        assert!(!store.needs_catch_up_keyframe(1));
        store.h264_queue.lock().unwrap()[1].1 -= Duration::from_millis(500);
        assert!(store.needs_catch_up_keyframe(1));
        assert_eq!(store.encode_next_h264_packet(1).1, 2);
        assert!(!store.needs_catch_up_keyframe(9));
        store.store_h264(frame(11, true));
        assert!(!store.needs_catch_up_keyframe(1));
        assert_eq!(store.encode_next_h264_packet(1).1, 11);
    }

    #[test]
    fn interactive_chunk_policy_distinguishes_network_from_decoder() {
        let mut stats = ClientPipelineTelemetry {
            decode_ms: 180.0,
            degraded: true,
            ..Default::default()
        };
        let max = 256 * 1024;
        assert_eq!(file_window(max, false, 10, stats), (max, 0));
        let busy = file_window(max, false, 165, stats);
        let typing = file_window(max, true, 165, stats);
        assert!(typing.0 < busy.0 && typing.1 > busy.1);
        stats.pacer_ms = 120.0;
        assert_eq!(file_window(max, false, 10, stats), (16 * 1024, 20));
        assert_eq!(file_window(512, true, 320, stats).0, 512);
    }
}
