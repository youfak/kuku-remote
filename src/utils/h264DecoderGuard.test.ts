import {
  computeNextHardwareDecodeCapHeight,
  HW_DECODE_CAP_EXCEEDED_COOLDOWN_MS,
  shouldTriggerHardwareDecodeCapExceeded,
} from "./h264Decoder.ts";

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

void describe("h264Decoder hardware decode cap guard (fb_6f3dceab)", () => {
  void it("steps down hardware decode maxHeightPx from 2560 -> 1440 -> 1080 -> 720 -> null", () => {
    assert.equal(computeNextHardwareDecodeCapHeight(2560, null), 1440);
    assert.equal(computeNextHardwareDecodeCapHeight(2160, null), 1440);
    assert.equal(computeNextHardwareDecodeCapHeight(1440, null), 1080);
    assert.equal(computeNextHardwareDecodeCapHeight(2560, 1440), 1080);
    assert.equal(computeNextHardwareDecodeCapHeight(1080, 1080), 720);
    assert.equal(computeNextHardwareDecodeCapHeight(720, 720), null);
    assert.equal(computeNextHardwareDecodeCapHeight(720, null), null);
  });

  void it("triggers host downscale on Android 3840x2560 reopen_same streak >= 2 and throttles duplicates within 4s", () => {
    const streak1 = shouldTriggerHardwareDecodeCapExceeded({
      action: "reopen_same",
      streak: 1,
      width: 3840,
      height: 2560,
      allowSoftwareFallback: false,
      isAndroid: true,
      hardwareAcceleration: "prefer-hardware",
      lastKey: "",
      lastEmittedAtMs: 0,
      nowMs: 1_500,
    });
    assert.equal(streak1.trigger, false);

    const streak2 = shouldTriggerHardwareDecodeCapExceeded({
      action: "reopen_same",
      streak: 2,
      width: 3840,
      height: 2560,
      allowSoftwareFallback: false,
      isAndroid: true,
      hardwareAcceleration: "prefer-hardware",
      lastKey: "",
      lastEmittedAtMs: 0,
      nowMs: 3_000,
    });
    assert.deepEqual(streak2, { trigger: true, nextKey: "3840x2560" });

    // Throttled for the same resolution within cooldown window
    const streak3TooSoon = shouldTriggerHardwareDecodeCapExceeded({
      action: "reopen_same",
      streak: 3,
      width: 3840,
      height: 2560,
      allowSoftwareFallback: false,
      isAndroid: true,
      hardwareAcceleration: "prefer-hardware",
      lastKey: "3840x2560",
      lastEmittedAtMs: 3_000,
      nowMs: 3_000 + HW_DECODE_CAP_EXCEEDED_COOLDOWN_MS - 100,
    });
    assert.equal(streak3TooSoon.trigger, false);

    // Allowed again after cooldown expires if host still did not downscale
    const streak4AfterCooldown = shouldTriggerHardwareDecodeCapExceeded({
      action: "reopen_same",
      streak: 4,
      width: 3840,
      height: 2560,
      allowSoftwareFallback: false,
      isAndroid: true,
      hardwareAcceleration: "prefer-hardware",
      lastKey: "3840x2560",
      lastEmittedAtMs: 3_000,
      nowMs: 3_000 + HW_DECODE_CAP_EXCEEDED_COOLDOWN_MS,
    });
    assert.equal(streak4AfterCooldown.trigger, true);

    // Fires immediately when a new (stepped-down) resolution also stalls
    const newResStall = shouldTriggerHardwareDecodeCapExceeded({
      action: "reopen_same",
      streak: 2,
      width: 2160,
      height: 1440,
      allowSoftwareFallback: false,
      isAndroid: true,
      hardwareAcceleration: "prefer-hardware",
      lastKey: "3840x2560",
      lastEmittedAtMs: 3_000,
      nowMs: 4_200,
    });
    assert.deepEqual(newResStall, { trigger: true, nextKey: "2160x1440" });
  });

  void it("does not trigger on desktop when software fallback is allowed or at 720p", () => {
    assert.equal(
      shouldTriggerHardwareDecodeCapExceeded({
        action: "reopen_same",
        streak: 3,
        width: 3840,
        height: 2560,
        allowSoftwareFallback: true,
        isAndroid: false,
        hardwareAcceleration: "prefer-hardware",
        lastKey: "",
        lastEmittedAtMs: 0,
        nowMs: 5_000,
      }).trigger,
      false
    );
    assert.equal(
      shouldTriggerHardwareDecodeCapExceeded({
        action: "reopen_same",
        streak: 3,
        width: 1280,
        height: 720,
        allowSoftwareFallback: false,
        isAndroid: true,
        hardwareAcceleration: "prefer-hardware",
        lastKey: "",
        lastEmittedAtMs: 0,
        nowMs: 5_000,
      }).trigger,
      false
    );
  });
});
