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
  compensateNativeRecenterWarpDelta,
  computeStageViewportMetrics,
  isVisualMutatingDesktopPointerInput,
  normalizeStageRotationDeg,
  projectClientToStageNorm,
  rotateDeltaForStage,
  shouldAllowUnlockedEdgeAutoPan,
  zoomStageAtAnchor,
} from "./stageViewportEngine.ts";

function isNearInteger(val: number, eps = 1e-6): boolean {
  return Math.abs(val - Math.round(val)) <= eps;
}

void describe("stageViewportEngine physical device pixel snapping & stretch mode", () => {
  void it("snaps rendered dimensions and offsets to exact integer physical pixels at dpr=1.25 and dpr=1.5 across all modes", () => {
    for (const dpr of [1.25, 1.5]) {
      const adaptive = computeStageViewportMetrics({
        displayWidth: 1365,
        displayHeight: 811,
        frameWidth: 1920,
        frameHeight: 1080,
        dpr,
        state: {
          scaleMode: "adaptive",
          customPhysicalScale: 1.0,
          panOffset: { x: 0, y: 0 },
        },
      });
      assert.ok(
        isNearInteger(adaptive.renderedCssWidth * dpr),
        `adaptive renderedCssWidth * ${dpr} must be integer physical px, got ${adaptive.renderedCssWidth * dpr}`
      );
      assert.ok(
        isNearInteger(adaptive.renderedCssHeight * dpr),
        `adaptive renderedCssHeight * ${dpr} must be integer physical px, got ${adaptive.renderedCssHeight * dpr}`
      );
      assert.ok(
        isNearInteger(adaptive.renderedLeft * dpr),
        `adaptive renderedLeft * ${dpr} must be integer physical px, got ${adaptive.renderedLeft * dpr}`
      );
      assert.ok(
        isNearInteger(adaptive.renderedTop * dpr),
        `adaptive renderedTop * ${dpr} must be integer physical px, got ${adaptive.renderedTop * dpr}`
      );

      const custom = computeStageViewportMetrics({
        displayWidth: 1365,
        displayHeight: 811,
        frameWidth: 1920,
        frameHeight: 1080,
        dpr,
        state: {
          scaleMode: "custom",
          customPhysicalScale: 0.83,
          panOffset: { x: 17.3, y: -11.7 },
        },
      });
      assert.ok(isNearInteger(custom.renderedCssWidth * dpr));
      assert.ok(isNearInteger(custom.renderedCssHeight * dpr));
      assert.ok(isNearInteger(custom.renderedLeft * dpr));
      assert.ok(isNearInteger(custom.renderedTop * dpr));

      const actual1To1 = computeStageViewportMetrics({
        displayWidth: 1365,
        displayHeight: 811,
        frameWidth: 1920,
        frameHeight: 1080,
        dpr,
        state: {
          scaleMode: "actual_1_1",
          customPhysicalScale: 1.0,
          panOffset: { x: 3.33, y: -5.19 },
        },
      });
      assert.equal(Math.round(actual1To1.renderedCssWidth * dpr), 1920);
      assert.equal(Math.round(actual1To1.renderedCssHeight * dpr), 1080);
      assert.equal(actual1To1.isPixelated, true);
      assert.ok(isNearInteger(actual1To1.renderedLeft * dpr));
      assert.ok(isNearInteger(actual1To1.renderedTop * dpr));
    }
  });

  void it("supports non-uniform stretch mode filling the full display container with independent X/Y pointer mapping", () => {
    // 16:9 remote desktop (1920x1080) stretched into a 16:10 window (1440x900) at dpr=1.25
    const stretch = computeStageViewportMetrics({
      displayWidth: 1440,
      displayHeight: 900,
      frameWidth: 1920,
      frameHeight: 1080,
      dpr: 1.25,
      state: {
        scaleMode: "stretch",
        customPhysicalScale: 1.0,
        panOffset: { x: 120, y: -80 },
      },
    });
    assert.equal(stretch.renderedCssWidth, 1440);
    assert.equal(stretch.renderedCssHeight, 900);
    assert.equal(stretch.renderedLeft, 0);
    assert.equal(stretch.renderedTop, 0);
    assert.deepEqual(stretch.panOffset, { x: 0, y: 0 });
    assert.equal(stretch.maxPanX, 0);
    assert.equal(stretch.maxPanY, 0);
    assert.equal(stretch.isOverflowing, false);
    assert.equal(stretch.isPixelated, false);

    // Top-left, center, and bottom-right map independently across non-uniform X/Y axes
    const topLeft = projectClientToStageNorm({
      clientX: 100,
      clientY: 50,
      viewportClientLeft: 100,
      viewportClientTop: 50,
      viewportClientWidth: 1440,
      viewportClientHeight: 900,
      metrics: stretch,
    });
    assert.equal(topLeft.nx, 0);
    assert.equal(topLeft.ny, 0);

    const quarterXThreeQuarterY = projectClientToStageNorm({
      clientX: 100 + 360,
      clientY: 50 + 675,
      viewportClientLeft: 100,
      viewportClientTop: 50,
      viewportClientWidth: 1440,
      viewportClientHeight: 900,
      metrics: stretch,
    });
    assert.ok(Math.abs(quarterXThreeQuarterY.nx - 0.25) < 1e-9);
    assert.ok(Math.abs(quarterXThreeQuarterY.ny - 0.75) < 1e-9);

    // Integer physical stretch on both axes (e.g. 1920x1080 stretched to 3840x1080 at dpr=1 -> 2x X, 1x Y) enables pixelated
    const intStretch = computeStageViewportMetrics({
      displayWidth: 3840,
      displayHeight: 1080,
      frameWidth: 1920,
      frameHeight: 1080,
      dpr: 1,
      state: {
        scaleMode: "stretch",
        customPhysicalScale: 1.0,
        panOffset: { x: 0, y: 0 },
      },
    });
    assert.equal(intStretch.isPixelated, true);
  });

  void it("preserves focal point when zooming from stretch or adaptive into custom mode", () => {
    const stretch = computeStageViewportMetrics({
      displayWidth: 1200,
      displayHeight: 900,
      frameWidth: 1920,
      frameHeight: 1080,
      dpr: 1.5,
      state: {
        scaleMode: "stretch",
        customPhysicalScale: 1.0,
        panOffset: { x: 0, y: 0 },
      },
    });
    const nextState = zoomStageAtAnchor({
      prevMetrics: stretch,
      nextPhysicalScale: 2.0,
      anchorViewX: 300,
      anchorViewY: 450,
    });
    assert.equal(nextState.scaleMode, "custom");
    assert.equal(nextState.customPhysicalScale, 2.0);
    const zoomedMetrics = computeStageViewportMetrics({
      displayWidth: 1200,
      displayHeight: 900,
      frameWidth: 1920,
      frameHeight: 1080,
      dpr: 1.5,
      state: nextState,
    });
    const projected = projectClientToStageNorm({
      clientX: 300,
      clientY: 450,
      viewportClientLeft: 0,
      viewportClientTop: 0,
      viewportClientWidth: 1200,
      viewportClientHeight: 900,
      metrics: zoomedMetrics,
    });
    assert.ok(Math.abs(projected.nx - 0.25) < 0.002);
    assert.ok(Math.abs(projected.ny - 0.5) < 0.002);
  });

  void it("computes cover mode filling the viewport with centered overflow, pan clamping, and pointer projection", () => {
    // 16:9 remote desktop (1920x1080) inside portrait/narrow 400x800 container -> height fills 800, width overflows to ~1422.5
    const centered = computeStageViewportMetrics({
      displayWidth: 400,
      displayHeight: 800,
      frameWidth: 1920,
      frameHeight: 1080,
      dpr: 2,
      state: {
        scaleMode: "cover",
        customPhysicalScale: 1.0,
        panOffset: { x: 0, y: 0 },
      },
    });
    assert.equal(centered.scaleMode, "cover");
    assert.equal(centered.renderedCssHeight, 800);
    assert.ok(centered.renderedCssWidth > 1420);
    assert.equal(centered.isOverflowing, true);
    assert.ok(centered.maxPanX > 500);
    assert.equal(centered.maxPanY, 0);
    assert.deepEqual(centered.panOffset, { x: 0, y: 0 });
    assert.ok(isNearInteger(centered.renderedCssWidth * 2));
    assert.ok(isNearInteger(centered.renderedCssHeight * 2));

    // Pan beyond maxPanX clamps cleanly to left edge (renderedLeft === 0)
    const pannedLeft = computeStageViewportMetrics({
      displayWidth: 400,
      displayHeight: 800,
      frameWidth: 1920,
      frameHeight: 1080,
      dpr: 2,
      state: {
        scaleMode: "cover",
        customPhysicalScale: 1.0,
        panOffset: { x: 9999, y: 9999 },
      },
    });
    assert.equal(pannedLeft.panOffset.x, pannedLeft.maxPanX);
    assert.equal(pannedLeft.panOffset.y, 0);
    assert.ok(Math.abs(pannedLeft.renderedLeft) <= 0.5);

    const topLeft = projectClientToStageNorm({
      clientX: 0,
      clientY: 0,
      viewportClientLeft: 0,
      viewportClientTop: 0,
      viewportClientWidth: 400,
      viewportClientHeight: 800,
      metrics: pannedLeft,
    });
    assert.ok(Math.abs(topLeft.nx) < 1e-3);
    assert.equal(topLeft.ny, 0);
  });

  void it("supports 180deg upside-down stage rotation without swapping dimensions and inverts pointer/delta axes", () => {
    assert.equal(normalizeStageRotationDeg(180), 180);
    assert.equal(normalizeStageRotationDeg(270), -90);
    assert.deepEqual(rotateDeltaForStage(12, -8, 180), { dx: -12, dy: 8 });
    assert.deepEqual(rotateDeltaForStage(12, -8, 90), { dx: -8, dy: -12 });
    assert.deepEqual(rotateDeltaForStage(12, -8, -90), { dx: 8, dy: 12 });

    const metrics = computeStageViewportMetrics({
      displayWidth: 1600,
      displayHeight: 900,
      frameWidth: 1920,
      frameHeight: 1080,
      dpr: 1,
      state: {
        scaleMode: "adaptive",
        customPhysicalScale: 1.0,
        panOffset: { x: 0, y: 0 },
      },
      cssRotated90: 180,
    });
    assert.equal(metrics.renderedCssWidth, 1600);
    assert.equal(metrics.renderedCssHeight, 900);

    // Top-left of physical screen (0,0) maps to bottom-right (1,1) of 180deg rotated remote stage
    const topLeft = projectClientToStageNorm({
      clientX: 100,
      clientY: 50,
      viewportClientLeft: 100,
      viewportClientTop: 50,
      viewportClientWidth: 1600,
      viewportClientHeight: 900,
      metrics,
      cssRotated90: 180,
    });
    assert.equal(topLeft.nx, 1);
    assert.equal(topLeft.ny, 1);

    const quarter = projectClientToStageNorm({
      clientX: 100 + 400,
      clientY: 50 + 225,
      viewportClientLeft: 100,
      viewportClientTop: 50,
      viewportClientWidth: 1600,
      viewportClientHeight: 900,
      metrics,
      cssRotated90: 180,
    });
    assert.ok(Math.abs(quarter.nx - 0.75) < 1e-9);
    assert.ok(Math.abs(quarter.ny - 0.75) < 1e-9);
  });

  void it("cancels synthetic native recenter warp vector while keeping 500Hz user movement delta", () => {
    const warp = { at: 1000, fromX: 1520, fromY: 540, targetX: 960, targetY: 540 };
    // Exact center-snap vector (-560, 0) plus +18px real outward user movement -> (+18, -3)
    const matched = compensateNativeRecenterWarpDelta({
      rawMoveX: -542,
      rawMoveY: -3,
      clientX: 1005, // moved >28px past center during async IPC on a 500Hz mouse
      clientY: 537,
      nowMs: 1030,
      warp,
    });
    assert.equal(matched.consumedWarp, true);
    assert.equal(matched.expiredWarp, false);
    assert.equal(matched.moveX, 18);
    assert.equal(matched.moveY, -3);

    // Small unrelated movement while IPC is still in flight does NOT consume warp
    const small = compensateNativeRecenterWarpDelta({
      rawMoveX: 12,
      rawMoveY: 2,
      clientX: 1532,
      clientY: 542,
      nowMs: 1008,
      warp,
    });
    assert.equal(small.consumedWarp, false);
    assert.equal(small.expiredWarp, false);
    assert.equal(small.moveX, 12);
    assert.equal(small.moveY, 2);

    // Delayed warp arrival (350ms, within 600ms window) is still suppressed
    const delayed = compensateNativeRecenterWarpDelta({
      rawMoveX: -560,
      rawMoveY: 0,
      clientX: 960,
      clientY: 540,
      nowMs: 1350,
      warp,
    });
    assert.equal(delayed.consumedWarp, true);
    assert.equal(delayed.expiredWarp, false);
    assert.equal(delayed.moveX, 0);
    assert.equal(delayed.moveY, 0);

    // Expired warp (>=600ms) is dropped cleanly
    const expired = compensateNativeRecenterWarpDelta({
      rawMoveX: -560,
      rawMoveY: 0,
      clientX: 960,
      clientY: 540,
      nowMs: 1650,
      warp,
    });
    assert.equal(expired.consumedWarp, false);
    assert.equal(expired.expiredWarp, true);
  });

  void it("disables unlocked edge auto-pan while any mouse button is held", () => {
    assert.equal(
      shouldAllowUnlockedEdgeAutoPan({
        isLocked: false,
        active: true,
        buttons: 0,
        handToolActive: false,
        spacePanHeld: false,
        isMobile: false,
      }),
      true
    );
    assert.equal(
      shouldAllowUnlockedEdgeAutoPan({
        isLocked: false,
        active: true,
        buttons: 1,
        handToolActive: false,
        spacePanHeld: false,
        isMobile: false,
      }),
      false
    );
    assert.equal(
      shouldAllowUnlockedEdgeAutoPan({
        isLocked: true,
        active: true,
        buttons: 0,
        handToolActive: false,
        spacePanHeld: false,
        isMobile: false,
      }),
      false
    );
  });

  void it("excludes passive unlocked mouse hover from visual-mutating desktop input", () => {
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "move",
        pointerType: "mouse",
        buttons: 0,
        heldButtons: 0,
        relativeMouseLocked: false,
        remoteCursorEmbedded: false,
      }),
      false
    );
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "down",
        pointerType: "mouse",
        buttons: 1,
        heldButtons: 0,
        relativeMouseLocked: false,
        remoteCursorEmbedded: false,
      }),
      true
    );
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "move",
        pointerType: "mouse",
        buttons: 1,
        heldButtons: 1,
        relativeMouseLocked: false,
        remoteCursorEmbedded: false,
      }),
      true
    );
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "move",
        pointerType: "mouse",
        buttons: 0,
        heldButtons: 0,
        relativeMouseLocked: true,
        remoteCursorEmbedded: false,
      }),
      true
    );
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "move",
        pointerType: "mouse",
        buttons: 0,
        heldButtons: 0,
        relativeMouseLocked: false,
        remoteCursorEmbedded: true,
      }),
      true
    );
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "move",
        pointerType: "touch",
        buttons: 0,
        heldButtons: 0,
        relativeMouseLocked: false,
        remoteCursorEmbedded: false,
        desktopTouchMode: "trackpad",
      }),
      false
    );
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "move",
        pointerType: "touch",
        buttons: 0,
        heldButtons: 0,
        relativeMouseLocked: false,
        remoteCursorEmbedded: false,
        desktopTouchMode: "touch",
      }),
      false
    );
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "move",
        pointerType: "touch",
        buttons: 0,
        heldButtons: 1,
        relativeMouseLocked: false,
        remoteCursorEmbedded: false,
        desktopTouchMode: "trackpad",
      }),
      true
    );
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "move",
        pointerType: "touch",
        buttons: 0,
        heldButtons: 0,
        relativeMouseLocked: false,
        remoteCursorEmbedded: false,
        desktopTouchMode: "multitouch",
      }),
      true
    );
    assert.equal(
      isVisualMutatingDesktopPointerInput({
        activeIsDesktop: true,
        phase: "down",
        pointerType: "touch",
        buttons: 0,
        heldButtons: 0,
        relativeMouseLocked: false,
        remoteCursorEmbedded: false,
        desktopTouchMode: "trackpad",
      }),
      true
    );
  });

  void it("sizes actual_1_1 to logicalFrameWidth/Height when stream is temporarily QoS-downscaled with matching aspect ratio", () => {
    const metrics = computeStageViewportMetrics({
      displayWidth: 1920,
      displayHeight: 1080,
      frameWidth: 1280,
      frameHeight: 720,
      logicalFrameWidth: 1920,
      logicalFrameHeight: 1080,
      dpr: 1,
      state: {
        scaleMode: "actual_1_1",
        customPhysicalScale: 1.0,
        panOffset: { x: 0, y: 0 },
      },
    });
    assert.equal(metrics.renderedCssWidth, 1920);
    assert.equal(metrics.renderedCssHeight, 1080);
    assert.equal(metrics.renderedLeft, 0);
    assert.equal(metrics.renderedTop, 0);
    assert.equal(metrics.isOverflowing, false);
    assert.equal(metrics.isPixelated, false);
  });

  void it("keeps backing frameWidth/Height in actual_1_1 when logical aspect ratio mismatches", () => {
    const metrics = computeStageViewportMetrics({
      displayWidth: 1920,
      displayHeight: 1080,
      frameWidth: 1280,
      frameHeight: 720,
      logicalFrameWidth: 1600,
      logicalFrameHeight: 1200,
      dpr: 1,
      state: {
        scaleMode: "actual_1_1",
        customPhysicalScale: 1.0,
        panOffset: { x: 0, y: 0 },
      },
    });
    assert.equal(metrics.renderedCssWidth, 1280);
    assert.equal(metrics.renderedCssHeight, 720);
    assert.equal(metrics.renderedLeft, 320);
    assert.equal(metrics.renderedTop, 180);
    assert.equal(metrics.isPixelated, true);
  });

  void it("keeps backing frameWidth/Height in actual_1_1 when logicalFrameWidth is absent or not larger", () => {
    const absent = computeStageViewportMetrics({
      displayWidth: 1920,
      displayHeight: 1080,
      frameWidth: 1280,
      frameHeight: 720,
      dpr: 1,
      state: {
        scaleMode: "actual_1_1",
        customPhysicalScale: 1.0,
        panOffset: { x: 0, y: 0 },
      },
    });
    assert.equal(absent.renderedCssWidth, 1280);
    assert.equal(absent.renderedCssHeight, 720);

    const smaller = computeStageViewportMetrics({
      displayWidth: 1920,
      displayHeight: 1080,
      frameWidth: 1920,
      frameHeight: 1080,
      logicalFrameWidth: 1280,
      logicalFrameHeight: 720,
      dpr: 1,
      state: {
        scaleMode: "actual_1_1",
        customPhysicalScale: 1.0,
        panOffset: { x: 0, y: 0 },
      },
    });
    assert.equal(smaller.renderedCssWidth, 1920);
    assert.equal(smaller.renderedCssHeight, 1080);
    assert.equal(smaller.isPixelated, true);
  });
});
