interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
  beforeEach(fn: () => void): void;
}

interface NodeAssertStrict {
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  equal<T>(actual: T, expected: T, message?: string): void;
  notEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it, beforeEach }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  clearAllScreenWallItems,
  clearScreenWallFolder,
  createScreenWallFolder,
  deleteScreenWallFolder,
  getVisibleWallItems,
  loadScreenWallConfig,
  MAX_WALL_FOLDER_NAME_LENGTH,
  pinItemToScreenWallFolder,
  reconcileConnectedWallTargets,
  removeItemFromScreenWallFolder,
  removeScreenWallItem,
  renameScreenWallFolder,
  resolveFolderItemCount,
  SCREEN_WALL_STORAGE_KEY,
  setActiveScreenWallFolder,
  toggleItemInScreenWallFolder,
  type PersistedWallItem,
  type ScreenWallConfig,
} from "./screenWallEngine.ts";
import type { ConnectedHostView } from "../types/remote";

function makeMemoryStorage() {
  const store = new Map<string, string>();
  return {
    getItem(key: string): string | null {
      return store.get(key) ?? null;
    },
    setItem(key: string, value: string): void {
      store.set(key, value);
    },
    removeItem(key: string): void {
      store.delete(key);
    },
    clear(): void {
      store.clear();
    },
  };
}

function makeItem(
  hostId: string,
  targetId: string,
  label = `${hostId}-${targetId}`,
  platform = "windows"
): PersistedWallItem {
  return {
    key: `${hostId}::${targetId}`,
    hostId,
    targetId,
    label,
    platform,
    savedAddr: null,
    addedAtMs: 1700000000000,
  };
}

function makeConnectedHost(
  hostId: string,
  hostName: string,
  targetIds: string[]
): ConnectedHostView {
  return {
    host_id: hostId,
    host_name: hostName,
    host_platform: "windows",
    addr: "192.168.1.10:9000",
    connected: true,
    transport_kind: "direct_p2p",
    rtt_ms: 8,
    targets: targetIds.map((id, idx) => ({
      id,
      name: `Monitor ${idx + 1}`,
      status: "running",
      resolution: [1920, 1080],
      refresh_rate: 60,
      capabilities: {
        node_kind: "windows_desktop",
      },
    })),
  } as unknown as ConnectedHostView;
}

describe("screenWallEngine custom folders", () => {
  const storage = makeMemoryStorage();

  beforeEach(() => {
    storage.clear();
    Object.defineProperty(globalThis, "window", {
      value: { localStorage: storage },
      configurable: true,
      writable: true,
    });
  });

  it("loads legacy JSON without folders or activeFolderId cleanly", () => {
    const legacy = {
      items: [makeItem("h1", "d1", "Office PC")],
      gridPreset: "2x2",
      refreshIntervalMs: 3000,
      aspectFit: "contain",
      autoConnectOnline: true,
    };
    storage.setItem(SCREEN_WALL_STORAGE_KEY, JSON.stringify(legacy));

    const loaded = loadScreenWallConfig();
    assert.equal(loaded.items.length, 1);
    assert.equal(loaded.items[0].key, "h1::d1");
    assert.deepEqual(loaded.folders, []);
    assert.equal(loaded.activeFolderId, null);
  });

  it("sanitizes malformed folders, truncates names to 32 chars, dedupes ids/keys, prunes dangling keys, and validates activeFolderId", () => {
    const longName = "  " + "A".repeat(45) + "  ";
    const expectedName = "A".repeat(MAX_WALL_FOLDER_NAME_LENGTH);
    storage.setItem(
      SCREEN_WALL_STORAGE_KEY,
      JSON.stringify({
        items: [makeItem("h1", "d1"), makeItem("h2", "d2")],
        gridPreset: "auto",
        refreshIntervalMs: 3000,
        aspectFit: "contain",
        autoConnectOnline: true,
        folders: [
          null,
          "bad",
          [],
          { id: "", name: "Empty ID", itemKeys: ["h1::d1"] },
          { id: "blank-name", name: "   ", itemKeys: ["h1::d1"] },
          {
            id: "f1",
            name: longName,
            itemKeys: ["h1::d1", "h1::d1", "ghost::d9", "", 123, " h2::d2 "],
          },
          {
            id: "f1",
            name: "Duplicate ID Should Drop",
            itemKeys: ["h2::d2"],
          },
          {
            id: "f2",
            name: "Bad Keys Type",
            itemKeys: "not-an-array",
          },
        ],
        activeFolderId: "missing-folder",
      })
    );

    const loaded = loadScreenWallConfig();
    assert.equal(loaded.folders?.length, 2);
    assert.deepEqual(loaded.folders?.[0], {
      id: "f1",
      name: expectedName,
      itemKeys: ["h1::d1", "h2::d2"],
    });
    assert.deepEqual(loaded.folders?.[1], {
      id: "f2",
      name: "Bad Keys Type",
      itemKeys: [],
    });
    assert.equal(loaded.activeFolderId, null);

    // Valid activeFolderId is preserved
    storage.setItem(
      SCREEN_WALL_STORAGE_KEY,
      JSON.stringify({
        ...loaded,
        activeFolderId: "f1",
      })
    );
    assert.equal(loadScreenWallConfig().activeFolderId, "f1");
  });

  it("supports folder CRUD while preserving items and resetting activeFolderId on delete", () => {
    let cfg: ScreenWallConfig = {
      items: [makeItem("h1", "d1"), makeItem("h2", "d2")],
      gridPreset: "auto",
      refreshIntervalMs: 3000,
      aspectFit: "contain",
      autoConnectOnline: true,
      folders: [],
      activeFolderId: null,
    };

    // Blank name is ignored
    const blankRes = createScreenWallFolder(cfg, "   ");
    assert.equal(blankRes.folder, null);
    assert.equal(blankRes.next, cfg);

    // Create two folders
    const r1 = createScreenWallFolder(cfg, "  Servers  ");
    assert.ok(r1.folder);
    assert.equal(r1.folder?.name, "Servers");
    cfg = r1.next;

    const r2 = createScreenWallFolder(cfg, "X".repeat(50));
    assert.ok(r2.folder);
    assert.equal(r2.folder?.name.length, MAX_WALL_FOLDER_NAME_LENGTH);
    cfg = r2.next;

    const f1 = r1.folder!.id;
    const f2 = r2.folder!.id;
    assert.notEqual(f1, f2);

    // Set active folder & invalid fallback
    cfg = setActiveScreenWallFolder(cfg, f1);
    assert.equal(cfg.activeFolderId, f1);
    assert.equal(setActiveScreenWallFolder(cfg, "unknown").activeFolderId, null);

    // Rename folder (blank or identical keeps ref)
    assert.equal(renameScreenWallFolder(cfg, f1, "   "), cfg);
    assert.equal(renameScreenWallFolder(cfg, f1, "Servers"), cfg);
    cfg = renameScreenWallFolder(cfg, f1, "  Prod Rack  ");
    assert.equal(cfg.folders?.find((f) => f.id === f1)?.name, "Prod Rack");

    // Delete inactive folder keeps activeFolderId
    cfg = deleteScreenWallFolder(cfg, f2);
    assert.equal(cfg.activeFolderId, f1);
    assert.equal(cfg.folders?.length, 1);
    assert.equal(cfg.items.length, 2);

    // Delete active folder resets activeFolderId and keeps items
    cfg = deleteScreenWallFolder(cfg, f1);
    assert.equal(cfg.activeFolderId, null);
    assert.equal(cfg.folders?.length, 0);
    assert.equal(cfg.items.length, 2);
  });

  it("handles folder membership, clearFolder, clearAllScreenWallItems, getVisibleWallItems, and resolveFolderItemCount", () => {
    let cfg: ScreenWallConfig = {
      items: [makeItem("h1", "d1"), makeItem("h2", "d2")],
      gridPreset: "auto",
      refreshIntervalMs: 3000,
      aspectFit: "contain",
      autoConnectOnline: true,
      folders: [],
      activeFolderId: null,
    };

    const r1 = createScreenWallFolder(cfg, "Work");
    const r2 = createScreenWallFolder(r1.next, "Lab");
    cfg = r2.next;
    const workId = r1.folder!.id;
    const labId = r2.folder!.id;

    // Pin existing item into Work (no duplicate in cfg.items)
    const pinExisting = pinItemToScreenWallFolder(cfg, workId, {
      hostId: "h1",
      targetId: "d1",
      label: "H1",
      platform: "windows",
    });
    assert.equal(pinExisting.added, true);
    assert.equal(pinExisting.next.items.length, 2);
    cfg = pinExisting.next;

    // Duplicate pin is a no-op
    const pinDup = pinItemToScreenWallFolder(cfg, workId, {
      hostId: "h1",
      targetId: "d1",
      label: "H1",
      platform: "windows",
    });
    assert.equal(pinDup.added, false);
    assert.equal(pinDup.next, cfg);

    // Toggle adds brand new item to both cfg.items and Lab
    const toggleAdd = toggleItemInScreenWallFolder(cfg, labId, {
      hostId: "h3",
      targetId: "d3",
      label: "H3",
      platform: "linux",
    });
    assert.equal(toggleAdd.added, true);
    cfg = toggleAdd.next;
    assert.equal(cfg.items.length, 3);
    assert.equal(resolveFolderItemCount(cfg, labId), 1);

    // Toggle also pins existing h1 into Lab
    cfg = toggleItemInScreenWallFolder(cfg, labId, {
      hostId: "h1",
      targetId: "d1",
      label: "H1",
      platform: "windows",
    }).next;
    assert.equal(resolveFolderItemCount(cfg, labId), 2);

    // Visible items follow activeFolderId
    assert.equal(getVisibleWallItems(cfg).length, 3);
    cfg = setActiveScreenWallFolder(cfg, workId);
    assert.deepEqual(
      getVisibleWallItems(cfg).map((i) => i.key),
      ["h1::d1"]
    );

    // Toggle off in Lab keeps item in cfg.items and Work
    const toggleOff = toggleItemInScreenWallFolder(cfg, labId, {
      hostId: "h1",
      targetId: "d1",
      label: "H1",
      platform: "windows",
    });
    assert.equal(toggleOff.added, false);
    cfg = toggleOff.next;
    assert.equal(cfg.items.length, 3);
    assert.equal(resolveFolderItemCount(cfg, workId), 1);
    assert.equal(resolveFolderItemCount(cfg, labId), 1);

    // Remove item from Work only
    cfg = removeItemFromScreenWallFolder(cfg, workId, "h1::d1");
    assert.equal(resolveFolderItemCount(cfg, workId), 0);
    assert.deepEqual(getVisibleWallItems(cfg), []);
    assert.equal(cfg.items.length, 3);

    // Clear Lab only preserves cfg.items and folder definitions
    cfg = clearScreenWallFolder(cfg, labId);
    assert.equal(resolveFolderItemCount(cfg, labId), 0);
    assert.equal(cfg.items.length, 3);
    assert.equal(cfg.folders?.length, 2);

    // Re-add then clearAllScreenWallItems clears items & folder itemKeys while keeping folders
    cfg = pinItemToScreenWallFolder(cfg, workId, {
      hostId: "h2",
      targetId: "d2",
      label: "H2",
      platform: "windows",
    }).next;
    cfg = clearAllScreenWallItems(cfg);
    assert.equal(cfg.items.length, 0);
    assert.equal(cfg.folders?.length, 2);
    assert.equal(cfg.activeFolderId, workId);
    assert.equal(resolveFolderItemCount(cfg, workId), 0);
    assert.equal(resolveFolderItemCount(cfg, labId), 0);
  });

  it("prunes removed keys across every folder and handles dangling counts", () => {
    const cfg: ScreenWallConfig = {
      items: [makeItem("h1", "d1"), makeItem("h2", "d2")],
      gridPreset: "auto",
      refreshIntervalMs: 3000,
      aspectFit: "contain",
      autoConnectOnline: true,
      folders: [
        { id: "f1", name: "One", itemKeys: ["h1::d1", "h2::d2", "dangling::x"] },
        { id: "f2", name: "Two", itemKeys: ["h1::d1", "h1::d1"] },
      ],
      activeFolderId: "f1",
    };

    assert.equal(resolveFolderItemCount(cfg, "f1"), 2);
    assert.equal(resolveFolderItemCount(cfg, "f2"), 1);
    assert.equal(resolveFolderItemCount(cfg, "nonexistent"), 0);

    const next = removeScreenWallItem(cfg, "h1::d1");
    assert.deepEqual(
      next.items.map((i) => i.key),
      ["h2::d2"]
    );
    assert.deepEqual(next.folders?.[0].itemKeys, ["h2::d2", "dangling::x"]);
    assert.deepEqual(next.folders?.[1].itemKeys, []);
  });

  it("rewrites placeholder keys inside folder itemKeys with deduplication during reconcileConnectedWallTargets", () => {
    const cfg: ScreenWallConfig = {
      items: [
        makeItem("h1", "primary", "Host 1"),
        makeItem("h2", "display-0", "Host 2"),
        makeItem("h3", "mon-real", "Host 3"),
      ],
      gridPreset: "auto",
      refreshIntervalMs: 3000,
      aspectFit: "contain",
      autoConnectOnline: true,
      folders: [
        {
          id: "f1",
          name: "Ops",
          // Includes both placeholder and already-resolved real target key to verify dedupe
          itemKeys: ["h1::primary", "h1::disp-main", "h2::display-0", "h3::mon-real"],
        },
        {
          id: "f2",
          name: "Backup",
          itemKeys: ["h2::display-0"],
        },
      ],
      activeFolderId: "f1",
    };

    const hosts = [
      makeConnectedHost("h1", "Host 1", ["disp-main", "disp-sec"]),
      makeConnectedHost("h2", "Host 2", ["dp-1"]),
    ];

    const reconciled = reconcileConnectedWallTargets(cfg, hosts);
    assert.deepEqual(
      reconciled.items.map((i) => i.key),
      ["h1::disp-main", "h2::dp-1", "h3::mon-real"]
    );
    assert.deepEqual(reconciled.folders?.[0].itemKeys, [
      "h1::disp-main",
      "h2::dp-1",
      "h3::mon-real",
    ]);
    assert.deepEqual(reconciled.folders?.[1].itemKeys, ["h2::dp-1"]);

    // Second pass with already reconciled keys keeps exact reference
    assert.equal(reconcileConnectedWallTargets(reconciled, hosts), reconciled);
  });
});
