import type {
  RelayConnectionMode,
  RelayLinkMode,
  SelfHostedRelayNode,
} from "../types/remote";

export const RELAY_CODE_V1_PREFIX = "kuku-relay://v1/";
export const RELAY_CODE_ENC1_PREFIX = "kuku-relay://enc1/";
export const RELAY_BUNDLE_AAD = "kuku-relay-bundle-enc1";
export const RELAY_BUNDLE_VERSION_BYTE = 0x01;
export const RELAY_BUNDLE_PBKDF2_ITERS = 210_000;
export const RELAY_BUNDLE_MIN_ITERS = 10_000;
export const RELAY_BUNDLE_MAX_ITERS = 2_000_000;
export const SELF_HOSTED_FALLBACK_CONSENT_PREFIX =
  "SELF_HOSTED_RELAY_FALLBACK_CONSENT_REQUIRED";

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder("utf-8", { fatal: true });

export function bytesToBase64UrlNoPad(bytes: Uint8Array): string {
  let binary = "";
  const chunkSize = 0x6000;
  for (let offset = 0; offset < bytes.byteLength; offset += chunkSize) {
    const slice = bytes.subarray(offset, Math.min(bytes.byteLength, offset + chunkSize));
    for (let i = 0; i < slice.byteLength; i += 1) {
      binary += String.fromCharCode(slice[i]);
    }
  }
  return btoa(binary)
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/g, "");
}

export function base64UrlToBytes(rawB64Url: string): Uint8Array {
  const clean = rawB64Url.replace(/\s+/g, "").replace(/=+$/g, "");
  if (!clean || !/^[A-Za-z0-9\-_]+$/.test(clean) || clean.length % 4 === 1) {
    throw new Error("RELAY_CODE_INVALID_BASE64");
  }
  const padLen = (4 - (clean.length % 4)) % 4;
  const stdB64 = clean.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat(padLen);
  let binary: string;
  try {
    binary = atob(stdB64);
  } catch {
    throw new Error("RELAY_CODE_INVALID_BASE64");
  }
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

export function normalizeRelayWsEndpoint(rawUrl: string): string {
  const trimmed = rawUrl.trim().replace(/\/+$/, "");
  if (!trimmed) return "";
  const lower = trimmed.toLowerCase();
  if (lower.startsWith("ws://") || lower.startsWith("wss://")) {
    return trimmed;
  }
  if (lower.startsWith("https://")) {
    return `wss://${trimmed.slice("https://".length)}`;
  }
  if (lower.startsWith("http://")) {
    return `ws://${trimmed.slice("http://".length)}`;
  }
  return `ws://${trimmed}`;
}

export function deriveRelayHttpsEndpoint(wsUrl: string, existingHttps?: string | null): string | null {
  if (typeof existingHttps === "string" && existingHttps.trim()) {
    return existingHttps.trim().replace(/\/+$/, "");
  }
  const cleanWs = wsUrl.trim().replace(/\/+$/, "");
  if (cleanWs.toLowerCase().startsWith("wss://")) {
    return `https://${cleanWs.slice("wss://".length)}`;
  }
  if (cleanWs.toLowerCase().startsWith("ws://")) {
    return `http://${cleanWs.slice("ws://".length)}`;
  }
  return null;
}

function deterministicFallbackId(wsUrl: string, index: number): string {
  let hash = 2166136261;
  const src = `${wsUrl}#${index}`;
  for (let i = 0; i < src.length; i += 1) {
    hash ^= src.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return `sh-${(hash >>> 0).toString(16).padStart(8, "0")}`;
}

function normalizeConnectionMode(mode: unknown): RelayConnectionMode {
  return mode === "relay_only" ? "relay_only" : "auto";
}

function normalizeLinkMode(mode: unknown): RelayLinkMode {
  if (mode === "https_stream" || mode === "https_poll") {
    return mode;
  }
  return "auto";
}

export function sanitizeRelayNodeForBundle(
  raw: Partial<SelfHostedRelayNode> & Record<string, unknown>,
  index = 0
): SelfHostedRelayNode | null {
  const rawWs =
    typeof raw.ws_url === "string" && raw.ws_url.trim()
      ? raw.ws_url
      : typeof raw.url === "string" && raw.url.trim()
        ? raw.url
        : typeof raw.https_url === "string" && raw.https_url.trim()
          ? raw.https_url
          : "";
  const wsUrl = normalizeRelayWsEndpoint(rawWs);
  if (!wsUrl) return null;

  const id =
    typeof raw.id === "string" && raw.id.trim()
      ? raw.id.trim()
      : deterministicFallbackId(wsUrl, index);
  const name =
    typeof raw.name === "string" && raw.name.trim() ? raw.name.trim() : wsUrl;
  const rawToken =
    typeof raw.access_token === "string"
      ? raw.access_token
      : typeof raw.key === "string"
        ? raw.key
        : null;
  const accessToken = rawToken && rawToken.trim() ? rawToken.trim() : null;
  const serverPubkeyHex =
    typeof raw.server_pubkey_hex === "string" && raw.server_pubkey_hex.trim()
      ? raw.server_pubkey_hex.trim()
      : null;
  const httpsUrl = deriveRelayHttpsEndpoint(
    wsUrl,
    typeof raw.https_url === "string" ? raw.https_url : null
  );
  const updatedAtMs =
    typeof raw.updated_at_ms === "number" && Number.isFinite(raw.updated_at_ms) && raw.updated_at_ms > 0
      ? Math.trunc(raw.updated_at_ms)
      : Date.now();

  return {
    id,
    name,
    ws_url: wsUrl,
    https_url: httpsUrl,
    connection_mode: normalizeConnectionMode(raw.connection_mode),
    link_mode: normalizeLinkMode(raw.link_mode),
    access_token: accessToken,
    server_pubkey_hex: serverPubkeyHex,
    updated_at_ms: updatedAtMs,
  };
}

function parseNodesFromDecodedJson(jsonText: string): SelfHostedRelayNode[] {
  let parsed: unknown;
  try {
    parsed = JSON.parse(jsonText);
  } catch {
    throw new Error("RELAY_CODE_INVALID_JSON");
  }

  let candidateList: unknown[];
  if (Array.isArray(parsed)) {
    candidateList = parsed;
  } else if (
    parsed &&
    typeof parsed === "object" &&
    Array.isArray((parsed as { nodes?: unknown }).nodes)
  ) {
    candidateList = (parsed as { nodes: unknown[] }).nodes;
  } else if (parsed && typeof parsed === "object") {
    candidateList = [parsed];
  } else {
    throw new Error("RELAY_CODE_INVALID_JSON");
  }

  const out: SelfHostedRelayNode[] = [];
  for (let i = 0; i < candidateList.length; i += 1) {
    const item = candidateList[i];
    if (!item || typeof item !== "object") continue;
    const clean = sanitizeRelayNodeForBundle(item as Record<string, unknown>, i);
    if (clean) {
      out.push(clean);
    }
  }
  if (out.length === 0) {
    throw new Error("RELAY_CODE_EMPTY_NODES");
  }
  return out;
}

export function isRelayBundleCode(raw: string): boolean {
  if (typeof raw !== "string") return false;
  const trimmed = raw.trim();
  if (/^kuku-relay:\/\/(v1|enc1)\//i.test(trimmed)) return true;
  const compact = trimmed.replace(/\s+/g, "");
  return /^kuku-relay:\/\/(v1|enc1)\//i.test(compact);
}

export function isEncryptedRelayBundleCode(raw: string): boolean {
  if (typeof raw !== "string") return false;
  const trimmed = raw.trim();
  if (/^kuku-relay:\/\/enc1\//i.test(trimmed)) return true;
  const compact = trimmed.replace(/\s+/g, "");
  return /^kuku-relay:\/\/enc1\//i.test(compact);
}

export function encodeRelayQuickCode(nodes: SelfHostedRelayNode[]): string {
  const cleanNodes: SelfHostedRelayNode[] = [];
  for (let i = 0; i < nodes.length; i += 1) {
    const sanitized = sanitizeRelayNodeForBundle(
      nodes[i] as unknown as Partial<SelfHostedRelayNode> & Record<string, unknown>,
      i
    );
    if (sanitized) cleanNodes.push(sanitized);
  }
  if (cleanNodes.length === 0) {
    throw new Error("RELAY_CODE_EMPTY_NODES");
  }
  const utf8Bytes = textEncoder.encode(JSON.stringify({ v: 1, nodes: cleanNodes }));
  return `${RELAY_CODE_V1_PREFIX}${bytesToBase64UrlNoPad(utf8Bytes)}`;
}

async function deriveRelayBundleAesKey(
  cleanPassphrase: string,
  salt: Uint8Array,
  iterations: number,
  usages: KeyUsage[]
): Promise<CryptoKey> {
  if (typeof crypto === "undefined" || !crypto.subtle) {
    throw new Error("WEBCRYPTO_UNAVAILABLE");
  }
  const passBytes = textEncoder.encode(cleanPassphrase);
  const baseKey = await crypto.subtle.importKey(
    "raw",
    passBytes.buffer.slice(
      passBytes.byteOffset,
      passBytes.byteOffset + passBytes.byteLength
    ) as ArrayBuffer,
    "PBKDF2",
    false,
    ["deriveKey"]
  );
  const saltBuf = salt.buffer.slice(
    salt.byteOffset,
    salt.byteOffset + salt.byteLength
  ) as ArrayBuffer;
  return crypto.subtle.deriveKey(
    {
      name: "PBKDF2",
      salt: saltBuf,
      iterations,
      hash: "SHA-256",
    },
    baseKey,
    { name: "AES-GCM", length: 256 },
    false,
    usages
  );
}

export async function encodeRelayBundleCode(
  nodes: SelfHostedRelayNode[],
  passphrase?: string
): Promise<string> {
  const cleanPass = (passphrase ?? "").trim();
  if (!cleanPass) {
    return encodeRelayQuickCode(nodes);
  }

  const cleanNodes: SelfHostedRelayNode[] = [];
  for (let i = 0; i < nodes.length; i += 1) {
    const sanitized = sanitizeRelayNodeForBundle(
      nodes[i] as unknown as Partial<SelfHostedRelayNode> & Record<string, unknown>,
      i
    );
    if (sanitized) cleanNodes.push(sanitized);
  }
  if (cleanNodes.length === 0) {
    throw new Error("RELAY_CODE_EMPTY_NODES");
  }

  const plainBytes = textEncoder.encode(JSON.stringify({ v: 1, nodes: cleanNodes }));
  const salt = crypto.getRandomValues(new Uint8Array(16));
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const aad = textEncoder.encode(RELAY_BUNDLE_AAD);
  const key = await deriveRelayBundleAesKey(
    cleanPass,
    salt,
    RELAY_BUNDLE_PBKDF2_ITERS,
    ["encrypt"]
  );

  const cipherBuf = await crypto.subtle.encrypt(
    {
      name: "AES-GCM",
      iv,
      additionalData: aad.buffer.slice(
        aad.byteOffset,
        aad.byteOffset + aad.byteLength
      ) as ArrayBuffer,
      tagLength: 128,
    },
    key,
    plainBytes.buffer.slice(
      plainBytes.byteOffset,
      plainBytes.byteOffset + plainBytes.byteLength
    ) as ArrayBuffer
  );
  const cipherAndTag = new Uint8Array(cipherBuf);

  const envelope = new Uint8Array(33 + cipherAndTag.byteLength);
  envelope[0] = RELAY_BUNDLE_VERSION_BYTE;
  new DataView(envelope.buffer).setUint32(1, RELAY_BUNDLE_PBKDF2_ITERS, false);
  envelope.set(salt, 5);
  envelope.set(iv, 21);
  envelope.set(cipherAndTag, 33);

  return `${RELAY_CODE_ENC1_PREFIX}${bytesToBase64UrlNoPad(envelope)}`;
}

export function decodeRelayQuickCodeSync(code: string): SelfHostedRelayNode[] | null {
  if (typeof code !== "string") return null;
  const compact = code.replace(/\s+/g, "");
  if (!compact.toLowerCase().startsWith(RELAY_CODE_V1_PREFIX)) {
    return null;
  }
  try {
    const b64Payload = compact.slice(RELAY_CODE_V1_PREFIX.length);
    const rawBytes = base64UrlToBytes(b64Payload);
    const jsonText = textDecoder.decode(rawBytes);
    return parseNodesFromDecodedJson(jsonText);
  } catch {
    return null;
  }
}

export async function decodeRelayBundleCode(
  code: string,
  passphrase?: string
): Promise<SelfHostedRelayNode[]> {
  const compact = (code ?? "").replace(/\s+/g, "");
  if (!compact) {
    throw new Error("RELAY_CODE_INVALID_FORMAT");
  }

  const lower = compact.toLowerCase();
  if (lower.startsWith(RELAY_CODE_V1_PREFIX)) {
    const b64Payload = compact.slice(RELAY_CODE_V1_PREFIX.length);
    const rawBytes = base64UrlToBytes(b64Payload);
    let jsonText: string;
    try {
      jsonText = textDecoder.decode(rawBytes);
    } catch {
      throw new Error("RELAY_CODE_INVALID_UTF8");
    }
    return parseNodesFromDecodedJson(jsonText);
  }

  if (lower.startsWith(RELAY_CODE_ENC1_PREFIX)) {
    const cleanPass = (passphrase ?? "").trim();
    if (!cleanPass) {
      throw new Error("RELAY_CODE_PASSPHRASE_REQUIRED");
    }
    const b64Payload = compact.slice(RELAY_CODE_ENC1_PREFIX.length);
    const envelope = base64UrlToBytes(b64Payload);
    if (envelope.byteLength < 49) {
      throw new Error("RELAY_CODE_INVALID_ENVELOPE");
    }
    if (envelope[0] !== RELAY_BUNDLE_VERSION_BYTE) {
      throw new Error("RELAY_CODE_UNSUPPORTED_VERSION");
    }
    const dv = new DataView(envelope.buffer, envelope.byteOffset, envelope.byteLength);
    const iters = dv.getUint32(1, false);
    if (iters < RELAY_BUNDLE_MIN_ITERS || iters > RELAY_BUNDLE_MAX_ITERS) {
      throw new Error("RELAY_CODE_INVALID_KDF_ITERS");
    }

    const salt = envelope.slice(5, 21);
    const iv = envelope.slice(21, 33);
    const cipherAndTag = envelope.slice(33);
    const aad = textEncoder.encode(RELAY_BUNDLE_AAD);
    const key = await deriveRelayBundleAesKey(cleanPass, salt, iters, ["decrypt"]);

    let plainBuf: ArrayBuffer;
    try {
      plainBuf = await crypto.subtle.decrypt(
        {
          name: "AES-GCM",
          iv,
          additionalData: aad.buffer.slice(
            aad.byteOffset,
            aad.byteOffset + aad.byteLength
          ) as ArrayBuffer,
          tagLength: 128,
        },
        key,
        cipherAndTag.buffer.slice(
          cipherAndTag.byteOffset,
          cipherAndTag.byteOffset + cipherAndTag.byteLength
        ) as ArrayBuffer
      );
    } catch {
      throw new Error("RELAY_CODE_DECRYPT_FAILED");
    }

    let jsonText: string;
    try {
      jsonText = textDecoder.decode(new Uint8Array(plainBuf));
    } catch {
      throw new Error("RELAY_CODE_INVALID_UTF8");
    }
    return parseNodesFromDecodedJson(jsonText);
  }

  throw new Error("RELAY_CODE_INVALID_FORMAT");
}

export const SESSION_PREFS_ENCRYPTED_CODE_PREFIX = "kuku-prefs://enc1/";
const SESSION_PREFS_ENC_AAD_STR = "kuku-session-prefs-enc1";

export function isEncryptedSessionPrefsBundle(code: string): boolean {
  if (typeof code !== "string") return false;
  const compact = code.replace(/\s+/g, "");
  return /^kuku-prefs:\/\/enc1\//i.test(compact);
}

/**
 * Encrypts a UTF-8 JSON session-preferences bundle using the exact same wire layout
 * as `encodeRelayBundleCode` (`[0x01] || be_u32(iterations) || salt[16] || nonce[12] || ct_tag`),
 * domain-separated by prefix `kuku-prefs://enc1/` and `AAD = "kuku-session-prefs-enc1"`.
 */
export async function encodeSessionPrefsEncryptedBundle(
  jsonUtf8: string,
  passphrase: string
): Promise<string> {
  const cleanPass = (passphrase ?? "").trim();
  if (!cleanPass) {
    throw new Error("SESSION_PREFS_PASSPHRASE_REQUIRED");
  }
  if ([...cleanPass].length < 6) {
    throw new Error("SESSION_PREFS_PASSPHRASE_TOO_SHORT");
  }
  const plainBytes = textEncoder.encode(jsonUtf8);
  const salt = crypto.getRandomValues(new Uint8Array(16));
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const aad = textEncoder.encode(SESSION_PREFS_ENC_AAD_STR);
  const key = await deriveRelayBundleAesKey(cleanPass, salt, RELAY_BUNDLE_PBKDF2_ITERS, [
    "encrypt",
  ]);
  const cipherBuf = await crypto.subtle.encrypt(
    {
      name: "AES-GCM",
      iv,
      additionalData: aad.buffer.slice(
        aad.byteOffset,
        aad.byteOffset + aad.byteLength
      ) as ArrayBuffer,
      tagLength: 128,
    },
    key,
    plainBytes.buffer.slice(
      plainBytes.byteOffset,
      plainBytes.byteOffset + plainBytes.byteLength
    ) as ArrayBuffer
  );
  const cipherAndTag = new Uint8Array(cipherBuf);
  const envelope = new Uint8Array(33 + cipherAndTag.byteLength);
  envelope[0] = RELAY_BUNDLE_VERSION_BYTE;
  new DataView(envelope.buffer).setUint32(1, RELAY_BUNDLE_PBKDF2_ITERS, false);
  envelope.set(salt, 5);
  envelope.set(iv, 21);
  envelope.set(cipherAndTag, 33);
  return `${SESSION_PREFS_ENCRYPTED_CODE_PREFIX}${bytesToBase64UrlNoPad(envelope)}`;
}

/**
 * Decrypts a `kuku-prefs://enc1/...` session-preferences bundle back into its UTF-8 JSON string.
 */
export async function decodeSessionPrefsEncryptedBundle(
  code: string,
  passphrase: string
): Promise<string> {
  const compact = (code ?? "").replace(/\s+/g, "");
  if (!compact.toLowerCase().startsWith(SESSION_PREFS_ENCRYPTED_CODE_PREFIX)) {
    throw new Error("SESSION_PREFS_DECRYPT_FAILED");
  }
  const cleanPass = (passphrase ?? "").trim();
  if (!cleanPass) {
    throw new Error("SESSION_PREFS_PASSPHRASE_REQUIRED");
  }
  const b64Payload = compact.slice(SESSION_PREFS_ENCRYPTED_CODE_PREFIX.length);
  let envelope: Uint8Array;
  try {
    envelope = base64UrlToBytes(b64Payload);
  } catch {
    throw new Error("SESSION_PREFS_DECRYPT_FAILED");
  }
  if (envelope.byteLength < 49 || envelope[0] !== RELAY_BUNDLE_VERSION_BYTE) {
    throw new Error("SESSION_PREFS_DECRYPT_FAILED");
  }
  const dv = new DataView(envelope.buffer, envelope.byteOffset, envelope.byteLength);
  const iters = dv.getUint32(1, false);
  if (iters < RELAY_BUNDLE_MIN_ITERS || iters > RELAY_BUNDLE_MAX_ITERS) {
    throw new Error("SESSION_PREFS_DECRYPT_FAILED");
  }
  const salt = envelope.slice(5, 21);
  const iv = envelope.slice(21, 33);
  const cipherAndTag = envelope.slice(33);
  const aad = textEncoder.encode(SESSION_PREFS_ENC_AAD_STR);
  const key = await deriveRelayBundleAesKey(cleanPass, salt, iters, ["decrypt"]);
  let plainBuf: ArrayBuffer;
  try {
    plainBuf = await crypto.subtle.decrypt(
      {
        name: "AES-GCM",
        iv,
        additionalData: aad.buffer.slice(
          aad.byteOffset,
          aad.byteOffset + aad.byteLength
        ) as ArrayBuffer,
        tagLength: 128,
      },
      key,
      cipherAndTag.buffer.slice(
        cipherAndTag.byteOffset,
        cipherAndTag.byteOffset + cipherAndTag.byteLength
      ) as ArrayBuffer
    );
  } catch {
    throw new Error("SESSION_PREFS_DECRYPT_FAILED");
  }
  try {
    return textDecoder.decode(new Uint8Array(plainBuf));
  } catch {
    throw new Error("SESSION_PREFS_DECRYPT_FAILED");
  }
}

export const POWER_WEBHOOK_ENCRYPTED_CODE_PREFIX = "kuku-webhook://enc1/";
const POWER_WEBHOOK_ENC_AAD_STR = "kuku-power-webhook-enc1";

export function isEncryptedPowerWebhookBundle(code: string): boolean {
  if (typeof code !== "string") return false;
  const compact = code.replace(/\s+/g, "");
  return /^kuku-webhook:\/\/enc1\//i.test(compact);
}

/**
 * Encrypts a UTF-8 JSON power-webhook sync bundle using PBKDF2-SHA256 (210k iters) + AES-256-GCM,
 * domain-separated by prefix `kuku-webhook://enc1/` and `AAD = "kuku-power-webhook-enc1"`.
 */
export async function encodePowerWebhookEncryptedBundle(
  jsonUtf8: string,
  passphrase: string
): Promise<string> {
  const cleanPass = (passphrase ?? "").trim();
  if (!cleanPass) {
    throw new Error("POWER_WEBHOOK_PASSPHRASE_REQUIRED");
  }
  if ([...cleanPass].length < 6) {
    throw new Error("POWER_WEBHOOK_PASSPHRASE_TOO_SHORT");
  }
  const plainBytes = textEncoder.encode(jsonUtf8);
  const salt = crypto.getRandomValues(new Uint8Array(16));
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const aad = textEncoder.encode(POWER_WEBHOOK_ENC_AAD_STR);
  const key = await deriveRelayBundleAesKey(cleanPass, salt, RELAY_BUNDLE_PBKDF2_ITERS, [
    "encrypt",
  ]);
  const cipherBuf = await crypto.subtle.encrypt(
    {
      name: "AES-GCM",
      iv,
      additionalData: aad.buffer.slice(
        aad.byteOffset,
        aad.byteOffset + aad.byteLength
      ) as ArrayBuffer,
      tagLength: 128,
    },
    key,
    plainBytes.buffer.slice(
      plainBytes.byteOffset,
      plainBytes.byteOffset + plainBytes.byteLength
    ) as ArrayBuffer
  );
  const cipherAndTag = new Uint8Array(cipherBuf);
  const envelope = new Uint8Array(33 + cipherAndTag.byteLength);
  envelope[0] = RELAY_BUNDLE_VERSION_BYTE;
  new DataView(envelope.buffer).setUint32(1, RELAY_BUNDLE_PBKDF2_ITERS, false);
  envelope.set(salt, 5);
  envelope.set(iv, 21);
  envelope.set(cipherAndTag, 33);
  return `${POWER_WEBHOOK_ENCRYPTED_CODE_PREFIX}${bytesToBase64UrlNoPad(envelope)}`;
}

/**
 * Decrypts a `kuku-webhook://enc1/...` power-webhook bundle back into its UTF-8 JSON string.
 * Rejects bundles encrypted for other domains (`kuku-relay://enc1/`, `kuku-prefs://enc1/`) via AAD.
 */
export async function decodePowerWebhookEncryptedBundle(
  code: string,
  passphrase: string
): Promise<string> {
  const compact = (code ?? "").replace(/\s+/g, "");
  if (!compact.toLowerCase().startsWith(POWER_WEBHOOK_ENCRYPTED_CODE_PREFIX)) {
    throw new Error("POWER_WEBHOOK_DECRYPT_FAILED");
  }
  const cleanPass = (passphrase ?? "").trim();
  if (!cleanPass) {
    throw new Error("POWER_WEBHOOK_PASSPHRASE_REQUIRED");
  }
  const b64Payload = compact.slice(POWER_WEBHOOK_ENCRYPTED_CODE_PREFIX.length);
  let envelope: Uint8Array;
  try {
    envelope = base64UrlToBytes(b64Payload);
  } catch {
    throw new Error("POWER_WEBHOOK_DECRYPT_FAILED");
  }
  if (envelope.byteLength < 49 || envelope[0] !== RELAY_BUNDLE_VERSION_BYTE) {
    throw new Error("POWER_WEBHOOK_DECRYPT_FAILED");
  }
  const dv = new DataView(envelope.buffer, envelope.byteOffset, envelope.byteLength);
  const iters = dv.getUint32(1, false);
  if (iters < RELAY_BUNDLE_MIN_ITERS || iters > RELAY_BUNDLE_MAX_ITERS) {
    throw new Error("POWER_WEBHOOK_DECRYPT_FAILED");
  }
  const salt = envelope.slice(5, 21);
  const iv = envelope.slice(21, 33);
  const cipherAndTag = envelope.slice(33);
  const aad = textEncoder.encode(POWER_WEBHOOK_ENC_AAD_STR);
  const key = await deriveRelayBundleAesKey(cleanPass, salt, iters, ["decrypt"]);
  let plainBuf: ArrayBuffer;
  try {
    plainBuf = await crypto.subtle.decrypt(
      {
        name: "AES-GCM",
        iv,
        additionalData: aad.buffer.slice(
          aad.byteOffset,
          aad.byteOffset + aad.byteLength
        ) as ArrayBuffer,
        tagLength: 128,
      },
      key,
      cipherAndTag.buffer.slice(
        cipherAndTag.byteOffset,
        cipherAndTag.byteOffset + cipherAndTag.byteLength
      ) as ArrayBuffer
    );
  } catch {
    throw new Error("POWER_WEBHOOK_DECRYPT_FAILED");
  }
  try {
    return textDecoder.decode(new Uint8Array(plainBuf));
  } catch {
    throw new Error("POWER_WEBHOOK_DECRYPT_FAILED");
  }
}

export function upsertImportedRelayNodes(
  existing: SelfHostedRelayNode[],
  imported: SelfHostedRelayNode[]
): SelfHostedRelayNode[] {
  const next = existing.map((item) => ({ ...item }));
  const now = Date.now();
  for (let i = 0; i < imported.length; i += 1) {
    const clean = sanitizeRelayNodeForBundle(
      imported[i] as unknown as Partial<SelfHostedRelayNode> & Record<string, unknown>,
      i
    );
    if (!clean) continue;
    const normWs = normalizeRelayWsEndpoint(clean.ws_url).toLowerCase();
    const matchIdx = next.findIndex(
      (cur) =>
        cur.id === clean.id ||
        normalizeRelayWsEndpoint(cur.ws_url).toLowerCase() === normWs
    );
    if (matchIdx >= 0) {
      const prev = next[matchIdx];
      next[matchIdx] = {
        ...prev,
        ...clean,
        id: prev.id,
        access_token: clean.access_token ?? prev.access_token ?? null,
        server_pubkey_hex: clean.server_pubkey_hex ?? prev.server_pubkey_hex ?? null,
        updated_at_ms: Math.max(now, clean.updated_at_ms ?? 0, prev.updated_at_ms ?? 0),
      };
    } else {
      next.push({
        ...clean,
        updated_at_ms: Math.max(now, clean.updated_at_ms ?? 0),
      });
    }
  }
  return next;
}

export function mergeSelfHostedRelayLists(
  localNodes: SelfHostedRelayNode[],
  remoteNodes: SelfHostedRelayNode[],
  deletedIds?: Record<string, number>,
  localDeletedIds?: Record<string, number>
): {
  merged: SelfHostedRelayNode[];
  mergedDeletedIds: Record<string, number>;
  changedLocal: boolean;
} {
  const mergedDeletedIds: Record<string, number> = {};
  for (const src of [localDeletedIds, deletedIds]) {
    if (!src || typeof src !== "object") continue;
    for (const [id, ts] of Object.entries(src)) {
      if (id && typeof ts === "number" && Number.isFinite(ts) && ts > 0) {
        mergedDeletedIds[id] = Math.max(mergedDeletedIds[id] ?? 0, Math.trunc(ts));
      }
    }
  }

  const working: SelfHostedRelayNode[] = [];
  for (const loc of localNodes) {
    const locTs =
      typeof loc.updated_at_ms === "number" && Number.isFinite(loc.updated_at_ms)
        ? Math.trunc(loc.updated_at_ms)
        : 0;
    const delTs = mergedDeletedIds[loc.id] ?? 0;
    if (delTs > 0 && (locTs === 0 || delTs >= locTs)) {
      continue;
    }
    working.push({ ...loc });
  }

  for (const rem of remoteNodes) {
    const cleanWs = normalizeRelayWsEndpoint(rem.ws_url ?? "");
    if (!cleanWs) continue;
    const remTs =
      typeof rem.updated_at_ms === "number" && Number.isFinite(rem.updated_at_ms)
        ? Math.trunc(rem.updated_at_ms)
        : 0;
    const delTs = mergedDeletedIds[rem.id] ?? 0;
    if (delTs > 0 && delTs >= remTs) {
      continue;
    }

    const normWsLower = cleanWs.toLowerCase();
    const idx = working.findIndex(
      (cur) =>
        cur.id === rem.id ||
        normalizeRelayWsEndpoint(cur.ws_url).toLowerCase() === normWsLower
    );

    const remHttps = deriveRelayHttpsEndpoint(cleanWs, rem.https_url ?? null);
    const remConnMode: RelayConnectionMode =
      rem.connection_mode === "relay_only" ? "relay_only" : "auto";
    const remLinkMode: RelayLinkMode =
      rem.link_mode === "https_stream" || rem.link_mode === "https_poll"
        ? rem.link_mode
        : "auto";
    const remToken =
      typeof rem.access_token === "string" && rem.access_token.trim()
        ? rem.access_token.trim()
        : null;
    const remPubkey =
      typeof rem.server_pubkey_hex === "string" && rem.server_pubkey_hex.trim()
        ? rem.server_pubkey_hex.trim()
        : null;

    if (idx < 0) {
      working.push({
        id: rem.id,
        name: rem.name?.trim() || cleanWs,
        ws_url: cleanWs,
        https_url: remHttps,
        connection_mode: remConnMode,
        link_mode: remLinkMode,
        access_token: remToken,
        server_pubkey_hex: remPubkey,
        updated_at_ms: remTs,
      });
    } else {
      const cur = working[idx];
      const curTs =
        typeof cur.updated_at_ms === "number" && Number.isFinite(cur.updated_at_ms)
          ? Math.trunc(cur.updated_at_ms)
          : 0;
      const curToken =
        typeof cur.access_token === "string" && cur.access_token.trim()
          ? cur.access_token.trim()
          : null;
      if (remTs > curTs) {
        working[idx] = {
          ...cur,
          name: rem.name?.trim() || cur.name,
          ws_url: cleanWs,
          https_url: remHttps ?? cur.https_url ?? null,
          connection_mode: remConnMode,
          link_mode: remLinkMode,
          access_token: remToken ?? curToken,
          server_pubkey_hex: remPubkey,
          updated_at_ms: remTs,
        };
      } else if (!curToken && remToken) {
        working[idx] = {
          ...cur,
          access_token: remToken,
        };
      }
    }
  }

  const changedLocal = JSON.stringify(localNodes) !== JSON.stringify(working);
  return {
    merged: working,
    mergedDeletedIds,
    changedLocal,
  };
}

export function parseFallbackConsentError(
  err: unknown
): { relayName: string; detail: string } | null {
  const raw =
    err instanceof Error
      ? err.message
      : typeof err === "string"
        ? err
        : String(err ?? "");
  if (!raw) return null;
  const marker = `${SELF_HOSTED_FALLBACK_CONSENT_PREFIX}|`;
  const idx = raw.indexOf(marker);
  if (idx < 0) {
    if (raw.trim() === SELF_HOSTED_FALLBACK_CONSENT_PREFIX) {
      return { relayName: "Self-Hosted Relay", detail: "" };
    }
    return null;
  }
  const rest = raw.slice(idx + marker.length);
  const pipeIdx = rest.indexOf("|");
  if (pipeIdx < 0) {
    return {
      relayName: rest.trim() || "Self-Hosted Relay",
      detail: "",
    };
  }
  return {
    relayName: rest.slice(0, pipeIdx).trim() || "Self-Hosted Relay",
    detail: rest.slice(pipeIdx + 1).trim(),
  };
}
