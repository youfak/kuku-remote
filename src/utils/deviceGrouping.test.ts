interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  equal<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  compareDevicePriority,
  partitionDashboardCustomGroups,
  partitionOnlineOffline,
  partitionSidebarCustomGroups,
  sortDevicesByPriority,
  type DeviceSortMeta,
} from "./deviceGrouping.ts";

interface MockDev extends DeviceSortMeta {
  id: string;
}

describe("deviceGrouping online-first sorting & partitioning", () => {
  it("places online active before online paused before offline, respecting connected/favorite/lastSeen", () => {
    const input: MockDev[] = [
      { id: "off-old", online: false, favorite: true, lastSeenMs: 1000, title: "Alpha" },
      { id: "off-new", online: false, favorite: false, lastSeenMs: 5000, title: "Zulu" },
      { id: "paused", online: true, hostDisabled: true, title: "Beta" },
      { id: "on-cloud", online: true, connected: false, favorite: true, title: "Charlie" },
      { id: "on-conn", online: true, connected: true, favorite: false, title: "Delta" },
    ];

    const sorted = sortDevicesByPriority(input, (d) => d);
    assert.deepEqual(
      sorted.map((d) => d.id),
      ["on-conn", "on-cloud", "paused", "off-old", "off-new"]
    );
  });

  it("orders offline devices without favorites by most recent lastSeenMs descending", () => {
    const input: MockDev[] = [
      { id: "a", online: false, lastSeenMs: 100, title: "A" },
      { id: "b", online: false, lastSeenMs: 900, title: "B" },
      { id: "c", online: false, lastSeenMs: 400, title: "C" },
    ];
    const { online, offline } = partitionOnlineOffline(input, (d) => d);
    assert.equal(online.length, 0);
    assert.deepEqual(
      offline.map((d) => d.id),
      ["b", "c", "a"]
    );
  });

  it("partitions each group cleanly into online and offline buckets", () => {
    const groupA: MockDev[] = [
      { id: "g1-off", online: false, lastSeenMs: 200, title: "Host B" },
      { id: "g1-on", online: true, connected: false, title: "Host A" },
      { id: "g1-paused", online: true, hostDisabled: true, title: "Host C" },
    ];
    const { online, offline } = partitionOnlineOffline(groupA, (d) => d);
    assert.deepEqual(
      online.map((d) => d.id),
      ["g1-on", "g1-paused"]
    );
    assert.deepEqual(
      offline.map((d) => d.id),
      ["g1-off"]
    );
    assert.equal(
      compareDevicePriority(
        { online: true, title: "Z" },
        { online: false, favorite: true, title: "A" }
      ) < 0,
      true
    );
  });
});

describe("partitionSidebarCustomGroups deduplication & hierarchy", () => {
  interface SidebarMock {
    deviceId: string;
    section: "my" | "vm" | "bookmark";
  }

  const mk = (deviceId: string, section: "my" | "vm" | "bookmark" = "my"): SidebarMock => ({
    deviceId,
    section,
  });

  const makeMembership = (map: Record<string, string[]>) => (devId: string, grpId: string) =>
    Boolean(map[devId]?.includes(grpId));

  it("keeps flat My Devices layout when no custom groups exist", () => {
    const my = [mk("srv-1"), mk("srv-2"), mk("phone-1")];
    const res = partitionSidebarCustomGroups({
      customGroups: [],
      myDevices: my,
      vmDevices: [],
      bookmarkItems: [],
      managerItems: my,
      getDeviceId: (i) => i.deviceId,
      isDeviceInGroup: () => false,
    });

    assert.equal(res.customGroupBuckets.length, 0);
    assert.deepEqual(
      res.ungroupedMyDevices.map((d) => d.deviceId),
      ["srv-1", "srv-2", "phone-1"]
    );
    assert.equal(res.mySectionDeviceCount, 3);
    assert.equal(res.showUngroupedSubfolder, false);
  });

  it("excludes devices assigned to custom groups from ungrouped My Devices (no duplicates)", () => {
    const my = [
      mk("srv-94"),
      mk("srv-dli"),
      mk("srv-ali"),
      mk("redmi-1"),
      mk("mac-2"),
    ];
    const res = partitionSidebarCustomGroups({
      customGroups: [{ id: "grp_servers", name: "Servers" }],
      myDevices: my,
      vmDevices: [],
      bookmarkItems: [],
      managerItems: my,
      getDeviceId: (i) => i.deviceId,
      isDeviceInGroup: makeMembership({
        "srv-94": ["grp_servers"],
        "srv-dli": ["grp_servers"],
        "srv-ali": ["grp_servers"],
      }),
    });

    assert.equal(res.customGroupBuckets.length, 1);
    assert.deepEqual(
      res.customGroupBuckets[0].items.map((d) => d.deviceId),
      ["srv-94", "srv-dli", "srv-ali"]
    );
    assert.deepEqual(
      res.ungroupedMyDevices.map((d) => d.deviceId),
      ["redmi-1", "mac-2"]
    );
    assert.equal(res.mySectionDeviceCount, 5);
    assert.equal(res.showUngroupedSubfolder, true);
  });

  it("hides Ungrouped subfolder when every My Device is assigned to a custom group", () => {
    const my = [mk("srv-1"), mk("srv-2")];
    const res = partitionSidebarCustomGroups({
      customGroups: [{ id: "grp_servers", name: "Servers" }],
      myDevices: my,
      vmDevices: [],
      bookmarkItems: [],
      managerItems: my,
      getDeviceId: (i) => i.deviceId,
      isDeviceInGroup: makeMembership({
        "srv-1": ["grp_servers"],
        "srv-2": ["grp_servers"],
      }),
    });

    assert.equal(res.ungroupedMyDevices.length, 0);
    assert.equal(res.mySectionDeviceCount, 2);
    assert.equal(res.showUngroupedSubfolder, false);
  });

  it("deduplicates VM and bookmark devices moved into custom groups and counts multi-group devices once", () => {
    const my = [mk("srv-1", "my"), mk("phone-1", "my")];
    const vms = [mk("vm-1", "vm"), mk("vm-2", "vm")];
    const bms = [mk("bm-1", "bookmark"), mk("bm-2", "bookmark")];
    const res = partitionSidebarCustomGroups({
      customGroups: [
        { id: "grp_a", name: "Group A" },
        { id: "grp_b", name: "Group B" },
      ],
      myDevices: my,
      vmDevices: vms,
      bookmarkItems: bms,
      managerItems: [...my, ...vms, ...bms],
      getDeviceId: (i) => i.deviceId,
      isDeviceInGroup: makeMembership({
        "srv-1": ["grp_a", "grp_b"],
        "vm-1": ["grp_a"],
        "bm-1": ["grp_b"],
        "phone-1": ["grp_deleted_stale"],
      }),
    });

    assert.deepEqual(
      res.customGroupBuckets[0].items.map((d) => d.deviceId),
      ["srv-1", "vm-1"]
    );
    assert.deepEqual(
      res.customGroupBuckets[1].items.map((d) => d.deviceId),
      ["srv-1", "bm-1"]
    );
    assert.deepEqual(
      res.ungroupedMyDevices.map((d) => d.deviceId),
      ["phone-1"]
    );
    assert.deepEqual(
      res.ungroupedVmDevices.map((d) => d.deviceId),
      ["vm-2"]
    );
    assert.deepEqual(
      res.ungroupedBookmarkItems.map((d) => d.deviceId),
      ["bm-2"]
    );
    // Unique count inside My Devices root: srv-1, vm-1, bm-1, phone-1 = 4
    assert.equal(res.mySectionDeviceCount, 4);
    assert.equal(res.showUngroupedSubfolder, true);
  });

  it("hides empty custom groups during search and flattens ungrouped matches when no group matches", () => {
    const my = [mk("redmi-1")];
    const res = partitionSidebarCustomGroups({
      customGroups: [{ id: "grp_servers", name: "Servers" }],
      myDevices: my,
      vmDevices: [],
      bookmarkItems: [],
      managerItems: my,
      getDeviceId: (i) => i.deviceId,
      isDeviceInGroup: makeMembership({ "srv-94": ["grp_servers"] }),
      hasSearchQuery: true,
    });

    assert.equal(res.customGroupBuckets.length, 0);
    assert.deepEqual(
      res.ungroupedMyDevices.map((d) => d.deviceId),
      ["redmi-1"]
    );
    assert.equal(res.mySectionDeviceCount, 1);
    assert.equal(res.showUngroupedSubfolder, false);
  });
});

describe("partitionDashboardCustomGroups mobile All-Devices inline hierarchy", () => {
  const makeMembership = (map: Record<string, string[]>) => (devId: string, grpId: string) =>
    Boolean(map[devId]?.includes(grpId));

  it("keeps flat ungrouped entries when no custom groups exist", () => {
    const res = partitionDashboardCustomGroups({
      customGroups: [],
      vmEntries: [{ id: "vm-1" }],
      desktopEntries: [{ id: "pc-1" }],
      phoneEntries: [{ id: "ph-1" }],
      discoveredEntries: [{ id: "lan-1" }],
      bookmarkEntries: [{ id: "bm-1" }],
      getVmId: (i) => i.id,
      getDesktopId: (i) => i.id,
      getPhoneId: (i) => i.id,
      getDiscoveredId: (i) => i.id,
      getBookmarkId: (i) => i.id,
      isDeviceInGroup: () => false,
    });
    assert.equal(res.customGroupBuckets.length, 0);
    assert.equal(res.ungroupedTotalCount, 5);
    assert.equal(res.showUngroupedSection, false);
  });

  it("places grouped devices inside inline group buckets and excludes them from ungrouped", () => {
    const res = partitionDashboardCustomGroups({
      customGroups: [
        { id: "grp_srv", name: "Servers" },
        { id: "grp_empty", name: "Empty" },
      ],
      vmEntries: [{ id: "vm-1" }],
      desktopEntries: [{ id: "pc-1" }, { id: "pc-2" }],
      phoneEntries: [{ id: "ph-1" }],
      discoveredEntries: [{ id: "lan-1" }],
      bookmarkEntries: [{ id: "bm-1" }],
      getVmId: (i) => i.id,
      getDesktopId: (i) => i.id,
      getPhoneId: (i) => i.id,
      getDiscoveredId: (i) => i.id,
      getBookmarkId: (i) => i.id,
      isDeviceInGroup: makeMembership({
        "pc-1": ["grp_srv"],
        "bm-1": ["grp_srv"],
      }),
    });

    assert.equal(res.customGroupBuckets.length, 2);
    assert.equal(res.customGroupBuckets[0].totalCount, 2);
    assert.deepEqual(
      res.customGroupBuckets[0].desktopEntries.map((d) => d.id),
      ["pc-1"]
    );
    assert.deepEqual(
      res.customGroupBuckets[0].bookmarkEntries.map((d) => d.id),
      ["bm-1"]
    );
    assert.equal(res.customGroupBuckets[1].totalCount, 0);

    // Grouped devices pc-1 and bm-1 must NOT appear in ungrouped lists.
    assert.deepEqual(
      res.ungroupedDesktopEntries.map((d) => d.id),
      ["pc-2"]
    );
    assert.deepEqual(res.ungroupedBookmarkEntries, []);
    assert.equal(res.ungroupedTotalCount, 4);
    assert.equal(res.showUngroupedSection, true);
  });

  it("hides empty custom groups during search and hides ungrouped section when all devices are grouped", () => {
    const empty: Array<{ id: string }> = [];
    const resSearch = partitionDashboardCustomGroups({
      customGroups: [
        { id: "grp_srv", name: "Servers" },
        { id: "grp_empty", name: "Empty" },
      ],
      vmEntries: empty,
      desktopEntries: [{ id: "pc-1" }],
      phoneEntries: empty,
      discoveredEntries: empty,
      bookmarkEntries: empty,
      getVmId: (i) => i.id,
      getDesktopId: (i) => i.id,
      getPhoneId: (i) => i.id,
      getDiscoveredId: (i) => i.id,
      getBookmarkId: (i) => i.id,
      isDeviceInGroup: makeMembership({ "pc-1": ["grp_srv"] }),
      hasSearchQuery: true,
    });
    assert.equal(resSearch.customGroupBuckets.length, 1);
    assert.equal(resSearch.customGroupBuckets[0].group.id, "grp_srv");
    assert.equal(resSearch.ungroupedTotalCount, 0);
    assert.equal(resSearch.showUngroupedSection, false);
  });
});
