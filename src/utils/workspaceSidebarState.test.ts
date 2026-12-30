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
  WORKSPACE_COLLAPSED_RAIL_WIDTH_PX,
  WORKSPACE_RAIL_COLLAPSED_KEY,
  formatWorkspaceRailAriaKeyShortcuts,
  formatWorkspaceRailShortcutLabel,
  isAppleShortcutPlatform,
  isEditableKeyboardTarget,
  loadWorkspaceRailCollapsed,
  resolveWorkspaceRailVisibility,
  saveWorkspaceRailCollapsed,
  selectCollapsedRailQuickDevices,
  shouldExitWallFullscreenOnEscape,
  shouldToggleWorkspaceRailOnKeydown,
  type StorageLike,
} from "./workspaceSidebarState.ts";

function makeMemoryStorage(): StorageLike {
  const map = new Map<string, string>();
  return {
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => {
      map.set(k, v);
    },
  };
}

describe("workspaceSidebarState", () => {
  it("persists collapsed preference safely and defaults to expanded", () => {
    const store = makeMemoryStorage();
    assert.equal(loadWorkspaceRailCollapsed(null), false);
    assert.equal(loadWorkspaceRailCollapsed(store), false);

    saveWorkspaceRailCollapsed(true, store);
    assert.equal(store.getItem(WORKSPACE_RAIL_COLLAPSED_KEY), "1");
    assert.equal(loadWorkspaceRailCollapsed(store), true);

    saveWorkspaceRailCollapsed(false, store);
    assert.equal(store.getItem(WORKSPACE_RAIL_COLLAPSED_KEY), "0");
    assert.equal(loadWorkspaceRailCollapsed(store), false);

    store.setItem(WORKSPACE_RAIL_COLLAPSED_KEY, "true");
    assert.equal(loadWorkspaceRailCollapsed(store), true);
  });

  it("handles throwing storage cleanly without crashing", () => {
    const broken: StorageLike = {
      getItem: () => {
        throw new Error("denied");
      },
      setItem: () => {
        throw new Error("quota");
      },
    };
    assert.equal(loadWorkspaceRailCollapsed(broken), false);
    saveWorkspaceRailCollapsed(true, broken);
  });

  it("exits screen wall fullscreen on Escape only when no dialog or popover is open", () => {
    assert.equal(
      shouldExitWallFullscreenOnEscape({
        wallFullscreen: true,
        hasOpenDialog: false,
        hasOpenPopover: false,
      }),
      true
    );
    assert.equal(
      shouldExitWallFullscreenOnEscape({
        wallFullscreen: false,
        hasOpenDialog: false,
        hasOpenPopover: false,
      }),
      false
    );
    assert.equal(
      shouldExitWallFullscreenOnEscape({
        wallFullscreen: true,
        hasOpenDialog: true,
        hasOpenPopover: false,
      }),
      false
    );
    assert.equal(
      shouldExitWallFullscreenOnEscape({
        wallFullscreen: true,
        hasOpenDialog: false,
        hasOpenPopover: true,
      }),
      false
    );
  });

  it("keeps the 64px collapsed rail interactive and reserves 0px/inert strictly for wall fullscreen", () => {
    assert.deepEqual(
      resolveWorkspaceRailVisibility({ railCollapsed: false, wallFullscreen: false }),
      {
        isIconRailMode: false,
        isRailHiddenFromAssistiveTech: false,
        railColumnWidthPx: null,
      }
    );
    assert.deepEqual(
      resolveWorkspaceRailVisibility({ railCollapsed: true, wallFullscreen: false }),
      {
        isIconRailMode: true,
        isRailHiddenFromAssistiveTech: false,
        railColumnWidthPx: WORKSPACE_COLLAPSED_RAIL_WIDTH_PX,
      }
    );
    assert.deepEqual(
      resolveWorkspaceRailVisibility({ railCollapsed: false, wallFullscreen: true }),
      {
        isIconRailMode: false,
        isRailHiddenFromAssistiveTech: true,
        railColumnWidthPx: 0,
      }
    );
    assert.deepEqual(
      resolveWorkspaceRailVisibility({ railCollapsed: true, wallFullscreen: true }),
      {
        isIconRailMode: false,
        isRailHiddenFromAssistiveTech: true,
        railColumnWidthPx: 0,
      }
    );
  });

  it("selects top 4 prioritized devices for collapsed quick-switch stack and computes overflow", () => {
    assert.deepEqual(selectCollapsedRailQuickDevices([]), {
      pinned: [],
      overflowCount: 0,
      totalCount: 0,
    });
    assert.deepEqual(selectCollapsedRailQuickDevices(["mac", "win", "android"]), {
      pinned: ["mac", "win", "android"],
      overflowCount: 0,
      totalCount: 3,
    });
    assert.deepEqual(
      selectCollapsedRailQuickDevices(["d1", "d2", "d3", "d4", "d5", "d6", "d7"]),
      {
        pinned: ["d1", "d2", "d3", "d4"],
        overflowCount: 3,
        totalCount: 7,
      }
    );
  });

  it("formats platform shortcut hints and toggles rail on Cmd+B / Ctrl+B without hijacking inputs or modals", () => {
    assert.equal(isAppleShortcutPlatform("MacIntel"), true);
    assert.equal(isAppleShortcutPlatform("Win32"), false);
    assert.equal(formatWorkspaceRailShortcutLabel(true), "⌘B");
    assert.equal(formatWorkspaceRailShortcutLabel(false), "Ctrl+B");
    assert.equal(formatWorkspaceRailAriaKeyShortcuts(true), "Meta+B");
    assert.equal(formatWorkspaceRailAriaKeyShortcuts(false), "Control+B");

    assert.equal(isEditableKeyboardTarget(null), false);
    assert.equal(isEditableKeyboardTarget({ tagName: "INPUT" } as unknown as EventTarget), true);
    assert.equal(
      isEditableKeyboardTarget({ tagName: "DIV", isContentEditable: true } as unknown as EventTarget),
      true
    );
    assert.equal(
      isEditableKeyboardTarget({
        tagName: "SPAN",
        closest: (sel: string) => (sel.includes(".xterm") ? {} : null),
      } as unknown as EventTarget),
      true
    );

    const baseMac = {
      key: "b",
      metaKey: true,
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      isMac: true,
      wallFullscreen: false,
      hasOpenDialog: false,
      isEditableTarget: false,
    };
    assert.equal(shouldToggleWorkspaceRailOnKeydown(baseMac), true);
    assert.equal(shouldToggleWorkspaceRailOnKeydown({ ...baseMac, key: "B" }), true);
    // macOS must not hijack Ctrl+B (readline backward-char)
    assert.equal(
      shouldToggleWorkspaceRailOnKeydown({ ...baseMac, metaKey: false, ctrlKey: true }),
      false
    );
    // Windows / Linux uses Ctrl+B
    assert.equal(
      shouldToggleWorkspaceRailOnKeydown({
        ...baseMac,
        isMac: false,
        metaKey: false,
        ctrlKey: true,
      }),
      true
    );
    // Blocked when wallFullscreen, open dialog, editable target, repeat, or extra modifiers
    assert.equal(shouldToggleWorkspaceRailOnKeydown({ ...baseMac, wallFullscreen: true }), false);
    assert.equal(shouldToggleWorkspaceRailOnKeydown({ ...baseMac, hasOpenDialog: true }), false);
    assert.equal(shouldToggleWorkspaceRailOnKeydown({ ...baseMac, isEditableTarget: true }), false);
    assert.equal(shouldToggleWorkspaceRailOnKeydown({ ...baseMac, shiftKey: true }), false);
    assert.equal(shouldToggleWorkspaceRailOnKeydown({ ...baseMac, altKey: true }), false);
    assert.equal(shouldToggleWorkspaceRailOnKeydown({ ...baseMac, repeat: true }), false);
  });
});
