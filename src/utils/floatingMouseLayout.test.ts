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
  computeDraggedFloatingCoord,
  DEFAULT_MOUSE_BTN_LAYOUT,
  parseSavedMouseBtnLayout,
  resolveInitialWheelGroupCoord,
} from "./floatingMouseLayout.ts";

await describe("floatingMouseLayout", async () => {
  await it("preserves legacy left/right storage while leaving wheelGroup undefined until customized", () => {
    const legacyJson = JSON.stringify({
      portrait: { left: { xPct: 22, yPct: 68 }, right: { xPct: 22, yPct: 76 } },
      landscape: { left: { xPct: 40, yPct: 70 }, right: { xPct: 52, yPct: 70 } },
    });
    const parsed = parseSavedMouseBtnLayout(legacyJson);
    assert.deepEqual(parsed.portrait.left, { xPct: 22, yPct: 68 });
    assert.deepEqual(parsed.portrait.right, { xPct: 22, yPct: 76 });
    assert.equal(parsed.portrait.wheelGroup, undefined);
    assert.equal(parsed.landscape.wheelGroup, undefined);
  });

  await it("loads and clamps persisted wheelGroup coordinates across orientations", () => {
    const savedJson = JSON.stringify({
      portrait: {
        left: { xPct: 24, yPct: 70 },
        right: { xPct: 24, yPct: 78 },
        wheelGroup: { xPct: 78.4, yPct: 74.2 },
      },
      landscape: {
        left: { xPct: 30, yPct: 72 },
        right: { xPct: 42, yPct: 72 },
        wheelGroup: { xPct: 99, yPct: 2 },
      },
    });
    const parsed = parseSavedMouseBtnLayout(savedJson);
    assert.deepEqual(parsed.portrait.wheelGroup, { xPct: 78.4, yPct: 74.2 });
    assert.deepEqual(parsed.landscape.wheelGroup, { xPct: 96, yPct: 5 });
    assert.deepEqual(parseSavedMouseBtnLayout("{broken"), DEFAULT_MOUSE_BTN_LAYOUT);
  });

  await it("resolves zero-jump initial wheelGroup anchor from DOM offsets and clamps composite bounds", () => {
    // 390x844 portrait viewport with default right:12, bottom:148 for a 106x112 wheelGroup:
    // offsetLeft = 390 - 12 - 106 = 272 -> center X = 325 (83.333%)
    // offsetTop  = 844 - 148 - 112 = 584 -> center Y = 640 (75.829%)
    const start = resolveInitialWheelGroupCoord(
      undefined,
      {
        layerWidth: 390,
        layerHeight: 844,
        groupOffsetLeft: 272,
        groupOffsetTop: 584,
        groupWidth: 106,
        groupHeight: 112,
      },
      false
    );

    const zeroMove = computeDraggedFloatingCoord({
      which: "middle",
      startCoord: start,
      rawDx: 0,
      rawDy: 0,
      cssRotDeg: 0,
      spanW: 390,
      spanH: 844,
      isLandscapeStage: false,
      groupWidthPx: 106,
      groupHeightPx: 112,
    });
    assert.deepEqual(zeroMove, { xPct: 83.3, yPct: 75.8 });

    // Dragging hard to the left edge clamps so the 106px-wide group never clips off-screen (>= 4px margin)
    const hardLeft = computeDraggedFloatingCoord({
      which: "middle",
      startCoord: start,
      rawDx: -400,
      rawDy: -100,
      cssRotDeg: 0,
      spanW: 390,
      spanH: 844,
      isLandscapeStage: false,
      groupWidthPx: 106,
      groupHeightPx: 112,
    });
    assert.equal(hardLeft.xPct, 14.6);
    assert.equal(hardLeft.yPct, 64);
  });

  await it("allows left/right floating buttons to hug landscape fullscreen edges with 4px margin", () => {
    const hardLeft = computeDraggedFloatingCoord({
      which: "left",
      startCoord: { xPct: 50, yPct: 50 },
      rawDx: -999,
      rawDy: -999,
      cssRotDeg: 0,
      spanW: 924,
      spanH: 426,
      isLandscapeStage: true,
    });
    const hardRight = computeDraggedFloatingCoord({
      which: "right",
      startCoord: { xPct: 50, yPct: 50 },
      rawDx: 999,
      rawDy: 999,
      cssRotDeg: 0,
      spanW: 924,
      spanH: 426,
      isLandscapeStage: true,
    });
    assert.equal(hardLeft.xPct, 3);
    assert.equal(hardLeft.yPct, 6.6);
    assert.equal(hardRight.xPct, 97);
    assert.equal(hardRight.yPct, 93.4);
  });

  await it("projects pointer delta accurately when stage is CSS-rotated 90 degrees", () => {
    const movedRot90 = computeDraggedFloatingCoord({
      which: "middle",
      startCoord: { xPct: 50, yPct: 50 },
      rawDx: -39, // effDy = -rawDx = +39 (+10% on spanH=390)
      rawDy: -84.4, // effDx = rawDy = -84.4 (-10% on spanW=844)
      cssRotDeg: 90,
      spanW: 844,
      spanH: 390,
      isLandscapeStage: true,
      groupWidthPx: 106,
      groupHeightPx: 92,
    });
    assert.deepEqual(movedRot90, { xPct: 40, yPct: 60 });
  });
});
