export const FEEDBACK_HISTORY_PREFS_STORAGE_KEY =
  "kuku_remote_feedback_history_prefs_v1";

export const FEEDBACK_HISTORY_PREF_MAX_IDS = 200;
export const FEEDBACK_HISTORY_ARCHIVED_MAX_IDS = 1000;

export type StorageLike = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export type FeedbackHistoryFilter = "active" | "archived" | "all";

export interface FeedbackHistoryPrefs {
  archivedIds: string[];
  collapsedIds: string[];
  expandedIds: string[];
}

export interface FeedbackHistoryReplyLike {
  body_text?: string | null;
}

export interface FeedbackHistoryFollowupLike {
  body_text?: string | null;
}

export interface FeedbackHistoryItemLike {
  feedback_id: string;
  status: string;
  title?: string | null;
  description?: string | null;
  description_excerpt?: string | null;
  replies?: readonly FeedbackHistoryReplyLike[] | null;
  followups?: readonly FeedbackHistoryFollowupLike[] | null;
}

export interface FilterFeedbackHistoryOptions {
  filter: FeedbackHistoryFilter;
  query: string;
  archivedIds: readonly string[];
}

export interface PartitionedFeedbackHistory<T extends FeedbackHistoryItemLike> {
  visibleItems: T[];
  activeCount: number;
  archivedCount: number;
  totalCount: number;
}

export function createEmptyFeedbackHistoryPrefs(): FeedbackHistoryPrefs {
  return {
    archivedIds: [],
    collapsedIds: [],
    expandedIds: [],
  };
}

function resolveStorage(storage?: StorageLike | null): StorageLike | null {
  if (storage !== undefined) return storage;
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      return window.localStorage;
    }
  } catch {
    return null;
  }
  return null;
}

function sanitizeIdList(
  raw: unknown,
  maxIds: number = FEEDBACK_HISTORY_PREF_MAX_IDS
): string[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const entry of raw) {
    if (typeof entry !== "string") continue;
    const trimmed = entry.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
    if (out.length >= maxIds) break;
  }
  return out;
}

function sanitizePrefs(raw: Partial<FeedbackHistoryPrefs> | null | undefined): FeedbackHistoryPrefs {
  if (!raw || typeof raw !== "object") {
    return createEmptyFeedbackHistoryPrefs();
  }
  const archivedIds = sanitizeIdList(raw.archivedIds, FEEDBACK_HISTORY_ARCHIVED_MAX_IDS);
  const collapsedIds = sanitizeIdList(raw.collapsedIds, FEEDBACK_HISTORY_PREF_MAX_IDS);
  const collapsedSet = new Set(collapsedIds);
  const expandedIds = sanitizeIdList(raw.expandedIds, FEEDBACK_HISTORY_PREF_MAX_IDS).filter(
    (id) => !collapsedSet.has(id)
  );
  return {
    archivedIds,
    collapsedIds,
    expandedIds,
  };
}

export function loadFeedbackHistoryPrefs(
  storage?: StorageLike | null
): FeedbackHistoryPrefs {
  const store = resolveStorage(storage);
  if (!store) return createEmptyFeedbackHistoryPrefs();
  try {
    const raw = store.getItem(FEEDBACK_HISTORY_PREFS_STORAGE_KEY);
    if (!raw) return createEmptyFeedbackHistoryPrefs();
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return createEmptyFeedbackHistoryPrefs();
    }
    return sanitizePrefs(parsed as Partial<FeedbackHistoryPrefs>);
  } catch {
    return createEmptyFeedbackHistoryPrefs();
  }
}

export function saveFeedbackHistoryPrefs(
  prefs: FeedbackHistoryPrefs,
  storage?: StorageLike | null
): FeedbackHistoryPrefs {
  const sanitized = sanitizePrefs(prefs);
  const store = resolveStorage(storage);
  if (store) {
    try {
      store.setItem(
        FEEDBACK_HISTORY_PREFS_STORAGE_KEY,
        JSON.stringify(sanitized)
      );
    } catch {
      // ignore storage quota/privacy errors
    }
  }
  return sanitized;
}

export function isUserArchived(
  feedbackId: string,
  archivedIds: readonly string[]
): boolean {
  return archivedIds.includes(feedbackId);
}

export function isFeedbackArchived(
  item: Pick<FeedbackHistoryItemLike, "feedback_id" | "status">,
  archivedIds: readonly string[]
): boolean {
  return isUserArchived(item.feedback_id, archivedIds) || item.status === "archived";
}

export function isFeedbackCollapsed(
  item: Pick<FeedbackHistoryItemLike, "feedback_id" | "status">,
  prefs: FeedbackHistoryPrefs,
  activeFollowupFeedbackId?: string | null
): boolean {
  if (activeFollowupFeedbackId === item.feedback_id) {
    return false;
  }
  if (prefs.collapsedIds.includes(item.feedback_id)) {
    return true;
  }
  if (prefs.expandedIds.includes(item.feedback_id)) {
    return false;
  }
  return item.status === "resolved" || item.status === "archived";
}

function matchesFeedbackQuery(
  item: FeedbackHistoryItemLike,
  normalizedQuery: string
): boolean {
  if (!normalizedQuery) return true;
  const haystacks: Array<string | null | undefined> = [
    item.feedback_id,
    item.title,
    item.description,
    item.description_excerpt,
  ];
  if (item.replies) {
    for (const rep of item.replies) {
      haystacks.push(rep?.body_text);
    }
  }
  if (item.followups) {
    for (const fu of item.followups) {
      haystacks.push(fu?.body_text);
    }
  }
  return haystacks.some(
    (value) => typeof value === "string" && value.toLowerCase().includes(normalizedQuery)
  );
}

export function filterAndPartitionFeedbackHistory<T extends FeedbackHistoryItemLike>(
  items: readonly T[],
  options: FilterFeedbackHistoryOptions
): PartitionedFeedbackHistory<T> {
  const { filter, query, archivedIds } = options;
  const normalizedQuery = query.trim().toLowerCase();

  let archivedCount = 0;
  let activeCount = 0;
  const visibleItems: T[] = [];

  for (const item of items) {
    const archived = isFeedbackArchived(item, archivedIds);
    if (archived) {
      archivedCount += 1;
    } else {
      activeCount += 1;
    }

    if (filter === "active" && archived) continue;
    if (filter === "archived" && !archived) continue;
    if (!matchesFeedbackQuery(item, normalizedQuery)) continue;
    visibleItems.push(item);
  }

  return {
    visibleItems,
    activeCount,
    archivedCount,
    totalCount: items.length,
  };
}

function prependUnique(
  list: readonly string[],
  ids: readonly string[],
  maxIds: number = FEEDBACK_HISTORY_PREF_MAX_IDS
): string[] {
  return sanitizeIdList([...ids, ...list], maxIds);
}

export function toggleFeedbackCollapsed(
  prefs: FeedbackHistoryPrefs,
  item: Pick<FeedbackHistoryItemLike, "feedback_id" | "status">,
  currentlyCollapsed: boolean
): FeedbackHistoryPrefs {
  const id = item.feedback_id.trim();
  if (!id) return sanitizePrefs(prefs);
  if (currentlyCollapsed) {
    return sanitizePrefs({
      ...prefs,
      collapsedIds: prefs.collapsedIds.filter((x) => x !== id),
      expandedIds: prependUnique(prefs.expandedIds, [id]),
    });
  }
  return sanitizePrefs({
    ...prefs,
    collapsedIds: prependUnique(prefs.collapsedIds, [id]),
    expandedIds: prefs.expandedIds.filter((x) => x !== id),
  });
}

export function setFeedbackCollapsedBatch(
  prefs: FeedbackHistoryPrefs,
  ids: readonly string[],
  collapsed: boolean
): FeedbackHistoryPrefs {
  const cleanIds = sanitizeIdList(ids);
  if (cleanIds.length === 0) return sanitizePrefs(prefs);
  const idSet = new Set(cleanIds);
  if (collapsed) {
    return sanitizePrefs({
      ...prefs,
      collapsedIds: prependUnique(prefs.collapsedIds, cleanIds),
      expandedIds: prefs.expandedIds.filter((x) => !idSet.has(x)),
    });
  }
  return sanitizePrefs({
    ...prefs,
    collapsedIds: prefs.collapsedIds.filter((x) => !idSet.has(x)),
    expandedIds: prependUnique(prefs.expandedIds, cleanIds),
  });
}

export function archiveFeedback(
  prefs: FeedbackHistoryPrefs,
  feedbackId: string
): FeedbackHistoryPrefs {
  const id = feedbackId.trim();
  if (!id) return sanitizePrefs(prefs);
  return sanitizePrefs({
    ...prefs,
    archivedIds: prependUnique(
      prefs.archivedIds,
      [id],
      FEEDBACK_HISTORY_ARCHIVED_MAX_IDS
    ),
  });
}

export function unarchiveFeedback(
  prefs: FeedbackHistoryPrefs,
  feedbackId: string
): FeedbackHistoryPrefs {
  const id = feedbackId.trim();
  if (!id) return sanitizePrefs(prefs);
  return sanitizePrefs({
    ...prefs,
    archivedIds: prefs.archivedIds.filter((x) => x !== id),
  });
}

export function archiveResolvedFeedbacks(
  prefs: FeedbackHistoryPrefs,
  items: readonly Pick<FeedbackHistoryItemLike, "feedback_id" | "status">[]
): FeedbackHistoryPrefs {
  const resolvedIds = items
    .filter((item) => item.status === "resolved")
    .map((item) => item.feedback_id);
  if (resolvedIds.length === 0) return sanitizePrefs(prefs);
  return sanitizePrefs({
    ...prefs,
    archivedIds: prependUnique(
      prefs.archivedIds,
      resolvedIds,
      FEEDBACK_HISTORY_ARCHIVED_MAX_IDS
    ),
  });
}
