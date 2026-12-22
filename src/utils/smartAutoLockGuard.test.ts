import {
  canAutoLockSmartCursor,
  SMART_AUTO_LOCK_DEBOUNCE_MS,
  SMART_AUTO_LOCK_ESCAPE_COOLDOWN_MS,
  SMART_AUTO_LOCK_HINT_CLEAR_MS,
  type SmartAutoLockCheckInput,
} from "./smartAutoLockGuard.ts";

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it } = (await import(NODE_TEST_SPEC)) as {
  describe: (name: string, fn: () => void | Promise<void>) => void;
  it: (name: string, fn: () => void | Promise<void>) => void;
};
const assert = ((await import(NODE_ASSERT_SPEC)) as {
  default: {
    equal: (actual: unknown, expected: unknown, message?: string) => void;
  };
}).default;

const BASE_INPUT: SmartAutoLockCheckInput = {
  isMobile: false,
  desktopCursorMode: "smart",
  isDesktopTarget: true,
  viewOnly: false,
  hasFocus: true,
  pointerInsideCanvas: true,
  hasOpenOverlay: false,
  paused: false,
  nowMs: 10000,
  cooldownUntilMs: 0,
};

describe("smartAutoLockGuard", () => {
  it("exports expected timing constants", () => {
    assert.equal(SMART_AUTO_LOCK_DEBOUNCE_MS, 250);
    assert.equal(SMART_AUTO_LOCK_ESCAPE_COOLDOWN_MS, 8000);
    assert.equal(SMART_AUTO_LOCK_HINT_CLEAR_MS, 1500);
  });

  it("allows smart auto-lock only when all gates pass", () => {
    assert.equal(canAutoLockSmartCursor(BASE_INPUT), true);
    assert.equal(
      canAutoLockSmartCursor({ ...BASE_INPUT, nowMs: 5000, cooldownUntilMs: 5000 }),
      true
    );
  });

  it("blocks on mobile clients", () => {
    assert.equal(canAutoLockSmartCursor({ ...BASE_INPUT, isMobile: true }), false);
  });

  it("blocks on non-smart cursor modes", () => {
    assert.equal(canAutoLockSmartCursor({ ...BASE_INPUT, desktopCursorMode: "controller" }), false);
    assert.equal(canAutoLockSmartCursor({ ...BASE_INPUT, desktopCursorMode: "locked" }), false);
  });

  it("blocks on non-desktop targets and view-only sessions", () => {
    assert.equal(canAutoLockSmartCursor({ ...BASE_INPUT, isDesktopTarget: false }), false);
    assert.equal(canAutoLockSmartCursor({ ...BASE_INPUT, viewOnly: true }), false);
  });

  it("blocks when window is unfocused, pointer is outside canvas, or an overlay is open", () => {
    assert.equal(canAutoLockSmartCursor({ ...BASE_INPUT, hasFocus: false }), false);
    assert.equal(canAutoLockSmartCursor({ ...BASE_INPUT, pointerInsideCanvas: false }), false);
    assert.equal(canAutoLockSmartCursor({ ...BASE_INPUT, hasOpenOverlay: true }), false);
  });

  it("blocks while paused or inside the escape cooldown window", () => {
    assert.equal(canAutoLockSmartCursor({ ...BASE_INPUT, paused: true }), false);
    assert.equal(
      canAutoLockSmartCursor({ ...BASE_INPUT, nowMs: 4999, cooldownUntilMs: 5000 }),
      false
    );
    assert.equal(
      canAutoLockSmartCursor({ ...BASE_INPUT, nowMs: 5001, cooldownUntilMs: 5000 }),
      true
    );
  });
});
