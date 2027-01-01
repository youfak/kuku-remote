import { useCallback, useEffect, useState } from "react";
import {
  sanitizeThemePreferences,
  type ThemePreferencesV2,
} from "../theme/themeEngine";
import type {
  PortMappingRule,
  RelayConnectionMode,
  RelayLinkMode,
  SelfHostedRelayNode,
} from "../types/remote";
import {
  encodeRelayBundleCode,
  isEncryptedRelayBundleCode,
  mergeSelfHostedRelayLists,
  normalizeRelayWsEndpoint,
} from "./relayNodeCode";
import {
  pruneSessionPrefsEnvelopeToFit,
  sanitizeSyncedSessionPrefsEnvelope,
  type SyncedSessionPrefsEnvelope,
} from "./sessionPrefsCloudSync";
import {
  sanitizeSyncedPowerWebhooksEnvelope,
  type SyncedPowerWebhooksEnvelope,
} from "./devicePowerWebhook";
import {
  isDeviceGroupsEnvelopeEmpty,
  sanitizeSyncedDeviceGroupsEnvelope,
  type SyncedDeviceGroupsEnvelope,
} from "./deviceGroupsSync";

export { mergeSelfHostedRelayLists };
export type {
  SyncedSessionPrefsEnvelope,
  SyncedPowerWebhooksEnvelope,
  SyncedDeviceGroupsEnvelope,
};

/**
 * Per-device user metadata (`remark` alias, `favorite` pin, `lastConnectedAtMs`) stored locally
 * in `localStorage` (`kuku-remote-device-meta-v1`) so offline & self-hosted `kuku-relay` sessions
 * work with zero cloud dependency, AND seamlessly merged with `AccountSessionView.client_prefs_json`
 * when signed into `control-remote.kukuvm.com`.
 */
export interface DeviceUserMetadata {
  remark?: string;
  favorite?: boolean;
  lastConnectedAtMs?: number;
  updatedAtMs: number;
}

export type DeviceUserMetaMap = Record<string, DeviceUserMetadata>;

export interface SyncedSelfHostedRelayMetaItem {
  id: string;
  name: string;
  ws_url: string;
  server_pubkey_hex?: string | null;
  connection_mode?: RelayConnectionMode | null;
  link_mode?: RelayLinkMode | null;
  updated_at_ms: number;
}

export interface SyncedSelfHostedRelaysEnvelope {
  enabled: boolean;
  mode: "e2ee" | "metadata_only";
  updatedAtMs: number;
  encryptedBundle?: string;
  nodes?: SyncedSelfHostedRelayMetaItem[];
  deletedIds?: Record<string, number>;
}

export interface SyncedPortMappingEnvelope {
  enabled: boolean;
  updatedAtMs: number;
  rules: PortMappingRule[];
  deletedIds?: Record<string, number>;
}

export interface CloudClientPreferencesPayload {
  version: 1;
  updatedAtMs: number;
  theme?: ThemePreferencesV2;
  devices?: DeviceUserMetaMap;
  deviceGroups?: SyncedDeviceGroupsEnvelope;
  selfHostedRelays?: SyncedSelfHostedRelaysEnvelope;
  portMapping?: SyncedPortMappingEnvelope;
  sessionPrefs?: SyncedSessionPrefsEnvelope;
  powerWebhooks?: SyncedPowerWebhooksEnvelope;
}

export const DEVICE_META_STORAGE_KEY = "kuku-remote-device-meta-v1";
export const RELAY_TOMBSTONES_STORAGE_KEY = "kuku-remote-relay-tombstones-v1";
export const LEGACY_DEVICE_ALIASES_KEY = "kuku.remote.deviceAliases.v1";
export const DEVICE_META_SYNC_EVENT = "kuku:device-meta-sync";

export function loadDeviceUserMetaMap(): DeviceUserMetaMap {
  if (typeof window === "undefined") return {};
  const out: DeviceUserMetaMap = {};
  try {
    const raw = window.localStorage.getItem(DEVICE_META_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as unknown;
      if (parsed && typeof parsed === "object") {
        for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
          if (!k || !v || typeof v !== "object") continue;
          const rec = v as Partial<DeviceUserMetadata>;
          out[k] = {
            remark: typeof rec.remark === "string" ? rec.remark.trim().slice(0, 48) : undefined,
            favorite: Boolean(rec.favorite),
            lastConnectedAtMs:
              typeof rec.lastConnectedAtMs === "number" && Number.isFinite(rec.lastConnectedAtMs)
                ? rec.lastConnectedAtMs
                : undefined,
            updatedAtMs:
              typeof rec.updatedAtMs === "number" && Number.isFinite(rec.updatedAtMs)
                ? rec.updatedAtMs
                : 0,
          };
        }
      }
    }
  } catch {
    // Ignore corrupted storage
  }

  // Non-destructively migrate mobile-only legacy aliases (`kuku.remote.deviceAliases.v1`)
  // into unified `kuku-remote-device-meta-v1` so remarks set on mobile sync with desktop via Cloud.
  try {
    const legacyRaw = window.localStorage.getItem(LEGACY_DEVICE_ALIASES_KEY);
    if (legacyRaw) {
      const legacyParsed = JSON.parse(legacyRaw) as unknown;
      if (legacyParsed && typeof legacyParsed === "object") {
        let migrated = false;
        const now = Date.now();
        for (const [k, v] of Object.entries(legacyParsed as Record<string, unknown>)) {
          if (!k || typeof v !== "string") continue;
          const trimmed = v.trim().slice(0, 48);
          if (!trimmed) continue;
          const existing = out[k];
          if (!existing || (!existing.remark && (existing.updatedAtMs ?? 0) === 0)) {
            out[k] = {
              remark: trimmed,
              favorite: existing?.favorite ?? false,
              lastConnectedAtMs: existing?.lastConnectedAtMs,
              updatedAtMs: existing?.updatedAtMs || now,
            };
            migrated = true;
          }
        }
        if (migrated) {
          saveDeviceUserMetaMap(out, { silentEvent: true });
        }
      }
    }
  } catch {
    // Ignore legacy parse errors
  }

  return out;
}

export function saveDeviceUserMetaMap(
  map: DeviceUserMetaMap,
  options?: { silentEvent?: boolean }
): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(DEVICE_META_STORAGE_KEY, JSON.stringify(map));
  } catch {
    // Ignore storage quota errors
  }
  if (!options?.silentEvent) {
    window.dispatchEvent(new CustomEvent(DEVICE_META_SYNC_EVENT, { detail: map }));
  }
}

/**
 * Last-Write-Wins (`updatedAtMs`) CRDT-style per-device merge between local and cloud preferences.
 */
export function mergeDeviceUserMetaMaps(
  localMap: DeviceUserMetaMap,
  remoteMap: DeviceUserMetaMap | undefined
): { merged: DeviceUserMetaMap; changedLocal: boolean } {
  if (!remoteMap) return { merged: localMap, changedLocal: false };
  const merged: DeviceUserMetaMap = { ...localMap };
  let changedLocal = false;
  for (const [deviceId, remoteEntry] of Object.entries(remoteMap)) {
    if (!deviceId || !remoteEntry || typeof remoteEntry !== "object") continue;
    const cur = merged[deviceId];
    const remoteTs = typeof remoteEntry.updatedAtMs === "number" ? remoteEntry.updatedAtMs : 0;
    const localTs = cur?.updatedAtMs ?? -1;
    if (!cur || remoteTs > localTs) {
      merged[deviceId] = {
        remark:
          typeof remoteEntry.remark === "string"
            ? remoteEntry.remark.trim().slice(0, 48)
            : undefined,
        favorite: Boolean(remoteEntry.favorite),
        lastConnectedAtMs:
          typeof remoteEntry.lastConnectedAtMs === "number"
            ? Math.max(remoteEntry.lastConnectedAtMs, cur?.lastConnectedAtMs ?? 0)
            : cur?.lastConnectedAtMs,
        updatedAtMs: remoteTs,
      };
      changedLocal = true;
    }
  }
  return { merged, changedLocal };
}

export function loadRelayTombstones(): Record<string, number> {
  if (typeof window === "undefined") return {};
  try {
    const raw = window.localStorage.getItem(RELAY_TOMBSTONES_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object") return {};
    const out: Record<string, number> = {};
    for (const [id, ts] of Object.entries(parsed as Record<string, unknown>)) {
      if (id && typeof ts === "number" && Number.isFinite(ts) && ts > 0) {
        out[id] = Math.trunc(ts);
      }
    }
    return out;
  } catch {
    return {};
  }
}

export function saveRelayTombstones(map: Record<string, number>): void {
  if (typeof window === "undefined") return;
  try {
    const entries = Object.entries(map)
      .filter(([id, ts]) => Boolean(id) && Number.isFinite(ts) && ts > 0)
      .sort((a, b) => b[1] - a[1])
      .slice(0, 128);
    const compact: Record<string, number> = {};
    for (const [id, ts] of entries) {
      compact[id] = Math.trunc(ts);
    }
    window.localStorage.setItem(RELAY_TOMBSTONES_STORAGE_KEY, JSON.stringify(compact));
  } catch {
    // Ignore storage quota errors
  }
}

export function recordRelayTombstone(id: string, tsMs = Date.now()): Record<string, number> {
  const cur = loadRelayTombstones();
  if (id) {
    cur[id] = Math.max(Math.trunc(tsMs), cur[id] ?? 0);
    saveRelayTombstones(cur);
  }
  return cur;
}

export async function buildSyncedSelfHostedRelaysEnvelope(opts: {
  enabled: boolean;
  includeKeys: boolean;
  nodes: SelfHostedRelayNode[];
  syncPassphrase?: string | null;
  deletedIds?: Record<string, number>;
}): Promise<SyncedSelfHostedRelaysEnvelope | undefined> {
  if (!opts.enabled) {
    return undefined;
  }
  const compactDeleted: Record<string, number> = {};
  if (opts.deletedIds) {
    const entries = Object.entries(opts.deletedIds)
      .filter(([id, ts]) => Boolean(id) && Number.isFinite(ts) && ts > 0)
      .sort((a, b) => b[1] - a[1])
      .slice(0, 64);
    for (const [id, ts] of entries) {
      compactDeleted[id] = Math.trunc(ts);
    }
  }
  const hasDeleted = Object.keys(compactDeleted).length > 0;
  const now = Date.now();

  if (opts.includeKeys) {
    const cleanPass = (opts.syncPassphrase ?? "").trim();
    if (!cleanPass) {
      return undefined;
    }
    const encryptedBundle =
      opts.nodes.length > 0
        ? await encodeRelayBundleCode(opts.nodes, cleanPass)
        : undefined;
    return {
      enabled: true,
      mode: "e2ee",
      updatedAtMs: now,
      encryptedBundle,
      deletedIds: hasDeleted ? compactDeleted : undefined,
    };
  }

  const strippedNodes: SyncedSelfHostedRelayMetaItem[] = opts.nodes.map((n) => ({
    id: n.id,
    name: n.name,
    ws_url: normalizeRelayWsEndpoint(n.ws_url),
    server_pubkey_hex:
      typeof n.server_pubkey_hex === "string" && n.server_pubkey_hex.trim()
        ? n.server_pubkey_hex.trim()
        : null,
    connection_mode: n.connection_mode === "relay_only" ? "relay_only" : "auto",
    link_mode:
      n.link_mode === "https_stream" || n.link_mode === "https_poll"
        ? n.link_mode
        : "auto",
    updated_at_ms:
      typeof n.updated_at_ms === "number" && Number.isFinite(n.updated_at_ms) && n.updated_at_ms > 0
        ? Math.trunc(n.updated_at_ms)
        : now,
  }));

  return {
    enabled: true,
    mode: "metadata_only",
    updatedAtMs: now,
    nodes: strippedNodes,
    deletedIds: hasDeleted ? compactDeleted : undefined,
  };
}

const MAX_CLOUD_CLIENT_PREFS_BYTES = 28 * 1024;

function measureUtf8Bytes(text: string): number {
  if (typeof TextEncoder !== "undefined") {
    return new TextEncoder().encode(text).length;
  }
  return text.length * 2;
}

export function serializeCloudClientPreferences(
  theme: ThemePreferencesV2,
  devices: DeviceUserMetaMap,
  selfHostedRelays?: SyncedSelfHostedRelaysEnvelope,
  portMapping?: SyncedPortMappingEnvelope,
  sessionPrefs?: SyncedSessionPrefsEnvelope,
  powerWebhooks?: SyncedPowerWebhooksEnvelope,
  deviceGroups?: SyncedDeviceGroupsEnvelope
): string {
  // Prune empty tombstones older than active entries to keep payload compact (< 16 KiB)
  const compactDevices: DeviceUserMetaMap = {};
  const entries = Object.entries(devices)
    .filter(([, meta]) => Boolean(meta.remark) || Boolean(meta.favorite) || (meta.updatedAtMs ?? 0) > 0)
    .sort((a, b) => (b[1].updatedAtMs ?? 0) - (a[1].updatedAtMs ?? 0))
    .slice(0, 160);
  for (const [id, meta] of entries) {
    compactDevices[id] = meta;
  }
  const payload: CloudClientPreferencesPayload = {
    version: 1,
    updatedAtMs: Date.now(),
    theme,
    devices: compactDevices,
  };
  const sanitizedGroups = deviceGroups
    ? sanitizeSyncedDeviceGroupsEnvelope(deviceGroups)
    : undefined;
  if (sanitizedGroups && !isDeviceGroupsEnvelopeEmpty(sanitizedGroups)) {
    payload.deviceGroups = sanitizedGroups;
  }
  // Privacy invariant: NEVER attach `selfHostedRelays` unless opt-in sync is explicitly enabled.
  if (selfHostedRelays && selfHostedRelays.enabled) {
    payload.selfHostedRelays = selfHostedRelays;
  }
  if (portMapping && portMapping.enabled) {
    payload.portMapping = {
      enabled: true,
      updatedAtMs: portMapping.updatedAtMs,
      rules: portMapping.rules.map((r) => ({ ...r })),
      deletedIds: portMapping.deletedIds ? { ...portMapping.deletedIds } : undefined,
    };
  }
  if (sessionPrefs) {
    payload.sessionPrefs = sessionPrefs;
  }
  // Security invariant: only attach `powerWebhooks` when opt-in E2EE ciphertext is enabled.
  if (
    powerWebhooks &&
    powerWebhooks.enabled &&
    powerWebhooks.mode === "e2ee" &&
    powerWebhooks.encryptedBundle
  ) {
    payload.powerWebhooks = powerWebhooks;
  }

  let serialized = pruneSessionPrefsEnvelopeToFit(
    payload,
    MAX_CLOUD_CLIENT_PREFS_BYTES,
    measureUtf8Bytes
  );
  if (payload.portMapping && measureUtf8Bytes(serialized) > MAX_CLOUD_CLIENT_PREFS_BYTES) {
    const deletedIdsMap = payload.portMapping.deletedIds;
    if (deletedIdsMap) {
      const oldestDeleted = Object.entries(deletedIdsMap).sort((a, b) => a[1] - b[1]);
      while (oldestDeleted.length > 0 && measureUtf8Bytes(serialized) > MAX_CLOUD_CLIENT_PREFS_BYTES) {
        const next = oldestDeleted.shift();
        if (next) {
          delete deletedIdsMap[next[0]];
        }
        if (oldestDeleted.length === 0) {
          payload.portMapping.deletedIds = undefined;
        }
        serialized = JSON.stringify(payload);
      }
    }
    while (
      measureUtf8Bytes(serialized) > MAX_CLOUD_CLIENT_PREFS_BYTES &&
      payload.portMapping.rules.length > 0
    ) {
      let oldestDisabledIdx = -1;
      let oldestTs = Infinity;
      for (let i = 0; i < payload.portMapping.rules.length; i += 1) {
        const rule = payload.portMapping.rules[i];
        if (!rule.enabled && rule.updated_at_ms <= oldestTs) {
          oldestTs = rule.updated_at_ms;
          oldestDisabledIdx = i;
        }
      }
      if (oldestDisabledIdx < 0) break;
      payload.portMapping.rules.splice(oldestDisabledIdx, 1);
      serialized = JSON.stringify(payload);
    }
  }

  if (payload.deviceGroups && measureUtf8Bytes(serialized) > MAX_CLOUD_CLIENT_PREFS_BYTES) {
    const delGroups = payload.deviceGroups.deletedGroupIds;
    if (delGroups) {
      const oldestDelGroups = Object.entries(delGroups).sort((a, b) => a[1] - b[1]);
      while (oldestDelGroups.length > 0 && measureUtf8Bytes(serialized) > MAX_CLOUD_CLIENT_PREFS_BYTES) {
        const next = oldestDelGroups.shift();
        if (next) delete delGroups[next[0]];
        if (oldestDelGroups.length === 0) payload.deviceGroups.deletedGroupIds = undefined;
        serialized = JSON.stringify(payload);
      }
    }
    const assignTs = payload.deviceGroups.assignmentUpdatedAtMs;
    if (assignTs && measureUtf8Bytes(serialized) > MAX_CLOUD_CLIENT_PREFS_BYTES) {
      const oldestOrphanTs = Object.entries(assignTs)
        .filter(([devId]) => !payload.deviceGroups?.assignments[devId]?.length)
        .sort((a, b) => a[1] - b[1]);
      while (oldestOrphanTs.length > 0 && measureUtf8Bytes(serialized) > MAX_CLOUD_CLIENT_PREFS_BYTES) {
        const next = oldestOrphanTs.shift();
        if (next) delete assignTs[next[0]];
        if (Object.keys(assignTs).length === 0) payload.deviceGroups.assignmentUpdatedAtMs = undefined;
        serialized = JSON.stringify(payload);
      }
    }
  }

  return serialized;
}

function sanitizeSyncedRelaysEnvelope(
  raw: unknown
): SyncedSelfHostedRelaysEnvelope | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const rec = raw as Partial<SyncedSelfHostedRelaysEnvelope>;
  if (typeof rec.enabled !== "boolean") return undefined;
  const mode = rec.mode === "e2ee" ? "e2ee" : "metadata_only";
  const updatedAtMs =
    typeof rec.updatedAtMs === "number" && Number.isFinite(rec.updatedAtMs)
      ? Math.trunc(rec.updatedAtMs)
      : 0;
  const encryptedBundle =
    typeof rec.encryptedBundle === "string" && isEncryptedRelayBundleCode(rec.encryptedBundle)
      ? rec.encryptedBundle.trim()
      : undefined;
  const nodes: SyncedSelfHostedRelayMetaItem[] | undefined = Array.isArray(rec.nodes)
    ? rec.nodes
        .filter((item): item is SyncedSelfHostedRelayMetaItem => {
          return Boolean(
            item &&
              typeof item === "object" &&
              typeof item.id === "string" &&
              typeof item.ws_url === "string" &&
              item.ws_url.trim()
          );
        })
        .map((item) => ({
          id: item.id.trim(),
          name: typeof item.name === "string" && item.name.trim() ? item.name.trim() : item.ws_url.trim(),
          ws_url: normalizeRelayWsEndpoint(item.ws_url),
          server_pubkey_hex:
            typeof item.server_pubkey_hex === "string" && item.server_pubkey_hex.trim()
              ? item.server_pubkey_hex.trim()
              : null,
          connection_mode: item.connection_mode === "relay_only" ? "relay_only" : "auto",
          link_mode:
            item.link_mode === "https_stream" || item.link_mode === "https_poll"
              ? item.link_mode
              : "auto",
          updated_at_ms:
            typeof item.updated_at_ms === "number" && Number.isFinite(item.updated_at_ms)
              ? Math.trunc(item.updated_at_ms)
              : 0,
        }))
    : undefined;
  let deletedIds: Record<string, number> | undefined;
  if (rec.deletedIds && typeof rec.deletedIds === "object") {
    const cleanDel: Record<string, number> = {};
    for (const [id, ts] of Object.entries(rec.deletedIds)) {
      if (id && typeof ts === "number" && Number.isFinite(ts) && ts > 0) {
        cleanDel[id] = Math.trunc(ts);
      }
    }
    if (Object.keys(cleanDel).length > 0) {
      deletedIds = cleanDel;
    }
  }
  return {
    enabled: rec.enabled,
    mode,
    updatedAtMs,
    encryptedBundle,
    nodes,
    deletedIds,
  };
}

function sanitizeSyncedPortMappingEnvelope(
  raw: unknown
): SyncedPortMappingEnvelope | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const rec = raw as Partial<SyncedPortMappingEnvelope>;
  if (typeof rec.enabled !== "boolean") return undefined;
  const updatedAtMs =
    typeof rec.updatedAtMs === "number" && Number.isFinite(rec.updatedAtMs) && rec.updatedAtMs >= 0
      ? Math.trunc(rec.updatedAtMs)
      : 0;
  const rules: PortMappingRule[] = Array.isArray(rec.rules)
    ? rec.rules
        .filter((item): item is PortMappingRule => {
          if (!item || typeof item !== "object") return false;
          if (typeof item.rule_id !== "string" || !item.rule_id.trim()) return false;
          if (typeof item.device_id !== "string" || !item.device_id.trim()) return false;
          if (
            typeof item.local_port !== "number" ||
            !Number.isInteger(item.local_port) ||
            item.local_port < 1 ||
            item.local_port > 65535
          ) {
            return false;
          }
          return true;
        })
        .slice(0, 160)
        .map((item, idx) => {
          const mode = item.mode === "socks5" ? "socks5" : "tcp";
          const targetPortRaw =
            typeof item.target_port === "number" && Number.isInteger(item.target_port)
              ? item.target_port
              : 0;
          const maxStreamsRaw =
            typeof item.max_streams === "number" && Number.isInteger(item.max_streams)
              ? item.max_streams
              : 32;
          return {
            rule_id: item.rule_id.trim().slice(0, 64),
            device_id: item.device_id.trim().slice(0, 96),
            name:
              typeof item.name === "string" && item.name.trim()
                ? item.name.trim().slice(0, 48)
                : `Rule ${idx + 1}`,
            mode,
            bind_ip:
              typeof item.bind_ip === "string" && item.bind_ip.trim()
                ? item.bind_ip.trim().slice(0, 64)
                : "127.0.0.1",
            local_port: item.local_port,
            target_host:
              typeof item.target_host === "string" && item.target_host.trim()
                ? item.target_host.trim().slice(0, 128)
                : "127.0.0.1",
            target_port: Math.max(0, Math.min(65535, targetPortRaw)),
            enabled: Boolean(item.enabled),
            auto_start: item.auto_start !== false,
            max_streams: Math.max(1, Math.min(64, maxStreamsRaw)),
            preset_tag:
              typeof item.preset_tag === "string" && item.preset_tag.trim()
                ? item.preset_tag.trim().slice(0, 32)
                : null,
            sort_order:
              typeof item.sort_order === "number" && Number.isFinite(item.sort_order)
                ? Math.trunc(item.sort_order)
                : idx,
            created_at_ms:
              typeof item.created_at_ms === "number" && Number.isFinite(item.created_at_ms)
                ? Math.trunc(item.created_at_ms)
                : 0,
            updated_at_ms:
              typeof item.updated_at_ms === "number" && Number.isFinite(item.updated_at_ms)
                ? Math.trunc(item.updated_at_ms)
                : 0,
          };
        })
    : [];

  let deletedIds: Record<string, number> | undefined;
  if (rec.deletedIds && typeof rec.deletedIds === "object") {
    const entries = Object.entries(rec.deletedIds)
      .filter(([id, ts]) => Boolean(id) && typeof ts === "number" && Number.isFinite(ts) && ts > 0)
      .sort((a, b) => b[1] - a[1])
      .slice(0, 128);
    if (entries.length > 0) {
      deletedIds = {};
      for (const [id, ts] of entries) {
        deletedIds[id] = Math.trunc(ts);
      }
    }
  }

  return {
    enabled: rec.enabled,
    updatedAtMs,
    rules,
    deletedIds,
  };
}

export function parseCloudClientPreferences(
  rawJson: string | null | undefined
): CloudClientPreferencesPayload | null {
  if (!rawJson || !rawJson.trim()) return null;
  try {
    const parsed = JSON.parse(rawJson) as Partial<CloudClientPreferencesPayload>;
    if (!parsed || typeof parsed !== "object") return null;
    return {
      version: 1,
      updatedAtMs: typeof parsed.updatedAtMs === "number" ? parsed.updatedAtMs : 0,
      theme: parsed.theme ? sanitizeThemePreferences(parsed.theme) : undefined,
      devices:
        parsed.devices && typeof parsed.devices === "object" ? parsed.devices : undefined,
      deviceGroups: sanitizeSyncedDeviceGroupsEnvelope(parsed.deviceGroups),
      selfHostedRelays: sanitizeSyncedRelaysEnvelope(parsed.selfHostedRelays),
      portMapping: sanitizeSyncedPortMappingEnvelope(parsed.portMapping),
      sessionPrefs: sanitizeSyncedSessionPrefsEnvelope(parsed.sessionPrefs),
      powerWebhooks: sanitizeSyncedPowerWebhooksEnvelope(parsed.powerWebhooks),
    };
  } catch {
    return null;
  }
}

/**
 * Formats an offline `last_seen_ms` epoch timestamp into human-friendly localized relative duration
 * (e.g. `"14分钟前"` / `"2小时前"` / `"3天前"`). Returns `""` if `lastSeenMs` is missing or invalid.
 */
export function formatRelativeOfflineAgo(
  lastSeenMs: number | null | undefined,
  nowMs: number,
  t: (key: string, params?: Record<string, string | number>) => string
): string {
  if (!lastSeenMs || !Number.isFinite(lastSeenMs) || lastSeenMs <= 0) return "";
  const diffSecs = Math.max(0, Math.floor((nowMs - lastSeenMs) / 1000));
  if (diffSecs < 60) {
    return t("bento.offlineJustNow");
  }
  const mins = Math.floor(diffSecs / 60);
  if (mins < 60) {
    return t("bento.offlineMinsAgo", { count: mins });
  }
  const hours = Math.floor(mins / 60);
  if (hours < 24) {
    return t("bento.offlineHoursAgo", { count: hours });
  }
  const days = Math.floor(hours / 24);
  return t("bento.offlineDaysAgo", { count: days });
}

export function formatBytesHuman(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx += 1;
  }
  return `${val >= 100 || idx === 0 ? Math.round(val) : val.toFixed(1)} ${units[idx]}`;
}

export function formatRateBytesPerSec(bps: number | null | undefined): string {
  if (bps === null || bps === undefined || !Number.isFinite(bps) || bps < 0) return "—";
  if (bps < 1024) return `${Math.round(bps)} B/s`;
  if (bps < 1024 * 1024) return `${(bps / 1024).toFixed(bps >= 10 * 1024 ? 0 : 1)} KB/s`;
  return `${(bps / (1024 * 1024)).toFixed(1)} MB/s`;
}

export function useDeviceUserMetadata(onLocalMutate?: (nextMap: DeviceUserMetaMap) => void) {
  const [metaMap, setMetaMap] = useState<DeviceUserMetaMap>(() => loadDeviceUserMetaMap());

  useEffect(() => {
    if (typeof window === "undefined") return;
    const reload = () => setMetaMap(loadDeviceUserMetaMap());
    const onStorage = (ev: StorageEvent) => {
      if (!ev.key || ev.key === DEVICE_META_STORAGE_KEY) {
        reload();
      }
    };
    window.addEventListener("storage", onStorage);
    window.addEventListener(DEVICE_META_SYNC_EVENT, reload);
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener(DEVICE_META_SYNC_EVENT, reload);
    };
  }, []);

  const setDeviceRemark = useCallback(
    (deviceId: string, remark: string) => {
      const clean = remark.trim().slice(0, 48);
      setMetaMap((prev) => {
        const cur = prev[deviceId];
        const next: DeviceUserMetaMap = {
          ...prev,
          [deviceId]: {
            ...cur,
            remark: clean || undefined,
            updatedAtMs: Date.now(),
          },
        };
        saveDeviceUserMetaMap(next);
        onLocalMutate?.(next);
        return next;
      });
    },
    [onLocalMutate]
  );

  const toggleDeviceFavorite = useCallback(
    (deviceId: string) => {
      setMetaMap((prev) => {
        const cur = prev[deviceId];
        const nextFav = !cur?.favorite;
        const next: DeviceUserMetaMap = {
          ...prev,
          [deviceId]: {
            ...cur,
            favorite: nextFav,
            updatedAtMs: Date.now(),
          },
        };
        saveDeviceUserMetaMap(next);
        onLocalMutate?.(next);
        return next;
      });
    },
    [onLocalMutate]
  );

  const touchDeviceConnected = useCallback((deviceId: string) => {
    setMetaMap((prev) => {
      const cur = prev[deviceId];
      const now = Date.now();
      const next: DeviceUserMetaMap = {
        ...prev,
        [deviceId]: {
          ...cur,
          lastConnectedAtMs: now,
          updatedAtMs: cur?.updatedAtMs ?? now,
        },
      };
      saveDeviceUserMetaMap(next);
      return next;
    });
  }, []);

  return {
    metaMap,
    setMetaMap,
    setDeviceRemark,
    toggleDeviceFavorite,
    touchDeviceConnected,
  };
}
