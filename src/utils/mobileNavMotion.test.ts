interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  resolveControlCenterPageDepth,
  resolveMobileSectionMotion,
  resolveSheetSubmenuMotion,
  shouldUseCenteredMobileAssistFab,
} from "./mobileNavMotion.ts";

describe("mobileNavMotion", () => {
  it("computes directional horizontal tab motion from 5-slot mobile tab order", () => {
    assert.equal(resolveMobileSectionMotion("devices", "apps"), "tab-fwd");
    assert.equal(resolveMobileSectionMotion("devices", "assist"), "tab-fwd");
    // Left-swipe quick-jump "Transfer" on a device card jumps 0 -> 3 with forward slide
    assert.equal(resolveMobileSectionMotion("devices", "transfer"), "tab-fwd");
    assert.equal(resolveMobileSectionMotion("transfer", "settings"), "tab-fwd");

    assert.equal(resolveMobileSectionMotion("settings", "transfer"), "tab-back");
    assert.equal(resolveMobileSectionMotion("transfer", "devices"), "tab-back");
    assert.equal(resolveMobileSectionMotion("assist", "devices"), "tab-back");
    assert.equal(resolveMobileSectionMotion("devices", "devices"), "none");
  });

  it("uses push/pop between Me (settings) and Plugin Center (plugins)", () => {
    assert.equal(resolveMobileSectionMotion("settings", "plugins"), "push");
    assert.equal(resolveMobileSectionMotion("plugins", "settings"), "pop");
    assert.equal(resolveMobileSectionMotion("plugins", "devices"), "tab-back");
  });

  it("disables horizontal tab motion when entering or leaving immersive stage/terminal", () => {
    assert.equal(resolveMobileSectionMotion("devices", "stage"), "none");
    assert.equal(resolveMobileSectionMotion("stage", "devices"), "none");
    assert.equal(resolveMobileSectionMotion("devices", "terminal"), "none");
    assert.equal(resolveMobileSectionMotion("terminal", "transfer"), "none");
  });

  it("resolves monotonic push/pop depth across MobileControlCenter submenus", () => {
    const mainD = resolveControlCenterPageDepth("main");
    const displayD = resolveControlCenterPageDepth("display");
    const moreD = resolveControlCenterPageDepth("more");
    const networkD = resolveControlCenterPageDepth("network");
    const shortcutsD = resolveControlCenterPageDepth("shortcuts", false);
    const shortcutsEditorD = resolveControlCenterPageDepth("shortcuts", true);

    assert.equal(resolveSheetSubmenuMotion(mainD, displayD), "push");
    assert.equal(resolveSheetSubmenuMotion(displayD, mainD), "pop");
    assert.equal(resolveSheetSubmenuMotion(mainD, networkD), "push");
    assert.equal(resolveSheetSubmenuMotion(moreD, networkD), "push");
    assert.equal(resolveSheetSubmenuMotion(networkD, moreD), "pop");
    assert.equal(resolveSheetSubmenuMotion(networkD, mainD), "pop");
    assert.equal(resolveSheetSubmenuMotion(shortcutsD, shortcutsEditorD), "push");
    assert.equal(resolveSheetSubmenuMotion(shortcutsEditorD, shortcutsD), "pop");
    assert.equal(resolveSheetSubmenuMotion(displayD, moreD), "none");
  });

  it("uses prominent [+] FAB only when total mobile tabs are odd AND Remote Assist is symmetrically centered", () => {
    // 4 tabs (`设备 | 远程协助 | 文件 | 我的`): even count, off-center -> uniform peer tab (`false`)
    assert.equal(
      shouldUseCenteredMobileAssistFab({
        beforeAssistExtraCount: 0,
        afterAssistExtraCount: 0,
      }),
      false
    );
    // 5 tabs (`设备 | 应用 | [+] 远程协助 | 文件 | 我的`): odd count, 2 left == 2 right -> centered FAB (`true`)
    assert.equal(
      shouldUseCenteredMobileAssistFab({
        beforeAssistExtraCount: 1,
        afterAssistExtraCount: 0,
      }),
      true
    );
    // 6 tabs (`2 left, 3 right`): even count -> uniform peer tab (`false`)
    assert.equal(
      shouldUseCenteredMobileAssistFab({
        beforeAssistExtraCount: 1,
        afterAssistExtraCount: 1,
      }),
      false
    );
    // 5 tabs but asymmetric (`1 left, 3 right`): off-center -> uniform peer tab (`false`)
    assert.equal(
      shouldUseCenteredMobileAssistFab({
        beforeAssistExtraCount: 0,
        afterAssistExtraCount: 1,
      }),
      false
    );
    // 7 tabs symmetric (`3 left, 3 right`): odd & centered -> centered FAB (`true`)
    assert.equal(
      shouldUseCenteredMobileAssistFab({
        beforeAssistExtraCount: 2,
        afterAssistExtraCount: 1,
      }),
      true
    );
  });
});
