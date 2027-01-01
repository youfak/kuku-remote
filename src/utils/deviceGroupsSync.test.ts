interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  equal<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  areDeviceGroupsEnvelopesEquivalent,
  mergeDeviceGroupsState,
  sanitizeSyncedDeviceGroupsEnvelope,
  type SyncedDeviceGroupsEnvelope,
} from "./deviceGroupsSync.ts";

describe("deviceGroupsSync cloud merge & sanitization", () => {
  it("pushes legacy local groups when cloud has no deviceGroups yet", () => {
    const local: SyncedDeviceGroupsEnvelope = {
      updatedAtMs: 0,
      groups: [{ id: "grp_home", name: "Home" }],
      assignments: { "dev-1": ["grp_home"] },
    };
    const res = mergeDeviceGroupsState(local, undefined);
    assert.equal(res.changedLocal, false);
    assert.equal(res.shouldPushToCloud, true);
    assert.deepEqual(res.merged.groups, [{ id: "grp_home", name: "Home" }]);
    assert.deepEqual(res.merged.assignments, { "dev-1": ["grp_home"] });
  });

  it("does not push when both local and cloud are empty", () => {
    const res = mergeDeviceGroupsState(
      { updatedAtMs: 0, groups: [], assignments: {} },
      undefined
    );
    assert.equal(res.changedLocal, false);
    assert.equal(res.shouldPushToCloud, false);
  });

  it("pulls cloud groups cleanly onto a fresh mobile device without triggering upload", () => {
    const local: SyncedDeviceGroupsEnvelope = {
      updatedAtMs: 0,
      groups: [],
      assignments: {},
    };
    const remote: SyncedDeviceGroupsEnvelope = {
      updatedAtMs: 2000,
      groups: [
        { id: "grp_srv", name: "Servers", updatedAtMs: 1000 },
        { id: "grp_office", name: "Office", updatedAtMs: 1500 },
      ],
      assignments: {
        "dev-94": ["grp_srv"],
        "dev-mac": ["grp_office"],
      },
      assignmentUpdatedAtMs: {
        "dev-94": 2000,
        "dev-mac": 1800,
      },
    };
    const res = mergeDeviceGroupsState(local, remote);
    assert.equal(res.changedLocal, true);
    assert.equal(res.shouldPushToCloud, false);
    assert.deepEqual(res.merged.groups, remote.groups);
    assert.deepEqual(res.merged.assignments, remote.assignments);
  });

  it("merges concurrent groups created independently on desktop and mobile", () => {
    const desktop: SyncedDeviceGroupsEnvelope = {
      updatedAtMs: 2000,
      groups: [{ id: "grp_desk", name: "Desktop Group", updatedAtMs: 2000 }],
      assignments: { "dev-a": ["grp_desk"] },
      assignmentUpdatedAtMs: { "dev-a": 2000 },
    };
    const mobile: SyncedDeviceGroupsEnvelope = {
      updatedAtMs: 2500,
      groups: [{ id: "grp_mob", name: "Mobile Group", updatedAtMs: 2500 }],
      assignments: { "dev-b": ["grp_mob"] },
      assignmentUpdatedAtMs: { "dev-b": 2500 },
    };
    const res = mergeDeviceGroupsState(desktop, mobile);
    assert.equal(res.changedLocal, true);
    assert.equal(res.shouldPushToCloud, true);
    assert.deepEqual(
      res.merged.groups.map((g) => g.id).sort(),
      ["grp_desk", "grp_mob"]
    );
    assert.deepEqual(res.merged.assignments, {
      "dev-a": ["grp_desk"],
      "dev-b": ["grp_mob"],
    });

    // Once pushed back, mobile receiving the merged payload sees zero further push (converged).
    const converged = mergeDeviceGroupsState(mobile, res.merged);
    assert.equal(converged.changedLocal, true);
    assert.equal(converged.shouldPushToCloud, false);
    assert.ok(areDeviceGroupsEnvelopesEquivalent(converged.merged, res.merged));
  });

  it("propagates renames and group deletion tombstones without resurrecting deleted groups", () => {
    const local: SyncedDeviceGroupsEnvelope = {
      updatedAtMs: 1000,
      groups: [
        { id: "grp_keep", name: "Old Name", updatedAtMs: 1000 },
        { id: "grp_del", name: "To Delete", updatedAtMs: 1000 },
      ],
      assignments: {
        "dev-1": ["grp_keep", "grp_del"],
        "dev-2": ["grp_del"],
      },
      assignmentUpdatedAtMs: {
        "dev-1": 1000,
        "dev-2": 1000,
      },
    };
    const remote: SyncedDeviceGroupsEnvelope = {
      updatedAtMs: 3000,
      groups: [{ id: "grp_keep", name: "Renamed", updatedAtMs: 2500 }],
      deletedGroupIds: { grp_del: 3000 },
      assignments: {
        "dev-1": ["grp_keep"],
      },
      assignmentUpdatedAtMs: {
        "dev-1": 3000,
        "dev-2": 3000,
      },
    };
    const res = mergeDeviceGroupsState(local, remote);
    assert.equal(res.changedLocal, true);
    assert.equal(res.shouldPushToCloud, false);
    assert.deepEqual(res.merged.groups, [{ id: "grp_keep", name: "Renamed", updatedAtMs: 2500 }]);
    assert.deepEqual(res.merged.assignments, { "dev-1": ["grp_keep"] });
    assert.deepEqual(res.merged.deletedGroupIds, { grp_del: 3000 });
  });

  it("propagates removing a device from its last group via assignmentUpdatedAtMs", () => {
    const local: SyncedDeviceGroupsEnvelope = {
      updatedAtMs: 1000,
      groups: [{ id: "grp_a", name: "Group A", updatedAtMs: 1000 }],
      assignments: { "dev-1": ["grp_a"] },
      assignmentUpdatedAtMs: { "dev-1": 1000 },
    };
    const remote: SyncedDeviceGroupsEnvelope = {
      updatedAtMs: 2000,
      groups: [{ id: "grp_a", name: "Group A", updatedAtMs: 1000 }],
      assignments: {},
      assignmentUpdatedAtMs: { "dev-1": 2000 },
    };
    const res = mergeDeviceGroupsState(local, remote);
    assert.equal(res.changedLocal, true);
    assert.equal(res.shouldPushToCloud, false);
    assert.deepEqual(res.merged.assignments, {});
    assert.deepEqual(res.merged.assignmentUpdatedAtMs, { "dev-1": 2000 });
  });

  it("sanitizes invalid payloads and drops assignments referencing unknown groups", () => {
    const sanitized = sanitizeSyncedDeviceGroupsEnvelope({
      updatedAtMs: 1234.9,
      groups: [
        { id: " grp_1 ", name: "  Servers  ", updatedAtMs: 1200 },
        { id: "grp_1", name: "Duplicate", updatedAtMs: 9999 },
        { id: "", name: "Bad" },
        { id: "grp_dead", name: "Dead", updatedAtMs: 500 },
      ],
      deletedGroupIds: { grp_dead: 600, bad_ts: -5 },
      assignments: {
        "dev-1": ["grp_1", "grp_ghost", "grp_dead", "grp_1"],
        "dev-2": ["grp_ghost"],
      },
      assignmentUpdatedAtMs: { "dev-1": 1234 },
    });
    assert.ok(sanitized);
    assert.deepEqual(sanitized?.groups, [{ id: "grp_1", name: "Servers", updatedAtMs: 1200 }]);
    assert.deepEqual(sanitized?.assignments, { "dev-1": ["grp_1"] });
    assert.deepEqual(sanitized?.deletedGroupIds, { grp_dead: 600 });
  });
});
