import { resolveStreamQualityWire } from "../types/remote.ts";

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

void describe("resolveStreamQualityWire", () => {
  void it("preserves native 1:1 output (maxHeightPx=null) instead of downscaling to 720p for a 1080p host in a 1240x780 window on a 1920x1080 display", () => {
    const res = resolveStreamQualityWire("auto", {
      viewerPhysicalShortPx: 1080,
      viewerPhysicalLongPx: 1920,
      stageViewportShortPx: 780,
      stageViewportLongPx: 1240,
      targetWidthPx: 1920,
      targetHeightPx: 1080,
      isRelay: true,
    });
    assert.equal(res.wirePreset, "auto");
    assert.equal(res.maxHeightPx, null);
  });

  void it("returns maxHeightPx=null for non-LAN overlay 1:1 non-16:9 host (e.g. 1920x1020) to avoid host-side resampling blur (fb_df9c2f06)", () => {
    const res = resolveStreamQualityWire("auto", {
      isLan: false,
      isRelay: false,
      dataSaver: false,
      viewerPhysicalShortPx: 1080,
      viewerPhysicalLongPx: 1920,
      stageViewportShortPx: 1020,
      stageViewportLongPx: 1920,
      targetWidthPx: 1920,
      targetHeightPx: 1020,
    });
    assert.deepEqual(res, { wirePreset: "auto", maxHeightPx: null });
  });

  void it("still caps ultra-high (>4320p) hosts to 4320px even when demand matches 1:1", () => {
    const res = resolveStreamQualityWire("auto", {
      isLan: false,
      viewerPhysicalShortPx: 4800,
      viewerPhysicalLongPx: 8532,
      stageViewportShortPx: 4800,
      stageViewportLongPx: 8532,
      targetWidthPx: 8532,
      targetHeightPx: 4800,
    });
    assert.deepEqual(res, { wirePreset: "auto", maxHeightPx: 4320 });
  });

  void it("caps a 4K host in a 1240x780 window on a 1920x1080 display to 1080p instead of 720p", () => {
    const res = resolveStreamQualityWire("auto", {
      viewerPhysicalShortPx: 1080,
      viewerPhysicalLongPx: 1920,
      stageViewportShortPx: 780,
      stageViewportLongPx: 1240,
      targetWidthPx: 3840,
      targetHeightPx: 2160,
      isRelay: true,
    });
    assert.equal(res.wirePreset, "auto");
    assert.equal(res.maxHeightPx, 1080);
  });

  void it("still allows 720p on low-resolution (<1080p) viewer displays", () => {
    const res = resolveStreamQualityWire("auto", {
      viewerPhysicalShortPx: 720,
      viewerPhysicalLongPx: 1280,
      stageViewportShortPx: 720,
      stageViewportLongPx: 1240,
      targetWidthPx: 1920,
      targetHeightPx: 1080,
      isRelay: true,
    });
    assert.equal(res.wirePreset, "auto");
    assert.equal(res.maxHeightPx, 720);
  });

  void it("preserves auto wirePreset when forceNative1To1 is true so BBR and bitrate caps remain active", () => {
    const res = resolveStreamQualityWire("auto", {
      forceNative1To1: true,
      viewerPhysicalShortPx: 1080,
      viewerPhysicalLongPx: 1920,
      stageViewportShortPx: 1080,
      stageViewportLongPx: 1920,
      targetWidthPx: 3840,
      targetHeightPx: 2160,
      isRelay: false,
    });
    assert.deepEqual(res, { wirePreset: "auto", maxHeightPx: null });
  });

  void it("keeps dataSaver cap active cleanly even with forceNative1To1", () => {
    const res = resolveStreamQualityWire("auto", {
      dataSaver: true,
      forceNative1To1: true,
      viewerPhysicalShortPx: 1440,
      viewerPhysicalLongPx: 2560,
      targetWidthPx: 3840,
      targetHeightPx: 2160,
      isRelay: true,
    });
    assert.equal(res.wirePreset, "auto");
    assert.ok(res.maxHeightPx !== null && res.maxHeightPx <= 1080);
  });

  void it("caps mobile LAN 3840x2560 (Level 6.0) hosts safely within Level 5.2 hardware decode limits (fb_6f3dceab)", () => {
    const res = resolveStreamQualityWire("auto", {
      isMobile: true,
      isLan: true,
      viewerPhysicalShortPx: 1220,
      viewerPhysicalLongPx: 2712,
      targetWidthPx: 3840,
      targetHeightPx: 2560,
    });
    assert.equal(res.wirePreset, "auto");
    assert.equal(res.maxHeightPx, 1440);
    const scaledW = Math.round((3840 * res.maxHeightPx!) / 2560);
    assert.ok(scaledW * res.maxHeightPx! <= 3840 * 2160);
  });

  void it("caps mobile pinch-zoom forceNative1To1 on 3840x2560 and ultrawide 5120x2160 hosts", () => {
    const zoomRes = resolveStreamQualityWire("auto", {
      isMobile: true,
      isLan: true,
      forceNative1To1: true,
      viewerPhysicalShortPx: 1080,
      viewerPhysicalLongPx: 2400,
      targetWidthPx: 3840,
      targetHeightPx: 2560,
    });
    assert.deepEqual(zoomRes, { wirePreset: "auto", maxHeightPx: 1440 });

    const ultrawideRes = resolveStreamQualityWire("auto", {
      isMobile: true,
      isLan: true,
      viewerPhysicalShortPx: 1200,
      viewerPhysicalLongPx: 2600,
      targetWidthPx: 5120,
      targetHeightPx: 2160,
    });
    assert.equal(ultrawideRes.wirePreset, "auto");
    assert.ok(ultrawideRes.maxHeightPx !== null && ultrawideRes.maxHeightPx <= 1440);
    const scaledUwW = Math.round((5120 * ultrawideRes.maxHeightPx!) / 2160);
    assert.ok(scaledUwW <= 4096 && scaledUwW * ultrawideRes.maxHeightPx! <= 3840 * 2160);
  });

  void it("preserves desktop LAN 1:1 native output (maxHeightPx=null) for 3840x2560 hosts", () => {
    const res = resolveStreamQualityWire("auto", {
      isMobile: false,
      isLan: true,
      viewerPhysicalShortPx: 1440,
      viewerPhysicalLongPx: 2560,
      targetWidthPx: 3840,
      targetHeightPx: 2560,
    });
    assert.deepEqual(res, { wirePreset: "auto", maxHeightPx: null });
  });

  void it("does not cap normal 1080p / 1440p / 4K (3840x2160) mobile LAN streams", () => {
    for (const [w, h] of [
      [1920, 1080],
      [2560, 1440],
      [3840, 2160],
    ]) {
      const res = resolveStreamQualityWire("auto", {
        isMobile: true,
        isLan: true,
        viewerPhysicalShortPx: 1080,
        viewerPhysicalLongPx: 2400,
        targetWidthPx: w,
        targetHeightPx: h,
      });
      assert.deepEqual(
        res,
        { wirePreset: "auto", maxHeightPx: null },
        `mobile LAN ${w}x${h} should remain native`
      );
    }
  });

  void it("enforces dynamic hwDecodeMaxHeightCapPx across auto and explicit presets", () => {
    assert.deepEqual(
      resolveStreamQualityWire("auto", {
        isLan: true,
        isMobile: true,
        targetWidthPx: 3840,
        targetHeightPx: 2160,
        hwDecodeMaxHeightCapPx: 1080,
      }),
      { wirePreset: "auto", maxHeightPx: 1080 }
    );
    assert.deepEqual(
      resolveStreamQualityWire("original", {
        hwDecodeMaxHeightCapPx: 1440,
      }),
      { wirePreset: "original", maxHeightPx: 1440 }
    );
    assert.deepEqual(
      resolveStreamQualityWire("p720", {
        hwDecodeMaxHeightCapPx: 1440,
      }),
      { wirePreset: "smooth", maxHeightPx: 720 }
    );
  });
});
