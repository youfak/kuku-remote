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
  WORKSPACE_RAIL_COLLAPSED_KEY,
  loadWorkspaceRailCollapsed,
  saveWorkspaceRailCollapsed,
  shouldExitWallFullscreenOnEscape,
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
});
