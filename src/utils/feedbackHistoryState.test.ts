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

const { describe, it }: NodeTestApi = (await import(
  NODE_TEST_SPEC
)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  archiveFeedback,
  archiveResolvedFeedbacks,
  createEmptyFeedbackHistoryPrefs,
  FEEDBACK_HISTORY_ARCHIVED_MAX_IDS,
  FEEDBACK_HISTORY_PREF_MAX_IDS,
  FEEDBACK_HISTORY_PREFS_STORAGE_KEY,
  filterAndPartitionFeedbackHistory,
  isFeedbackArchived,
  isFeedbackCollapsed,
  isUserArchived,
  loadFeedbackHistoryPrefs,
  saveFeedbackHistoryPrefs,
  setFeedbackCollapsedBatch,
  toggleFeedbackCollapsed,
  unarchiveFeedback,
  type FeedbackHistoryItemLike,
  type StorageLike,
} from "./feedbackHistoryState.ts";

function createMemoryStorage(): StorageLike {
  const map = new Map<string, string>();
  return {
    getItem(key: string) {
      return map.has(key) ? (map.get(key) ?? null) : null;
    },
    setItem(key: string, value: string) {
      map.set(key, value);
    },
    removeItem(key: string) {
      map.delete(key);
    },
  };
}

function createThrowingStorage(): StorageLike {
  return {
    getItem() {
      throw new Error("read denied");
    },
    setItem() {
      throw new Error("write denied");
    },
    removeItem() {
      throw new Error("remove denied");
    },
  };
}

const sampleItems: FeedbackHistoryItemLike[] = [
  {
    feedback_id: "fb-pending-001",
    status: "pending",
    title: "Audio stutter on macOS",
    description: "Crackling when connected over relay",
    description_excerpt: "Crackling...",
    replies: [],
    followups: [],
  },
  {
    feedback_id: "fb-progress-002",
    status: "in_progress",
    title: "Keyboard shortcut conflict",
    description: "Cmd+Tab switches host instead of local",
    description_excerpt: "Cmd+Tab...",
    replies: [{ body_text: "Investigating grab hooks on macOS 26." }],
    followups: [],
  },
  {
    feedback_id: "fb-replied-003",
    status: "replied",
    title: "DPI scaling blur",
    description: "Text looks soft on Retina",
    description_excerpt: "Text looks soft...",
    replies: [{ body_text: "Please try enabling crisp canvas mode." }],
    followups: [{ body_text: "Confirmed sharper after toggling HiDPI." }],
  },
  {
    feedback_id: "fb-resolved-004",
    status: "resolved",
    title: "Clipboard sync lag",
    description: "Large text pastes delayed by 2 seconds",
    description_excerpt: "Large text pastes...",
    replies: [{ body_text: "Fixed in 0.1.9.018." }],
    followups: [],
  },
  {
    feedback_id: "fb-archived-005",
    status: "archived",
    title: "Legacy login timeout",
    description: "Old token refresh timed out",
    description_excerpt: "Old token...",
    replies: [{ body_text: "Closed as obsolete." }],
    followups: [],
  },
];

await describe("feedbackHistoryState", async () => {
  await it("persists and loads prefs with deduplication, 1000 archived / 200 collapse caps, and malformed JSON fallback", () => {
    const storage = createMemoryStorage();
    assert.deepEqual(
      loadFeedbackHistoryPrefs(storage),
      createEmptyFeedbackHistoryPrefs()
    );

    const archivedOverflow = Array.from({ length: 1040 }, (_, i) => `arch-${i}`);
    const collapseOverflow = Array.from({ length: 240 }, (_, i) => `col-${i}`);
    const saved = saveFeedbackHistoryPrefs(
      {
        archivedIds: ["a", "a", "  b  ", "", ...archivedOverflow],
        collapsedIds: ["c", "d", "c", ...collapseOverflow],
        expandedIds: ["d", "e", "e", ...collapseOverflow],
      },
      storage
    );

    assert.equal(saved.archivedIds.length, FEEDBACK_HISTORY_ARCHIVED_MAX_IDS);
    assert.equal(saved.archivedIds[0], "a");
    assert.equal(saved.archivedIds[1], "b");
    assert.equal(saved.collapsedIds.length, FEEDBACK_HISTORY_PREF_MAX_IDS);
    assert.equal(saved.collapsedIds[0], "c");
    assert.equal(saved.collapsedIds[1], "d");
    assert.equal(saved.expandedIds.includes("d"), false);
    assert.equal(saved.expandedIds[0], "e");

    const loaded = loadFeedbackHistoryPrefs(storage);
    assert.deepEqual(loaded, saved);

    storage.setItem(FEEDBACK_HISTORY_PREFS_STORAGE_KEY, "{not valid json");
    assert.deepEqual(
      loadFeedbackHistoryPrefs(storage),
      createEmptyFeedbackHistoryPrefs()
    );

    storage.setItem(FEEDBACK_HISTORY_PREFS_STORAGE_KEY, JSON.stringify(["bad"]));
    assert.deepEqual(
      loadFeedbackHistoryPrefs(storage),
      createEmptyFeedbackHistoryPrefs()
    );

    const broken = createThrowingStorage();
    assert.deepEqual(
      loadFeedbackHistoryPrefs(broken),
      createEmptyFeedbackHistoryPrefs()
    );
    assert.deepEqual(
      saveFeedbackHistoryPrefs({ archivedIds: ["x"], collapsedIds: [], expandedIds: [] }, broken),
      { archivedIds: ["x"], collapsedIds: [], expandedIds: [] }
    );
  });

  await it("uses default collapse heuristic by status", () => {
    const prefs = createEmptyFeedbackHistoryPrefs();
    assert.equal(isFeedbackCollapsed(sampleItems[0], prefs, null), false); // pending
    assert.equal(isFeedbackCollapsed(sampleItems[1], prefs, null), false); // in_progress
    assert.equal(isFeedbackCollapsed(sampleItems[2], prefs, null), false); // replied
    assert.equal(isFeedbackCollapsed(sampleItems[3], prefs, null), true); // resolved
    assert.equal(isFeedbackCollapsed(sampleItems[4], prefs, null), true); // archived
  });

  await it("honors explicit collapse/expand overrides and force-expands active composer", () => {
    let prefs = createEmptyFeedbackHistoryPrefs();

    prefs = toggleFeedbackCollapsed(prefs, sampleItems[0], false); // collapse pending
    assert.equal(isFeedbackCollapsed(sampleItems[0], prefs, null), true);

    prefs = toggleFeedbackCollapsed(prefs, sampleItems[3], true); // expand resolved
    assert.equal(isFeedbackCollapsed(sampleItems[3], prefs, null), false);

    // Active follow-up composer always forces expanded even if explicitly collapsed
    assert.equal(
      isFeedbackCollapsed(sampleItems[0], prefs, "fb-pending-001"),
      false
    );
    assert.equal(
      isFeedbackCollapsed(sampleItems[0], prefs, "fb-other"),
      true
    );

    // Toggle back restores opposite explicit state
    prefs = toggleFeedbackCollapsed(prefs, sampleItems[0], true);
    assert.equal(isFeedbackCollapsed(sampleItems[0], prefs, null), false);
    assert.equal(prefs.collapsedIds.includes("fb-pending-001"), false);
  });

  await it("supports batch collapse all and expand all", () => {
    const ids = sampleItems.map((it) => it.feedback_id);
    const collapsedPrefs = setFeedbackCollapsedBatch(
      createEmptyFeedbackHistoryPrefs(),
      ids,
      true
    );
    for (const item of sampleItems) {
      assert.equal(isFeedbackCollapsed(item, collapsedPrefs, null), true);
    }

    const expandedPrefs = setFeedbackCollapsedBatch(collapsedPrefs, ids, false);
    for (const item of sampleItems) {
      assert.equal(isFeedbackCollapsed(item, expandedPrefs, null), false);
    }
    assert.deepEqual(expandedPrefs.collapsedIds, []);
  });

  await it("handles archive, unarchive, server-archived, and bulk archive resolved", () => {
    let prefs = createEmptyFeedbackHistoryPrefs();
    assert.equal(isUserArchived("fb-pending-001", prefs.archivedIds), false);
    assert.equal(isFeedbackArchived(sampleItems[0], prefs.archivedIds), false);
    assert.equal(isUserArchived("fb-archived-005", prefs.archivedIds), false);
    assert.equal(isFeedbackArchived(sampleItems[4], prefs.archivedIds), true);

    prefs = archiveFeedback(prefs, "fb-pending-001");
    assert.equal(isUserArchived("fb-pending-001", prefs.archivedIds), true);
    assert.equal(isFeedbackArchived(sampleItems[0], prefs.archivedIds), true);

    prefs = unarchiveFeedback(prefs, "fb-pending-001");
    assert.equal(isUserArchived("fb-pending-001", prefs.archivedIds), false);
    assert.equal(isFeedbackArchived(sampleItems[0], prefs.archivedIds), false);

    prefs = archiveResolvedFeedbacks(prefs, sampleItems);
    assert.deepEqual(prefs.archivedIds, ["fb-resolved-004"]);
  });

  await it("partitions active/archived/all and searches ID, title, description, excerpt, replies, and followups", () => {
    const archivedIds = ["fb-pending-001"];

    const active = filterAndPartitionFeedbackHistory(sampleItems, {
      filter: "active",
      query: "",
      archivedIds,
    });
    assert.equal(active.totalCount, 5);
    assert.equal(active.archivedCount, 2); // local fb-pending-001 + server fb-archived-005
    assert.equal(active.activeCount, 3);
    assert.deepEqual(
      active.visibleItems.map((it) => it.feedback_id),
      ["fb-progress-002", "fb-replied-003", "fb-resolved-004"]
    );

    const archived = filterAndPartitionFeedbackHistory(sampleItems, {
      filter: "archived",
      query: "",
      archivedIds,
    });
    assert.deepEqual(
      archived.visibleItems.map((it) => it.feedback_id),
      ["fb-pending-001", "fb-archived-005"]
    );

    const byId = filterAndPartitionFeedbackHistory(sampleItems, {
      filter: "all",
      query: "PROGRESS-002",
      archivedIds: [],
    });
    assert.deepEqual(
      byId.visibleItems.map((it) => it.feedback_id),
      ["fb-progress-002"]
    );

    const byTitle = filterAndPartitionFeedbackHistory(sampleItems, {
      filter: "all",
      query: "retina",
      archivedIds: [],
    });
    assert.deepEqual(
      byTitle.visibleItems.map((it) => it.feedback_id),
      ["fb-replied-003"]
    );

    const byDescription = filterAndPartitionFeedbackHistory(sampleItems, {
      filter: "all",
      query: "crackling",
      archivedIds: [],
    });
    assert.deepEqual(
      byDescription.visibleItems.map((it) => it.feedback_id),
      ["fb-pending-001"]
    );

    const byReply = filterAndPartitionFeedbackHistory(sampleItems, {
      filter: "all",
      query: "grab hooks",
      archivedIds: [],
    });
    assert.deepEqual(
      byReply.visibleItems.map((it) => it.feedback_id),
      ["fb-progress-002"]
    );

    const byFollowup = filterAndPartitionFeedbackHistory(sampleItems, {
      filter: "all",
      query: "hidpi",
      archivedIds: [],
    });
    assert.deepEqual(
      byFollowup.visibleItems.map((it) => it.feedback_id),
      ["fb-replied-003"]
    );

    const noMatch = filterAndPartitionFeedbackHistory(sampleItems, {
      filter: "all",
      query: "definitely-not-present",
      archivedIds: [],
    });
    assert.deepEqual(noMatch.visibleItems, []);
    assert.equal(noMatch.totalCount, 5);
  });
});
