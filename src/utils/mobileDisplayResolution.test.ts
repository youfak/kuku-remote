import {
  clampDisplayDimsByEdge,
  DEFAULT_DESKTOP_FALLBACK_MODES,
  mergeMobileResolutionModes,
  shouldAutoResizeForOrientation,
} from "./mobileDisplayResolution.ts";

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it } = (await import(NODE_TEST_SPEC)) as {
  describe: (name: string, fn: () => void | Promise<void>) => void;
  it: (name: string, fn: () => void | Promise<void>) => void;
};
const assert = ((await import(NODE_ASSERT_SPEC)) as {
  default: {
    equal: (actual: unknown, expected: unknown, message?: string) => void;
    deepEqual: (actual: unknown, expected: unknown, message?: string) => void;
    ok: (value: unknown, message?: string) => void;
  };
}).default;

describe("mobileDisplayResolution", () => {
  it("contains all 16 curated desktop fallback presets", () => {
    assert.equal(DEFAULT_DESKTOP_FALLBACK_MODES.length, 16);
    assert.deepEqual(
      [DEFAULT_DESKTOP_FALLBACK_MODES[0].width, DEFAULT_DESKTOP_FALLBACK_MODES[0].height],
      [1280, 720]
    );
    assert.deepEqual(
      [DEFAULT_DESKTOP_FALLBACK_MODES[15].width, DEFAULT_DESKTOP_FALLBACK_MODES[15].height],
      [3840, 2160]
    );
  });

  it("clamps dimensions by long/short edge while preserving portrait and landscape orientation", () => {
    assert.deepEqual(clampDisplayDimsByEdge(1600, 2560), [1600, 2560]);
    assert.deepEqual(clampDisplayDimsByEdge(2560, 1600), [2560, 1600]);
    assert.deepEqual(clampDisplayDimsByEdge(3840, 2160), [3840, 2160]);
    assert.deepEqual(clampDisplayDimsByEdge(2160, 3840), [2160, 3840]);
    assert.deepEqual(clampDisplayDimsByEdge(400, 300), [800, 600]);
    assert.deepEqual(clampDisplayDimsByEdge(300, 400), [600, 800]);
    const [overW, overH] = clampDisplayDimsByEdge(5120, 2880);
    assert.equal(overW, 3840);
    assert.equal(overH, 2160);
    const [overPortW, overPortH] = clampDisplayDimsByEdge(2880, 5120);
    assert.equal(overPortW, 2160);
    assert.equal(overPortH, 3840);
    assert.equal(overPortW % 2, 0);
    assert.equal(overPortH % 2, 0);
  });

  it("detects orientation flips and >2% relative size mismatches", () => {
    assert.equal(shouldAutoResizeForOrientation([1920, 1080], [1080, 1920]), true);
    assert.equal(shouldAutoResizeForOrientation([1600, 2560], [2560, 1600]), true);
    assert.equal(shouldAutoResizeForOrientation([1920, 1080], [1920, 1080]), false);
    assert.equal(shouldAutoResizeForOrientation([1920, 1080], [1900, 1070]), false);
    assert.equal(shouldAutoResizeForOrientation([1920, 1080], [2560, 1440]), true);
    assert.equal(shouldAutoResizeForOrientation([0, 0], [1920, 1080]), false);
  });

  it("merges fallback presets when host returns <=1 mode and injects landscape swap for portrait current", () => {
    const merged = mergeMobileResolutionModes(
      [{ width: 1600, height: 2560, is_native: true }],
      [1600, 2560],
      [1600, 2560]
    );
    const keys = merged.map((m) => `${m.width}x${m.height}`);
    assert.ok(keys.includes("1600x2560"));
    assert.ok(keys.includes("2560x1600"));
    assert.ok(keys.includes("1920x1080"));
    assert.ok(keys.includes("3840x2160"));
    assert.equal(new Set(keys).size, keys.length);
    for (let i = 1; i < merged.length; i++) {
      assert.ok(merged[i - 1].width * merged[i - 1].height >= merged[i].width * merged[i].height);
    }
  });

  it("preserves host mode list without flooding presets when host returns multiple modes", () => {
    const merged = mergeMobileResolutionModes(
      [
        { width: 1920, height: 1080, is_native: true },
        { width: 1280, height: 720, is_native: false },
      ],
      [1920, 1080],
      [1280, 720]
    );
    assert.equal(merged.length, 2);
    assert.equal(`${merged[0].width}x${merged[0].height}`, "1920x1080");
    assert.equal(`${merged[1].width}x${merged[1].height}`, "1280x720");
  });
});
