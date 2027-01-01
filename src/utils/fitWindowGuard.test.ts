interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  classifyFitWindowApplyOutcome,
  computeFullscreenTargetDimensions,
  FIT_WINDOW_RETRY_DELAYS_MS,
  FitOscillationGuard,
  hasActiveFitWindowForSession,
  resolveScaleModeWithActiveFitWindow,
  shouldAcceptFitOscillationStreamSample,
} from "./fitWindowGuard.ts";

await describe("computeFullscreenTargetDimensions", async () => {
  await it("normalizes fullscreen viewport height even when a 38px top bar is pinned on 2560x1440", () => {
    const res = computeFullscreenTargetDimensions({
      isFullscreen: true,
      wrapW: 2560,
      wrapH: 1402,
      scrW: 2560,
      scrH: 1440,
      isCssRotated: false,
    });
    assert.deepEqual(res, { width: 2560, height: 1440, needsSettleRetry: false });
  });

  await it("flags settle retry while fullscreen transition is still animating from windowed size", () => {
    const res = computeFullscreenTargetDimensions({
      isFullscreen: true,
      wrapW: 1600,
      wrapH: 900,
      scrW: 2560,
      scrH: 1440,
      isCssRotated: false,
    });
    assert.deepEqual(res, { width: 2560, height: 1440, needsSettleRetry: true });
  });

  await it("returns raw wrap dimensions outside fullscreen", () => {
    const res = computeFullscreenTargetDimensions({
      isFullscreen: false,
      wrapW: 1280,
      wrapH: 720,
      scrW: 2560,
      scrH: 1440,
      isCssRotated: false,
    });
    assert.deepEqual(res, { width: 1280, height: 720, needsSettleRetry: false });
  });

  await it("stops retrying after settleAttempt >= 4 and returns actual secondary-monitor dimensions", () => {
    const res = computeFullscreenTargetDimensions({
      isFullscreen: true,
      wrapW: 1920,
      wrapH: 1080,
      scrW: 2560,
      scrH: 1440,
      isCssRotated: false,
      settleAttempt: 4,
    });
    assert.deepEqual(res, { width: 1920, height: 1080, needsSettleRetry: false });
  });
});

await describe("FitOscillationGuard", async () => {
  await it("trips when an external app repeatedly reverts 2K back to 1080p", () => {
    const guard = new FitOscillationGuard();
    const key = "h1::disp-1";

    guard.recordApplied(key, 2560, 1440, 1_000);
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 1_200), {
      tripped: false,
      justTripped: false,
    });

    // First reversion after grace period -> count = 1 (not tripped yet)
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 2_200), {
      tripped: false,
      justTripped: false,
    });

    // KuKu re-applies 2K, external app reverts to 1080p again -> trips circuit breaker
    guard.recordApplied(key, 2560, 1440, 2_500);
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 3_600), {
      tripped: true,
      justTripped: true,
    });
    assert.equal(guard.isTripped(key), true);

    guard.reset(key);
    assert.equal(guard.isTripped(key), false);
  });

  await it("does not trip when allowHiDpi2x is true and host reports 2x framebuffer resolution", () => {
    const guard = new FitOscillationGuard();
    const key = "mac-1::display-0";

    guard.recordApplied(key, 1440, 900, 1_000, true);
    assert.deepEqual(guard.observeHostResolution(key, 2880, 1800, 2_200), {
      tripped: false,
      justTripped: false,
    });

    guard.recordApplied(key, 1440, 900, 2_500, true);
    assert.deepEqual(guard.observeHostResolution(key, 2880, 1800, 3_600), {
      tripped: false,
      justTripped: false,
    });
    assert.equal(guard.isTripped(key), false);
  });

  await it("does not trip when allowHiDpi2x is true for 1920x1080 logical request with 3840x2160 physical observation", () => {
    const guard = new FitOscillationGuard();
    const key = "mac-4k::display-0";

    guard.recordApplied(key, 1920, 1080, 1_000, true);
    assert.deepEqual(guard.observeHostResolution(key, 3840, 2160, 2_200), {
      tripped: false,
      justTripped: false,
    });

    guard.recordApplied(key, 1920, 1080, 2_500, true);
    assert.deepEqual(guard.observeHostResolution(key, 3840, 2160, 3_600), {
      tripped: false,
      justTripped: false,
    });
    assert.equal(guard.isTripped(key), false);
  });

  await it("trips immediately on fast sub-2.5s stream flips (2560x1440 <-> 1920x1200) without a second recordApplied", () => {
    const guard = new FitOscillationGuard();
    const key = "h2::disp-mobile";

    guard.recordApplied(key, 2560, 1440, 1_000);
    // Requested 2K arrives first on live stream
    assert.deepEqual(guard.observeHostResolution(key, 2560, 1440, 1_150), {
      tripped: false,
      justTripped: false,
    });
    // External app snaps to 1920x1200 within 400ms -> reversionCount = 1
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1200, 1_450), {
      tripped: false,
      justTripped: false,
    });
    // Host/stream flips back to 2560x1440 and then back to 1920x1200 -> trips immediately
    assert.deepEqual(guard.observeHostResolution(key, 2560, 1440, 1_750), {
      tripped: false,
      justTripped: false,
    });
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1200, 2_050), {
      tripped: true,
      justTripped: true,
    });
    assert.equal(guard.isTripped(key), true);

    // Subsequent recordApplied keeps tripped state until explicit reset/resetAll
    guard.recordApplied(key, 2560, 1440, 2_200);
    assert.equal(guard.isTripped(key), true);

    guard.resetAll();
    assert.equal(guard.isTripped(key), false);
  });

  await it("does not trip on a single static EDID snap without ping-pong", () => {
    const guard = new FitOscillationGuard();
    const key = "h3::disp-edid";

    guard.recordApplied(key, 2560, 1440, 1_000);
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1200, 2_000), {
      tripped: false,
      justTripped: false,
    });
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1200, 2_500), {
      tripped: false,
      justTripped: false,
    });
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1200, 3_500), {
      tripped: false,
      justTripped: false,
    });
    assert.equal(guard.isTripped(key), false);
  });

  await it("does not trip across repeated window resizes when synchronous EDID snaps are acknowledged or rejected calls reset", () => {
    const guard = new FitOscillationGuard();
    const key = "h4::phys-edid";

    // First resize asks for 2048x1280, physical monitor synchronously snaps to 1920x1080
    guard.recordApplied(key, 2048, 1280, 1_000);
    guard.acknowledgeSnappedResolution(key, 1920, 1080, false);
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 2_000), {
      tripped: false,
      justTripped: false,
    });

    // Second resize within the same 15s window asks for 2240x1400 and also snaps to 1920x1080
    guard.recordApplied(key, 2240, 1400, 3_000);
    guard.acknowledgeSnappedResolution(key, 1920, 1080, false);
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 4_000), {
      tripped: false,
      justTripped: false,
    });
    assert.equal(guard.isTripped(key), false);

    // Rejected resolution RPCs reset the pending guard instead of tripping
    guard.recordApplied(key, 2560, 1440, 5_000);
    guard.reset(key);
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 6_000), {
      tripped: false,
      justTripped: false,
    });
    assert.equal(guard.isTripped(key), false);
  });

  await it("guards cross-host stream samples and preserves adaptive scaleMode when fitWindowMap is active (#116)", () => {
    const guard = new FitOscillationGuard();
    const hostAKey = "host-a::display-0";
    const hostBKey = "host-b::display-0";

    // Host A requests 1920x1080 fit-window
    guard.recordApplied(hostAKey, 1920, 1080, 1_000);

    // Switching from Host B to Host A before Host A delivers a live frame must NOT feed Host B's 2560x1440 sample
    assert.equal(
      shouldAcceptFitOscillationStreamSample({
        activeSessionKey: hostAKey,
        sampleSessionKey: hostBKey,
        hasFirstFrame: true,
        streamW: 2560,
        streamH: 1440,
      }),
      false
    );
    // Cached tab snapshot (empty sampleSessionKey) or pre-first-frame must also be rejected
    assert.equal(
      shouldAcceptFitOscillationStreamSample({
        activeSessionKey: hostAKey,
        sampleSessionKey: "",
        hasFirstFrame: true,
        streamW: 2560,
        streamH: 1440,
      }),
      false
    );
    assert.equal(
      shouldAcceptFitOscillationStreamSample({
        activeSessionKey: hostAKey,
        sampleSessionKey: hostAKey,
        hasFirstFrame: false,
        streamW: 1920,
        streamH: 1080,
      }),
      false
    );
    // Live frame belonging to Host A is accepted
    assert.equal(
      shouldAcceptFitOscillationStreamSample({
        activeSessionKey: hostAKey,
        sampleSessionKey: hostAKey,
        hasFirstFrame: true,
        streamW: 1920,
        streamH: 1080,
      }),
      true
    );
    assert.equal(guard.isTripped(hostAKey), false);

    // Lifted fitWindowMap preserves adaptive scaleMode when switching back to Host A
    const fitWindowMap: Record<string, boolean> = {
      [hostAKey]: true,
      [hostBKey]: false,
    };
    assert.equal(hasActiveFitWindowForSession(fitWindowMap, "host-a", "display-0"), true);
    assert.equal(hasActiveFitWindowForSession(fitWindowMap, "host-b", "display-0"), false);
    assert.equal(
      resolveScaleModeWithActiveFitWindow("actual_1_1", fitWindowMap, "host-a", "display-0"),
      "adaptive"
    );
    assert.equal(
      resolveScaleModeWithActiveFitWindow("actual_1_1", fitWindowMap, "host-b", "display-0"),
      "actual_1_1"
    );
  });

  await it("returns adaptive when fitWindowMap is empty but hasPendingFitWindowOnConnect is true (#137)", () => {
    const emptyMap: Record<string, boolean> = {};
    assert.equal(
      resolveScaleModeWithActiveFitWindow("actual_1_1", emptyMap, "host-a", "display-0", true),
      "adaptive"
    );
    assert.equal(
      resolveScaleModeWithActiveFitWindow("custom", emptyMap, "host-a", "display-0", true),
      "adaptive"
    );
    assert.equal(
      resolveScaleModeWithActiveFitWindow("actual_1_1", emptyMap, "host-a", "display-0", false),
      "actual_1_1"
    );
    assert.equal(
      resolveScaleModeWithActiveFitWindow("custom", emptyMap, "host-a", "display-0"),
      "custom"
    );
  });

  await it("does not trip during slow in-flight virtual display switches and trips cleanly after markAppliedSettled (#137)", () => {
    const guard = new FitOscillationGuard();
    const key = "mac-vdd::display-1";

    guard.markApplied(key, 1200, 674, 0, { allowHiDpi2x: true, inFlight: true });

    // Two distinct pre-switch frames arrive past 900ms while RPC is still in-flight
    // (e.g. stale 1920x1080 + Frame-0 QoS downscale 1280x720) -> must NOT trip or count
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 950), {
      tripped: false,
      justTripped: false,
    });
    assert.deepEqual(guard.observeHostResolution(key, 1280, 720, 1_300), {
      tripped: false,
      justTripped: false,
    });
    assert.equal(guard.isTripped(key), false);

    // RPC settles at t=1500ms -> normal 900ms grace resumes
    guard.markAppliedSettled(key, 1_500);
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 2_000), {
      tripped: false,
      justTripped: false,
    });

    // Host delivers requested 2x HiDPI resolution, then external app reverts twice -> trips cleanly
    assert.deepEqual(guard.observeHostResolution(key, 2400, 1348, 2_100), {
      tripped: false,
      justTripped: false,
    });
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 2_400), {
      tripped: false,
      justTripped: false,
    });
    assert.deepEqual(guard.observeHostResolution(key, 2400, 1348, 2_700), {
      tripped: false,
      justTripped: false,
    });
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 3_000), {
      tripped: true,
      justTripped: true,
    });
    assert.equal(guard.isTripped(key), true);

    // Dropped promise safety ceiling: in-flight expires after 3000ms so guard cannot stay disabled forever
    guard.reset(key);
    guard.markApplied(key, 1200, 674, 10_000, { allowHiDpi2x: true, inFlight: true });
    assert.deepEqual(guard.observeHostResolution(key, 1920, 1080, 13_100), {
      tripped: false,
      justTripped: false,
    });
    assert.deepEqual(guard.observeHostResolution(key, 1280, 720, 13_500), {
      tripped: true,
      justTripped: true,
    });
  });
});

await describe("classifyFitWindowApplyOutcome", async () => {
  await it("exports bounded retry delays [450, 900, 1600]", () => {
    assert.deepEqual([...FIT_WINDOW_RETRY_DELAYS_MS], [450, 900, 1600]);
  });

  await it("returns retry on RPC error or superseded detail", () => {
    assert.equal(
      classifyFitWindowApplyOutcome({
        requestedWidth: 1200,
        requestedHeight: 674,
        requestedHiDpi: true,
        isVirtualDisplay: true,
        error: new Error("timeout"),
      }),
      "retry"
    );
    assert.equal(
      classifyFitWindowApplyOutcome({
        requestedWidth: 1200,
        requestedHeight: 674,
        requestedHiDpi: true,
        appliedWidth: 1200,
        appliedHeight: 674,
        appliedHiDpi: true,
        isVirtualDisplay: true,
        detail: "superseded",
      }),
      "retry"
    );
    assert.equal(
      classifyFitWindowApplyOutcome({
        requestedWidth: 1920,
        requestedHeight: 1080,
        requestedHiDpi: false,
        isVirtualDisplay: false,
        detail: "superseded",
      }),
      "retry"
    );
  });

  await it("returns retry when a virtual display stays on stale 1920x1080 1x after requesting 1200x674 2x", () => {
    assert.equal(
      classifyFitWindowApplyOutcome({
        requestedWidth: 1200,
        requestedHeight: 674,
        requestedHiDpi: true,
        appliedWidth: 1920,
        appliedHeight: 1080,
        appliedHiDpi: false,
        isVirtualDisplay: true,
        detail: "1920x1080",
      }),
      "retry"
    );
    assert.equal(
      classifyFitWindowApplyOutcome({
        requestedWidth: 1200,
        requestedHeight: 674,
        requestedHiDpi: true,
        appliedWidth: 1200,
        appliedHeight: 674,
        appliedHiDpi: false,
        isVirtualDisplay: true,
        detail: "1200x674",
      }),
      "retry"
    );
  });

  await it("returns accepted when virtual display matches logical/HiDPI mode or non-virtual snaps via EDID", () => {
    assert.equal(
      classifyFitWindowApplyOutcome({
        requestedWidth: 1200,
        requestedHeight: 674,
        requestedHiDpi: true,
        appliedWidth: 1200,
        appliedHeight: 674,
        appliedHiDpi: true,
        isVirtualDisplay: true,
        detail: "1200x674 (HiDPI)",
      }),
      "accepted"
    );
    assert.equal(
      classifyFitWindowApplyOutcome({
        requestedWidth: 1200,
        requestedHeight: 674,
        requestedHiDpi: true,
        appliedWidth: 2400,
        appliedHeight: 1348,
        appliedHiDpi: true,
        isVirtualDisplay: true,
        detail: "2400x1348 (HiDPI)",
      }),
      "accepted"
    );
    assert.equal(
      classifyFitWindowApplyOutcome({
        requestedWidth: 1200,
        requestedHeight: 674,
        requestedHiDpi: true,
        appliedWidth: 1920,
        appliedHeight: 1080,
        appliedHiDpi: false,
        isVirtualDisplay: false,
        detail: "1920x1080",
      }),
      "accepted"
    );
  });
});
