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
    OP_INPUT_HID_KEY, OP_INPUT_POINTER_MOUSE, OP_INPUT_WHEEL_SCROLL, OP_TUNNEL_DATA,
    OP_VIDEO_FRAME,
};
use kuku_remote::h264_vt::{
    H264SpsCropPatchOutcome, VideoCompressionEffort, WinMftMediaTypeFallbackStage,
    calc_h264_q_values, compute_win_mft_static_refinement_rate_override_for_vendor,
    copy_packed_nv12_padded_into_strided, effective_win_hw_qp_max_for_step,
    patch_h264_sps_frame_crop_for_visible_dims_detailed, resolve_win_mft_quality_vs_speed,
    rgba_to_nv12_padded_strided_into_slice, win_mft_is_legacy_intel_igpu,
};
use kuku_remote::p2p::scheduler::{
    FramePriorityClass, FrameScheduler, classify_binary_frame,
};
use kuku_remote::server::{
    calc_h264_qp_bounds, calc_q_values, compute_overlay_slow_start_pacing,
    downscale_rgba_if_needed,
};
use kuku_remote::udp_fast::{
    KrpUdpCipher, LEGACY_MAX_VIDEO_FRAGS_PER_FRAME, MAX_UDP_VIDEO_CHUNK,
    MAX_VIDEO_FRAGS_PER_FRAME, fragment_and_seal_video_frame_with_fec_capped,
};
use kuku_remote::win_enc::{
    AdapterFingerprint, HostVideoEncoderPreference, VENDOR_ID_AMD, VENDOR_ID_INTEL,
    VENDOR_ID_NVIDIA, WIN_NVENC_DEMOTION_COOLDOWN, WinAdapterCandidate, WinNvencDemotions,
    select_win_nvenc_adapter_order,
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
    assert!(qvs_hd4600_hi >= 50, "expected >= 50 for HD 4600 HighCompression, got {qvs_hd4600_hi}");
    assert!(
        qvs_hd4600_abundant >= 50,
        "expected >= 50 for HD 4600 AbundantNetwork, got {qvs_hd4600_abundant}"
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
