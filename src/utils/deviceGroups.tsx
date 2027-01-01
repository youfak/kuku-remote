import { useCallback, useEffect, useState } from "react";
import {
  GROUPS_SYNC_EVENT,
  createCustomDeviceGroupLocal,
  deleteCustomDeviceGroupLocal,
  dispatchDeviceGroupsSyncEvent,
  loadCustomDeviceGroups,
  loadDeviceGroupAssignments,
  renameCustomDeviceGroupLocal,
  saveCustomDeviceGroups,
  saveDeviceGroupAssignments,
  toggleDeviceInCustomGroupLocal,
  type CustomDeviceGroup,
} from "./deviceGroupsSync";

export type { CustomDeviceGroup };
export {
  GROUPS_SYNC_EVENT,
  loadCustomDeviceGroups,
  loadDeviceGroupAssignments,
  saveCustomDeviceGroups,
  saveDeviceGroupAssignments,
};

export interface AssignableDeviceSummary {
  id: string;
  name: string;
  subtitle?: string;
}

const DEVICE_ALIAS_MAP_KEY = "kuku.remote.deviceAliases.v1";
const HIDDEN_DEVICE_KEYS_STORAGE = "kuku.remote.hiddenDevices.v1";

export function loadDeviceAliases(): Record<string, string> {
  if (typeof window === "undefined") return {};
  try {
    const raw = window.localStorage.getItem(DEVICE_ALIAS_MAP_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
      if (typeof v === "string" && v.trim()) {
        out[k] = v.trim();
      }
    }
    return out;
  } catch {
    return {};
  }
}

export function saveDeviceAlias(deviceKey: string, rawAlias: string): Record<string, string> {
  const cur = loadDeviceAliases();
  const next = { ...cur };
  const clean = rawAlias.trim().slice(0, 40);
  if (clean) {
    next[deviceKey] = clean;
  } else {
    delete next[deviceKey];
  }
  if (typeof window !== "undefined") {
    try {
      window.localStorage.setItem(DEVICE_ALIAS_MAP_KEY, JSON.stringify(next));
    } catch {
      // ignore storage errors
    }
    dispatchDeviceGroupsSyncEvent({ source: "local", kind: "meta" });
  }
  return next;
}

export function loadHiddenDeviceKeys(): string[] {
  if (typeof window === "undefined") return [];
  try {
    const raw = window.localStorage.getItem(HIDDEN_DEVICE_KEYS_STORAGE);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((s): s is string => typeof s === "string" && s.length > 0);
  } catch {
    return [];
  }
}

export function saveHiddenDeviceKeys(keys: string[]) {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(HIDDEN_DEVICE_KEYS_STORAGE, JSON.stringify(Array.from(new Set(keys))));
  } catch {
    // ignore storage errors
  }
  dispatchDeviceGroupsSyncEvent({ source: "local", kind: "meta" });
}

export function useDeviceLocalMeta() {
  const [aliases, setAliases] = useState<Record<string, string>>(() => loadDeviceAliases());
  const [hiddenKeys, setHiddenKeys] = useState<string[]>(() => loadHiddenDeviceKeys());

  useEffect(() => {
    const sync = () => {
      setAliases(loadDeviceAliases());
      setHiddenKeys(loadHiddenDeviceKeys());
    };
    window.addEventListener(GROUPS_SYNC_EVENT, sync);
    window.addEventListener("storage", sync);
    return () => {
      window.removeEventListener(GROUPS_SYNC_EVENT, sync);
      window.removeEventListener("storage", sync);
    };
  }, []);

  const setAlias = useCallback((deviceKey: string, alias: string) => {
    setAliases(saveDeviceAlias(deviceKey, alias));
  }, []);

  const hideDevice = useCallback((deviceKey: string) => {
    const cur = loadHiddenDeviceKeys();
    if (!cur.includes(deviceKey)) {
      const next = [...cur, deviceKey];
      saveHiddenDeviceKeys(next);
      setHiddenKeys(next);
    }
  }, []);

  const clearHiddenDevices = useCallback(() => {
    saveHiddenDeviceKeys([]);
    setHiddenKeys([]);
  }, []);

  return {
    aliases,
    hiddenKeys,
    setAlias,
    hideDevice,
    clearHiddenDevices,
  };
}

export function useCustomDeviceGroups() {
  const [groups, setGroups] = useState<CustomDeviceGroup[]>(() => loadCustomDeviceGroups());
  const [assignments, setAssignments] = useState<Record<string, string[]>>(() =>
    loadDeviceGroupAssignments()
  );

  useEffect(() => {
    const sync = () => {
      setGroups(loadCustomDeviceGroups());
      setAssignments(loadDeviceGroupAssignments());
    };
    window.addEventListener(GROUPS_SYNC_EVENT, sync);
    window.addEventListener("storage", sync);
    return () => {
      window.removeEventListener(GROUPS_SYNC_EVENT, sync);
      window.removeEventListener("storage", sync);
    };
  }, []);

  const createGroup = useCallback((rawName: string): CustomDeviceGroup | null => {
    return createCustomDeviceGroupLocal(rawName);
  }, []);

  const renameGroup = useCallback((groupId: string, rawName: string) => {
    renameCustomDeviceGroupLocal(groupId, rawName);
  }, []);

  const deleteGroup = useCallback((groupId: string) => {
    deleteCustomDeviceGroupLocal(groupId);
  }, []);

  const toggleDeviceInGroup = useCallback((deviceId: string, groupId: string) => {
    toggleDeviceInCustomGroupLocal(deviceId, groupId);
  }, []);

  const isDeviceInGroup = useCallback(
    (deviceId: string, groupId: string): boolean => {
      return Boolean(assignments[deviceId]?.includes(groupId));
    },
    [assignments]
  );

  return {
    groups,
    assignments,
    createGroup,
    renameGroup,
    deleteGroup,
    toggleDeviceInGroup,
    isDeviceInGroup,
  };
}
