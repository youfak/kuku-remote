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
  void it("floors auto maxHeightPx at 1080p for a 1080p host in a 1240x780 window on a 1920x1080 display", () => {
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
    assert.equal(res.maxHeightPx, 1080);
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
});
