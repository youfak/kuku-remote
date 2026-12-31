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
  describeRemoteGamepadBackend,
  formatGamepadButtons,
  gamepadSignature,
  isGamepadSnapshotActive,
  quantizeGamepadAxis,
  quantizeGamepadTrigger,
  VIGEMBUS_DOWNLOAD_URL,
} from "./gamepadBridge.ts";

await describe("gamepadBridge", async () => {
  await it("quantizes analog axes with deadzone and clamps bounds", () => {
    assert.equal(quantizeGamepadAxis(0.05), 0);
    assert.equal(quantizeGamepadAxis(-0.079), 0);
    assert.equal(quantizeGamepadAxis(1.5), 32767);
    assert.equal(quantizeGamepadAxis(-1.2), -32767);
    assert.equal(quantizeGamepadTrigger(0.01), 0);
    assert.equal(quantizeGamepadTrigger(1), 65535);
  });

  await it("formats W3C button bitmasks and builds stable wire signatures", () => {
    const mask = (1 << 0) | (1 << 4) | (1 << 12) | (1 << 16);
    assert.deepEqual(formatGamepadButtons(mask), ["A", "LB", "D↑", "Guide"]);
    const sig = gamepadSignature({
      buttons: mask,
      lx: 12000,
      ly: -12000,
      rx: 0,
      ry: 0,
      lt: 0,
      rt: 65535,
    });
    assert.equal(sig, `${mask}:12000:-12000:0:0:0:65535`);
    assert.equal(
      isGamepadSnapshotActive({
        buttons: 0,
        lx: 0,
        ly: 0,
        rx: 0,
        ry: 0,
        lt: 0,
        rt: 0,
      }),
      false
    );
    assert.equal(
      isGamepadSnapshotActive({
        buttons: 0,
        lx: 5000,
        ly: 0,
        rx: 0,
        ry: 0,
        lt: 0,
        rt: 0,
      }),
      true
    );
  });

  await it("classifies remote host gamepad capabilities for explicit guidance (BUG-D09-02)", () => {
    assert.deepEqual(
      describeRemoteGamepadBackend({
        gamepad: true,
        virtual_gamepad_slots: 4,
        gamepad_backend: "vigem_x360",
      }),
      { kind: "virtual_ready", backend: "vigem_x360", slots: 4 }
    );

    assert.deepEqual(
      describeRemoteGamepadBackend({
        gamepad: false,
        virtual_gamepad_slots: 0,
        gamepad_backend: "vigem_missing",
      }),
      {
        kind: "driver_missing",
        backend: "vigem_missing",
        slots: 0,
        downloadUrl: VIGEMBUS_DOWNLOAD_URL,
      }
    );

    assert.deepEqual(
      describeRemoteGamepadBackend({
        gamepad: true,
        virtual_gamepad_slots: 0,
        gamepad_backend: "macos_desktop_fallback",
      }),
      {
        kind: "desktop_fallback",
        backend: "macos_desktop_fallback",
        slots: 0,
      }
    );
  });
});
