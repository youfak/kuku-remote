import type { RemoteHostDiagnosticLogSummary } from "../types/remote";

const DEFAULT_MAX_COMBINED_CHARS = 60_000;
const DUAL_LOCAL_MAX_CHARS = 28_000;
const MAX_REMOTE_DIAG_ZIP_BYTES = 2 * 1024 * 1024;
const MAX_REMOTE_DIAG_ZIP_ENTRIES = 32;
const MAX_REMOTE_DIAG_ENTRY_BYTES = 512 * 1024;
const MAX_REMOTE_DIAG_SUMMARY_CHARS = 32_000;

const ALLOWED_DIAG_ENTRIES = new Set([
  "diagnostic.log",
  "warnings-errors.log",
  "environment.json",
  "diagnostic-disk-tail.log",
  "prelogin-diag-tail.log",
]);

function keepTailChars(text: string, maxChars: number): string {
  if (maxChars <= 0) return "";
  if (text.length <= maxChars) return text;
  const chars = Array.from(text);
  if (chars.length <= maxChars) return text;
  return chars.slice(chars.length - maxChars).join("");
}

function readLeU16(bytes: Uint8Array, offset: number): number {
  return bytes[offset]! | (bytes[offset + 1]! << 8);
}

function readLeU32(bytes: Uint8Array, offset: number): number {
  return (
    (bytes[offset]! |
      (bytes[offset + 1]! << 8) |
      (bytes[offset + 2]! << 16) |
      (bytes[offset + 3]! << 24)) >>>
    0
  );
}

export function formatRemoteHostDiagErrorKey(
  rawErr: string
): "disabled" | "unsupported" | "failed" {
  const lower = String(rawErr ?? "").toLowerCase();
  if (
    lower.includes("remote_log_export_disabled") ||
    lower.includes("log_export_disabled") ||
    lower.includes("disabled")
  ) {
    return "disabled";
  }
  if (
    lower.includes("unsupported") ||
    lower.includes("unknown") ||
    lower.includes("not supported") ||
    lower.includes("not_supported")
  ) {
    return "unsupported";
  }
  return "failed";
}

export function composeCombinedFeedbackDiagnosticLog(opts: {
  localLogText?: string | null;
  remoteHostName?: string | null;
  remoteSummary?: RemoteHostDiagnosticLogSummary | null;
  maxTotalChars?: number;
}): { diagnosticLog: string | null; includedLocal: boolean; includedRemote: boolean } {
  const maxTotal = Math.max(2_000, opts.maxTotalChars ?? DEFAULT_MAX_COMBINED_CHARS);
  const localRaw = typeof opts.localLogText === "string" ? opts.localLogText.trim() : "";
  const remoteRaw =
    typeof opts.remoteSummary?.log_text === "string"
      ? opts.remoteSummary.log_text.trim()
      : "";

  const hasLocal = localRaw.length > 0;
  const hasRemote = Boolean(opts.remoteSummary && remoteRaw.length > 0);
  if (!hasLocal && !hasRemote) {
    return { diagnosticLog: null, includedLocal: false, includedRemote: false };
  }

  if (hasLocal && !hasRemote) {
    return {
      diagnosticLog: keepTailChars(localRaw, maxTotal),
      includedLocal: true,
      includedRemote: false,
    };
  }

  const rs = opts.remoteSummary!;
  const label = (opts.remoteHostName ?? "").trim() || rs.host_id;
  const remoteHeader = `=== Remote Host Diagnostic Summary (${label} · ${rs.host_os}/${rs.host_arch} · v${rs.host_version} · lines=${rs.total_lines} alerts=${rs.warn_error_count}) ===`;

  if (!hasLocal && hasRemote) {
    const remoteBudget = Math.max(256, maxTotal - remoteHeader.length - 1);
    return {
      diagnosticLog: `${remoteHeader}\n${keepTailChars(remoteRaw, remoteBudget)}`,
      includedLocal: false,
      includedRemote: true,
    };
  }

  const sep = "\n\n";
  const fixedOverhead = sep.length + remoteHeader.length + 1;
  const targetMinRemote = Math.min(30_000, Math.max(512, maxTotal - fixedOverhead));
  const localBudget = Math.min(
    DUAL_LOCAL_MAX_CHARS,
    Math.max(256, maxTotal - fixedOverhead - targetMinRemote)
  );
  const trimmedLocal = keepTailChars(localRaw, localBudget);
  const remoteBudget = Math.max(256, maxTotal - fixedOverhead - trimmedLocal.length);
  const trimmedRemote = keepTailChars(remoteRaw, remoteBudget);

  return {
    diagnosticLog: `${trimmedLocal}${sep}${remoteHeader}\n${trimmedRemote}`,
    includedLocal: true,
    includedRemote: true,
  };
}

async function inflateRawBounded(
  compressed: Uint8Array,
  maxBytes: number
): Promise<Uint8Array> {
  if (typeof DecompressionStream !== "function") {
    throw new Error("diag_export_unsupported: DecompressionStream unavailable");
  }
  const safeCopy = new Uint8Array(compressed.byteLength);
  safeCopy.set(compressed);
  const ds = new DecompressionStream(
    "deflate-raw" as CompressionFormat
  ) as unknown as ReadableWritablePair<Uint8Array, Uint8Array>;
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(safeCopy);
      controller.close();
    },
  }).pipeThrough(ds);
  const reader = stream.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (total < maxBytes) {
      const { value, done } = await reader.read();
      if (done) break;
      if (!value || value.byteLength === 0) continue;
      const remain = maxBytes - total;
      if (value.byteLength > remain) {
        chunks.push(value.subarray(0, remain));
        total += remain;
        await reader.cancel();
        break;
      }
      chunks.push(value);
      total += value.byteLength;
    }
  } finally {
    reader.releaseLock();
  }
  const out = new Uint8Array(total);
  let pos = 0;
  for (const c of chunks) {
    out.set(c, pos);
    pos += c.byteLength;
  }
  return out;
}

export async function extractRemoteDiagSummaryFromZipBytes(
  hostId: string,
  meta: { host_version?: string; host_os?: string; host_arch?: string },
  zipBytes: Uint8Array,
  maxLines = 250
): Promise<RemoteHostDiagnosticLogSummary> {
  if (zipBytes.byteLength > MAX_REMOTE_DIAG_ZIP_BYTES) {
    throw new Error(
      `diag_export_too_large: archive exceeds ${MAX_REMOTE_DIAG_ZIP_BYTES} bytes`
    );
  }
  if (zipBytes.byteLength < 22) {
    throw new Error("diag_export_invalid_zip: archive too short");
  }

  const searchStart = Math.max(0, zipBytes.byteLength - 65_557);
  let eocdPos = -1;
  for (let i = zipBytes.byteLength - 22; i >= searchStart; i -= 1) {
    if (readLeU32(zipBytes, i) === 0x06054b50) {
      eocdPos = i;
      break;
    }
  }
  if (eocdPos < 0) {
    throw new Error("diag_export_invalid_zip: missing EOCD");
  }

  const totalEntries = readLeU16(zipBytes, eocdPos + 10);
  const cdSize = readLeU32(zipBytes, eocdPos + 12);
  const cdOffset = readLeU32(zipBytes, eocdPos + 16);
  if (totalEntries > MAX_REMOTE_DIAG_ZIP_ENTRIES) {
    throw new Error("diag_export_invalid_zip: too many archive entries");
  }
  const cdEnd = cdOffset + cdSize;
  if (cdEnd > zipBytes.byteLength) {
    throw new Error("diag_export_invalid_zip: central directory out of bounds");
  }

  const decoder = new TextDecoder("utf-8", { fatal: false });
  const entries = new Map<string, string>();
  let cursor = cdOffset;
  for (let idx = 0; idx < totalEntries; idx += 1) {
    if (cursor + 46 > cdEnd || readLeU32(zipBytes, cursor) !== 0x02014b50) {
      throw new Error("diag_export_invalid_zip: invalid central directory header");
    }
    const method = readLeU16(zipBytes, cursor + 10);
    const compSize = readLeU32(zipBytes, cursor + 20);
    const nameLen = readLeU16(zipBytes, cursor + 28);
    const extraLen = readLeU16(zipBytes, cursor + 30);
    const commentLen = readLeU16(zipBytes, cursor + 32);
    const localOffset = readLeU32(zipBytes, cursor + 42);

    const nameStart = cursor + 46;
    const nameEnd = nameStart + nameLen;
    const nextCursor = nameEnd + extraLen + commentLen;
    if (nextCursor > cdEnd) {
      throw new Error("diag_export_invalid_zip: central entry out of bounds");
    }
    const name = decoder.decode(zipBytes.subarray(nameStart, nameEnd));
    cursor = nextCursor;

    if (!ALLOWED_DIAG_ENTRIES.has(name)) continue;
    if (localOffset + 30 > zipBytes.byteLength || readLeU32(zipBytes, localOffset) !== 0x04034b50) {
      throw new Error("diag_export_invalid_zip: invalid local file header");
    }
    const localNameLen = readLeU16(zipBytes, localOffset + 26);
    const localExtraLen = readLeU16(zipBytes, localOffset + 28);
    const dataStart = localOffset + 30 + localNameLen + localExtraLen;
    const dataEnd = dataStart + compSize;
    if (dataEnd > zipBytes.byteLength) {
      throw new Error("diag_export_invalid_zip: local data out of bounds");
    }
    const compSlice = zipBytes.subarray(dataStart, dataEnd);
    let raw: Uint8Array;
    if (method === 0) {
      raw = compSlice.subarray(0, Math.min(compSlice.byteLength, MAX_REMOTE_DIAG_ENTRY_BYTES));
    } else if (method === 8) {
      raw = await inflateRawBounded(compSlice, MAX_REMOTE_DIAG_ENTRY_BYTES);
    } else {
      continue;
    }
    entries.set(name, decoder.decode(raw));
  }

  let envObj: Record<string, unknown> | null = null;
  const envRaw = entries.get("environment.json");
  if (envRaw) {
    try {
      const parsed = JSON.parse(envRaw);
      if (parsed && typeof parsed === "object") {
        envObj = parsed as Record<string, unknown>;
      }
    } catch {
      envObj = null;
    }
  }

  const pickPrimary = (): string => {
    const diag = entries.get("diagnostic.log");
    if (diag && diag.trim()) return diag;
    const tail = entries.get("diagnostic-disk-tail.log");
    if (tail && tail.trim()) return tail;
    const prelogin = entries.get("prelogin-diag-tail.log");
    if (prelogin && prelogin.trim()) return prelogin;
    return entries.get("warnings-errors.log") ?? "";
  };

  const lineCap = Math.min(400, Math.max(20, Math.floor(maxLines || 250)));
  const primaryRaw = pickPrimary();
  const nonEmptyLines = primaryRaw
    .split(/\r?\n/)
    .filter((l) => l.trim().length > 0);
  const sliced = nonEmptyLines.slice(Math.max(0, nonEmptyLines.length - lineCap));
  const preloginRaw = entries.get("prelogin-diag-tail.log");
  const appendPrelogin =
    Boolean(preloginRaw && preloginRaw.trim()) && preloginRaw !== primaryRaw;
  let logText = keepTailChars(sliced.join("\n").trim(), MAX_REMOTE_DIAG_SUMMARY_CHARS);
  if (appendPrelogin && preloginRaw) {
    const preloginLines = preloginRaw
      .split(/\r?\n/)
      .filter((l) => l.trim().length > 0);
    const preloginHeader = "=== prelogin-diag-tail.log ===";
    const preloginBudget = Math.min(8_000, Math.floor(MAX_REMOTE_DIAG_SUMMARY_CHARS / 3));
    const preloginTail = keepTailChars(
      preloginLines.slice(Math.max(0, preloginLines.length - Math.min(lineCap, 120))).join("\n").trim(),
      Math.max(256, preloginBudget - preloginHeader.length - 2)
    );
    const mainBudget = Math.max(
      256,
      MAX_REMOTE_DIAG_SUMMARY_CHARS - preloginHeader.length - preloginTail.length - 3
    );
    logText = `${keepTailChars(logText, mainBudget)}\n\n${preloginHeader}\n${preloginTail}`;
  }

  const fallbackAlerts = nonEmptyLines.filter(
    (l) => l.includes("[WARN]") || l.includes("[ERROR]")
  ).length;
  const pickNum = (val: unknown, fallback: number): number =>
    typeof val === "number" && Number.isFinite(val) && val >= 0
      ? Math.floor(val)
      : fallback;
  const pickStr = (primary: string | undefined, envKey: string): string => {
    const p = (primary ?? "").trim();
    if (p) return p;
    const ev = envObj?.[envKey];
    if (typeof ev === "string" && ev.trim()) return ev.trim();
    return "unknown";
  };

  return {
    host_id: hostId,
    host_version: pickStr(meta.host_version, "version"),
    host_os: pickStr(meta.host_os, "os"),
    host_arch: pickStr(meta.host_arch, "arch"),
    total_lines: pickNum(envObj?.total_lines, nonEmptyLines.length),
    warn_error_count: pickNum(envObj?.warn_error_count, fallbackAlerts),
    log_text: logText,
  };
}
