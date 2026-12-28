import {
  TOUCH_KEY_CATALOG,
  formatKeyBindingDisplay,
  listTouchKeyCatalogByCategory,
  parseComboLabels,
  parseStickFourKeys,
  resolveTouchKeySpec,
} from "./touchKeymapCatalog.ts";

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it } = (await import(NODE_TEST_SPEC)) as {
  describe: (name: string, fn: () => void | Promise<void>) => void;
  it: (name: string, fn: () => void | Promise<void>) => void;
};
const assert = ((await import(NODE_ASSERT_SPEC)) as {
  default: {
    equal: (a: unknown, b: unknown, msg?: string) => void;
    deepEqual: (a: unknown, b: unknown, msg?: string) => void;
    ok: (v: unknown, msg?: string) => void;
  };
}).default;

describe("touchKeymapCatalog", () => {
  it("contains unique semantic labels across keyboard, mouse, and gamepad", () => {
    const labels = new Set<string>();
    for (const spec of TOUCH_KEY_CATALOG) {
      assert.ok(!labels.has(spec.label), `duplicate label: ${spec.label}`);
      labels.add(spec.label);
    }
    assert.ok(labels.has("W"));
    assert.ok(labels.has("MOUSE_LEFT"));
    assert.ok(labels.has("MOUSE_FORWARD"));
    assert.ok(labels.has("GAMEPAD_A"));
    assert.ok(labels.has("GAMEPAD_RT"));
  });

  it("resolves aliases case-insensitively", () => {
    assert.equal(resolveTouchKeySpec("esc")?.label, "ESCAPE");
    assert.equal(resolveTouchKeySpec("ctrl")?.label, "CTRL_LEFT");
    assert.equal(resolveTouchKeySpec("lmb")?.mouseButtonMask, 0x01);
    assert.equal(resolveTouchKeySpec("mouse_secondary")?.label, "MOUSE_RIGHT");
    assert.equal(resolveTouchKeySpec("button_l1")?.label, "GAMEPAD_LB");
    assert.equal(resolveTouchKeySpec("dpad_up")?.label, "GAMEPAD_DPAD_UP");
    assert.equal(resolveTouchKeySpec("nonexistent_key"), null);
  });

  it("parses combo labels deduplicated up to maxKeys", () => {
    const specs = parseComboLabels("ctrl+shift_left+CTRL_LEFT+a+space", 4);
    assert.deepEqual(
      specs.map((s) => s.label),
      ["CTRL_LEFT", "SHIFT_LEFT", "A", "SPACE"]
    );
  });

  it("parses 4-direction joystick bindings with WASD fallback", () => {
    const arrows = parseStickFourKeys("ARROW_UP+ARROW_LEFT+ARROW_DOWN+ARROW_RIGHT");
    assert.deepEqual(
      arrows.map((s) => s.label),
      ["ARROW_UP", "ARROW_LEFT", "ARROW_DOWN", "ARROW_RIGHT"]
    );
    const fb = parseStickFourKeys("INVALID");
    assert.deepEqual(
      fb.map((s) => s.label),
      ["W", "A", "S", "D"]
    );
  });

  it("formats concise display caps for Windows and macOS targets", () => {
    assert.equal(formatKeyBindingDisplay("W+A+S+D"), "WASD");
    assert.equal(formatKeyBindingDisplay("CTRL_LEFT+C"), "Ctrl+C");
    assert.equal(formatKeyBindingDisplay("META_LEFT+C", false), "Win+C");
    assert.equal(formatKeyBindingDisplay("META_LEFT+C", true), "\u2318+C");
    assert.equal(formatKeyBindingDisplay("MOUSE_LEFT"), "LMB");
  });

  it("groups catalog entries by picker category", () => {
    const groups = listTouchKeyCatalogByCategory();
    assert.equal(groups.length, 9);
    assert.equal(groups[0].category, "common");
    assert.ok(groups[0].items.length >= 16);
  });
});
