export interface CustomDeviceGroup {
  id: string;
  name: string;
  updatedAtMs?: number;
}

export interface DeviceGroupSyncMeta {
  updatedAtMs: number;
  deletedGroupIds: Record<string, number>;
  assignmentUpdatedAtMs: Record<string, number>;
}

export interface SyncedDeviceGroupsEnvelope {
  updatedAtMs: number;
  groups: CustomDeviceGroup[];
  deletedGroupIds?: Record<string, number>;
  assignments: Record<string, string[]>;
  assignmentUpdatedAtMs?: Record<string, number>;
}

export interface DeviceGroupsSyncEventDetail {
  source?: "local" | "remote";
  kind?: "groups" | "meta";
}

export const GROUPS_STORAGE_KEY = "kuku.remote.customGroups.v1";
export const DEVICE_GROUP_MAP_KEY = "kuku.remote.deviceGroupMap.v1";
export const GROUPS_SYNC_META_KEY = "kuku.remote.deviceGroupSyncMeta.v1";
export const GROUPS_SYNC_EVENT = "kuku-device-groups-changed";

const MAX_SYNC_GROUPS = 64;
const MAX_SYNC_GROUP_NAME_LEN = 32;
const MAX_SYNC_GROUP_ID_LEN = 64;
const MAX_SYNC_DELETED_GROUP_TOMBSTONES = 64;
const MAX_SYNC_ASSIGNMENT_DEVICES = 256;
const MAX_SYNC_DEVICE_ID_LEN = 96;

function sanitizeTimestamp(val: unknown): number {
  return typeof val === "number" && Number.isFinite(val) && val > 0 ? Math.trunc(val) : 0;
}

function sanitizeTimestampMap(
  raw: unknown,
  maxKeyLen: number,
  maxEntries: number
): Record<string, number> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
  const entries = Object.entries(raw as Record<string, unknown>)
    .map(([k, v]) => [k.trim().slice(0, maxKeyLen), sanitizeTimestamp(v)] as const)
    .filter(([k, ts]) => Boolean(k) && ts > 0)
    .sort((a, b) => b[1] - a[1])
    .slice(0, maxEntries);
  const out: Record<string, number> = {};
  for (const [k, ts] of entries) {
    out[k] = ts;
  }
  return out;
}

function sanitizeGroupList(raw: unknown): CustomDeviceGroup[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const out: CustomDeviceGroup[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Partial<CustomDeviceGroup>;
    if (typeof rec.id !== "string" || typeof rec.name !== "string") continue;
    const id = rec.id.trim().slice(0, MAX_SYNC_GROUP_ID_LEN);
    const name = rec.name.trim().slice(0, MAX_SYNC_GROUP_NAME_LEN);
    if (!id || !name || seen.has(id)) continue;
    seen.add(id);
    const updatedAtMs = sanitizeTimestamp(rec.updatedAtMs);
    out.push(updatedAtMs > 0 ? { id, name, updatedAtMs } : { id, name });
    if (out.length >= MAX_SYNC_GROUPS) break;
  }
  return out;
}

function sanitizeAssignmentsMap(
  raw: unknown,
  activeGroupIds?: Set<string>,
  assignmentUpdatedAtMs?: Record<string, number>
): Record<string, string[]> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
  const entries: Array<[string, string[]]> = [];
  for (const [rawDevId, rawGids] of Object.entries(raw as Record<string, unknown>)) {
    const devId = rawDevId.trim().slice(0, MAX_SYNC_DEVICE_ID_LEN);
    if (!devId || !Array.isArray(rawGids)) continue;
    const seen = new Set<string>();
    const gids: string[] = [];
    for (const rawGid of rawGids) {
      if (typeof rawGid !== "string") continue;
      const gid = rawGid.trim().slice(0, MAX_SYNC_GROUP_ID_LEN);
      if (!gid || seen.has(gid)) continue;
      if (activeGroupIds && !activeGroupIds.has(gid)) continue;
      seen.add(gid);
      gids.push(gid);
      if (gids.length >= MAX_SYNC_GROUPS) break;
    }
    if (gids.length > 0) {
      entries.push([devId, gids]);
    }
  }
  if (entries.length > MAX_SYNC_ASSIGNMENT_DEVICES) {
    entries.sort((a, b) => (assignmentUpdatedAtMs?.[b[0]] ?? 0) - (assignmentUpdatedAtMs?.[a[0]] ?? 0));
    entries.length = MAX_SYNC_ASSIGNMENT_DEVICES;
  }
  const out: Record<string, string[]> = {};
  for (const [devId, gids] of entries) {
    out[devId] = gids;
  }
  return out;
}

export function sanitizeSyncedDeviceGroupsEnvelope(
  raw: unknown
): SyncedDeviceGroupsEnvelope | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return undefined;
  const rec = raw as Partial<SyncedDeviceGroupsEnvelope>;
  const deletedGroupIds = sanitizeTimestampMap(
    rec.deletedGroupIds,
    MAX_SYNC_GROUP_ID_LEN,
    MAX_SYNC_DELETED_GROUP_TOMBSTONES
  );
  const rawGroups = sanitizeGroupList(rec.groups);
  const groups = rawGroups.filter((g) => {
    const delTs = deletedGroupIds[g.id] ?? 0;
    return delTs <= 0 || (g.updatedAtMs ?? 0) > delTs;
  });
  const activeGroupIds = new Set(groups.map((g) => g.id));
  const assignmentUpdatedAtMs = sanitizeTimestampMap(
    rec.assignmentUpdatedAtMs,
    MAX_SYNC_DEVICE_ID_LEN,
    MAX_SYNC_ASSIGNMENT_DEVICES
  );
  const assignments = sanitizeAssignmentsMap(
    rec.assignments,
    activeGroupIds,
    assignmentUpdatedAtMs
  );

  const hasAny =
    groups.length > 0 ||
    Object.keys(deletedGroupIds).length > 0 ||
    Object.keys(assignments).length > 0 ||
    Object.keys(assignmentUpdatedAtMs).length > 0;
  const updatedAtMs = sanitizeTimestamp(rec.updatedAtMs);
  if (!hasAny && updatedAtMs === 0 && !Array.isArray(rec.groups)) {
    return undefined;
  }

  return {
    updatedAtMs,
    groups,
    ...(Object.keys(deletedGroupIds).length > 0 ? { deletedGroupIds } : {}),
    assignments,
    ...(Object.keys(assignmentUpdatedAtMs).length > 0 ? { assignmentUpdatedAtMs } : {}),
  };
}

export function isDeviceGroupsEnvelopeEmpty(
  env: SyncedDeviceGroupsEnvelope | undefined
): boolean {
  if (!env) return true;
  return (
    env.groups.length === 0 &&
    Object.keys(env.assignments).length === 0 &&
    Object.keys(env.deletedGroupIds ?? {}).length === 0 &&
    Object.keys(env.assignmentUpdatedAtMs ?? {}).length === 0
  );
}

export function areDeviceGroupsEnvelopesEquivalent(
  a: SyncedDeviceGroupsEnvelope | undefined,
  b: SyncedDeviceGroupsEnvelope | undefined
): boolean {
  const normA = a ? sanitizeSyncedDeviceGroupsEnvelope(a) : undefined;
  const normB = b ? sanitizeSyncedDeviceGroupsEnvelope(b) : undefined;
  if (isDeviceGroupsEnvelopeEmpty(normA) && isDeviceGroupsEnvelopeEmpty(normB)) {
    return true;
  }
  if (!normA || !normB) return false;

  if (normA.groups.length !== normB.groups.length) return false;
  for (let i = 0; i < normA.groups.length; i += 1) {
    const ga = normA.groups[i];
    const gb = normB.groups[i];
    if (
      ga.id !== gb.id ||
      ga.name !== gb.name ||
      (ga.updatedAtMs ?? 0) !== (gb.updatedAtMs ?? 0)
    ) {
      return false;
    }
  }

  const delA = normA.deletedGroupIds ?? {};
  const delB = normB.deletedGroupIds ?? {};
  const delKeysA = Object.keys(delA);
  const delKeysB = Object.keys(delB);
  if (delKeysA.length !== delKeysB.length) return false;
  for (const k of delKeysA) {
    if (delA[k] !== delB[k]) return false;
  }

  const assignKeysA = Object.keys(normA.assignments);
  const assignKeysB = Object.keys(normB.assignments);
  if (assignKeysA.length !== assignKeysB.length) return false;
  for (const k of assignKeysA) {
    const listA = [...(normA.assignments[k] ?? [])].sort();
    const listB = [...(normB.assignments[k] ?? [])].sort();
    if (listA.length !== listB.length) return false;
    for (let i = 0; i < listA.length; i += 1) {
      if (listA[i] !== listB[i]) return false;
    }
  }

  const tsA = normA.assignmentUpdatedAtMs ?? {};
  const tsB = normB.assignmentUpdatedAtMs ?? {};
  const tsKeysA = Object.keys(tsA);
  const tsKeysB = Object.keys(tsB);
  if (tsKeysA.length !== tsKeysB.length) return false;
  for (const k of tsKeysA) {
    if (tsA[k] !== tsB[k]) return false;
  }

  return true;
}

/**
 * Pure LWW + tombstone CRDT-style merge for custom device groups and per-device group
 * memberships. Deterministic on both peers so concurrent edits converge cleanly in at most
 * one sync round-trip without resurrection or ping-pong loops.
 */
export function mergeDeviceGroupsState(
  localRaw: SyncedDeviceGroupsEnvelope,
  remoteRaw: SyncedDeviceGroupsEnvelope | undefined
): {
  merged: SyncedDeviceGroupsEnvelope;
  changedLocal: boolean;
  shouldPushToCloud: boolean;
} {
  const local: SyncedDeviceGroupsEnvelope = sanitizeSyncedDeviceGroupsEnvelope(localRaw) ?? {
    updatedAtMs: 0,
    groups: [],
    assignments: {},
  };
  const remote = remoteRaw ? sanitizeSyncedDeviceGroupsEnvelope(remoteRaw) : undefined;

  if (!remote) {
    const hasLocal = !isDeviceGroupsEnvelopeEmpty(local);
    return {
      merged: local,
      changedLocal: false,
      shouldPushToCloud: hasLocal,
    };
  }

  // 1. Merge deleted group tombstones (max timestamp per group ID).
  const mergedDeletedRaw: Record<string, number> = {
    ...local.deletedGroupIds,
  };
  for (const [gid, ts] of Object.entries(remote.deletedGroupIds ?? {})) {
    mergedDeletedRaw[gid] = Math.max(mergedDeletedRaw[gid] ?? 0, ts);
  }

  // 2. Merge groups by group ID using per-group updatedAtMs LWW and tombstone suppression.
  const localById = new Map(local.groups.map((g) => [g.id, g]));
  const remoteById = new Map(remote.groups.map((g) => [g.id, g]));
  const preferRemoteOnTie = remote.updatedAtMs >= local.updatedAtMs;
  const orderedIds: string[] = [];
  const seenIds = new Set<string>();
  const primaryOrder = preferRemoteOnTie ? remote.groups : local.groups;
  const secondaryOrder = preferRemoteOnTie ? local.groups : remote.groups;
  for (const g of primaryOrder) {
    if (!seenIds.has(g.id)) {
      seenIds.add(g.id);
      orderedIds.push(g.id);
    }
  }
  for (const g of secondaryOrder) {
    if (!seenIds.has(g.id)) {
      seenIds.add(g.id);
      orderedIds.push(g.id);
    }
  }

  const mergedGroups: CustomDeviceGroup[] = [];
  for (const gid of orderedIds) {
    const lg = localById.get(gid);
    const rg = remoteById.get(gid);
    let winner: CustomDeviceGroup;
    if (lg && rg) {
      const lTs = lg.updatedAtMs ?? 0;
      const rTs = rg.updatedAtMs ?? 0;
      if (rTs > lTs) {
        winner = rg;
      } else if (lTs > rTs) {
        winner = lg;
      } else {
        winner = preferRemoteOnTie ? rg : lg;
      }
    } else {
      winner = (rg ?? lg)!;
    }
    const delTs = mergedDeletedRaw[gid] ?? 0;
    const winTs = winner.updatedAtMs ?? 0;
    if (delTs > 0 && delTs >= winTs) {
      continue;
    }
    if (delTs > 0 && winTs > delTs) {
      delete mergedDeletedRaw[gid];
    }
    mergedGroups.push(winTs > 0 ? { id: winner.id, name: winner.name, updatedAtMs: winTs } : { id: winner.id, name: winner.name });
    if (mergedGroups.length >= MAX_SYNC_GROUPS) break;
  }

  const mergedDeleted = sanitizeTimestampMap(
    mergedDeletedRaw,
    MAX_SYNC_GROUP_ID_LEN,
    MAX_SYNC_DELETED_GROUP_TOMBSTONES
  );
  const activeGroupIds = new Set(mergedGroups.map((g) => g.id));

  // 3. Merge per-device group assignments using per-device assignmentUpdatedAtMs LWW.
  const allDevIds = new Set<string>([
    ...Object.keys(local.assignments),
    ...Object.keys(remote.assignments),
    ...Object.keys(local.assignmentUpdatedAtMs ?? {}),
    ...Object.keys(remote.assignmentUpdatedAtMs ?? {}),
  ]);

  const mergedAssignmentsRaw: Record<string, string[]> = {};
  const mergedAssignTsRaw: Record<string, number> = {};

  for (const devId of allDevIds) {
    const lTs = local.assignmentUpdatedAtMs?.[devId] ?? 0;
    const rTs = remote.assignmentUpdatedAtMs?.[devId] ?? 0;
    const lList = (local.assignments[devId] ?? []).filter((gid) => activeGroupIds.has(gid));
    const rList = (remote.assignments[devId] ?? []).filter((gid) => activeGroupIds.has(gid));

    let chosenList: string[];
    let chosenTs: number;
    if (rTs > lTs) {
      chosenList = rList;
      chosenTs = rTs;
    } else if (lTs > rTs) {
      chosenList = lList;
      chosenTs = lTs;
    } else if (lTs === 0 && rTs === 0) {
      // Legacy local-only migration on both sides: union active memberships non-destructively.
      chosenList = Array.from(new Set([...rList, ...lList]));
      chosenTs = 0;
    } else {
      chosenList = preferRemoteOnTie ? rList : lList;
      chosenTs = lTs;
    }

    const deduped = Array.from(new Set(chosenList)).filter((gid) => activeGroupIds.has(gid));
    if (deduped.length > 0) {
      mergedAssignmentsRaw[devId] = deduped;
    }
    if (chosenTs > 0) {
      mergedAssignTsRaw[devId] = chosenTs;
    }
  }

  const mergedAssignTs = sanitizeTimestampMap(
    mergedAssignTsRaw,
    MAX_SYNC_DEVICE_ID_LEN,
    MAX_SYNC_ASSIGNMENT_DEVICES
  );
  const mergedAssignments = sanitizeAssignmentsMap(
    mergedAssignmentsRaw,
    activeGroupIds,
    mergedAssignTs
  );

  let maxTs = Math.max(local.updatedAtMs, remote.updatedAtMs);
  for (const g of mergedGroups) {
    if ((g.updatedAtMs ?? 0) > maxTs) maxTs = g.updatedAtMs ?? 0;
  }
  for (const ts of Object.values(mergedDeleted)) {
    if (ts > maxTs) maxTs = ts;
  }
  for (const ts of Object.values(mergedAssignTs)) {
    if (ts > maxTs) maxTs = ts;
  }

  const merged: SyncedDeviceGroupsEnvelope = {
    updatedAtMs: maxTs,
    groups: mergedGroups,
    ...(Object.keys(mergedDeleted).length > 0 ? { deletedGroupIds: mergedDeleted } : {}),
    assignments: mergedAssignments,
    ...(Object.keys(mergedAssignTs).length > 0 ? { assignmentUpdatedAtMs: mergedAssignTs } : {}),
  };

  const changedLocal = !areDeviceGroupsEnvelopesEquivalent(local, merged);
  const shouldPushToCloud = !areDeviceGroupsEnvelopesEquivalent(remote, merged);

  return { merged, changedLocal, shouldPushToCloud };
}

export function loadDeviceGroupSyncMeta(): DeviceGroupSyncMeta {
  if (typeof window === "undefined") {
    return { updatedAtMs: 0, deletedGroupIds: {}, assignmentUpdatedAtMs: {} };
  }
  try {
    const raw = window.localStorage.getItem(GROUPS_SYNC_META_KEY);
    if (!raw) return { updatedAtMs: 0, deletedGroupIds: {}, assignmentUpdatedAtMs: {} };
    const parsed = JSON.parse(raw) as Partial<DeviceGroupSyncMeta>;
    if (!parsed || typeof parsed !== "object") {
      return { updatedAtMs: 0, deletedGroupIds: {}, assignmentUpdatedAtMs: {} };
    }
    return {
      updatedAtMs: sanitizeTimestamp(parsed.updatedAtMs),
      deletedGroupIds: sanitizeTimestampMap(
        parsed.deletedGroupIds,
        MAX_SYNC_GROUP_ID_LEN,
        MAX_SYNC_DELETED_GROUP_TOMBSTONES
      ),
      assignmentUpdatedAtMs: sanitizeTimestampMap(
        parsed.assignmentUpdatedAtMs,
        MAX_SYNC_DEVICE_ID_LEN,
        MAX_SYNC_ASSIGNMENT_DEVICES
      ),
    };
  } catch {
    return { updatedAtMs: 0, deletedGroupIds: {}, assignmentUpdatedAtMs: {} };
  }
}

export function saveDeviceGroupSyncMeta(meta: DeviceGroupSyncMeta): void {
  if (typeof window === "undefined") return;
  const compact: DeviceGroupSyncMeta = {
    updatedAtMs: sanitizeTimestamp(meta.updatedAtMs),
    deletedGroupIds: sanitizeTimestampMap(
      meta.deletedGroupIds,
      MAX_SYNC_GROUP_ID_LEN,
      MAX_SYNC_DELETED_GROUP_TOMBSTONES
    ),
    assignmentUpdatedAtMs: sanitizeTimestampMap(
      meta.assignmentUpdatedAtMs,
      MAX_SYNC_DEVICE_ID_LEN,
      MAX_SYNC_ASSIGNMENT_DEVICES
    ),
  };
  try {
    window.localStorage.setItem(GROUPS_SYNC_META_KEY, JSON.stringify(compact));
  } catch {
    // ignore storage errors
  }
}

export function dispatchDeviceGroupsSyncEvent(detail: DeviceGroupsSyncEventDetail): void {
  if (typeof window === "undefined") return;
  window.dispatchEvent(new CustomEvent<DeviceGroupsSyncEventDetail>(GROUPS_SYNC_EVENT, { detail }));
}

export function loadCustomDeviceGroups(): CustomDeviceGroup[] {
  if (typeof window === "undefined") return [];
  try {
    const raw = window.localStorage.getItem(GROUPS_STORAGE_KEY);
    if (!raw) return [];
    return sanitizeGroupList(JSON.parse(raw));
  } catch {
    return [];
  }
}

export function saveCustomDeviceGroups(
  groups: CustomDeviceGroup[],
  options?: { source?: "local" | "remote"; silentEvent?: boolean }
): void {
  if (typeof window === "undefined") return;
  const sanitized = sanitizeGroupList(groups);
  try {
    window.localStorage.setItem(GROUPS_STORAGE_KEY, JSON.stringify(sanitized));
  } catch {
    // ignore storage errors
  }
  if (!options?.silentEvent) {
    dispatchDeviceGroupsSyncEvent({ source: options?.source ?? "local", kind: "groups" });
  }
}

export function loadDeviceGroupAssignments(): Record<string, string[]> {
  if (typeof window === "undefined") return {};
  try {
    const raw = window.localStorage.getItem(DEVICE_GROUP_MAP_KEY);
    if (!raw) return {};
    return sanitizeAssignmentsMap(JSON.parse(raw));
  } catch {
    return {};
  }
}

export function saveDeviceGroupAssignments(
  map: Record<string, string[]>,
  options?: { source?: "local" | "remote"; silentEvent?: boolean }
): void {
  if (typeof window === "undefined") return;
  const sanitized = sanitizeAssignmentsMap(map);
  try {
    window.localStorage.setItem(DEVICE_GROUP_MAP_KEY, JSON.stringify(sanitized));
  } catch {
    // ignore storage errors
  }
  if (!options?.silentEvent) {
    dispatchDeviceGroupsSyncEvent({ source: options?.source ?? "local", kind: "groups" });
  }
}

export function createCustomDeviceGroupLocal(rawName: string): CustomDeviceGroup | null {
  const name = rawName.trim().slice(0, MAX_SYNC_GROUP_NAME_LEN);
  if (!name) return null;
  const now = Date.now();
  const cur = loadCustomDeviceGroups();
  const id = `grp_${now.toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
  const created: CustomDeviceGroup = { id, name, updatedAtMs: now };
  const meta = loadDeviceGroupSyncMeta();
  delete meta.deletedGroupIds[id];
  meta.updatedAtMs = Math.max(meta.updatedAtMs, now);
  saveDeviceGroupSyncMeta(meta);
  saveCustomDeviceGroups([...cur, created], { source: "local" });
  return created;
}

export function renameCustomDeviceGroupLocal(groupId: string, rawName: string): void {
  const name = rawName.trim().slice(0, MAX_SYNC_GROUP_NAME_LEN);
  if (!groupId || !name) return;
  const now = Date.now();
  const cur = loadCustomDeviceGroups();
  let changed = false;
  const next = cur.map((g) => {
    if (g.id !== groupId) return g;
    changed = true;
    return { ...g, name, updatedAtMs: now };
  });
  if (!changed) return;
  const meta = loadDeviceGroupSyncMeta();
  meta.updatedAtMs = Math.max(meta.updatedAtMs, now);
  saveDeviceGroupSyncMeta(meta);
  saveCustomDeviceGroups(next, { source: "local" });
}

export function deleteCustomDeviceGroupLocal(groupId: string): void {
  if (!groupId) return;
  const now = Date.now();
  const cur = loadCustomDeviceGroups();
  const nextGroups = cur.filter((g) => g.id !== groupId);
  const curMap = loadDeviceGroupAssignments();
  const nextMap: Record<string, string[]> = {};
  const meta = loadDeviceGroupSyncMeta();
  meta.deletedGroupIds[groupId] = Math.max(meta.deletedGroupIds[groupId] ?? 0, now);
  meta.updatedAtMs = Math.max(meta.updatedAtMs, now);

  for (const [devId, gids] of Object.entries(curMap)) {
    const filtered = gids.filter((id) => id !== groupId);
    if (filtered.length !== gids.length) {
      meta.assignmentUpdatedAtMs[devId] = Math.max(meta.assignmentUpdatedAtMs[devId] ?? 0, now);
    }
    if (filtered.length > 0) {
      nextMap[devId] = filtered;
    }
  }

  saveDeviceGroupSyncMeta(meta);
  saveCustomDeviceGroups(nextGroups, { silentEvent: true });
  saveDeviceGroupAssignments(nextMap, { silentEvent: true });
  dispatchDeviceGroupsSyncEvent({ source: "local", kind: "groups" });
}

export function toggleDeviceInCustomGroupLocal(deviceId: string, groupId: string): void {
  if (!deviceId || !groupId) return;
  const now = Date.now();
  const curMap = loadDeviceGroupAssignments();
  const existing = curMap[deviceId] ?? [];
  const next = existing.includes(groupId)
    ? existing.filter((id) => id !== groupId)
    : [...existing, groupId];
  const updated = { ...curMap };
  if (next.length > 0) {
    updated[deviceId] = next;
  } else {
    delete updated[deviceId];
  }
  const meta = loadDeviceGroupSyncMeta();
  meta.assignmentUpdatedAtMs[deviceId] = Math.max(meta.assignmentUpdatedAtMs[deviceId] ?? 0, now);
  meta.updatedAtMs = Math.max(meta.updatedAtMs, now);
  saveDeviceGroupSyncMeta(meta);
  saveDeviceGroupAssignments(updated, { source: "local" });
}

export function buildLocalSyncedDeviceGroupsEnvelope(): SyncedDeviceGroupsEnvelope | undefined {
  const groups = loadCustomDeviceGroups();
  const meta = loadDeviceGroupSyncMeta();
  const activeGroupIds = new Set(groups.map((g) => g.id));
  const assignments = sanitizeAssignmentsMap(
    loadDeviceGroupAssignments(),
    activeGroupIds,
    meta.assignmentUpdatedAtMs
  );
  const env: SyncedDeviceGroupsEnvelope = {
    updatedAtMs: meta.updatedAtMs,
    groups,
    ...(Object.keys(meta.deletedGroupIds).length > 0
      ? { deletedGroupIds: meta.deletedGroupIds }
      : {}),
    assignments,
    ...(Object.keys(meta.assignmentUpdatedAtMs).length > 0
      ? { assignmentUpdatedAtMs: meta.assignmentUpdatedAtMs }
      : {}),
  };
  return isDeviceGroupsEnvelopeEmpty(env) ? undefined : env;
}

export function hasLocalDeviceGroupsData(): boolean {
  return buildLocalSyncedDeviceGroupsEnvelope() !== undefined;
}

export function mergeDeviceGroupsFromCloud(
  remote: SyncedDeviceGroupsEnvelope | undefined
): { changedLocal: boolean; shouldPushToCloud: boolean } {
  const local: SyncedDeviceGroupsEnvelope = buildLocalSyncedDeviceGroupsEnvelope() ?? {
    updatedAtMs: 0,
    groups: [],
    assignments: {},
  };
  const { merged, changedLocal, shouldPushToCloud } = mergeDeviceGroupsState(local, remote);
  if (changedLocal) {
    saveDeviceGroupSyncMeta({
      updatedAtMs: merged.updatedAtMs,
      deletedGroupIds: merged.deletedGroupIds ?? {},
      assignmentUpdatedAtMs: merged.assignmentUpdatedAtMs ?? {},
    });
    saveCustomDeviceGroups(merged.groups, { silentEvent: true });
    saveDeviceGroupAssignments(merged.assignments, { silentEvent: true });
    dispatchDeviceGroupsSyncEvent({ source: "remote", kind: "groups" });
  }
  return { changedLocal, shouldPushToCloud };
}
