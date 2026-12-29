interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  adaptHidForTargetDesktop,
  isClipboardCopyPollChord,
  isPrimaryClipboardChord,
  modifierBitForDomCode,
  modifierMaskForDomCodes,
  normalizeModifiersForKeyUp,
  reconcileStaleHeldModifiers,
  resolveKeyboardEventHid,
  shouldSwapMacWinChords,
  SmartHybridMetaController,
} from "./hidKeyMap.ts";
import { WIN_TO_MAC_MODIFIER_PRESETS } from "./stageViewportPreferences.ts";

describe("hidKeyMap modifier reconciliation & anti-sticky guards", () => {
  it("evicts stale AltLeft when KeyF arrives with alt=false (Windows -> macOS lost/raced Alt keyup)", () => {
    const held = new Map<string, number>([["AltLeft", 0xe2]]);
    const stale = reconcileStaleHeldModifiers(
      held,
      { ctrl: false, shift: false, alt: false, meta: false },
      { exemptCode: "KeyF" }
    );
    assert.deepEqual(stale, [0xe2]);
    assert.equal(held.size, 0);
  });

  it("evicts adapted remote HID usage for stale ControlLeft on Windows -> macOS smart mapping", () => {
    // On Windows -> macOS with smartMacWinMap=true, physical ControlLeft was sent as macOS MetaLeft (0xE3).
    const held = new Map<string, number>([
      ["ControlLeft", 0xe3],
      ["AltRight", 0xe6],
    ]);
    const stale = reconcileStaleHeldModifiers(
      held,
      { ctrl: false, shift: false, alt: true, meta: false },
      { exemptCode: "KeyF" }
    );
    assert.deepEqual(stale, [0xe3]);
    assert.equal(held.has("ControlLeft"), false);
    assert.equal(held.get("AltRight"), 0xe6);
  });

  it("preserves virtual sticky modifiers and exempts the currently processed key", () => {
    const held = new Map<string, number>([
      ["AltLeft", 0xe2],
      ["ShiftLeft", 0xe1],
    ]);
    const stale = reconcileStaleHeldModifiers(
      held,
      { ctrl: false, shift: false, alt: false, meta: false },
      { exemptCode: "AltLeft", stickyMask: 0x02 }
    );
    assert.deepEqual(stale, []);
    assert.equal(held.get("AltLeft"), 0xe2);
    assert.equal(held.get("ShiftLeft"), 0xe1);
  });

  it("strips stale self-modifier bit on AltLeft keyup unless AltRight or sticky Alt is still active", () => {
    const emptyHeld = new Map<string, number>();
    assert.equal(normalizeModifiersForKeyUp(0x04, "AltLeft", emptyHeld, 0), 0x00);
    assert.equal(normalizeModifiersForKeyUp(0x06, "AltLeft", emptyHeld, 0), 0x02);
    assert.equal(normalizeModifiersForKeyUp(0x04, "AltLeft", emptyHeld, 0x04), 0x04);

    const rightStillHeld = new Map<string, number>([["AltRight", 0xe6]]);
    assert.equal(normalizeModifiersForKeyUp(0x04, "AltLeft", rightStillHeld, 0), 0x04);
  });

  it("identifies modifier DOM codes accurately and preserves Alt across Mac/Win adaptation", () => {
    assert.equal(modifierBitForDomCode("AltLeft"), 0x04);
    assert.equal(modifierBitForDomCode("AltRight"), 0x04);
    assert.equal(modifierBitForDomCode("ControlLeft"), 0x01);
    assert.equal(modifierBitForDomCode("ShiftRight"), 0x02);
    assert.equal(modifierBitForDomCode("MetaLeft"), 0x08);
    assert.equal(modifierBitForDomCode("KeyF"), 0);

    const adaptedAlt = adaptHidForTargetDesktop(0xe2, 0x04, "mac_os_desktop", true);
    assert.deepEqual(adaptedAlt, { usage: 0xe2, modifiers: 0x04 });
  });

  it("maps Command <-> Win directly when smartMacWinMap=false and evaluates clipboard chords cleanly", () => {
    // Direct mode (`smartMacWinMap=false`): MetaLeft (0xE3) stays 0xE3 (Win), ControlLeft (0xE0) stays 0xE0 (Ctrl)
    assert.deepEqual(adaptHidForTargetDesktop(0xe3, 0x08, "windows_desktop", false), {
      usage: 0xe3,
      modifiers: 0x08,
    });
    assert.deepEqual(adaptHidForTargetDesktop(0xe0, 0x01, "windows_desktop", false), {
      usage: 0xe0,
      modifiers: 0x01,
    });

    // Mac -> Windows in direct mode: Cmd+V (adaptedModifiers=0x08) is NOT primary paste -> passes through as Win+V
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "windows_desktop",
        adaptedModifiers: 0x08,
        rawCtrl: false,
        rawMeta: true,
        rawAlt: false,
        rawShift: false,
        localMac: true,
      }),
      false
    );
    // Mac -> Windows in direct mode: Ctrl+V (adaptedModifiers=0x01) IS primary paste
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "windows_desktop",
        adaptedModifiers: 0x01,
        rawCtrl: true,
        rawMeta: false,
        rawAlt: false,
        rawShift: false,
        localMac: true,
      }),
      true
    );
    // Mac -> Windows in swap mode (`smartMacWinMap=true`): Cmd+V adapts to Ctrl (0x01) -> IS primary paste
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "windows_desktop",
        adaptedModifiers: 0x01,
        rawCtrl: false,
        rawMeta: true,
        rawAlt: false,
        rawShift: false,
        localMac: true,
      }),
      true
    );
    // Windows -> macOS in direct mode: Win+V (0x08) IS primary paste, Ctrl+V (0x01) is NOT
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "mac_os_desktop",
        adaptedModifiers: 0x08,
        rawCtrl: false,
        rawMeta: true,
        rawAlt: false,
        rawShift: false,
        localMac: false,
      }),
      true
    );
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "mac_os_desktop",
        adaptedModifiers: 0x01,
        rawCtrl: true,
        rawMeta: false,
        rawAlt: false,
        rawShift: false,
        localMac: false,
      }),
      false
    );
    // macOS -> macOS: Cmd+V (0x08) IS primary paste
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "mac_os_desktop",
        adaptedModifiers: 0x08,
        rawCtrl: false,
        rawMeta: true,
        rawAlt: false,
        rawShift: false,
        localMac: true,
      }),
      true
    );
    // Android / KuKuVM non-desktop target: Cmd+V on Mac or Ctrl+V on Win triggers clipboard sync
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: false,
        targetNodeKind: "android_device",
        adaptedModifiers: 0x08,
        rawCtrl: false,
        rawMeta: true,
        rawAlt: false,
        rawShift: false,
        localMac: true,
      }),
      true
    );
  });

  it("handles SmartHybridMetaController: standalone Cmd tap -> Win, Cmd+C/V/A/Click -> Ctrl", () => {
    assert.equal(shouldSwapMacWinChords("smart_hybrid"), true);
    assert.equal(shouldSwapMacWinChords("swap_cmd_ctrl"), true);
    assert.equal(shouldSwapMacWinChords("direct"), false);

    const ctrl = new SmartHybridMetaController();
    assert.equal(
      ctrl.isActive({ mode: "smart_hybrid", targetNodeKind: "windows_desktop", localMac: true }),
      true
    );
    assert.equal(
      ctrl.isActive({ mode: "smart_hybrid", targetNodeKind: "mac_os_desktop", localMac: true }),
      false
    );
    assert.equal(
      ctrl.isActive({ mode: "direct", targetNodeKind: "windows_desktop", localMac: true }),
      false
    );

    // 1. Standalone MetaLeft tap -> defers down, emits tap_win (0xE3) on up
    assert.equal(ctrl.onMetaKeyDown("MetaLeft", false, 0x05), "defer");
    assert.equal(ctrl.onMetaKeyDown("MetaLeft", true, 0x05), "ignore");
    assert.deepEqual(ctrl.onMetaKeyUp("MetaLeft", 0x05), {
      kind: "tap_win",
      usage: 0xe3,
      lockFlags: 0x05,
    });

    // 2. MetaLeft + KeyC -> promotes to CtrlLeft (0xE0) on KeyC, releases 0xE0 on MetaLeft up (NO Win tap)
    assert.equal(ctrl.onMetaKeyDown("MetaLeft", false, 0x01), "defer");
    assert.deepEqual(ctrl.promoteForChord(), {
      domCode: "MetaLeft",
      ctrlUsage: 0xe0,
      lockFlags: 0x01,
    });
    assert.equal(ctrl.promoteForChord(), null);
    assert.deepEqual(ctrl.onMetaKeyUp("MetaLeft", 0x01), {
      kind: "release_ctrl",
      domCode: "MetaLeft",
      usage: 0xe0,
      lockFlags: 0x01,
    });

    // 3. MetaLeft + KeyV (clipboard paste) -> markConsumedByClipboardPaste() -> noop on up (NO Win tap)
    assert.equal(ctrl.onMetaKeyDown("MetaLeft", false, 0x01), "defer");
    assert.equal(ctrl.markConsumedByClipboardPaste(), true);
    assert.deepEqual(ctrl.onMetaKeyUp("MetaLeft", 0x01), { kind: "noop" });

    // 4. MetaLeft + pointer click (`promoteForChord()`) -> promotes to CtrlLeft
    assert.equal(ctrl.onMetaKeyDown("OSLeft", false, 0), "defer");
    assert.deepEqual(ctrl.promoteForChord(), {
      domCode: "MetaLeft",
      ctrlUsage: 0xe0,
      lockFlags: 0,
    });
    assert.deepEqual(ctrl.onMetaKeyUp("OSLeft", 0), {
      kind: "release_ctrl",
      domCode: "MetaLeft",
      usage: 0xe0,
      lockFlags: 0,
    });

    // 5. MetaRight tap -> tap_win (0xE7); MetaRight + KeyA -> CtrlRight (0xE4)
    assert.equal(ctrl.onMetaKeyDown("MetaRight", false, 0), "defer");
    assert.deepEqual(ctrl.onMetaKeyUp("MetaRight", 0), {
      kind: "tap_win",
      usage: 0xe7,
      lockFlags: 0,
    });
    assert.equal(ctrl.onMetaKeyDown("MetaRight", false, 0), "defer");
    assert.deepEqual(ctrl.promoteForChord(), {
      domCode: "MetaRight",
      ctrlUsage: 0xe4,
      lockFlags: 0,
    });
    assert.deepEqual(ctrl.onMetaKeyUp("MetaRight", 0), {
      kind: "release_ctrl",
      domCode: "MetaRight",
      usage: 0xe4,
      lockFlags: 0,
    });

    // 6. reconcileMetaReleased(false) & reset() clear pending state cleanly without firing Win tap
    assert.equal(ctrl.onMetaKeyDown("MetaLeft", false, 0), "defer");
    assert.equal(ctrl.reconcileMetaReleased(false), null);
    assert.equal(ctrl.onMetaKeyUp("MetaLeft", 0), null);

    assert.equal(ctrl.onMetaKeyDown("MetaLeft", false, 0), "defer");
    ctrl.promoteForChord();
    assert.deepEqual(ctrl.reconcileMetaReleased(false), {
      domCode: "MetaLeft",
      usage: 0xe0,
    });

    assert.equal(ctrl.onMetaKeyDown("MetaLeft", false, 0), "defer");
    ctrl.reset();
    assert.equal(ctrl.onMetaKeyUp("MetaLeft", 0), null);
  });

  it("resolves numeric keyCode fallbacks for arrows, navigation keys, and F1..F12 when code/key are blanked", () => {
    const cases: Array<[number, string, number]> = [
      [33, "PageUp", 0x4b],
      [34, "PageDown", 0x4e],
      [35, "End", 0x4d],
      [36, "Home", 0x4a],
      [37, "ArrowLeft", 0x50],
      [38, "ArrowUp", 0x52],
      [39, "ArrowRight", 0x4f],
      [40, "ArrowDown", 0x51],
      [45, "Insert", 0x49],
      [46, "Delete", 0x4c],
      [112, "F1", 0x3a],
      [115, "F4", 0x3d],
      [123, "F12", 0x45],
    ];
    for (const [keyCode, expectedCode, expectedUsage] of cases) {
      assert.deepEqual(resolveKeyboardEventHid({ code: "", key: "", keyCode }), {
        code: expectedCode,
        usage: expectedUsage,
      });
      assert.deepEqual(
        resolveKeyboardEventHid({ code: "", key: "Unidentified", keyCode }),
        { code: expectedCode, usage: expectedUsage }
      );
    }
    // Canonical code/key still takes precedence over keyCode
    assert.deepEqual(
      resolveKeyboardEventHid({ code: "ArrowUp", key: "ArrowUp", keyCode: 40 }),
      { code: "ArrowUp", usage: 0x52 }
    );
  });

  it("applies customizable Win/Linux -> Mac physical modifier presets, custom maps, and Shift preservation", () => {
    // 1. Default preset (`Ctrl->Command`, `Win->Control`, `Alt->Option`) for Left & Right modifiers + chords
    const defMap = WIN_TO_MAC_MODIFIER_PRESETS.default;
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe0, 0x01, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: defMap,
      }),
      { usage: 0xe3, modifiers: 0x08 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe4, 0x01, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: defMap,
      }),
      { usage: 0xe7, modifiers: 0x08 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe3, 0x08, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: defMap,
      }),
      { usage: 0xe0, modifiers: 0x01 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe7, 0x08, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: defMap,
      }),
      { usage: 0xe4, modifiers: 0x01 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe2, 0x04, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: defMap,
      }),
      { usage: 0xe2, modifiers: 0x04 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe6, 0x04, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: defMap,
      }),
      { usage: 0xe6, modifiers: 0x04 }
    );

    // 2. Physical Mac preset (`Ctrl->Control`, `Win->Option`, `Alt->Command`) - fb_e8735d84ecde490fa0af0bf691ba0e9e
    const physMap = WIN_TO_MAC_MODIFIER_PRESETS.physical_mac;
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe0, 0x01, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0xe0, modifiers: 0x01 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe4, 0x01, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0xe4, modifiers: 0x01 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe3, 0x08, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0xe2, modifiers: 0x04 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe7, 0x08, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0xe6, modifiers: 0x04 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe2, 0x04, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0xe3, modifiers: 0x08 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe6, 0x04, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0xe7, modifiers: 0x08 }
    );
    // Physical Mac chords: Alt+C/V/Space/Tab -> Cmd+..., Win+Left -> Opt+Left, Alt+Shift+4 -> Cmd+Shift+4
    assert.deepEqual(
      adaptHidForTargetDesktop(0x06, 0x04, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0x06, modifiers: 0x08 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0x50, 0x08, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0x50, modifiers: 0x04 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0x21, 0x04 | 0x02, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0x21, modifiers: 0x08 | 0x02 }
    );
    // Ctrl+Alt+Q -> Ctrl+Cmd+Q, Ctrl+Win+Q -> Ctrl+Opt+Q
    assert.deepEqual(
      adaptHidForTargetDesktop(0x14, 0x01 | 0x04, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0x14, modifiers: 0x01 | 0x08 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0x14, 0x01 | 0x08, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0x14, modifiers: 0x01 | 0x04 }
    );

    // 3. Direct preset (`Ctrl->Control`, `Win->Command`, `Alt->Option`)
    const directMap = WIN_TO_MAC_MODIFIER_PRESETS.direct;
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe0, 0x01, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: directMap,
      }),
      { usage: 0xe0, modifiers: 0x01 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe3, 0x08, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: directMap,
      }),
      { usage: 0xe3, modifiers: 0x08 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe2, 0x04, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: directMap,
      }),
      { usage: 0xe2, modifiers: 0x04 }
    );

    // 4. Arbitrary custom map (`Ctrl->Option`, `Win->Command`, `Alt->Control`) + Shift untouched
    const customMap = { ctrl: "option", meta: "command", alt: "control" } as const;
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe0, 0x01 | 0x02, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: customMap,
      }),
      { usage: 0xe2, modifiers: 0x04 | 0x02 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe1, 0x02, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: customMap,
      }),
      { usage: 0xe1, modifiers: 0x02 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe5, 0x02, "mac_os_desktop", true, {
        localMac: false,
        winToMacModifierMap: customMap,
      }),
      { usage: 0xe5, modifiers: 0x02 }
    );

    // 5. Does NOT affect Mac->Windows or same-OS sessions
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe2, 0x04, "windows_desktop", true, {
        localMac: true,
        winToMacModifierMap: physMap,
      }),
      { usage: 0xe2, modifiers: 0x04 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe2, 0x04, "windows_desktop", true, {
        localMac: false,
        winToMacModifierMap: physMap,
      }),
      { usage: 0xe2, modifiers: 0x04 }
    );
    assert.deepEqual(
      adaptHidForTargetDesktop(0xe2, 0x04, "mac_os_desktop", true, {
        localMac: true,
        winToMacModifierMap: physMap,
      }),
      { usage: 0xe2, modifiers: 0x04 }
    );

    // 6. Legacy 4-argument call remains backward compatible (smartMacWinMap=true/false)
    const legacyAdapted = adaptHidForTargetDesktop(0xe2, 0x04, "mac_os_desktop", true);
    assert.deepEqual(legacyAdapted, { usage: 0xe2, modifiers: 0x04 });

    // 7. isPrimaryClipboardChord supports Alt -> Command when targeting mac_os_desktop
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "mac_os_desktop",
        adaptedModifiers: 0x08, // Alt+C/V adapted to Command (0x08)
        rawCtrl: false,
        rawMeta: false,
        rawAlt: true,
        rawShift: false,
        localMac: false,
      }),
      true
    );
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "mac_os_desktop",
        adaptedModifiers: 0x0a, // Alt+Shift+V -> Cmd+Shift+V (Paste & Match Style, NOT plain paste)
        rawCtrl: false,
        rawMeta: false,
        rawAlt: true,
        rawShift: true,
        localMac: false,
      }),
      false
    );
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "mac_os_desktop",
        adaptedModifiers: 0x0c, // Alt+Win+V -> Cmd+Opt+V
        rawCtrl: false,
        rawMeta: true,
        rawAlt: true,
        rawShift: false,
        localMac: false,
      }),
      false
    );
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "mac_os_desktop",
        adaptedModifiers: 0x01, // Ctrl+V in physical_mac -> Ctrl+V on Mac
        rawCtrl: true,
        rawMeta: false,
        rawAlt: false,
        rawShift: false,
        localMac: false,
      }),
      false
    );
    assert.equal(
      isPrimaryClipboardChord({
        isDesktopTarget: true,
        targetNodeKind: "mac_os_desktop",
        adaptedModifiers: 0x04, // Win+V in physical_mac -> Opt+V on Mac
        rawCtrl: false,
        rawMeta: true,
        rawAlt: false,
        rawShift: false,
        localMac: false,
      }),
      false
    );
  });

  it("matches desktop copy/cut poll chords including terminal Ctrl+Shift+C/X without affecting paste", () => {
    const base = {
      isDesktopTarget: true,
      targetNodeKind: "linux_desktop" as const,
      rawCtrl: false,
      rawMeta: false,
      rawAlt: false,
      rawShift: false,
      localMac: false,
    };

    // Ctrl+C / Ctrl+X
    assert.equal(isClipboardCopyPollChord({ ...base, adaptedModifiers: 0x01, rawCtrl: true, code: "KeyC" }), true);
    assert.equal(isClipboardCopyPollChord({ ...base, adaptedModifiers: 0x01, rawCtrl: true, code: "KeyX" }), true);

    // Terminal Ctrl+Shift+C / Ctrl+Shift+X (both 4-bit DOM and 8-bit HID right-side masks)
    assert.equal(
      isClipboardCopyPollChord({ ...base, adaptedModifiers: 0x03, rawCtrl: true, rawShift: true, code: "KeyC" }),
      true
    );
    assert.equal(
      isClipboardCopyPollChord({ ...base, adaptedModifiers: 0x30, rawCtrl: true, rawShift: true, code: "KeyX" }),
      true
    );

    // CUA Ctrl+Insert / Shift+Delete
    assert.equal(
      isClipboardCopyPollChord({ ...base, adaptedModifiers: 0x01, rawCtrl: true, code: "Insert" }),
      true
    );
    assert.equal(
      isClipboardCopyPollChord({ ...base, adaptedModifiers: 0x02, rawShift: true, code: "Delete" }),
      true
    );

    // Rejected chords: Ctrl+Alt+C, Ctrl+Shift+V, non-desktop Ctrl+Shift+C
    assert.equal(
      isClipboardCopyPollChord({ ...base, adaptedModifiers: 0x05, rawCtrl: true, rawAlt: true, code: "KeyC" }),
      false
    );
    assert.equal(
      isClipboardCopyPollChord({ ...base, adaptedModifiers: 0x07, rawCtrl: true, rawShift: true, rawAlt: true, code: "KeyC" }),
      false
    );
    assert.equal(
      isClipboardCopyPollChord({ ...base, adaptedModifiers: 0x03, rawCtrl: true, rawShift: true, code: "KeyV" }),
      false
    );
    assert.equal(
      isClipboardCopyPollChord({
        ...base,
        isDesktopTarget: false,
        targetNodeKind: "android_device",
        adaptedModifiers: 0x03,
        rawCtrl: true,
        rawShift: true,
        code: "KeyC",
      }),
      false
    );

    // Guardrail: isPrimaryClipboardChord MUST stay false for Ctrl+Shift+V
    assert.equal(
      isPrimaryClipboardChord({
        ...base,
        adaptedModifiers: 0x03,
        rawCtrl: true,
        rawShift: true,
      }),
      false
    );
  });

  it("computes modifierMaskForDomCodes and preserves natively swallowed modifiers during DOM reconciliation", () => {
    assert.equal(modifierMaskForDomCodes([]), 0);
    assert.equal(modifierMaskForDomCodes(["KeyA", "Space"]), 0);
    assert.equal(modifierMaskForDomCodes(["ShiftLeft", "AltRight"]), 0x06);
    assert.equal(modifierMaskForDomCodes(["ControlRight", "MetaLeft", "KeyC"]), 0x09);

    const held = new Map<string, number>([
      ["ShiftLeft", 0xe1],
      ["AltLeft", 0xe2],
    ]);
    const stale = reconcileStaleHeldModifiers(
      held,
      { ctrl: false, shift: false, alt: false, meta: false },
      { exemptCode: "ControlLeft", nativeSwallowedMask: modifierMaskForDomCodes(["ShiftLeft"]) }
    );
    assert.deepEqual(stale, [0xe2]);
    assert.equal(held.has("ShiftLeft"), true);
    assert.equal(held.has("AltLeft"), false);
  });
});
