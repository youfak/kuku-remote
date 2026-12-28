import type { ConnectedHostView, MeshNodeSummary } from "../types/remote.ts";
import {
  isBrowserMarker,
  isHandheldMarker,
  markerCaption,
  markerForDevice,
} from "./deviceMarker.ts";
import { isNodeWolConfigured } from "./wolVisibility.ts";
import {
  decodePowerWebhookEncryptedBundle,
  encodePowerWebhookEncryptedBundle,
  isEncryptedPowerWebhookBundle,
} from "./relayNodeCode.ts";

export type PowerWebhookMethod = "POST" | "GET" | "PUT";
export type PowerWebhookTriggerMode = "wol_and_webhook" | "webhook_only";

export interface DevicePowerWebhookConfig {
  enabled: boolean;
  url: string;
  method: PowerWebhookMethod;
  headersText: string;
  body: string;
  triggerMode: PowerWebhookTriggerMode;
  updatedAtMs?: number;
}

export interface SyncedPowerWebhooksPayload {
  version: 1;
  updatedAtMs: number;
  webhooks: Record<string, DevicePowerWebhookConfig>;
  deletedIds: Record<string, number>;
}

export interface SyncedPowerWebhooksEnvelope {
  enabled: boolean;
  mode: "e2ee";
  updatedAtMs: number;
  encryptedBundle?: string;
}

export const DEVICE_POWER_WEBHOOK_TOMBSTONES_KEY = "kuku.remote.devicePowerWebhookTombstones.v1";
export const DEVICE_POWER_WEBHOOK_SYNC_ENABLED_KEY = "kuku.remote.devicePowerWebhookSyncEnabled.v1";
export const DEVICE_POWER_WEBHOOK_SYNC_OPTOUT_KEY = "kuku.remote.devicePowerWebhookSyncOptOut.v1";
const MAX_SYNCED_WEBHOOK_BUNDLE_LEN = 12_000;
const MAX_SYNCED_WEBHOOK_TOMBSTONES = 128;

export interface PowerWebhookHeader {
  key: string;
  value: string;
}

export interface ValidatedPowerWebhookPayload {
  url: string;
  method: PowerWebhookMethod;
  headers: PowerWebhookHeader[];
  body: string | null;
  triggerMode: PowerWebhookTriggerMode;
}

export const DEVICE_POWER_WEBHOOK_STORAGE_KEY = "kuku.remote.devicePowerWebhook.v1";
export const DEVICE_POWER_WEBHOOK_EVENT = "kuku:device-power-webhook-changed";

const MAX_WEBHOOK_HEADERS = 16;
const MAX_WEBHOOK_BODY_BYTES = 64 * 1024;

function normalizeStoredConfig(raw: unknown): DevicePowerWebhookConfig | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const url = typeof obj.url === "string" ? obj.url.trim() : "";
  if (!url) return null;
  const methodRaw = typeof obj.method === "string" ? obj.method.trim().toUpperCase() : "POST";
  const method: PowerWebhookMethod =
    methodRaw === "GET" || methodRaw === "PUT" || methodRaw === "POST" ? methodRaw : "POST";
  const triggerMode: PowerWebhookTriggerMode =
    obj.triggerMode === "webhook_only" ? "webhook_only" : "wol_and_webhook";
  const updatedAtMs =
    typeof obj.updatedAtMs === "number" && Number.isFinite(obj.updatedAtMs) && obj.updatedAtMs > 0
      ? Math.trunc(obj.updatedAtMs)
      : undefined;
  return {
    enabled: Boolean(obj.enabled),
    url,
    method,
    headersText: typeof obj.headersText === "string" ? obj.headersText : "",
    body: typeof obj.body === "string" ? obj.body : "",
    triggerMode,
    ...(updatedAtMs !== undefined ? { updatedAtMs } : {}),
  };
}

export function loadPowerWebhookTombstones(): Record<string, number> {
  try {
    if (typeof localStorage === "undefined") return {};
    const raw = localStorage.getItem(DEVICE_POWER_WEBHOOK_TOMBSTONES_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") return {};
    const out: Record<string, number> = {};
    for (const [k, v] of Object.entries(parsed)) {
      if (k.trim() && typeof v === "number" && Number.isFinite(v) && v > 0) {
        out[k.trim()] = Math.trunc(v);
      }
    }
    return out;
  } catch {
    return {};
  }
}

export function savePowerWebhookTombstones(next: Record<string, number>): void {
  try {
    if (typeof localStorage === "undefined") return;
    const entries = Object.entries(next)
      .filter(([id, ts]) => id.trim().length > 0 && Number.isFinite(ts) && ts > 0)
      .sort((a, b) => b[1] - a[1])
      .slice(0, MAX_SYNCED_WEBHOOK_TOMBSTONES);
    if (entries.length === 0) {
      localStorage.removeItem(DEVICE_POWER_WEBHOOK_TOMBSTONES_KEY);
      return;
    }
    const compact: Record<string, number> = {};
    for (const [id, ts] of entries) {
      compact[id] = Math.trunc(ts);
    }
    localStorage.setItem(DEVICE_POWER_WEBHOOK_TOMBSTONES_KEY, JSON.stringify(compact));
  } catch {
    // ignore storage quota errors
  }
}

export function sanitizeSyncedPowerWebhooksEnvelope(
  raw: unknown
): SyncedPowerWebhooksEnvelope | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const rec = raw as Partial<SyncedPowerWebhooksEnvelope>;
  if (typeof rec.enabled !== "boolean") return undefined;
  // Security invariant: power webhooks contain sensitive URLs/Bearer tokens and MUST ONLY ever
  // travel as domain-separated E2EE ciphertext (`kuku-webhook://enc1/`). Reject plaintext shapes.
  if (rec.mode !== "e2ee") return undefined;
  const updatedAtMs =
    typeof rec.updatedAtMs === "number" && Number.isFinite(rec.updatedAtMs) && rec.updatedAtMs > 0
      ? Math.trunc(rec.updatedAtMs)
      : 0;
  const encryptedBundle =
    typeof rec.encryptedBundle === "string" &&
    rec.encryptedBundle.length <= MAX_SYNCED_WEBHOOK_BUNDLE_LEN &&
    isEncryptedPowerWebhookBundle(rec.encryptedBundle)
      ? rec.encryptedBundle.trim()
      : undefined;
  if (rec.enabled && !encryptedBundle) return undefined;
  return {
    enabled: rec.enabled,
    mode: "e2ee",
    updatedAtMs,
    ...(encryptedBundle ? { encryptedBundle } : {}),
  };
}

export async function buildSyncedPowerWebhooksEnvelope(params: {
  enabled: boolean;
  passphrase: string;
  webhooks?: Record<string, DevicePowerWebhookConfig>;
  deletedIds?: Record<string, number>;
}): Promise<SyncedPowerWebhooksEnvelope | undefined> {
  if (!params.enabled) return undefined;
  const now = Date.now();
  const webhooks = params.webhooks ?? listAllDevicePowerWebhooks();
  const deletedIds = params.deletedIds ?? loadPowerWebhookTombstones();
  const payload: SyncedPowerWebhooksPayload = {
    version: 1,
    updatedAtMs: now,
    webhooks,
    deletedIds,
  };
  const encryptedBundle = await encodePowerWebhookEncryptedBundle(
    JSON.stringify(payload),
    params.passphrase
  );
  if (encryptedBundle.length > MAX_SYNCED_WEBHOOK_BUNDLE_LEN) {
    throw new Error("POWER_WEBHOOK_SYNC_PAYLOAD_TOO_LARGE");
  }
  return {
    enabled: true,
    mode: "e2ee",
    updatedAtMs: now,
    encryptedBundle,
  };
}

export async function decryptSyncedPowerWebhooksEnvelope(
  envelope: SyncedPowerWebhooksEnvelope,
  passphrase: string
): Promise<SyncedPowerWebhooksPayload> {
  if (envelope.mode !== "e2ee" || !envelope.encryptedBundle) {
    throw new Error("POWER_WEBHOOK_DECRYPT_FAILED");
  }
  const rawJson = await decodePowerWebhookEncryptedBundle(envelope.encryptedBundle, passphrase);
  const parsed = JSON.parse(rawJson) as Partial<SyncedPowerWebhooksPayload>;
  if (!parsed || typeof parsed !== "object") {
    throw new Error("POWER_WEBHOOK_DECRYPT_FAILED");
  }
  const webhooks: Record<string, DevicePowerWebhookConfig> = {};
  if (parsed.webhooks && typeof parsed.webhooks === "object") {
    for (const [id, cfg] of Object.entries(parsed.webhooks)) {
      const cleanId = id.trim();
      const norm = normalizeStoredConfig(cfg);
      if (cleanId && norm) {
        webhooks[cleanId] = norm;
      }
    }
  }
  const deletedIds: Record<string, number> = {};
  if (parsed.deletedIds && typeof parsed.deletedIds === "object") {
    for (const [id, ts] of Object.entries(parsed.deletedIds)) {
      const cleanId = id.trim();
      if (cleanId && typeof ts === "number" && Number.isFinite(ts) && ts > 0) {
        deletedIds[cleanId] = Math.trunc(ts);
      }
    }
  }
  return {
    version: 1,
    updatedAtMs:
      typeof parsed.updatedAtMs === "number" && Number.isFinite(parsed.updatedAtMs)
        ? Math.trunc(parsed.updatedAtMs)
        : 0,
    webhooks,
    deletedIds,
  };
}

/**
 * Last-Write-Wins merge of decrypted cloud webhooks + deletion tombstones into local storage.
 * Dispatches `DEVICE_POWER_WEBHOOK_EVENT` with `detail.source = "remote"` only when local state
 * actually changes so listeners never echo-upload back to the cloud.
 */
export function mergeDevicePowerWebhooksFromCloud(
  remote: SyncedPowerWebhooksPayload
): { changed: boolean } {
  const localStore = readStore();
  const localTombstones = loadPowerWebhookTombstones();
  const nextStore: Record<string, DevicePowerWebhookConfig> = { ...localStore };
  const nextTombstones: Record<string, number> = { ...localTombstones };
  let changed = false;

  const allIds = new Set<string>([
    ...Object.keys(localStore),
    ...Object.keys(localTombstones),
    ...Object.keys(remote.webhooks),
    ...Object.keys(remote.deletedIds),
  ]);

  for (const id of allIds) {
    const lCfg = localStore[id];
    const rCfg = remote.webhooks[id];
    const lDel = localTombstones[id] ?? 0;
    const rDel = remote.deletedIds[id] ?? 0;
    const lTs = lCfg?.updatedAtMs ?? 0;
    const rTs = rCfg?.updatedAtMs ?? 0;
    const bestDel = Math.max(lDel, rDel);

    if (rDel > lDel) {
      nextTombstones[id] = rDel;
    }

    if (rCfg && rTs >= lTs && rTs >= bestDel) {
      const same =
        lCfg &&
        lCfg.enabled === rCfg.enabled &&
        lCfg.url === rCfg.url &&
        lCfg.method === rCfg.method &&
        lCfg.headersText === rCfg.headersText &&
        lCfg.body === rCfg.body &&
        lCfg.triggerMode === rCfg.triggerMode &&
        (lCfg.updatedAtMs ?? 0) === rTs;
      if (!same) {
        nextStore[id] = rCfg;
        changed = true;
      }
      if (id in nextTombstones && rTs >= nextTombstones[id]) {
        delete nextTombstones[id];
      }
    } else if (bestDel > lTs && id in nextStore) {
      delete nextStore[id];
      changed = true;
    }
  }

  savePowerWebhookTombstones(nextTombstones);
  if (changed) {
    writeStore(nextStore);
    if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
      window.dispatchEvent(
        new CustomEvent(DEVICE_POWER_WEBHOOK_EVENT, {
          detail: { source: "remote" },
        })
      );
    }
  }
  return { changed };
}

function readStore(): Record<string, DevicePowerWebhookConfig> {
  try {
    if (typeof localStorage === "undefined") return {};
    const raw = localStorage.getItem(DEVICE_POWER_WEBHOOK_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") return {};
    const out: Record<string, DevicePowerWebhookConfig> = {};
    for (const [k, v] of Object.entries(parsed)) {
      const normalized = normalizeStoredConfig(v);
      if (normalized) {
        out[k] = normalized;
      }
    }
    return out;
  } catch {
    return {};
  }
}

function writeStore(next: Record<string, DevicePowerWebhookConfig>): void {
  try {
    if (typeof localStorage === "undefined") return;
    if (Object.keys(next).length === 0) {
      localStorage.removeItem(DEVICE_POWER_WEBHOOK_STORAGE_KEY);
    } else {
      localStorage.setItem(DEVICE_POWER_WEBHOOK_STORAGE_KEY, JSON.stringify(next));
    }
  } catch {
    // ignore storage quota/private-mode errors
  }
}

export function getDevicePowerWebhook(deviceId: string): DevicePowerWebhookConfig | null {
  const key = deviceId.trim();
  if (!key) return null;
  const store = readStore();
  return store[key] ?? null;
}

export function setDevicePowerWebhook(
  deviceId: string,
  config: DevicePowerWebhookConfig | null
): void {
  const key = deviceId.trim();
  if (!key) return;
  const now = Date.now();
  const store = readStore();
  const tombstones = loadPowerWebhookTombstones();
  const normalized = config ? normalizeStoredConfig({ ...config, updatedAtMs: now }) : null;
  if (!normalized) {
    delete store[key];
    tombstones[key] = now;
  } else {
    store[key] = normalized;
    delete tombstones[key];
  }
  writeStore(store);
  savePowerWebhookTombstones(tombstones);
  if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
    window.dispatchEvent(
      new CustomEvent(DEVICE_POWER_WEBHOOK_EVENT, {
        detail: { deviceId: key, config: normalized, source: "local" },
      })
    );
  }
}

export function hasActiveDevicePowerWebhook(deviceId: string): boolean {
  const cfg = getDevicePowerWebhook(deviceId);
  if (!cfg?.enabled) return false;
  return validateDevicePowerWebhook(cfg).ok;
}

export function listAllDevicePowerWebhooks(): Record<string, DevicePowerWebhookConfig> {
  return readStore();
}

export function countActiveDevicePowerWebhooks(): number {
  const store = readStore();
  let count = 0;
  for (const cfg of Object.values(store)) {
    if (cfg?.enabled && validateDevicePowerWebhook(cfg).ok) {
      count += 1;
    }
  }
  return count;
}

export interface PowerWebhookTargetDevice {
  deviceId: string;
  displayName: string;
  osLabel: string;
  online: boolean;
  wolReady: boolean;
  wolMacs: string[];
  webhook: DevicePowerWebhookConfig | null;
  webhookActive: boolean;
}

export function collectPowerWebhookTargets(params: {
  cloudNodes?: MeshNodeSummary[];
  hosts?: ConnectedHostView[];
  selfDeviceId?: string | null;
  remarksByDeviceId?: Record<string, string | undefined>;
  savedWebhooks?: Record<string, DevicePowerWebhookConfig>;
}): PowerWebhookTargetDevice[] {
  const savedWebhooks = params.savedWebhooks ?? listAllDevicePowerWebhooks();
  const selfId = params.selfDeviceId?.trim() || null;
  const remarks = params.remarksByDeviceId ?? {};
  const byId = new Map<
    string,
    Omit<PowerWebhookTargetDevice, "webhook" | "webhookActive">
  >();

  for (const node of params.cloudNodes ?? []) {
    const id = node.device_id?.trim();
    if (!id) continue;
    const hasSaved = Boolean(savedWebhooks[id]);
    if (selfId && id === selfId && !hasSaved) continue;
    if (node.node_kind === "kuku_vm_instance") continue;
    const marker = markerForDevice({ kind: "cloud", node });
    if (isHandheldMarker(marker) || isBrowserMarker(marker)) continue;

    const remark = remarks[id]?.trim();
    const wolReady = isNodeWolConfigured(node);
    byId.set(id, {
      deviceId: id,
      displayName: remark || node.display_name || id,
      osLabel: markerCaption(marker, node.os_platform),
      online: Boolean(node.online),
      wolReady,
      wolMacs: wolReady ? (node.wol_macs ?? []) : [],
    });
  }

  for (const host of params.hosts ?? []) {
    const id = host.host_id?.trim();
    if (!id || byId.has(id)) continue;
    const hasSaved = Boolean(savedWebhooks[id]);
    if (selfId && id === selfId && !hasSaved) continue;
    const marker = markerForDevice({ kind: "connected", host });
    if (marker === "vm" || isHandheldMarker(marker) || isBrowserMarker(marker)) continue;

    const remark = remarks[id]?.trim();
    byId.set(id, {
      deviceId: id,
      displayName: remark || host.host_name || id,
      osLabel: markerCaption(marker, host.host_platform),
      online: true,
      wolReady: false,
      wolMacs: [],
    });
  }

  for (const id of Object.keys(savedWebhooks)) {
    if (byId.has(id)) continue;
    const remark = remarks[id]?.trim();
    byId.set(id, {
      deviceId: id,
      displayName: remark || id,
      osLabel: "",
      online: false,
      wolReady: false,
      wolMacs: [],
    });
  }

  const out: PowerWebhookTargetDevice[] = [];
  for (const entry of byId.values()) {
    const webhook = savedWebhooks[entry.deviceId] ?? null;
    const webhookActive = Boolean(
      webhook?.enabled && validateDevicePowerWebhook(webhook).ok
    );
    out.push({
      ...entry,
      webhook,
      webhookActive,
    });
  }

  out.sort((a, b) => {
    if (a.webhookActive !== b.webhookActive) return a.webhookActive ? -1 : 1;
    const aHasSaved = Boolean(a.webhook);
    const bHasSaved = Boolean(b.webhook);
    if (aHasSaved !== bHasSaved) return aHasSaved ? -1 : 1;
    if (a.online !== b.online) return a.online ? -1 : 1;
    return a.displayName.localeCompare(b.displayName, undefined, { sensitivity: "base" });
  });

  return out;
}

export function parsePowerWebhookHeaders(
  headersText: string
): { ok: true; headers: PowerWebhookHeader[] } | { ok: false; error: string } {
  const lines = headersText.split(/\r?\n/);
  const headers: PowerWebhookHeader[] = [];
  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const colonIdx = trimmed.indexOf(":");
    if (colonIdx <= 0) {
      return { ok: false, error: `Invalid header line (expected Key: Value): ${trimmed}` };
    }
    const key = trimmed.slice(0, colonIdx).trim();
    const value = trimmed.slice(colonIdx + 1).trim();
    if (!key || /[\r\n\0\s]/.test(key) || !/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(key)) {
      return { ok: false, error: `Invalid header name: ${key}` };
    }
    if (/[\r\n\0]/.test(value)) {
      return { ok: false, error: `Invalid control characters in header value for ${key}` };
    }
    headers.push({ key, value });
    if (headers.length > MAX_WEBHOOK_HEADERS) {
      return { ok: false, error: `Too many headers (max ${MAX_WEBHOOK_HEADERS})` };
    }
  }
  return { ok: true, headers };
}

export function validateDevicePowerWebhook(
  config: Pick<DevicePowerWebhookConfig, "url" | "method" | "headersText" | "body" | "triggerMode">
): { ok: true; payload: ValidatedPowerWebhookPayload } | { ok: false; error: string } {
  const trimmedUrl = config.url.trim();
  if (!trimmedUrl) {
    return { ok: false, error: "Webhook URL is required" };
  }
  let parsedUrl: URL;
  try {
    parsedUrl = new URL(trimmedUrl);
  } catch {
    return { ok: false, error: "Invalid URL format" };
  }
  const proto = parsedUrl.protocol.toLowerCase();
  if (proto !== "http:" && proto !== "https:") {
    return { ok: false, error: `Unsupported URL protocol: ${parsedUrl.protocol}` };
  }
  if (!parsedUrl.hostname) {
    return { ok: false, error: "Webhook URL must include a host" };
  }

  const parsedHeaders = parsePowerWebhookHeaders(config.headersText);
  if (!parsedHeaders.ok) {
    return parsedHeaders;
  }

  const method: PowerWebhookMethod =
    config.method === "GET" || config.method === "PUT" || config.method === "POST"
      ? config.method
      : "POST";
  const headers = [...parsedHeaders.headers];
  const rawBody = config.body ?? "";
  let body: string | null = null;
  if (method !== "GET" && rawBody.length > 0) {
    const byteLen = new TextEncoder().encode(rawBody).length;
    if (byteLen > MAX_WEBHOOK_BODY_BYTES) {
      return { ok: false, error: `Request body exceeds ${MAX_WEBHOOK_BODY_BYTES} bytes` };
    }
    body = rawBody;
    const trimmedBody = rawBody.trimStart();
    const hasContentType = headers.some((h) => h.key.toLowerCase() === "content-type");
    if (!hasContentType && (trimmedBody.startsWith("{") || trimmedBody.startsWith("["))) {
      headers.push({ key: "Content-Type", value: "application/json" });
    }
  }

  return {
    ok: true,
    payload: {
      url: parsedUrl.toString(),
      method,
      headers,
      body,
      triggerMode: config.triggerMode === "webhook_only" ? "webhook_only" : "wol_and_webhook",
    },
  };
}
