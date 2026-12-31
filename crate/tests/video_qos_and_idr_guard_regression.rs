//! Regression tests for video QoS, IDR fragment guards, FrameScheduler coalescing,
//! non-16:9 native resolution preservation, Windows encoder demotion cooldowns, and
//! zero-panic `clamp(min, max)` boundaries.
//!
//! Covers Signaling Server bugs:
//! - `BUG-D01-12`: Oversized 3.25MB IDR frame (> 2800 UDP fragments) cleanly rejected by fragmenter
//!   so encoder QP tightening engages instead of overflowing UDP framing into TCP thrash.
//! - `BUG-D02-01` & `BUG-CR-10`: `calc_q_values` & `calc_h264_qp_bounds` never panic across NaN,
//!   infinities, negative/huge ratios, and always satisfy `qp_min <= qp_max <= 51`.
//! - `BUG-D02-02`: Non-16:9 / non-mod16 native resolutions (`1366x768`, `1920x1020`, `1920x1200`)
//!   are never distorted by fractional downscaling when within target short-edge cap.
//! - `BUG-D02-04`: User custom bitrate caps in `LocalNetworkProfileOverride` stay isolated & intact.
//! - `BUG-D02-06`: `FrameScheduler` coalesces 100 consecutive drag `PointerMove` + `WheelScroll`
//!   packets while preserving button/keyboard ordering and isolating media from control (`P1` vs `P3`/`P4`).
//! - `BUG-D02-09`: `MAX_UDP_VIDEO_CHUNK <= 960` stays safely under PMTU 1280.
//! - `BUG-D03-10` / `BUG-CR-03` / `BUG-CR-04` / `BUG-CR-05` / `BUG-CR-14`: Windows NVENC / GPU
//!   encoder demotion blacklists failing `(codec, adapter_luid)` for cooldown duration while leaving
//!   healthy adapters/codecs usable, and `AdapterFingerprint` key roundtrips deterministically.

use std::time::{Duration, Instant};

use kuku_proto::VideoFrameCodec;
use kuku_proto::wire::{
    EXT_ID_KEEPALIVE_PING_V1, EXT_ID_KEEPALIVE_PONG_V1, KeepalivePingFrame, KeepalivePongFrame,
    KrpBinaryExtPacket, OP_INPUT_HID_KEY, OP_INPUT_POINTER_MOUSE, OP_INPUT_WHEEL_SCROLL,
    OP_TUNNEL_DATA, OP_VIDEO_FRAME,
};
use kuku_remote::h264_vt::{
    H264SpsCropPatchOutcome, VideoCompressionEffort, WinMftMediaTypeFallbackStage,
    annex_b_has_h264_idr, calc_h264_q_values,
    compute_win_mft_static_refinement_rate_override_for_vendor,
    copy_packed_nv12_padded_into_strided, effective_win_hw_qp_max_for_step,
    extract_sps_pps_from_annex_b, normalize_mf_h264_annex_b_with_clean_point,
    patch_h264_sps_frame_crop_for_visible_dims_detailed, resolve_win_mft_output_fps_candidates,
    resolve_win_mft_quality_vs_speed, rgba_to_nv12_padded_strided_into_slice,
    win_mft_is_legacy_intel_igpu, win_mft_should_deprioritize_legacy_intel_qsv_in_auto,
};
use kuku_remote::p2p::scheduler::{
    FramePriorityClass, FrameScheduler, classify_binary_frame,
};
use kuku_remote::client::{
    can_activate_udp_on_packet_with_takeover, compute_cloned_stream_fps_for_upgrade,
    heartbeat_timeouts_ms, is_macos_host_platform, pre_first_frame_stall_tick_limit,
    should_count_inflight_udp_orphan_pkt, should_demote_udp_on_post_activation_drought_for_link,
    should_ws_pong_write_live_rtt, silent_upgrade_initial_frame_pli_interval_ms,
};
use kuku_remote::server::{
    SessionCursorCaptureAggregator, calc_h264_qp_bounds, calc_q_values,
    compute_codec_scaled_bitrate_bps, compute_host_inband_wan_leg_switch_sync_params,
    compute_low_rtt_direct_clarity_floor_bps, compute_overlay_cold_start_initial_bitrates,
    compute_overlay_slow_start_pacing, compute_perceptual_bitrate_cap_bps,
    compute_sw_enc_caps_for_link_with_samples, downscale_rgba_if_needed,
    probe_link_h264_stream_hub_budget,
};
use kuku_remote::vault::{
    SavedHostBookmark, SavedHostEndpoint, SavedHostEndpointScope,
    prune_legacy_udp_bookmark_endpoints,
};
use kuku_remote::ws::{
    SavedEndpointProbeBackoffTracker, compute_saved_endpoint_probe_backoff,
    probe_krp_endpoint_alive_detailed,
};
use kuku_remote::udp_fast::{
    KrpUdpCipher, LEGACY_MAX_VIDEO_FRAGS_PER_FRAME, MAX_UDP_VIDEO_CHUNK,
    MAX_VIDEO_FRAGS_PER_FRAME, fragment_and_seal_video_frame_with_fec_capped,
};
use kuku_remote::win_enc::{
    AdapterFingerprint, GpuDriverFingerprint, GpuEncoderBreakerState, HostVideoEncoderBackendPref,
    HostVideoEncoderPreference,
    NVENC_BREAKER_FILE, NVENC_INFLIGHT_FILE, NvencInflightGuard, NvencInflightSentinel,
    NvencProbeExitDecision, VENDOR_ID_AMD, VENDOR_ID_INTEL, VENDOR_ID_NVIDIA,
    WIN_NVENC_DEMOTION_COOLDOWN, WinAdapterCandidate, WinNvencDemotions,
    classify_nvenc_probe_exit, is_nvenc_breaker_tripped_in_dir, is_nvenc_session_fatal_error,
    scan_crash_guard_dir_for_gpu_crashes, select_win_nvenc_adapter_order,
    should_apply_live_nvenc_reconfig, trip_nvenc_breaker_in_dir,
};

#[test]
fn bug_d01_12_and_d02_09_udp_chunk_budget_and_oversized_3_25mb_idr_guard() {
    // BUG-D02-09: Single UDP media chunk must stay <= 960B so AEAD + header fits safely inside 1280 PMTU.
    const { assert!(MAX_UDP_VIDEO_CHUNK <= 960); }
    assert_eq!(MAX_VIDEO_FRAGS_PER_FRAME, 2800);
    assert_eq!(LEGACY_MAX_VIDEO_FRAGS_PER_FRAME, 1200);

    let key = [0x42u8; 32];
    let cipher = KrpUdpCipher::new(&key).expect("KrpUdpCipher::new");

    // Normal 120KB keyframe fits comfortably within both legacy and modern fragment caps.
    let normal_idr = vec![0xAAu8; 120 * 1024];
    let frags = fragment_and_seal_video_frame_with_fec_capped(
        &cipher,
        1,
        &normal_idr,
        4,
        MAX_VIDEO_FRAGS_PER_FRAME,
    );
    assert!(frags.is_some(), "normal 120KB IDR must fragment cleanly");

    // BUG-D01-12: 3.25MB oversized IDR (~3550 fragments > 2800 cap) MUST return None cleanly
    // (never wrap u16 or panic) so host encoder QP guard tightens instead of corrupting wire framing.
    let oversized_idr = vec![0xBBu8; 3_407_872];
    assert!(
        fragment_and_seal_video_frame_with_fec_capped(
            &cipher,
            2,
            &oversized_idr,
            4,
            MAX_VIDEO_FRAGS_PER_FRAME,
        )
        .is_none(),
        "BUG-D01-12 regression: 3.25MB IDR exceeding 2800 fragments must be rejected cleanly"
    );

    // Legacy peer cap (1200 fragments) also strictly enforced for 1.5MB IDR.
    let legacy_oversized = vec![0xCCu8; 1_500_000];
    assert!(
        fragment_and_seal_video_frame_with_fec_capped(
            &cipher,
            3,
            &legacy_oversized,
            0,
            LEGACY_MAX_VIDEO_FRAGS_PER_FRAME,
        )
        .is_none()
    );
}

#[test]
fn bug_d02_01_and_cr_10_qp_bounds_never_panic_on_extreme_ratios() {
    let probe_ratios: Vec<f32> = [
        f32::NAN,
        f32::NEG_INFINITY,
        f32::INFINITY,
        -1000.0,
        -1.0,
        -0.0001,
        0.0,
        0.0001,
        0.25,
        0.5,
        1.0,
        1.5,
        2.0,
        2.0001,
        10.0,
        1e20,
    ]
    .into_iter()
    .chain((0..=400).map(|i| (i as f32) * 0.01 - 1.0))
    .collect();

    for r in probe_ratios {
        let (qmin, qmax) = calc_q_values(r);
        assert!(qmin <= qmax && qmax <= 63, "invalid q bounds for r={r}: ({qmin},{qmax})");
        let (qp_min, qp_max) = calc_h264_qp_bounds(r);
        assert!(
            qp_min <= qp_max && qp_max <= 51,
            "BUG-CR-10 regression: invalid h264 qp bounds for r={r}: ({qp_min},{qp_max})"
        );
    }
}

#[test]
fn bug_d02_02_non_16_9_native_resolutions_avoid_fractional_downscale() {
    // 1366x768, 1920x1020, 1920x1200 must remain exact 1:1 when max_short_edge_px is 0 (native)
    // or >= short edge.
    for (w, h, cap) in [
        (1366u32, 768u32, 0u32),
        (1366, 768, 1080),
        (1920, 1020, 0),
        (1920, 1020, 1080),
        (1920, 1200, 0),
        (1920, 1200, 1200),
    ] {
        let buf = vec![0u8; (w * h * 4) as usize];
        let (ow, oh, scaled) = downscale_rgba_if_needed(&buf, w, h, cap);
        assert_eq!(
            (ow, oh),
            (w, h),
            "BUG-D02-02 regression: {w}x{h} (cap={cap}) must keep exact native resolution"
        );
        assert!(scaled.is_none());
    }

    // Degenerate zero dimensions must never panic or divide by zero.
    let (ow, oh, scaled) = downscale_rgba_if_needed(&[], 0, 1080, 720);
    assert_eq!((ow, oh), (0, 1080));
    assert!(scaled.is_none());
}

#[test]
fn bug_d02_06_frame_scheduler_coalesces_100_drag_moves_and_isolates_media_from_input() {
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

    // Media & bulk frames MUST classify strictly lower priority than interactive input.
    let video_frame = vec![OP_VIDEO_FRAME, 0, 0, 0, 1, 2, 3, 4];
    let bulk_frame = vec![OP_TUNNEL_DATA, 1, 0, 0, 0, 9, 9];
    let mouse_pkt = mk_mouse(0, 1, 500, 300);
    let key_pkt = vec![OP_INPUT_HID_KEY, 0x04, 1];
    assert_eq!(classify_binary_frame(&mouse_pkt), FramePriorityClass::P1InteractiveInput);
    assert_eq!(classify_binary_frame(&key_pkt), FramePriorityClass::P1InteractiveInput);
    assert_ne!(classify_binary_frame(&video_frame), FramePriorityClass::P1InteractiveInput);
    assert_eq!(classify_binary_frame(&bulk_frame), FramePriorityClass::P4BulkTransfer);

    let mut sched: FrameScheduler<Vec<u8>> = FrameScheduler::new();

    // Queue 20 large media frames ahead of drag input to simulate lossy fallback congestion.
    for _ in 0..20 {
        sched.push(FramePriorityClass::P3RealtimeMedia, 8192, video_frame.clone());
    }

    let push_p1 = |s: &mut FrameScheduler<Vec<u8>>, pkt: Vec<u8>| {
        let len = pkt.len();
        s.push_p1_coalescing(len, pkt, |penult, tail, next| {
            if tail.len() == 11
                && next.len() == 11
                && tail[0] == OP_INPUT_POINTER_MOUSE
                && next[0] == OP_INPUT_POINTER_MOUSE
                && tail[1] == next[1]
                && tail[2] == next[2]
                && penult.is_some_and(|p| {
                    p.len() == 11
                        && p[0] == OP_INPUT_POINTER_MOUSE
                        && p[1] == tail[1]
                        && p[2] == tail[2]
                })
            {
                // Absolute move: keep latest coordinates
                tail[3..11].copy_from_slice(&next[3..11]);
                return true;
            }
            if tail.len() == 11
                && next.len() == 11
                && tail[0] == OP_INPUT_WHEEL_SCROLL
                && next[0] == OP_INPUT_WHEEL_SCROLL
                && tail[1] == next[1]
            {
                let dx = f32::from_le_bytes(tail[2..6].try_into().unwrap())
                    + f32::from_le_bytes(next[2..6].try_into().unwrap());
                let dy = f32::from_le_bytes(tail[6..10].try_into().unwrap())
                    + f32::from_le_bytes(next[6..10].try_into().unwrap());
                tail[2..6].copy_from_slice(&dx.to_le_bytes());
                tail[6..10].copy_from_slice(&dy.to_le_bytes());
                return true;
            }
            false
        });
    };

    // Button down at (100, 100), then 100 consecutive drag moves to (200, 300), then button up,
    // plus 20 consecutive wheel ticks.
    push_p1(&mut sched, mk_mouse(0, 1, 100, 100));
    for i in 1..=100 {
        push_p1(&mut sched, mk_mouse(0, 1, 100 + i, 100 + i * 2));
    }
    push_p1(&mut sched, mk_mouse(0, 0, 200, 300));
    for _ in 0..20 {
        push_p1(&mut sched, mk_wheel(0, 0.0, -15.0));
    }

    // Drain P1 interactive frames first — they MUST preempt all 20 queued P3 media frames!
    let mut interactive_out = Vec::new();
    while let Some((cls, pkt)) = sched.pop_next() {
        if cls == FramePriorityClass::P1InteractiveInput {
            interactive_out.push(pkt);
        } else {
            // Once we see a media frame, all P1 interactive frames must already have been served.
            break;
        }
    }

    assert!(
        interactive_out.len() <= 5,
        "BUG-D02-06 regression: 100 drag moves + 20 wheels must coalesce to <=5 frames, got {}",
        interactive_out.len()
    );
    assert_eq!(interactive_out[0], mk_mouse(0, 1, 100, 100), "drag start preserved");
    assert!(
        interactive_out.contains(&mk_mouse(0, 1, 200, 300)),
        "latest drag coordinate (200, 300) must be preserved"
    );
    assert!(
        interactive_out.contains(&mk_mouse(0, 0, 200, 300)),
        "button release boundary must never be dropped"
    );
    assert!(
        interactive_out.contains(&mk_wheel(0, 0.0, -300.0)),
        "20 wheel ticks of -15.0 must accumulate accurately to -300.0"
    );
}

#[test]
fn bug_cr_04_05_14_and_d03_10_win_nvenc_demotion_cooldown_and_adapter_fallback() {
    let mut demotions = WinNvencDemotions::default();
    let t0 = Instant::now();
    let luid_rtx = 0x1001u64;
    let luid_igpu = 0x2002u64;
    let av1 = VideoFrameCodec::Av1 as u8;
    let h264 = VideoFrameCodec::H264AnnexB as u8;

    // Simulate AV1 0fps stall / NVENC SEH failure on RTX 4080 -> demote AV1 on that LUID only.
    demotions.record(av1, luid_rtx, t0);
    assert!(demotions.is_demoted(av1, luid_rtx, t0 + Duration::from_secs(5)));
    // H.264 Annex-B fallback on the same GPU remains available (BUG-D03-10).
    assert!(!demotions.is_demoted(h264, luid_rtx, t0 + Duration::from_secs(5)));
    // Other adapter unaffected.
    assert!(!demotions.is_demoted(av1, luid_igpu, t0 + Duration::from_secs(5)));
    // After cooldown window expires, adapter can be probed again.
    assert!(!demotions.is_demoted(av1, luid_rtx, t0 + WIN_NVENC_DEMOTION_COOLDOWN + Duration::from_secs(1)));

    // AdapterFingerprint stable key roundtrip & discrete NVIDIA selection ordering.
    let fp = AdapterFingerprint {
        vendor_id: VENDOR_ID_NVIDIA,
        device_id: 0x2704,
        subsys_id: 0x1234_5678,
        adapter_name: "NVIDIA GeForce RTX 4080".into(),
        ordinal_within_model: 0,
    };
    let key = fp.adapter_key();
    assert_eq!(
        AdapterFingerprint::parse_adapter_key(&key),
        Some((VENDOR_ID_NVIDIA, 0x2704, 0x1234_5678, 0))
    );

    let candidates = vec![
        WinAdapterCandidate {
            luid: luid_igpu,
            fingerprint: AdapterFingerprint {
                vendor_id: VENDOR_ID_INTEL,
                device_id: 0x9A49,
                subsys_id: 0,
                adapter_name: "Intel Iris Xe".into(),
                ordinal_within_model: 0,
            },
            dedicated_vram_mb: 128,
            has_display_output: true,
        },
        WinAdapterCandidate {
            luid: luid_rtx,
            fingerprint: fp.clone(),
            dedicated_vram_mb: 16384,
            has_display_output: true,
        },
        WinAdapterCandidate {
            luid: 0x3003,
            fingerprint: AdapterFingerprint {
                vendor_id: VENDOR_ID_AMD,
                device_id: 0x744C,
                subsys_id: 0,
                adapter_name: "AMD Radeon RX 7900".into(),
                ordinal_within_model: 0,
            },
            dedicated_vram_mb: 20480,
            has_display_output: false,
        },
    ];
    let nv_order = select_win_nvenc_adapter_order(&candidates, &HostVideoEncoderPreference::default());
    assert_eq!(nv_order, vec![1usize], "only NVIDIA adapter index enters NVENC order");
}

#[test]
fn fb_df9c2f06_intel_qsv_quality_vs_speed_and_static_refinement_unlock_maxqp_42() {
    assert!(win_mft_is_legacy_intel_igpu(
        "Intel(R) HD Graphics 4600",
        "Intel® Quick Sync Video H.264 Encoder MFT"
    ));
    assert!(!win_mft_is_legacy_intel_igpu(
        "Intel(R) UHD Graphics 770",
        "Intel® Quick Sync Video H.264 Encoder MFT"
    ));

    // Intel QSV (legacy HD 4600 & modern) must run at balanced QualityVsSpeed >= 45 (never 0/20).
    let qvs_hd4600_hi = resolve_win_mft_quality_vs_speed(
        true,
        true,
        true,
        VideoCompressionEffort::HighCompression,
        false,
        false,
    );
    let qvs_hd4600_abundant = resolve_win_mft_quality_vs_speed(
        true,
        true,
        true,
        VideoCompressionEffort::AbundantNetwork,
        false,
        false,
    );
    let qvs_modern_abundant = resolve_win_mft_quality_vs_speed(
        true,
        true,
        false,
        VideoCompressionEffort::AbundantNetwork,
        false,
        false,
    );
    let qvs_modern_hi = resolve_win_mft_quality_vs_speed(
        true,
        true,
        false,
        VideoCompressionEffort::HighCompression,
        false,
        false,
    );
    // Round 14 (fb_df9c2f06 v0.1.9.057): Haswell HD 4600 cannot sustain TU4 (50) at 1920x1024@60fps
    // without hitting 2.5s UDP stalls + MEError 30s cooldown -> CPU 58fps fallback; cap legacy Intel
    // to 25 (Abundant) / 30 (HighCompression) while modern Gen9+ QSV stays >= 45 / >= 50.
    assert!(
        (25..=30).contains(&qvs_hd4600_hi),
        "expected legacy HD 4600 HighCompression QvS in 25..=30, got {qvs_hd4600_hi}"
    );
    assert!(
        (20..=30).contains(&qvs_hd4600_abundant) && qvs_hd4600_abundant <= qvs_hd4600_hi,
        "expected legacy HD 4600 AbundantNetwork QvS in 20..=30 (<= hi), got {qvs_hd4600_abundant}"
    );
    assert!(
        qvs_modern_hi >= 50,
        "expected >= 50 for modern QSV HighCompression, got {qvs_modern_hi}"
    );
    assert!(
        qvs_modern_abundant >= 45,
        "expected >= 45 for modern QSV AbundantNetwork, got {qvs_modern_abundant}"
    );

    // 1920x1020 @ 4.75 Mbps Intel QSV:
    // - Static refinement must tighten MaxQP <= 24 and lift quality_pct >= 85
    //   WITHOUT pulsing MeanBitRate/MaxBitRate/VBV (avoiding MFXVideoENCODE_Reset).
    // - Moving frames at 4.75 Mbps 1080p must not deadlock at MaxQP=42, while low-BPP 4K @ 4 Mbps
    //   keeps the >= 42 VBV overflow guard intact.
    let (qmin_1020, qmax_1020, qual_1020) = calc_h264_q_values(1920, 1020, 4_750_000);
    let moving_qmax = effective_win_hw_qp_max_for_step(
        24,
        qmax_1020,
        true,
        qmin_1020,
        4_750_000,
        false,
    );
    let static_qmax = effective_win_hw_qp_max_for_step(
        24,
        qmax_1020,
        true,
        qmin_1020,
        4_750_000,
        true,
    );
    assert!(moving_qmax <= 38, "4.75 Mbps 1920x1020 moving frame should not lock at 42, got {moving_qmax}");
    assert!(static_qmax <= 24, "Intel QSV static refinement must drop MaxQP <= 24, got {static_qmax}");

    let (qmin_4k, qmax_4k, _) = calc_h264_q_values(3840, 2160, 4_000_000);
    assert!(
        effective_win_hw_qp_max_for_step(24, qmax_4k, true, qmin_4k, 4_000_000, false) >= 42,
        "low-BPP 4K @ 4 Mbps moving frame must retain >= 42 VBV guard"
    );

    let qsv_static = compute_win_mft_static_refinement_rate_override_for_vendor(
        4_750_000,
        true,
        true,
        true,
        5_462_500,
        593_750,
        qual_1020,
    );
    assert_eq!(qsv_static.mean_bps, 4_750_000);
    assert_eq!(qsv_static.max_bps, 5_462_500);
    assert_eq!(qsv_static.vbv_bytes, 593_750);
    assert!(qsv_static.quality_pct >= 85);
}

#[test]
fn fb_df9c2f06_srgb_fallback_preserves_aperture_and_single_pass_padded_nv12_is_exact() {
    // 1. sRGB -> BT.709 downgrade stage explicitly preserves display aperture attributes;
    //    aperture/stride stripping only occurs on the last-resort stage 3.
    let stages = WinMftMediaTypeFallbackStage::ORDER;
    assert_eq!(stages.len(), 3);
    assert!(!stages[0].downgrades_srgb_to_bt709());
    assert!(stages[0].preserves_display_aperture());
    assert!(stages[1].downgrades_srgb_to_bt709());
    assert!(stages[1].preserves_display_aperture());
    assert!(!stages[1].strips_default_stride());
    assert!(!stages[2].preserves_display_aperture());
    assert!(stages[2].strips_default_stride());

    // 2. Detailed SPS crop outcome reports Unsupported (never silent None) on malformed SPS.
    assert!(matches!(
        patch_h264_sps_frame_crop_for_visible_dims_detailed(
            &[0x67, 0x64, 0x00],
            1920,
            1024,
            1920,
            1020,
        ),
        H264SpsCropPatchOutcome::Unsupported { .. }
    ));

    // 3. Single-pass `rgba_to_nv12_padded_strided_into_slice` produces exact right/bottom
    //    edge-replicated NV12 for `10x6 -> 16x16` and `1920x1020 -> 1920x1024` with zero
    //    `packed_scratch` allocation and zero out-of-bounds access.
    for (vw, vh, cw, ch) in [(10u32, 6u32, 16u32, 16u32), (1920, 1020, 1920, 1024)] {
        let mut rgba = vec![0u8; (vw as usize) * (vh as usize) * 4];
        for y in 0..vh as usize {
            for x in 0..vw as usize {
                let off = (y * (vw as usize) + x) * 4;
                rgba[off] = ((x * 9 + y * 5) & 0xFF) as u8;
                rgba[off + 1] = ((x * 3 + y * 7 + 30) & 0xFF) as u8;
                rgba[off + 2] = ((x * 11 + y * 13 + 60) & 0xFF) as u8;
                rgba[off + 3] = 255;
            }
        }
        let mut out = vec![0xA5u8; (cw as usize) * (ch as usize) * 3 / 2];
        let mut scratch = Vec::new();
        rgba_to_nv12_padded_strided_into_slice(
            &rgba,
            (vw, vh),
            (vw, vh),
            (cw, ch),
            cw as usize,
            &mut out,
            &mut scratch,
        )
        .expect("single-pass padded NV12 must succeed");
        assert!(scratch.is_empty(), "single-pass must not allocate packed_scratch");

        // Compare against explicit packed NV12 + `copy_packed_nv12_padded_into_strided`:
        let mut tight_vis = vec![0u8; (vw as usize) * (vh as usize) * 3 / 2];
        rgba_to_nv12_padded_strided_into_slice(
            &rgba,
            (vw, vh),
            (vw, vh),
            (vw, vh),
            vw as usize,
            &mut tight_vis,
            &mut scratch,
        )
        .unwrap();
        let mut ref_out = vec![0xA5u8; (cw as usize) * (ch as usize) * 3 / 2];
        copy_packed_nv12_padded_into_strided(
            &tight_vis,
            (vw, vh),
            (cw, ch),
            cw as usize,
            &mut ref_out,
        )
        .unwrap();
        assert_eq!(out, ref_out, "single-pass NV12 mismatch for {vw}x{vh} -> {cw}x{ch}");

        // Verify right-edge and bottom-edge replication invariants directly.
        let cwu = cw as usize;
        let chu = ch as usize;
        let vwu = vw as usize;
        let vhu = vh as usize;
        for row in 0..vhu {
            let edge_y = out[row * cwu + vwu - 1];
            for col in vwu..cwu {
                assert_eq!(out[row * cwu + col], edge_y);
            }
        }
        let last_vis_y_row = &out[(vhu - 1) * cwu..vhu * cwu];
        for row in vhu..chu {
            assert_eq!(&out[row * cwu..(row + 1) * cwu], last_vis_y_row);
        }
        let uv_base = chu * cwu;
        let last_vis_uv_row = &out[uv_base + (vhu / 2 - 1) * cwu..uv_base + (vhu / 2) * cwu];
        for uv_row in (vhu / 2)..(chu / 2) {
            assert_eq!(
                &out[uv_base + uv_row * cwu..uv_base + (uv_row + 1) * cwu],
                last_vis_uv_row
            );
        }
    }
}

#[test]
fn fb_df9c2f06_overlay_smooth_slow_start_prevents_60fps_cold_burst() {
    // Cold-start EasyTier / overlay peer starts gently (5.0 Mbps UDP, <= 30fps, <= 4 in-flight
    // frames / <= 384 KiB, 1.25x/500ms ramp gated on >= 4 ACKs) without dropping below 4 Mbps.
    let cold_ov = compute_overlay_slow_start_pacing(true, true, 60, 0, true, false);
    assert_eq!(cold_ov.initial_seed_bps, 5_000_000);
    assert_eq!(cold_ov.initial_fps_cap, Some(30));
    assert_eq!(cold_ov.max_in_flight_frames_cap, Some(4));
    assert_eq!(cold_ov.max_in_flight_bytes_cap, Some(384 * 1024));
    assert!(cold_ov.slow_start_growth_factor <= 1.3);
    assert!(cold_ov.slow_start_probe_interval_ms >= 500);
    assert!(cold_ov.slow_start_min_acks >= 4);
    assert_eq!(cold_ov.ramp_fps_cap, Some(30));

    // Once proven (>= 8 ACKs, exited slow-start, no congestion), overlay unlocks full window & FPS.
    let steady_ov = compute_overlay_slow_start_pacing(true, true, 60, 16, false, false);
    assert_eq!(steady_ov.max_in_flight_frames_cap, None);
    assert_eq!(steady_ov.max_in_flight_bytes_cap, None);
    assert_eq!(steady_ov.ramp_fps_cap, None);

    // Non-overlay direct WAN P2P keeps its existing 7.5 Mbps / 1.85x / 250ms profile untouched.
    let direct_wan = compute_overlay_slow_start_pacing(false, true, 60, 0, true, false);
    assert_eq!(direct_wan.initial_seed_bps, 7_500_000);
    assert_eq!(direct_wan.initial_fps_cap, None);
    assert_eq!(direct_wan.max_in_flight_frames_cap, None);
}

#[test]
fn fb_94ee07d0_udp_only_p2p_demote_gate_and_source_invariants() {
    let server_rs = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/server.rs"),
    )
    .expect("read src/server.rs");

    // 1. `process_inbound_video_ack` MUST take `allow_reliable_udp_demote: bool` directly so no
    //    call site (especially the main `tokio::select!` `udp_inbound_rx.recv()` arm!) can ever
    //    forget the C4.2 gate and trigger the 52x `udp_loss_pli` IDR death spiral.
    let sig_start = server_rs
        .find("fn process_inbound_video_ack(")
        .expect("process_inbound_video_ack definition");
    let sig_end = server_rs[sig_start..]
        .find(") {")
        .expect("process_inbound_video_ack signature end");
    let sig = &server_rs[sig_start..sig_start + sig_end];
    assert!(
        sig.contains("allow_reliable_udp_demote: bool"),
        "fb_94ee07d0 regression: process_inbound_video_ack must accept allow_reliable_udp_demote: bool"
    );

    // 2. Call sites must NOT strip `VIDEO_ACK_FLAG_UDP_LOSS_HINT` before calling
    //    `process_inbound_video_ack`, otherwise VideoQosController::on_ack on `udp://` WAN P2P
    //    goes blind to packet loss and never cuts bitrate or escalates FEC.
    assert!(
        !server_rs.contains("ack.flags &= !(kuku_proto::VIDEO_ACK_FLAG_DEMOTE_UDP\n"),
        "fb_94ee07d0 regression: must not strip VIDEO_ACK_FLAG_UDP_LOSS_HINT before qos.on_ack"
    );

    // 3. `SwitchLeg` (in-band Relay -> DirectP2p migration) must reset per-leg UDP demotion
    //    strikes/windows AND arm `WanP2pDirect` slow-start so migrated WAN P2P neither inherits
    //    relay strikes nor blasts uncapped bitrate.
    assert!(
        server_rs.contains("reset_host_udp_demote_state_on_leg_switch("),
        "fb_94ee07d0 regression: SwitchLeg must call reset_host_udp_demote_state_on_leg_switch"
    );
    let sw_pos = server_rs
        .find("ServerCtrlOutbound::SwitchLeg(Box::new(")
        .expect("SwitchLeg send site");
    let sw_window = &server_rs[sw_pos..(sw_pos + 1800).min(server_rs.len())];
    assert!(
        sw_window.contains("reset_host_udp_demote_state_on_leg_switch(")
            && sw_window.contains("arm_wan_p2p_or_overlay_slow_start("),
        "fb_94ee07d0 regression: SwitchLeg into WanP2pDirect must reset UDP demote state and arm WAN P2P slow-start"
    );
}

#[test]
fn fb_94ee07d0_large_idr_ooo_grace_tlp_and_drought_pli_throttle() {
    // 1. Large 2K/4K IDRs (>= 48 / >= 128 frags) must get extended OOO survival grace & TLP age
    //    so trailing 1-fragment P-frames at 240ms never murder an in-flight WAN IDR.
    assert_eq!(
        kuku_remote::udp_fast::ooo_recovery_grace_for_frame_ms(30, 1),
        220
    );
    assert!(kuku_remote::udp_fast::ooo_recovery_grace_for_frame_ms(30, 64) >= 520);
    assert!(kuku_remote::udp_fast::ooo_recovery_grace_for_frame_ms(30, 180) >= 750);
    assert!(kuku_remote::udp_fast::tlp_max_age_for_frame_ms(30, 180) >= 750);

    // 2. Client `udp://` drought recovery PLI must be exponentially throttled (never every 330ms).
    let mut last_pli_ms = 0u64;
    let mut streak = 0u8;
    let mut emitted = 0u32;
    for tick in 0..30u64 {
        let now_ms = 1_000 + tick * 330; // ~10s of 330ms blackhole ticks
        if kuku_remote::client::should_emit_udp_only_drought_pli(now_ms, last_pli_ms, streak) {
            emitted += 1;
            last_pli_ms = now_ms;
            streak = streak.saturating_add(1);
        }
    }
    assert!(
        (3..=5).contains(&emitted),
        "fb_94ee07d0 regression: 10s of 330ms drought ticks on udp:// must emit 3..=5 throttled PLIs (not 30!), got {emitted}"
    );
}

#[test]
fn bug_cr_04_05_06_persistent_nvenc_crash_breaker_inflight_scan_and_driver_update_recovery() {
    let base = std::env::temp_dir().join(format!(
        "kuku-nvenc-breaker-test-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let crash_dir = base.join("crash_guard");
    std::fs::create_dir_all(&crash_dir).expect("create crash_guard dir");

    let drv_v1 = GpuDriverFingerprint::new("nvEncodeAPI64.dll", 1_234_567, 1_700_000_000);
    let drv_v2 = GpuDriverFingerprint::new("nvEncodeAPI64.dll", 1_299_999, 1_800_000_000);
    let adapter_a = "10de:2704:12345678#0";
    let adapter_b = "10de:1bb3:11d810de#0";

    // 1. Arm / disarm RAII sentinel lifecycle (clean path leaves no file and does not trip).
    {
        let guard =
            NvencInflightGuard::arm_in_dir(&crash_dir, &drv_v1, Some(adapter_a), "first_frame");
        assert!(crash_dir.join(NVENC_INFLIGHT_FILE).exists());
        guard.disarm();
        assert!(!crash_dir.join(NVENC_INFLIGHT_FILE).exists());
    }
    {
        let _drop_guard =
            NvencInflightGuard::arm_in_dir(&crash_dir, &drv_v1, Some(adapter_a), "init");
        assert!(crash_dir.join(NVENC_INFLIGHT_FILE).exists());
    }
    assert!(!crash_dir.join(NVENC_INFLIGHT_FILE).exists());
    assert!(!is_nvenc_breaker_tripped_in_dir(
        &crash_dir,
        &drv_v1,
        Some(adapter_a)
    ));

    // 2. Live-PID inflight sentinel must NOT trip the breaker.
    let live_sentinel = NvencInflightSentinel {
        pid: 42424,
        dll_name: drv_v1.dll_name.clone(),
        file_size_bytes: drv_v1.file_size_bytes,
        mtime_secs: drv_v1.mtime_secs,
        adapter_key: adapter_a.to_owned(),
        stage: "init_and_first_frame".to_owned(),
        armed_at_ms: 1_700_000_100_000,
    };
    std::fs::write(
        crash_dir.join(NVENC_INFLIGHT_FILE),
        serde_json::to_vec(&live_sentinel).unwrap(),
    )
    .unwrap();
    let live_scan = scan_crash_guard_dir_for_gpu_crashes(
        &crash_dir,
        99999,
        |pid| pid == 42424,
        Some(&drv_v1),
    );
    assert!(!live_scan.nvenc_tripped);
    assert!(!live_scan.orphaned_inflight);
    assert!(crash_dir.join(NVENC_INFLIGHT_FILE).exists());

    // 3. Dead-PID orphaned inflight sentinel trips breaker for drv_v1 & removes sentinel.
    let dead_scan =
        scan_crash_guard_dir_for_gpu_crashes(&crash_dir, 99999, |_| false, Some(&drv_v1));
    assert!(dead_scan.nvenc_tripped);
    assert!(dead_scan.orphaned_inflight);
    assert!(!crash_dir.join(NVENC_INFLIGHT_FILE).exists());
    assert!(crash_dir.join(NVENC_BREAKER_FILE).exists());
    assert!(is_nvenc_breaker_tripped_in_dir(
        &crash_dir,
        &drv_v1,
        Some(adapter_a)
    ));
    // Adapter-scoped trip does not block a different adapter unless wildcard "*" is tripped.
    assert!(!is_nvenc_breaker_tripped_in_dir(
        &crash_dir,
        &drv_v1,
        Some(adapter_b)
    ));

    // 4. Driver update (size/mtime changed) auto-invalidates old breaker entry!
    assert!(!is_nvenc_breaker_tripped_in_dir(
        &crash_dir,
        &drv_v2,
        Some(adapter_a)
    ));
    assert!(
        GpuEncoderBreakerState::load_from_dir(&crash_dir)
            .entries
            .is_empty(),
        "driver update must auto-prune stale tripped entries from nvenc_breaker.json"
    );

    // 5. Crash logs in crash_guard/ referencing nvEncodeAPI64.dll (case-insensitive),
    //    amdh264enc64.dll (BUG-CR-05), and IntelControlLib.dll (BUG-CR-06).
    std::fs::write(
        crash_dir.join("pending_nv01.json"),
        serde_json::json!({
            "report_id": "nv01",
            "signal_or_code": "0xC0000005",
            "error_summary": "Access violation at NvEncodeAPI64.DLL+0x2C8FA",
            "occurred_at_ms": 1_700_005_000_000u64
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        crash_dir.join("signal_777.txt"),
        "SEH 0xC0000005 module=amdh264enc64.dll+0x1234",
    )
    .unwrap();
    std::fs::write(
        crash_dir.join("veh_888.txt"),
        "VEH fault inside IntelControlLib.dll+0x9999",
    )
    .unwrap();

    let scan_v1 = scan_crash_guard_dir_for_gpu_crashes(&crash_dir, 99999, |_| false, Some(&drv_v1));
    assert!(scan_v1.nvenc_tripped);
    assert!(scan_v1.amd_mft_detected);
    assert!(scan_v1.intel_qsv_detected);
    // Wildcard driver-wide SEH trip blocks all adapters on drv_v1.
    assert!(is_nvenc_breaker_tripped_in_dir(
        &crash_dir,
        &drv_v1,
        Some(adapter_a)
    ));
    assert!(is_nvenc_breaker_tripped_in_dir(
        &crash_dir,
        &drv_v1,
        Some(adapter_b)
    ));
    assert!(is_nvenc_breaker_tripped_in_dir(&crash_dir, &drv_v1, None));

    // 6. Updating NVIDIA driver to drv_v2 (mtime 1_800_000_000 > pending_nv01 occurred_at 1_700_005_000)
    //    must NOT be re-tripped by the pre-upgrade crash log!
    let scan_v2 = scan_crash_guard_dir_for_gpu_crashes(&crash_dir, 99999, |_| false, Some(&drv_v2));
    assert!(
        !scan_v2.nvenc_tripped,
        "pre-upgrade nvEncodeAPI64.dll crash record must not re-trip updated driver drv_v2"
    );
    assert!(!is_nvenc_breaker_tripped_in_dir(&crash_dir, &drv_v2, None));

    // 7. Direct trip via probe crash persists exit_code 0xC0000005.
    trip_nvenc_breaker_in_dir(
        &crash_dir,
        &drv_v2,
        None,
        Some(0xC000_0005),
        "probe access violation",
    );
    assert!(is_nvenc_breaker_tripped_in_dir(&crash_dir, &drv_v2, None));
    let persisted = GpuEncoderBreakerState::load_from_dir(&crash_dir);
    assert_eq!(persisted.entries.len(), 1);
    assert_eq!(persisted.entries[0].exit_code, Some(0xC000_0005));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn bug_cr_04_probe_exit_classifier_frame0_reconfig_guard_and_zc_fatal_detection() {
    // 1. Out-of-process --probe-nvenc exit classification.
    let ok_json = r#"{"ok":true,"h264":true,"hevc":true,"av1":false}"#;
    assert_eq!(
        classify_nvenc_probe_exit(Some(0), ok_json, false),
        NvencProbeExitDecision::Supported(vec![
            VideoFrameCodec::HevcAnnexB,
            VideoFrameCodec::H264AnnexB
        ])
    );

    let unavail_json = r#"{"ok":false,"h264":false,"hevc":false,"av1":false,"error":"dll_unavailable"}"#;
    assert!(matches!(
        classify_nvenc_probe_exit(Some(0), unavail_json, false),
        NvencProbeExitDecision::CleanUnavailable(_)
    ));

    // 0xC0000005 (STATUS_ACCESS_VIOLATION as i32 = -1073741819) MUST trip the crash breaker!
    let av_code = 0xC000_0005u32 as i32;
    assert!(matches!(
        classify_nvenc_probe_exit(Some(av_code), "", false),
        NvencProbeExitDecision::CrashTrip {
            exit_code: Some(0xC000_0005),
            ..
        }
    ));
    // Even under a test harness binary, an NTSTATUS SEH crash (>= 0x80000000) still classifies as CrashTrip.
    assert!(matches!(
        classify_nvenc_probe_exit(Some(av_code), "", true),
        NvencProbeExitDecision::CrashTrip {
            exit_code: Some(0xC000_0005),
            ..
        }
    ));
    // Test harness binary exiting 1/2 because it doesn't recognize --probe-nvenc must NOT trip.
    assert_eq!(
        classify_nvenc_probe_exit(Some(2), "error: Unrecognized option: 'probe-nvenc'", true),
        NvencProbeExitDecision::IgnoreTestHarness
    );
    assert!(matches!(
        classify_nvenc_probe_exit(None, "", false),
        NvencProbeExitDecision::CrashTrip {
            exit_code: None,
            ..
        }
    ));

    // 2. Frame-0 premature nvEncReconfigureEncoder suppression & poisoned-encoder guard.
    assert!(!should_apply_live_nvenc_reconfig(false, true, 5, false));
    assert!(
        !should_apply_live_nvenc_reconfig(true, false, 0, false),
        "BUG-CR-04 regression: must never call nvEncReconfigureEncoder on Frame 0"
    );
    assert!(
        !should_apply_live_nvenc_reconfig(true, true, 0, false),
        "BUG-CR-04 regression: must never call nvEncReconfigureEncoder when frame_idx == 0"
    );
    assert!(
        !should_apply_live_nvenc_reconfig(true, false, 1, false),
        "BUG-CR-04 regression: must not reconfigure before first frame is emitted"
    );
    assert!(
        !should_apply_live_nvenc_reconfig(true, true, 5, true),
        "BUG-CR-04 regression: must never reconfigure a poisoned NVENC encoder"
    );
    assert!(should_apply_live_nvenc_reconfig(true, true, 1, false));

    // 3. Zero-copy error classification: CSC-only errors stay non-fatal, NVENC/TDR errors recover.
    assert!(!is_nvenc_session_fatal_error(
        "src_tex belongs to a different ID3D11Device"
    ));
    assert!(!is_nvenc_session_fatal_error(
        "VideoProcessorBlt(BGRA->NV12) failed: E_FAIL"
    ));
    assert!(is_nvenc_session_fatal_error(
        "D3D11 device removed (TDR) on adapter \"NVIDIA GeForce RTX 4080\""
    ));
    assert!(is_nvenc_session_fatal_error(
        "NVENC encoder session is poisoned or has no active slots"
    ));
    assert!(is_nvenc_session_fatal_error(
        "nvEncEncodePicture(DIRECTX H264AnnexB) failed: NV_ENC_ERR_GENERIC (20)"
    ));
}

#[test]
fn fb_eb94befc_rc2a_silent_upgrade_pli_interval_and_wan_fps_cap() {
    // LAN / low-RTT must never drop below 650ms (no 300ms PLI storm).
    assert_eq!(silent_upgrade_initial_frame_pli_interval_ms(0, false), 650);
    assert_eq!(silent_upgrade_initial_frame_pli_interval_ms(12, false), 650);
    assert_eq!(silent_upgrade_initial_frame_pli_interval_ms(24, false), 650);
    // High-RTT LAN or any WAN scales 8*RTT clamped to 850..1400ms.
    assert_eq!(silent_upgrade_initial_frame_pli_interval_ms(25, false), 850);
    assert_eq!(silent_upgrade_initial_frame_pli_interval_ms(0, true), 850);
    assert_eq!(silent_upgrade_initial_frame_pli_interval_ms(60, true), 850);
    assert_eq!(silent_upgrade_initial_frame_pli_interval_ms(120, true), 960);
    assert_eq!(silent_upgrade_initial_frame_pli_interval_ms(150, true), 1_200);
    assert_eq!(silent_upgrade_initial_frame_pli_interval_ms(250, true), 1_400);

    for rtt in [0u32, 5, 20, 45, 90, 140, 300] {
        for is_wan in [false, true] {
            let interval = silent_upgrade_initial_frame_pli_interval_ms(rtt, is_wan);
            assert!(
                interval >= 650,
                "fb_eb94befc regression: PLI interval {interval}ms < 650ms for rtt={rtt} is_wan={is_wan}"
            );
        }
    }

    // Cloned stream FPS on silent upgrade off official relay:
    // - LAN lifts freely to >= 144fps when allowed;
    // - WAN stays gently capped <= 60fps before Frame-0 completes!
    assert_eq!(compute_cloned_stream_fps_for_upgrade(60, true, true, true), 144);
    assert_eq!(compute_cloned_stream_fps_for_upgrade(60, true, false, true), 60);
    assert_eq!(compute_cloned_stream_fps_for_upgrade(60, true, true, false), 60);
    assert_eq!(compute_cloned_stream_fps_for_upgrade(120, true, true, false), 60);
    assert_eq!(compute_cloned_stream_fps_for_upgrade(30, true, true, false), 30);
    assert_eq!(compute_cloned_stream_fps_for_upgrade(120, false, true, false), 120);
}

#[test]
fn fb_eb94befc_rc2b_host_inband_wan_leg_switch_arms_slow_start_before_frame0_idr() {
    // Switching onto a WAN P2P UDP leg without data-saver arms slow-start and caps initial
    // bitrate/FPS so Frame 0 does not blast uncapped 2K bitrate before QoS converges.
    let (armed_udp, paced_fps_udp, bps_udp) =
        compute_host_inband_wan_leg_switch_sync_params(144, true, false, false, true);
    assert!(armed_udp, "WAN P2P leg switch must arm slow-start");
    assert!(
        paced_fps_udp <= 60,
        "WAN P2P slow-start must pace initial FPS <= 60, got {paced_fps_udp}"
    );
    assert!(
        bps_udp <= 8_000_000,
        "WAN P2P slow-start must cap initial bitrate <= 8 Mbps, got {bps_udp}"
    );

    // Data-saver mode stays active and does not trigger non-saver slow-start override.
    let (armed_saver, _fps_saver, bps_saver) =
        compute_host_inband_wan_leg_switch_sync_params(144, true, true, false, true);
    assert!(!armed_saver);
    assert!(bps_saver > 0);

    // Source invariant: SwitchLeg MUST call sync_qos_to_stream_hub_and_backend AFTER
    // arm_wan_p2p_or_overlay_slow_start and BEFORE qos.force_keyframe = true.
    let server_rs = include_str!("../src/server.rs");
    let sw_pos = server_rs
        .find("ServerCtrlOutbound::SwitchLeg(Box::new(")
        .expect("SwitchLeg send site");
    let sw_window = &server_rs[sw_pos..(sw_pos + 3200).min(server_rs.len())];
    let arm_pos = sw_window
        .find("arm_wan_p2p_or_overlay_slow_start(")
        .expect("arm_wan_p2p_or_overlay_slow_start in SwitchLeg");
    let sync_pos = sw_window
        .find("sync_qos_to_stream_hub_and_backend(")
        .expect("sync_qos_to_stream_hub_and_backend in SwitchLeg");
    let kf_pos = sw_window
        .find("qos.force_keyframe = true;")
        .expect("qos.force_keyframe = true in SwitchLeg");
    assert!(
        arm_pos < sync_pos && sync_pos < kf_pos,
        "fb_eb94befc regression: SwitchLeg must sync QoS to StreamHub AFTER arming slow-start and BEFORE force_keyframe"
    );
}

#[test]
fn fb_eb94befc_rc3_background_probe_backoff_progression_and_reset_and_vault_prune() {
    assert_eq!(compute_saved_endpoint_probe_backoff(0), Duration::ZERO);
    assert_eq!(compute_saved_endpoint_probe_backoff(1), Duration::from_secs(30));
    assert_eq!(compute_saved_endpoint_probe_backoff(2), Duration::from_secs(120));
    assert_eq!(compute_saved_endpoint_probe_backoff(3), Duration::from_secs(300));
    assert_eq!(compute_saved_endpoint_probe_backoff(4), Duration::from_secs(900));
    assert_eq!(compute_saved_endpoint_probe_backoff(10), Duration::from_secs(900));

    let mut tracker = SavedEndpointProbeBackoffTracker::new();
    let t0 = Instant::now();
    let ep = "203.0.113.42:44968";
    assert!(tracker.should_probe(1, "host_mac", ep, t0));

    // Failure 1 -> 30s cooldown
    assert_eq!(
        tracker.record_failure(1, "host_mac", ep, t0),
        Duration::from_secs(30)
    );
    assert!(!tracker.should_probe(1, "host_mac", ep, t0 + Duration::from_secs(29)));
    assert!(tracker.should_probe(1, "host_mac", ep, t0 + Duration::from_secs(30)));

    // Failure 2 -> 120s cooldown
    let t1 = t0 + Duration::from_secs(30);
    assert_eq!(
        tracker.record_failure(1, "host_mac", ep, t1),
        Duration::from_secs(120)
    );
    assert!(!tracker.should_probe(1, "host_mac", ep, t1 + Duration::from_secs(119)));
    assert!(tracker.should_probe(1, "host_mac", ep, t1 + Duration::from_secs(120)));

    // Failure 3 -> 300s, Failure 4 -> 900s
    let t2 = t1 + Duration::from_secs(120);
    assert_eq!(
        tracker.record_failure(1, "host_mac", ep, t2),
        Duration::from_secs(300)
    );
    let t3 = t2 + Duration::from_secs(300);
    assert_eq!(
        tracker.record_failure(1, "host_mac", ep, t3),
        Duration::from_secs(900)
    );
    assert!(!tracker.should_probe(1, "host_mac", ep, t3 + Duration::from_secs(899)));

    // Manual connect / bookmark update resets backoff for that host immediately.
    tracker.clear_host("host_mac");
    assert!(tracker.should_probe(1, "host_mac", ep, t3 + Duration::from_secs(1)));

    // Network epoch change automatically clears all backoff entries.
    tracker.record_failure(1, "host_mac", ep, t3);
    assert!(!tracker.should_probe(1, "host_mac", ep, t3 + Duration::from_secs(5)));
    assert!(tracker.should_probe(2, "host_mac", ep, t3 + Duration::from_secs(5)));

    // Success clears backoff for that endpoint immediately.
    tracker.record_failure(2, "host_mac", ep, t3);
    assert!(!tracker.should_probe(2, "host_mac", ep, t3 + Duration::from_secs(5)));
    tracker.record_success(2, "host_mac", ep);
    assert!(tracker.should_probe(2, "host_mac", ep, t3 + Duration::from_secs(5)));

    // Vault legacy UDP pruning: strips S06-violating udp:// public/ephemeral entries while
    // preserving user-configured bare TCP port-forwards & standard LAN endpoints.
    let mut bm = SavedHostBookmark {
        host_id: "host_mac".into(),
        host_name: "Mac Studio".into(),
        addr: "udp://203.0.113.42:59664".into(),
        endpoints: vec![
            SavedHostEndpoint {
                addr: "udp://203.0.113.42:59664".into(),
                scope: SavedHostEndpointScope::Custom,
                last_ok_ms: 0,
            },
            SavedHostEndpoint {
                addr: "udp://192.168.1.10:59664".into(),
                scope: SavedHostEndpointScope::LocalLan,
                last_ok_ms: 0,
            },
            SavedHostEndpoint {
                addr: "203.0.113.42:44968".into(),
                scope: SavedHostEndpointScope::Custom,
                last_ok_ms: 100,
            },
            SavedHostEndpoint {
                addr: "192.168.1.10:17582".into(),
                scope: SavedHostEndpointScope::LocalLan,
                last_ok_ms: 200,
            },
        ],
        ..Default::default()
    };
    assert!(prune_legacy_udp_bookmark_endpoints(&mut bm));
    assert_eq!(bm.addr, "203.0.113.42:44968");
    let kept: Vec<&str> = bm.endpoints.iter().map(|e| e.addr.as_str()).collect();
    assert_eq!(kept, vec!["203.0.113.42:44968", "192.168.1.10:17582"]);
    // Idempotent on second call.
    assert!(!prune_legacy_udp_bookmark_endpoints(&mut bm));
}

#[test]
fn fb_eb94befc_rc4_macos_cold_start_pre_first_frame_stall_tick_limit() {
    assert!(is_macos_host_platform("macos"));
    assert!(is_macos_host_platform("macOS 15.4"));
    assert!(is_macos_host_platform("darwin-arm64"));
    assert!(!is_macos_host_platform("windows"));
    assert!(!is_macos_host_platform("linux"));
    assert!(!is_macos_host_platform("android"));

    // Cold direct-P2P macOS host gets 18 ticks (~5.94s) to allow CGVirtualDisplay +
    // ScreenCaptureKit + 4K HEVC Frame 0 startup without false UDP blackhole demotion.
    assert_eq!(pre_first_frame_stall_tick_limit(false, 0, 0, 0, true), 18);
    // Non-macOS cold direct-P2P stays snappy at 10 ticks (~3.3s).
    assert_eq!(pre_first_frame_stall_tick_limit(false, 0, 0, 0, false), 10);
    // Relay stays at 9 ticks (~2.97s).
    assert_eq!(pre_first_frame_stall_tick_limit(true, 0, 0, 0, true), 9);
    assert_eq!(pre_first_frame_stall_tick_limit(true, 0, 0, 0, false), 9);
    // Warm / retry rounds or once any UDP fragment / TCP frame arrived stay snappy at 5 ticks.
    assert_eq!(pre_first_frame_stall_tick_limit(false, 1, 0, 0, true), 5);
    assert_eq!(pre_first_frame_stall_tick_limit(false, 0, 120, 0, true), 5);
    assert_eq!(pre_first_frame_stall_tick_limit(false, 0, 0, 1, true), 5);
}

#[test]
fn issue_132_e2ee_keepalive_ping_pong_and_relay_heartbeat_timeouts() {
    // 1. E2EE KeepalivePingFrame / KeepalivePongFrame roundtrip via OP_EXT_ENVELOPE with
    //    `must_understand == false` so older hosts (`<= 0.1.9.057`) safely ignore it.
    let ping = KeepalivePingFrame {
        sent_mono_ms: 42_123_456,
    };
    let ping_wire = ping.encode_ext_packet();
    let ping_ext = KrpBinaryExtPacket::decode(&ping_wire).expect("decode ping ext");
    assert_eq!(ping_ext.ext_id, EXT_ID_KEEPALIVE_PING_V1);
    assert!(!ping_ext.must_understand());
    assert_eq!(
        KeepalivePingFrame::decode_payload(&ping_ext.payload).expect("decode ping"),
        ping
    );

    let pong = KeepalivePongFrame {
        sent_mono_ms: ping.sent_mono_ms,
    };
    let pong_wire = pong.encode_ext_packet();
    let pong_ext = KrpBinaryExtPacket::decode(&pong_wire).expect("decode pong ext");
    assert_eq!(pong_ext.ext_id, EXT_ID_KEEPALIVE_PONG_V1);
    assert!(!pong_ext.must_understand());
    assert_eq!(
        KeepalivePongFrame::decode_payload(&pong_ext.payload).expect("decode pong"),
        pong
    );

    // 2. Cross-border TCP relay heartbeat timeouts are relaxed to >= (18s, 22s) while Direct P2P
    //    keeps snappy (9.5s, 12s).
    assert_eq!(heartbeat_timeouts_ms(false), (9_500, 12_000));
    let (relay_idle_ms, relay_active_ms) = heartbeat_timeouts_ms(true);
    assert!(
        relay_idle_ms >= 18_000 && relay_active_ms >= 22_000,
        "relay heartbeat timeouts must be >= (18_000, 22_000), got ({relay_idle_ms}, {relay_active_ms})"
    );

    // 3. E2EE relay RTT takes strict precedence over local single-hop WsFrame::Pong once active,
    //    while falling back seamlessly to WsFrame::Pong for older hosts (`e2e_relay_rtt_active == false`)
    //    and Direct P2P (`via_relay == false`).
    assert!(!should_ws_pong_write_live_rtt(true, true, true));
    assert!(should_ws_pong_write_live_rtt(true, true, false));
    assert!(should_ws_pong_write_live_rtt(true, false, true));
    assert!(should_ws_pong_write_live_rtt(true, false, false));
    assert!(!should_ws_pong_write_live_rtt(false, true, false));
}

#[test]
fn fb_7b04c0e6_probe_ack_never_reactivates_after_tcp_takeover_and_clean_lan_static_no_drought() {
    // 1. After reliable TCP video takes over (`last_tcp_takeover_ms >= last_v_ms`), a bare
    //    `UDP_PKT_PROBE_ACK` (`is_udp_video_pkt == false`) must NEVER re-activate `udp_active`
    //    even after 20s of static desktop idle (when `is_reliable_stream_video_active == false`).
    assert!(!can_activate_udp_on_packet_with_takeover(
        false,
        25_000,
        0,
        500,
        1_000,
        4_050,
        4_050,
        1,
    ));
    assert!(!can_activate_udp_on_packet_with_takeover(
        false,
        25_000,
        0,
        500,
        1_000,
        4_050,
        0,
        1,
    ));
    // A real complete UDP video frame (`is_udp_video_pkt == true`) DOES re-activate UDP once
    // cooldown has cleared.
    assert!(can_activate_udp_on_packet_with_takeover(
        true,
        25_000,
        0,
        500,
        1_000,
        4_050,
        4_050,
        1,
    ));

    // 2. On a clean zero-loss direct LAN (`!via_relay`, `first_orphan_frag_ms == 0`,
    //    `last_frag_ms <= last_v_ms`, `udp_loss_events == 0`), tapping a static desktop area
    //    (`last_input_ms > last_v_ms`, `last_keyframe_req_ms == 0`) must NOT trigger false
    //    `active_silence` UDP->TCP demotion!
    assert!(!should_demote_udp_on_post_activation_drought_for_link(
        6_000,
        500,
        500,
        1_000,
        1_000,
        0,
        3_500, // user tapped static desktop
        0,     // no keyframe/PLI requested
        3_500,
        0,
        0,
        false, // direct LAN
        0,     // zero UDP loss
    ));
    // Explicit unanswered keyframe/PLI request on direct LAN DOES demote after >= 1.5s.
    assert!(should_demote_udp_on_post_activation_drought_for_link(
        6_000,
        500,
        500,
        1_000,
        1_000,
        0,
        3_500,
        3_500, // explicit PLI went unanswered for 2.5s
        3_500,
        0,
        0,
        false,
        0,
    ));
    // Sustained orphan fragment drought on direct LAN still demotes immediately.
    assert!(should_demote_udp_on_post_activation_drought_for_link(
        3_500,
        500,
        500,
        1_000,
        2_500,
        1_500,
        0,
        0,
        0,
        0,
        0,
        false,
        0,
    ));

    // 3. Normal initial fragments of a new frame after >= 500ms of desktop idle must NOT inflate
    //    `udp_orphan_pkts_count`; only genuine loss/NACK/multi-inflight or >= 500ms stalled
    //    fragments increment it.
    assert!(!should_count_inflight_udp_orphan_pkt(
        false, false, 1, 10_005, 10_000, 1_000,
    ));
    assert!(should_count_inflight_udp_orphan_pkt(
        true, false, 1, 10_005, 10_000, 1_000,
    ));
    assert!(should_count_inflight_udp_orphan_pkt(
        false, true, 1, 10_005, 10_000, 1_000,
    ));
    assert!(should_count_inflight_udp_orphan_pkt(
        false, false, 2, 10_005, 10_000, 1_000,
    ));
    assert!(should_count_inflight_udp_orphan_pkt(
        false, false, 1, 10_500, 10_000, 1_000,
    ));
}

#[test]
fn fb_df9c2f06_mid_session_sw_fallback_caps_fps_30_and_h264_only_host_unscales_hevc_budget() {
    // 1. Mid-session HW->SW fallback (`ewma_sw_encode_ms == 0.0` or `< 10` measured frames)
    //    must clamp initial `sw_fps_cap <= 30` even when `raw_target_bps < 8 Mbps` (e.g.
    //    EasyTier / WAN overlay or explicit override), never letting Frame 0 attempt 58-60fps.
    let (fps_cold_overlay, _) = compute_sw_enc_caps_for_link_with_samples(
        false, true, 1080, 0.0, 0, false, false, 4_500_000,
    );
    assert!(
        fps_cold_overlay <= 30,
        "mid-session SW fallback on 4.5 Mbps overlay must start <= 30fps, got {fps_cold_overlay}"
    );
    let (fps_cold_explicit, _) = compute_sw_enc_caps_for_link_with_samples(
        true, false, 1080, 0.0, 0, false, false, 4_500_000,
    );
    assert!(
        fps_cold_explicit <= 30,
        "mid-session SW fallback with explicit override must also start <= 30fps before 10 samples, got {fps_cold_explicit}"
    );

    // 2. Cold-start EasyTier overlay (`1920x1020`, `is_overlay_peer = true`, before first ACK)
    //    must keep H.264 >= 4.0 Mbps (strictly above the <= 3 Mbps ultra-narrowband VBV clamp).
    let (ov_h264_bps, ov_hevc_bps) = compute_overlay_cold_start_initial_bitrates(1920, 1020, false);
    assert!(
        ov_h264_bps >= 4_000_000,
        "overlay cold-start 1920x1020 H.264 must stay >= 4.0 Mbps, got {ov_h264_bps}"
    );
    // And when controller accepts HEVC (so `VideoQosController` passes an HEVC-scaled budget
    // into `SharedStreamHub`) while the Host GPU only encodes H.264 (e.g. legacy Intel QSV),
    // `compute_codec_scaled_bitrate_bps(..., H264AnnexB, ..., already_hevc_scaled = true)` must
    // un-scale back above 3.0 Mbps instead of leaving Intel QSV at 2.15–2.25 Mbps!
    let qsv_h264_bps = compute_codec_scaled_bitrate_bps(
        ov_hevc_bps,
        VideoFrameCodec::H264AnnexB,
        1920 * 1020,
        60,
        false,
        false,
        true,
    );
    assert!(
        qsv_h264_bps >= 4_000_000,
        "H.264-only Intel QSV host must un-scale HEVC budget ({ov_hevc_bps}) back to >= 4.0 Mbps H.264, got {qsv_h264_bps}"
    );
}

#[test]
fn issue_131_multi_session_cursor_capture_or_aggregation() {
    let agg = SessionCursorCaptureAggregator::default();
    assert!(!agg.is_enabled());

    // Viewer A (View-Only mode) enables cursor capture.
    assert!(agg.set_session("viewer-a", true));
    assert!(agg.is_enabled());

    // Viewer B (Normal absolute control mode) sends capture_cursor=false -> Viewer A keeps cursor!
    assert!(agg.set_session("viewer-b", false));
    assert!(agg.is_enabled());

    // Viewer B disconnects -> Viewer A STILL keeps cursor!
    let (removed_b, still_on_after_b) = agg.remove_session("viewer-b");
    assert!(!removed_b);
    assert!(still_on_after_b);
    assert!(agg.is_enabled());

    // Viewer A disconnects -> cursor capture turns off cleanly!
    let (removed_a, still_on_after_a) = agg.remove_session("viewer-a");
    assert!(removed_a);
    assert!(!still_on_after_a);
    assert!(!agg.is_enabled());
}

#[test]
fn fb_7b04c0e6_strict_h264_idr_truth_and_nvenc_level_pin_reconfig_invariants() {
    // 1. Strict `NAL 5` IDR scanner (`annex_b_has_h264_idr`):
    assert!(!annex_b_has_h264_idr(&[]));
    assert!(!annex_b_has_h264_idr(&[0, 0, 1]));
    assert!(!annex_b_has_h264_idr(&[0, 0, 0, 1]));
    assert!(!annex_b_has_h264_idr(&[0, 0, 0, 1, 0x41, 0x9a, 0x22]));
    assert!(!annex_b_has_h264_idr(&[
        0, 0, 0, 1, 0x67, 0x64, 0x00, 0x2a, // SPS
        0, 0, 0, 1, 0x68, 0xee, 0x3c, 0xb0, // PPS
        0, 0, 0, 1, 0x41, 0x9a, 0x22, // non-IDR I/P slice (NAL 1)
    ]));
    assert!(annex_b_has_h264_idr(&[0, 0, 1, 0x65, 0x88]));
    assert!(annex_b_has_h264_idr(&[0, 0, 0, 1, 0x25, 0x88]));
    assert!(annex_b_has_h264_idr(&[
        0, 0, 0, 1, 0x09, 0xf0, // AUD
        0, 0, 1, 0x67, 0x64, 0x00, 0x2a, // SPS
        0, 0, 1, 0x68, 0xee, 0x3c, 0xb0, // PPS
        0, 0, 0, 1, 0x65, 0x88, 0x80, // IDR (NAL 5)
    ]));

    // 2. Non-IDR `NAL 1` recovery I-frame (even with `CleanPoint = 1` or inline SPS/PPS) MUST
    //    NEVER be labeled `is_keyframe = true`, while genuine `NAL 5` IDR IS labeled
    //    `is_keyframe = true` with cached SPS/PPS prepended automatically.
    let mut sps = Vec::new();
    let mut pps = Vec::new();
    let seq_hdr = [
        0, 0, 0, 1, 0x67, 0x64, 0x00, 0x2a, // SPS (level_idc = 0x2a / L4.2)
        0, 0, 0, 1, 0x68, 0xee, 0x3c, 0xb0, // PPS
    ];
    extract_sps_pps_from_annex_b(&seq_hdr, &mut sps, &mut pps);
    assert_eq!(sps, vec![0x67, 0x64, 0x00, 0x2a]);
    assert_eq!(pps, vec![0x68, 0xee, 0x3c, 0xb0]);

    let non_idr_clean_pt = [0, 0, 0, 1, 0x41, 0x9a, 0x55];
    let (cp_out, cp_is_kf) =
        normalize_mf_h264_annex_b_with_clean_point(&non_idr_clean_pt, &mut sps, &mut pps, true)
            .expect("NAL 1 access unit");
    assert!(
        !cp_is_kf,
        "fb_7b04c0e6 regression: non-IDR NAL 1 with CleanPoint=1 must NEVER set is_keyframe=true"
    );
    assert!(!annex_b_has_h264_idr(&cp_out));
    assert!(
        cp_out.starts_with(&[0, 0, 0, 1, 0x67, 0x64, 0x00, 0x2a, 0, 0, 0, 1, 0x68]),
        "recovery slice retains cached SPS/PPS prefix"
    );

    let non_idr_with_sps = [
        0, 0, 0, 1, 0x67, 0x64, 0x00, 0x2a,
        0, 0, 0, 1, 0x68, 0xee, 0x3c, 0xb0,
        0, 0, 0, 1, 0x41, 0x9a, 0x55,
    ];
    let (_, non_idr_sps_kf) =
        normalize_mf_h264_annex_b_with_clean_point(&non_idr_with_sps, &mut sps, &mut pps, false)
            .expect("SPS+PPS+NAL1 access unit");
    assert!(!non_idr_sps_kf);

    let bare_idr = [0, 0, 0, 1, 0x65, 0x88, 0x80];
    let (idr_out, idr_is_kf) =
        normalize_mf_h264_annex_b_with_clean_point(&bare_idr, &mut sps, &mut pps, false)
            .expect("bare IDR access unit");
    assert!(idr_is_kf, "genuine NAL 5 IDR must be marked is_keyframe=true");
    assert!(annex_b_has_h264_idr(&idr_out));
    assert!(
        idr_out.starts_with(&[0, 0, 0, 1, 0x67, 0x64, 0x00, 0x2a, 0, 0, 0, 1, 0x68]),
        "bare IDR must prepend cached SPS+PPS"
    );

    // 3. Source invariants on `nvenc_abi.rs` and `win_enc/nvenc_d3d11.rs` (also unit-tested
    //    directly in `nvenc_abi::tests::fb_7b04c0e6_nvenc_pinned_h264_level_and_reconfig_force_idr_flags`):
    let nvenc_abi_rs = include_str!("../src/nvenc_abi.rs");
    assert!(
        nvenc_abi_rs.contains("pub fn nvenc_pinned_h264_level(")
            && nvenc_abi_rs.contains("self.words[1] = level;"),
        "fb_7b04c0e6 regression: nvenc_abi.rs must pin NV_ENC_CONFIG_H264.level (words[1])"
    );
    let nvenc_d3d11_rs = include_str!("../src/win_enc/nvenc_d3d11.rs");
    assert!(
        nvenc_d3d11_rs.contains("pending_fps_reconfig")
            && nvenc_d3d11_rs.contains("nvenc_reconfig_flags(force_reset_with_idr, fps_changed)")
            && nvenc_d3d11_rs.contains("reconfig_forced_idr")
            && nvenc_d3d11_rs.contains("annex_b_has_h264_idr("),
        "fb_7b04c0e6 regression: nvenc_d3d11.rs must force IDR on FPS reconfigure and enforce strict NAL 5 H.264 IDR truth"
    );
}

#[test]
fn fb_df9c2f06_r17_direct_lan_and_low_rtt_h264_clarity_budget_guards() {
    // 1. Direct LAN unprobed cold-start (`srtt_ms = 0.0`, UDP & initial TCP leg before pinhole),
    //    Wi-Fi Direct LAN (`srtt_ms = 8.0`), and clean TCP Direct LAN (`tcp_video_active = true`,
    //    `srtt_ms = 6.0`) MUST be abundant for StreamHub and MUST NOT clamp `1920x1020@60fps`
    //    H.264-only hosts down to `4,887,500 bps`!
    for (label, srtt_ms, tcp_active, accept_hevc) in [
        ("unprobed LAN UDP (H264)", 0.0, false, false),
        ("unprobed LAN UDP (HEVC ctrl -> H264 host)", 0.0, false, true),
        ("unprobed LAN TCP cold-start (H264)", 0.0, true, false),
        ("unprobed LAN TCP cold-start (HEVC ctrl -> H264 host)", 0.0, true, true),
        ("Wi-Fi LAN 8ms UDP (H264)", 8.0, false, false),
        ("Wi-Fi LAN 8ms UDP (HEVC ctrl -> H264 host)", 8.0, false, true),
        ("clean TCP LAN 6ms (H264)", 6.0, true, false),
        ("clean TCP LAN 6ms (HEVC ctrl -> H264 host)", 6.0, true, true),
    ] {
        let res = probe_link_h264_stream_hub_budget(
            false,
            true,
            false,
            srtt_ms,
            tcp_active,
            false,
            1920,
            1020,
            60,
            None,
            accept_hevc,
        );
        assert!(
            res.stream_hub_abundant,
            "fb_df9c2f06 R17 regression: {label} must be abundant for StreamHub"
        );
        assert!(
            res.stream_hub_h264_bps >= 10_000_000,
            "fb_df9c2f06 R17 regression: {label} must NOT clamp 1920x1020@60fps H.264 to 4.88 Mbps, got {}",
            res.stream_hub_h264_bps
        );
    }

    // 2. `data_saver == true` and `OfficialRelay` MUST remain strictly non-abundant and
    //    narrowband-protected (never receiving the 2.6x abundant ceiling or direct clarity floor).
    let ds_lan = probe_link_h264_stream_hub_budget(
        false, true, false, 3.0, false, true, 1920, 1020, 60, None, false,
    );
    assert!(!ds_lan.stream_hub_abundant, "data_saver LAN must never be abundant");
    assert!(
        ds_lan.stream_hub_h264_bps <= 3_700_000,
        "data_saver 1920x1020@60fps must remain tightly capped, got {}",
        ds_lan.stream_hub_h264_bps
    );

    let relay = probe_link_h264_stream_hub_budget(
        true,
        false,
        false,
        10.0,
        false,
        false,
        1920,
        1020,
        60,
        Some(12_000_000),
        false,
    );
    assert!(!relay.stream_hub_abundant, "OfficialRelay must never be abundant");
    let tight_perceptual_60 = compute_perceptual_bitrate_cap_bps(
        1920 * 1020,
        60,
        VideoFrameCodec::H264AnnexB,
        false,
    );
    assert_eq!(
        relay.stream_hub_h264_bps, tight_perceptual_60,
        "OfficialRelay must stay protected by the tight non-abundant perceptual cap"
    );

    // 3. Low-RTT EasyTier / Overlay direct `1920x1020` H.264 (`!data_saver`, non-abundant)
    //    provides comfortable white-text PDF clarity headroom:
    //    `>= 5.0 Mbps` @ 30fps and `>= 6.5 Mbps` @ 60fps, for both H.264 and HEVC-capable peers.
    let floor_30 =
        compute_low_rtt_direct_clarity_floor_bps(1920 * 1020, 30, VideoFrameCodec::H264AnnexB);
    let floor_60 =
        compute_low_rtt_direct_clarity_floor_bps(1920 * 1020, 60, VideoFrameCodec::H264AnnexB);
    assert!(
        (5_000_000..=5_600_000).contains(&floor_30),
        "1920x1020@30fps H.264 direct clarity floor expected in 5.0..=5.6 Mbps, got {floor_30}"
    );
    assert!(
        (6_500_000..=8_000_000).contains(&floor_60),
        "1920x1020@60fps H.264 direct clarity floor expected in 6.5..=8.0 Mbps, got {floor_60}"
    );

    for (fps, min_bps, accept_hevc) in [
        (30u32, 5_000_000u32, false),
        (30, 5_000_000, true),
        (60, 6_500_000, false),
        (60, 6_500_000, true),
    ] {
        let ov = probe_link_h264_stream_hub_budget(
            false,
            false,
            true,
            18.0,
            false,
            false,
            1920,
            1020,
            fps,
            Some(12_000_000),
            accept_hevc,
        );
        assert!(
            !ov.stream_hub_abundant,
            "non-saturated 12M overlay should stay non-abundant (clarity-floor governed)"
        );
        assert!(
            ov.stream_hub_h264_bps >= min_bps,
            "low-RTT EasyTier 1920x1020@{fps}fps H.264 (accept_hevc={accept_hevc}) must stay >= {min_bps} bps, got {}",
            ov.stream_hub_h264_bps
        );
    }

    // 4. Source invariant: `sync_qos_to_stream_hub_and_backend` must propagate
    //    `qos.is_abundant_network_for_stream_hub()` rather than raw `qos.is_abundant_network()`.
    let server_rs = include_str!("../src/server.rs");
    let sync_pos = server_rs
        .find("fn sync_qos_to_stream_hub_and_backend(")
        .expect("sync_qos_to_stream_hub_and_backend definition");
    let sync_window = &server_rs[sync_pos..(sync_pos + 2800).min(server_rs.len())];
    assert!(
        sync_window.contains("qos.is_abundant_network_for_stream_hub()"),
        "fb_df9c2f06 R17 regression: sync_qos_to_stream_hub_and_backend must pass qos.is_abundant_network_for_stream_hub()"
    );
}

#[test]
fn fb_df9c2f06_r18_legacy_intel_qsv_deprioritize_1366_clarity_floor_and_stream_change_guards() {
    let auto_pref = HostVideoEncoderPreference::default();
    let mft_pref = HostVideoEncoderPreference {
        backend: HostVideoEncoderBackendPref::Mft,
        adapter_key: None,
        fallback_on_failure: true,
    };

    // 1. Gen 7 / 7.5 Intel HD Graphics deprioritized in Auto, preserved when explicitly forced,
    //    and modern Intel UHD/Iris Xe/Arc untouched.
    assert!(win_mft_should_deprioritize_legacy_intel_qsv_in_auto(
        "Intel(R) HD Graphics 4600",
        &auto_pref,
    ));
    assert!(win_mft_should_deprioritize_legacy_intel_qsv_in_auto(
        "Intel(R) HD Graphics 4000",
        &auto_pref,
    ));
    assert!(win_mft_should_deprioritize_legacy_intel_qsv_in_auto(
        "Intel(R) HD Graphics 4400",
        &auto_pref,
    ));
    assert!(!win_mft_should_deprioritize_legacy_intel_qsv_in_auto(
        "Intel(R) HD Graphics 4600",
        &mft_pref,
    ));
    assert!(!win_mft_should_deprioritize_legacy_intel_qsv_in_auto(
        "Intel(R) UHD Graphics 770",
        &auto_pref,
    ));
    assert!(!win_mft_should_deprioritize_legacy_intel_qsv_in_auto(
        "Intel(R) Iris(R) Xe Graphics",
        &auto_pref,
    ));
    assert!(!win_mft_should_deprioritize_legacy_intel_qsv_in_auto(
        "Intel(R) Arc(TM) A750 Graphics",
        &auto_pref,
    ));

    // 2. Legacy Intel iGPU caps SetOutputType FPS candidates to <= 60 (never 144fps!).
    let legacy_144 = resolve_win_mft_output_fps_candidates(true, 144);
    assert_eq!(legacy_144, [60, 60, 30, 30]);
    assert!(legacy_144.into_iter().all(|fps| fps <= 60));

    // 3. 1366x768 laptop panels receive >= 3.5 Mbps H.264 clarity floor at 60fps while
    //    1280x720 remains exempt (0).
    let floor_1366_60 =
        compute_low_rtt_direct_clarity_floor_bps(1366 * 768, 60, VideoFrameCodec::H264AnnexB);
    assert!(
        floor_1366_60 >= 3_500_000,
        "1366x768@60fps H.264 clarity floor must be >= 3.5 Mbps, got {floor_1366_60}"
    );
    assert_eq!(
        compute_low_rtt_direct_clarity_floor_bps(1280 * 720, 60, VideoFrameCodec::H264AnnexB),
        0,
        "1280x720 clarity floor must stay 0"
    );

    // 4. Source invariants: handle_output_stream_change preserves bitrate/FPS & re-applies RC mode;
    //    snapshot_telemetry guards healthy low-RTT LanDirect against stale tier DEGRADED flag.
    let h264_vt_rs = include_str!("../src/h264_vt.rs");
    let sc_pos = h264_vt_rs
        .find("unsafe fn handle_output_stream_change(&mut self)")
        .expect("handle_output_stream_change definition");
    let sc_end = h264_vt_rs[sc_pos..]
        .find("unsafe fn drain_async_outputs_once(")
        .map(|off| sc_pos + off)
        .unwrap_or((sc_pos + 9000).min(h264_vt_rs.len()));
    let sc_window = &h264_vt_rs[sc_pos..sc_end];
    assert!(
        sc_window.contains("MF_MT_AVG_BITRATE")
            && sc_window.contains("MF_MT_FRAME_RATE")
            && sc_window.contains("apply_rate_control_mode"),
        "fb_df9c2f06 R18 regression: handle_output_stream_change must preserve bitrate/FPS and re-apply rate control mode"
    );

    let server_rs = include_str!("../src/server.rs");
    let st_pos = server_rs
        .find("pub fn snapshot_telemetry(&self, still_mode: bool)")
        .expect("snapshot_telemetry definition");
    let st_window = &server_rs[st_pos..(st_pos + 2200).min(server_rs.len())];
    assert!(
        st_window.contains("healthy_low_rtt_lan"),
        "fb_df9c2f06 R18 regression: snapshot_telemetry must guard healthy low-RTT LanDirect from DEGRADED"
    );
}

#[tokio::test]
async fn fb_df9c2f06_r18_probe_krp_endpoint_alive_detailed_returns_structured_errors() {
    // 1. Hanging/silent TCP listener -> "timeout"
    let hang_ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hang_addr = hang_ln.local_addr().unwrap().to_string();
    let hang_task = tokio::spawn(async move {
        if let Ok((sock, _)) = hang_ln.accept().await {
            tokio::time::sleep(Duration::from_millis(800)).await;
            drop(sock);
        }
    });
    assert_eq!(
        probe_krp_endpoint_alive_detailed(&hang_addr, None, Duration::from_millis(200)).await,
        Err("timeout")
    );
    hang_task.abort();

    // 2. Closed port -> "connection_refused"
    let closed_ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed_ln.local_addr().unwrap().to_string();
    drop(closed_ln);
    // Windows 的回环端口拒绝可能在 TCP 重试后才返回；不要让测试超时抢先覆盖拒绝原因。
    let refusal_timeout = if cfg!(windows) {
        Duration::from_secs(5)
    } else {
        Duration::from_millis(400)
    };
    assert_eq!(
        probe_krp_endpoint_alive_detailed(&closed_addr, None, refusal_timeout).await,
        Err("connection_refused")
    );

    // 3. Immediate EOF -> "not_krp"
    let eof_ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let eof_addr = eof_ln.local_addr().unwrap().to_string();
    let eof_task = tokio::spawn(async move {
        if let Ok((sock, _)) = eof_ln.accept().await {
            drop(sock);
        }
    });
    assert_eq!(
        probe_krp_endpoint_alive_detailed(&eof_addr, None, Duration::from_millis(400)).await,
        Err("not_krp")
    );
    let _ = eof_task.await;
}

#[test]
fn crash_305bae71_nvenc_seh_trampoline_and_d3d11_capture_isolation_invariants() {
    let nvenc_d3d11_rs = include_str!("../src/win_enc/nvenc_d3d11.rs");
    let nvenc_seh_c = include_str!("../src/win_enc/nvenc_seh.c");
    let desktop_host_win_rs = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../backend/src/desktop_host_windows.rs"),
    )
    .expect("read ../backend/src/desktop_host_windows.rs");

    // (a) WinDxgiDuplicator & WinWgcCapturer must NEVER acquire NVENC's shared ID3D11Device
    //     directly; both must create isolated D3D11 devices with SetMultithreadProtected(true),
    //     WinDxgiDuplicator::drop must release `self.duplication = None`, and DXGI_ERROR_ACCESS_LOST
    //     must check `GetDeviceRemovedReason()`.
    let dxgi_impl_pos = desktop_host_win_rs
        .find("impl WinDxgiDuplicator {")
        .expect("impl WinDxgiDuplicator");
    let dxgi_impl_end = desktop_host_win_rs[dxgi_impl_pos..]
        .find("struct WinDxgiState")
        .map(|off| dxgi_impl_pos + off)
        .expect("end of impl WinDxgiDuplicator");
    let dxgi_impl = &desktop_host_win_rs[dxgi_impl_pos..dxgi_impl_end];
    assert!(
        !dxgi_impl.contains("acquire_shared_d3d11_device"),
        "crash_305bae71 regression: WinDxgiDuplicator must never acquire NVENC's shared ID3D11Device"
    );
    assert!(
        dxgi_impl.contains("SetMultithreadProtected(true)")
            && dxgi_impl.contains("self.device.GetDeviceRemovedReason()"),
        "crash_305bae71 regression: WinDxgiDuplicator must enable SetMultithreadProtected(true) and check GetDeviceRemovedReason on DXGI_ERROR_ACCESS_LOST"
    );

    let dxgi_drop_pos = desktop_host_win_rs
        .find("impl Drop for WinDxgiDuplicator {")
        .expect("impl Drop for WinDxgiDuplicator");
    let dxgi_drop = &desktop_host_win_rs[dxgi_drop_pos..(dxgi_drop_pos + 600).min(desktop_host_win_rs.len())];
    assert!(
        dxgi_drop.contains("self.duplication = None;"),
        "crash_305bae71 regression: WinDxgiDuplicator::drop must explicitly release self.duplication = None before context/device teardown"
    );

    let wgc_impl_pos = desktop_host_win_rs
        .find("impl WinWgcCapturer {")
        .expect("impl WinWgcCapturer");
    let wgc_impl_end = desktop_host_win_rs[wgc_impl_pos..]
        .find("struct WinWgcState")
        .map(|off| wgc_impl_pos + off)
        .expect("end of impl WinWgcCapturer");
    let wgc_impl = &desktop_host_win_rs[wgc_impl_pos..wgc_impl_end];
    assert!(
        !wgc_impl.contains("acquire_shared_d3d11_device")
            && !wgc_impl.contains("preferred_nvenc_adapter_luid"),
        "crash_305bae71 regression: WinWgcCapturer::try_create must never acquire NVENC's shared ID3D11Device"
    );
    assert!(
        wgc_impl.contains("SetMultithreadProtected(true)"),
        "crash_305bae71 regression: WinWgcCapturer::try_create must enable SetMultithreadProtected(true) on its dedicated ID3D11Device"
    );

    // (b) Mutually exclusive DXGI / WGC lifecycle: try_dxgi clears `self.wgc.capturer = None`
    //     on successful duplicator creation, and try_wgc clears `self.dxgi.duplicator = None`.
    let try_dxgi_pos = desktop_host_win_rs
        .find("fn try_dxgi(")
        .expect("fn try_dxgi");
    let try_wgc_pos = desktop_host_win_rs[try_dxgi_pos..]
        .find("fn try_wgc(")
        .map(|off| try_dxgi_pos + off)
        .expect("fn try_wgc");
    let try_dxgi_body = &desktop_host_win_rs[try_dxgi_pos..try_wgc_pos];
    let dxgi_create_pos = try_dxgi_body
        .find("WinDxgiDuplicator::try_create(")
        .expect("WinDxgiDuplicator::try_create in try_dxgi");
    let dxgi_post_create = &try_dxgi_body[dxgi_create_pos..(dxgi_create_pos + 1600).min(try_dxgi_body.len())];
    assert!(
        dxgi_post_create.contains("self.wgc.capturer = None;"),
        "crash_305bae71 regression: try_dxgi recovery must immediately clear self.wgc.capturer = None"
    );

    let try_wgc_window = &desktop_host_win_rs[try_wgc_pos..(try_wgc_pos + 1800).min(desktop_host_win_rs.len())];
    assert!(
        try_wgc_window.contains("self.dxgi.duplicator = None;"),
        "crash_305bae71 regression: try_wgc creation must immediately clear self.dxgi.duplicator = None"
    );

    // (c) MappedInputGuard & LockedBitstreamGuard carry `device: &'a ID3D11Device` and check
    //     `GetDeviceRemovedReason` in `Drop` before calling NVENC unmap/unlock FFI.
    for (guard_name, seh_fn) in [
        ("struct MappedInputGuard", "kuku_nvenc_seh_unmap_input"),
        ("struct LockedBitstreamGuard", "kuku_nvenc_seh_unlock_bitstream"),
    ] {
        let pos = nvenc_d3d11_rs.find(guard_name).expect(guard_name);
        let slice = &nvenc_d3d11_rs[pos..(pos + 1400).min(nvenc_d3d11_rs.len())];
        assert!(
            slice.contains("device: &'a ID3D11Device")
                && slice.contains("self.device.GetDeviceRemovedReason()")
                && slice.contains(seh_fn),
            "crash_305bae71 regression: {guard_name} must hold device and check GetDeviceRemovedReason before {seh_fn}"
        );
    }

    // (d) evict_shared_d3d11_device_for_luid clears gpu_bgra_tex_pool, SharedD3d11BgraInner::drop
    //     verifies GetDeviceRemovedReason().is_ok() before recycling, and reconfigure_dimensions
    //     flushes D3D11 context before unregister_all_slots and re-checks is_device_removed().
    let evict_pos = nvenc_d3d11_rs
        .find("pub fn evict_shared_d3d11_device_for_luid(")
        .expect("evict_shared_d3d11_device_for_luid");
    let evict_body = &nvenc_d3d11_rs[evict_pos..(evict_pos + 320).min(nvenc_d3d11_rs.len())];
    assert!(
        evict_body.contains("clear_gpu_bgra_tex_pool();"),
        "crash_305bae71 regression: evict_shared_d3d11_device_for_luid must invoke clear_gpu_bgra_tex_pool()"
    );

    let bgra_drop_pos = nvenc_d3d11_rs
        .find("impl Drop for SharedD3d11BgraInner {")
        .expect("impl Drop for SharedD3d11BgraInner");
    let bgra_drop_body = &nvenc_d3d11_rs[bgra_drop_pos..(bgra_drop_pos + 700).min(nvenc_d3d11_rs.len())];
    assert!(
        bgra_drop_body.contains("GetDeviceRemovedReason()"),
        "crash_305bae71 regression: SharedD3d11BgraInner::drop must check GetDeviceRemovedReason before recycling"
    );

    let reconf_dims_pos = nvenc_d3d11_rs
        .find("pub(crate) fn reconfigure_dimensions(")
        .expect("reconfigure_dimensions");
    let reconf_dims_end = nvenc_d3d11_rs[reconf_dims_pos..]
        .find("fn encode_current_slot_locked(")
        .map(|off| reconf_dims_pos + off)
        .expect("end of reconfigure_dimensions");
    let reconf_dims_body = &nvenc_d3d11_rs[reconf_dims_pos..reconf_dims_end];
    let flush_pos = reconf_dims_body
        .find("self.d3d11_context.Flush();")
        .expect("Flush in reconfigure_dimensions");
    let unreg_pos = reconf_dims_body
        .find("self.unregister_all_slots();")
        .expect("unregister_all_slots in reconfigure_dimensions");
    let post_unreg = &reconf_dims_body[unreg_pos..];
    let recheck_pos = post_unreg
        .find("self.is_device_removed()")
        .expect("post-unregister is_device_removed in reconfigure_dimensions");
    let apply_pos = post_unreg
        .find("self.apply_live_reconfigure(true)")
        .expect("apply_live_reconfigure(true) in reconfigure_dimensions");
    assert!(
        flush_pos < unreg_pos && recheck_pos < apply_pos,
        "crash_305bae71 regression: reconfigure_dimensions must Flush before unregister_all_slots and re-check is_device_removed before apply_live_reconfigure(true)"
    );

    // (e) SEH trampoline coverage across nvenc_d3d11.rs and nvenc_seh.c.
    assert!(
        nvenc_d3d11_rs.contains("NV_ENC_ERR_SEH_CRASH")
            && nvenc_d3d11_rs.contains("trip_nvenc_crash_breaker("),
        "crash_305bae71 regression: nvenc_d3d11.rs must define/handle NV_ENC_ERR_SEH_CRASH and trip the crash breaker"
    );
    assert!(
        nvenc_seh_c.contains("#if defined(_MSC_VER)")
            && nvenc_seh_c.contains("__try")
            && nvenc_seh_c.contains("__except (EXCEPTION_EXECUTE_HANDLER)")
            && nvenc_seh_c.contains("0x7FFF0001u"),
        "crash_305bae71 regression: nvenc_seh.c must implement MSVC SEH __try/__except returning 0x7FFF0001u"
    );
    for sym in [
        "kuku_nvenc_seh_open_session_ex",
        "kuku_nvenc_seh_init_encoder",
        "kuku_nvenc_seh_create_bitstream",
        "kuku_nvenc_seh_destroy_bitstream",
        "kuku_nvenc_seh_reconfigure",
        "kuku_nvenc_seh_register_resource",
        "kuku_nvenc_seh_unregister_resource",
        "kuku_nvenc_seh_map_input",
        "kuku_nvenc_seh_unmap_input",
        "kuku_nvenc_seh_encode_picture",
        "kuku_nvenc_seh_lock_bitstream",
        "kuku_nvenc_seh_unlock_bitstream",
        "kuku_nvenc_seh_destroy_encoder",
        "kuku_nvenc_seh_get_max_supported_version",
        "kuku_nvenc_seh_create_instance",
        "kuku_nvenc_seh_get_last_error_string",
        "kuku_nvenc_seh_get_encode_guid_count",
        "kuku_nvenc_seh_get_encode_guids",
        "kuku_nvenc_seh_get_encode_caps",
        "kuku_nvenc_seh_get_encode_preset_config",
        "kuku_nvenc_seh_get_encode_preset_config_ex",
    ] {
        assert!(
            nvenc_seh_c.contains(sym) && nvenc_d3d11_rs.contains(sym),
            "crash_305bae71/crash_03befead regression: SEH trampoline symbol `{sym}` missing from nvenc_seh.c or nvenc_d3d11.rs"
        );
    }
}

#[test]
fn crash_03befead_complete_nvenc_ffi_seh_and_veh_suppression_invariants() {
    let nvenc_d3d11_rs = include_str!("../src/win_enc/nvenc_d3d11.rs");
    let nvenc_seh_c = include_str!("../src/win_enc/nvenc_seh.c");

    // 1. Every single one of the 21 NVENC FFI wrappers in nvenc_d3d11.rs must acquire
    // `enter_win_seh_suppression()` before calling `raw_seh::kuku_nvenc_seh_*`, so first-chance
    // VEH never writes a phantom signal file for caught driver SEH faults.
    let veh_guard_count = nvenc_d3d11_rs
        .matches("kuku_proto::enter_win_seh_suppression()")
        .count();
    assert!(
        veh_guard_count >= 21,
        "crash_03befead regression: expected >=21 enter_win_seh_suppression() guards covering all NVENC FFI wrappers, found {veh_guard_count}"
    );

    // 2. Zero raw direct invocations of the 8 init/query/error NVENC function pointers outside
    // `mod raw_seh` (all must go through `kuku_nvenc_seh_*`).
    let after_raw_seh = nvenc_d3d11_rs
        .split_once("fn record_nvenc_seh_crash_and_trip_breaker(")
        .expect("record_nvenc_seh_crash_and_trip_breaker boundary")
        .1;
    for forbidden_raw_call in [
        "get_max_ver(&mut",
        "(module.create_instance)(",
        "get_err(encoder)",
        "get_cnt(encoder,",
        "get_guids(encoder,",
        "get_caps(encoder,",
        "get_ex(\n",
        "get_legacy(encoder,",
    ] {
        assert!(
            !after_raw_seh.contains(forbidden_raw_call),
            "crash_03befead regression: found unwrapped raw NVENC FFI call `{forbidden_raw_call}` in nvenc_d3d11.rs"
        );
    }

    // 3. `nvenc_seh.c` must check GUID layout parity with Win32 `GUID` and copy last-error strings
    // inside `__try / __except` rather than returning raw driver pointers across the FFI boundary.
    assert!(
        nvenc_seh_c.contains("sizeof(kuku_nvenc_guid_t) == sizeof(GUID)")
            && nvenc_seh_c.contains("kuku_nvenc_seh_get_last_error_string_inner")
            && nvenc_seh_c.contains("kuku_nvenc_seh_get_encode_caps_inner")
            && nvenc_seh_c.contains("kuku_nvenc_seh_get_encode_preset_config_inner")
            && nvenc_seh_c.contains("kuku_nvenc_seh_get_encode_preset_config_ex_inner"),
        "crash_03befead regression: nvenc_seh.c must guard all GUID-taking and last-error-string NVENC calls inside noinline __try/__except helpers"
    );

    // 4. `crash.rs` must suppress ONLY first-chance `veh_crash_filter` via lock-free
    // `WIN_VEH_SUPPRESSION` while leaving `seh_crash_filter` (`SetUnhandledExceptionFilter`) intact.
    // Guard sibling `../../shared/` read for standalone flattened `kukuvm/kuku-remote` CI
    // (this assertion is also enforced directly inside `kuku-proto`'s own `crash.rs` unit tests).
    let crash_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shared/kuku-proto/src/crash.rs");
    if crash_path.is_file() {
        let crash_rs = std::fs::read_to_string(&crash_path).expect("read shared/kuku-proto/src/crash.rs");
        let veh_fn = crash_rs
            .split_once("unsafe extern \"system\" fn veh_crash_filter(")
            .expect("veh_crash_filter")
            .1
            .split_once("unsafe extern \"system\" fn seh_crash_filter(")
            .expect("seh_crash_filter");
        assert!(
            veh_fn.0.contains("WIN_VEH_SUPPRESSION.is_suppressed("),
            "crash_03befead regression: veh_crash_filter must check WIN_VEH_SUPPRESSION before writing signal file"
        );
        let seh_fn = veh_fn
            .1
            .split_once("SetUnhandledExceptionFilter")
            .expect("SetUnhandledExceptionFilter")
            .0;
        assert!(
            !seh_fn.contains("WIN_VEH_SUPPRESSION"),
            "crash_03befead regression: seh_crash_filter (SetUnhandledExceptionFilter) must NEVER be suppressed so genuine unhandled crashes are always captured"
        );
    }
}
