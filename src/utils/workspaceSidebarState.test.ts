interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  ok(value: unknown, message?: string): void;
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
  pickPreferredVmTarget,
  resolveWorkspaceRailVisibility,
  saveWorkspaceRailCollapsed,
  selectCollapsedRailQuickDevices,
  shouldExitWallFullscreenOnEscape,
  shouldToggleWorkspaceRailOnKeydown,
  summarizeDashboardDeviceCounts,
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

  it("counts each KuKuVM host as strictly 1 device slot regardless of VM instance count", () => {
    // 1 online KuKuVM host (even with 5 VMs inside) + 2 desktops (1 online) + 1 phone (online)
    assert.deepEqual(
      summarizeDashboardDeviceCounts({
        vmHostsOnlineFlags: [true],
        desktopHostsOnlineFlags: [true, false],
        phoneHostsOnlineFlags: [true],
        unconnectedDiscoveredCount: 0,
        unconnectedBookmarksCount: 1,
        onlineBookmarkCount: 0,
        emulatorSupportEnabled: true,
      }),
      {
        totalDevices: 5,
        onlineDevices: 3,
        visibleVmHostCount: 1,
        onlineVmHostCount: 1,
      }
    );

    // When emulator plugin is disabled, KuKuVM host is hidden from counts
    assert.deepEqual(
      summarizeDashboardDeviceCounts({
        vmHostsOnlineFlags: [true, false],
        desktopHostsOnlineFlags: [true],
        phoneHostsOnlineFlags: [],
        unconnectedDiscoveredCount: 1,
        unconnectedBookmarksCount: 0,
        onlineBookmarkCount: 0,
        emulatorSupportEnabled: false,
      }),
      {
        totalDevices: 2,
        onlineDevices: 2,
        visibleVmHostCount: 0,
        onlineVmHostCount: 0,
      }
    );
  });

  it("picks preferred VM target cleanly for single-slot KuKuVM host entries", () => {
    assert.equal(pickPreferredVmTarget([]), null);

    const vms = [
      { id: "vm-1", status: "stopped" },
      { id: "vm-2", status: "running" },
      { id: "vm-3", status: "online" },
    ];
    // Defaults to first running/online VM when no explicit target is selected
    assert.deepEqual(pickPreferredVmTarget(vms), { id: "vm-2", status: "running" });
    // Honors explicit user selection even if that VM is stopped (so user can boot it)
    assert.deepEqual(pickPreferredVmTarget(vms, "vm-1"), { id: "vm-1", status: "stopped" });
    // Falls back to first running VM if stale preferredTargetId no longer exists
    assert.deepEqual(pickPreferredVmTarget(vms, "vm-deleted"), {
      id: "vm-2",
      status: "running",
    });
    // Falls back to targets[0] when all VMs are stopped
    const allStopped = [
      { id: "vm-a", status: "stopped" },
      { id: "vm-b", status: "stopped" },
    ];
    assert.deepEqual(pickPreferredVmTarget(allStopped), { id: "vm-a", status: "stopped" });
  });

  it("locks DesktopSplitHome and DeviceDashboard against expanding VM instances into multiple device slots", async () => {
    const nodeFsSpec: string = "node:fs";
    const nodeUrlSpec: string = "node:url";
    const fsMod = (await import(nodeFsSpec)) as { readFileSync(p: string, enc: string): string };
    const urlMod = (await import(nodeUrlSpec)) as { fileURLToPath(u: URL): string };
    const splitHomeSrc = fsMod.readFileSync(
      urlMod.fileURLToPath(new URL("../components/DesktopSplitHome.tsx", import.meta.url)),
      "utf8"
    );
    const dashboardSrc = fsMod.readFileSync(
      urlMod.fileURLToPath(new URL("../components/DeviceDashboard.tsx", import.meta.url)),
      "utf8"
    );

    assert.ok(
      splitHomeSrc.includes("pickPreferredVmTarget(") &&
        !splitHomeSrc.includes("key: `dev:${h.host_id}:${tg.id}`") &&
        !splitHomeSrc.includes("key: `dev:${effectiveNode.device_id}:${tg.id}`"),
      "DesktopSplitHome must emit 1 SidebarItem per KuKuVM host rather than 1 item per VM target"
    );
    assert.ok(
      dashboardSrc.includes("summarizeDashboardDeviceCounts(") &&
        !dashboardSrc.includes("totalDevices =\n    totalVms +"),
      "DeviceDashboard must count KuKuVM hosts (1 device slot per host) rather than totalVms"
    );
  });
});
