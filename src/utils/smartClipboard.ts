import type {
  LocalClipboardBundle,
  LocalClipboardFileItem,
  RemoteClipboardBundle,
  RemoteClipboardFileItem,
} from "../types/remote";

/**
 * Freshness window (in minutes) for Smart Clipboard auto-sync when entering or re-focusing
 * a remote control session (`0` = unlimited / no expiration window).
 */
export type SmartClipboardWindowMinutes = 1 | 5 | 15 | 0;

export const SMART_CLIPBOARD_WINDOW_OPTIONS: readonly SmartClipboardWindowMinutes[] = [
  1, 5, 15, 0,
];

export function normalizeSmartClipboardWindowMinutes(
  val: unknown,
  fallback: SmartClipboardWindowMinutes = 5
): SmartClipboardWindowMinutes {
  const num = Number(val);
  if (num === 0 || num === 1 || num === 5 || num === 15) {
    return num;
  }
  return fallback;
}

export function computeFileSetSignature(
  files: ReadonlyArray<{ name: string; sizeBytes: number; isDir: boolean }>
): string {
  if (files.length === 0) return "";
  return files
    .map(
      (f) =>
        `${f.name.trim()}|${Math.max(0, Math.trunc(f.sizeBytes || 0))}|${f.isDir ? 1 : 0}`
    )
    .sort()
    .join(";;");
}

export const MAX_CLIPBOARD_IMAGE_PNG_BYTES = 4 * 1024 * 1024;

export function decodedBase64ByteLength(b64: string): number {
  const trimmed = b64.trim();
  if (!trimmed) return 0;
  const padding = trimmed.endsWith("==") ? 2 : trimmed.endsWith("=") ? 1 : 0;
  return Math.max(0, Math.floor((trimmed.length * 3) / 4) - padding);
}

function fastStringDigest(input: string): string {
  let h1 = 0x811c9dc5;
  const step = Math.max(1, Math.floor(input.length / 4096));
  for (let i = 0; i < input.length; i += step) {
    h1 ^= input.charCodeAt(i);
    h1 = Math.imul(h1, 0x01000193);
  }
  return `${input.length}:${(h1 >>> 0).toString(16)}`;
}

export function computeClipboardContentSignature(bundle: {
  kind: string;
  text: string;
  files: ReadonlyArray<{ name: string; sizeBytes: number; isDir: boolean }>;
  imagePngBase64?: string | null;
  imageSha256?: string | null;
}): string {
  if (bundle.files.length > 0 || bundle.kind === "files") {
    const sig = computeFileSetSignature(bundle.files);
    return sig ? `files:${sig}` : "files:opaque";
  }
  if (bundle.text.length > 0) {
    return `text:${fastStringDigest(bundle.text)}`;
  }
  if (bundle.imagePngBase64 && bundle.imagePngBase64.length > 0) {
    return `image:b64:${fastStringDigest(bundle.imagePngBase64)}`;
  }
  if (bundle.imageSha256 && bundle.imageSha256.length > 0) {
    return `image:sha:${bundle.imageSha256}`;
  }
  return "empty";
}

/**
 * Resolves monotonic elapsed age (`ms`) since the clipboard item was copied on its source OS.
 * Prefers source-computed `ageMs` so comparison between two machines is 100% immune to NTP / clock skew.
 */
export function resolveClipboardAgeMs(
  bundle: { updatedAtMs?: number; ageMs?: number | null },
  nowMs: number,
  fallbackAgeMs?: number | null
): number | null {
  if (
    typeof bundle.ageMs === "number" &&
    Number.isFinite(bundle.ageMs) &&
    bundle.ageMs >= 0
  ) {
    return Math.round(bundle.ageMs);
  }
  if (
    typeof bundle.updatedAtMs === "number" &&
    Number.isFinite(bundle.updatedAtMs) &&
    bundle.updatedAtMs > 0
  ) {
    return Math.max(0, Math.round(nowMs - bundle.updatedAtMs));
  }
  if (
    typeof fallbackAgeMs === "number" &&
    Number.isFinite(fallbackAgeMs) &&
    fallbackAgeMs >= 0
  ) {
    return Math.round(fallbackAgeMs);
  }
  return null;
}

export function isAgeWithinFreshnessWindow(
  ageMs: number | null,
  windowMinutes: SmartClipboardWindowMinutes
): boolean {
  if (ageMs === null || !Number.isFinite(ageMs) || ageMs < 0) {
    return false;
  }
  if (windowMinutes <= 0) {
    return true;
  }
  return ageMs <= windowMinutes * 60_000;
}

export function formatClipboardRelativeAge(
  ageMs: number | null | undefined,
  t: (key: string, params?: Record<string, string | number>) => string
): string {
  if (ageMs == null || !Number.isFinite(ageMs) || ageMs < 0) {
    return "";
  }
  const sec = Math.max(0, Math.round(ageMs / 1000));
  if (sec < 3) {
    return t("stage.clipAgeJustNow");
  }
  if (sec < 60) {
    return t("stage.clipAgeSeconds", { count: sec });
  }
  const min = Math.floor(sec / 60);
  if (min < 60) {
    return t("stage.clipAgeMinutes", { count: min });
  }
  const hr = Math.floor(min / 60);
  return t("stage.clipAgeHours", { count: hr });
}

export type SmartClipboardEntryDecision =
  | {
      action: "none";
      reason:
        | "disabled"
        | "both_empty"
        | "already_equal"
        | "already_synced_signature"
        | "outside_freshness_window"
        | "local_files_preserved";
      signature?: string;
    }
  | {
      action: "push_local_text";
      text: string;
      ageMs: number | null;
      signature: string;
    }
  | {
      action: "pull_remote_text";
      text: string;
      ageMs: number | null;
      signature: string;
    }
  | {
      action: "push_local_image";
      imagePngBase64: string;
      imageSha256?: string | null;
      ageMs: number | null;
      signature: string;
    }
  | {
      action: "pull_remote_image";
      imagePngBase64: string;
      ageMs: number | null;
      signature: string;
    }
  | {
      action: "prompt_local_files";
      files: LocalClipboardFileItem[];
      totalBytes: number;
      ageMs: number | null;
      signature: string;
    }
  | {
      action: "prompt_remote_files";
      files: RemoteClipboardFileItem[];
      totalBytes: number;
      ageMs: number | null;
      signature: string;
    };

export interface EvaluateSmartClipboardParams {
  enabled: boolean;
  windowMinutes: SmartClipboardWindowMinutes;
  viewOnly: boolean;
  supportsFileClipboard: boolean;
  local: LocalClipboardBundle;
  remote: RemoteClipboardBundle;
  nowMs: number;
  /** Inferred recency (`nowMs - blurAtMs`) when local clipboard changed while remote window was unfocused. */
  inferredLocalAgeMs?: number | null;
  /** Last reconciled content signature for this host session to suppress duplicate focus sync/banners. */
  lastReconciledSignature?: string | null;
}

/**
 * Evaluates bidirectional Smart Clipboard reconciliation when entering or re-focusing a remote session:
 * 1. Compares clock-skew-immune copy recency (`ageMs`) on local controller vs. remote controlled host.
 * 2. Enforces the user's configured freshness window (`1m` / `5m` / `15m` / `0 = unlimited`).
 * 3. Silently syncs plain-text winners immediately, while prompting a 1-click confirmation banner
 *    for file clipboards on entry/focus to prevent unexpected background large-file transfers.
 */
export function evaluateSmartClipboardEntrySync(
  params: EvaluateSmartClipboardParams
): SmartClipboardEntryDecision {
  if (!params.enabled) {
    return { action: "none", reason: "disabled" };
  }

  const localHasFiles =
    params.supportsFileClipboard &&
    (params.local.kind === "files" || params.local.files.length > 0) &&
    params.local.files.length > 0;
  const localHasOpaqueFiles = !localHasFiles && params.local.kind === "files";
  const localHasText = !localHasFiles && !localHasOpaqueFiles && params.local.text.length > 0;
  const localHasImage =
    !localHasFiles &&
    !localHasOpaqueFiles &&
    !localHasText &&
    Boolean(params.local.imagePngBase64 && params.local.imagePngBase64.length > 0);
  const localHasPayload =
    localHasFiles || localHasOpaqueFiles || localHasText || localHasImage;

  const remoteHasFiles =
    params.supportsFileClipboard &&
    (params.remote.kind === "files" || params.remote.files.length > 0) &&
    params.remote.files.length > 0;
  const remoteHasText = !remoteHasFiles && params.remote.text.length > 0;
  const remoteHasImage =
    !remoteHasFiles &&
    !remoteHasText &&
    Boolean(params.remote.imagePngBase64 && params.remote.imagePngBase64.length > 0);
  const remoteHasPayload = remoteHasFiles || remoteHasText || remoteHasImage;

  if (!localHasPayload && !remoteHasPayload) {
    return { action: "none", reason: "both_empty" };
  }

  const localSig = localHasPayload
    ? computeClipboardContentSignature({
        kind: localHasFiles || localHasOpaqueFiles ? "files" : localHasText ? "text" : "image",
        text: localHasText ? params.local.text : "",
        files: localHasFiles ? params.local.files : [],
        imagePngBase64: localHasImage ? params.local.imagePngBase64 : null,
        imageSha256: localHasImage ? params.local.imageSha256 : null,
      })
    : "empty";
  const remoteSig = remoteHasPayload
    ? computeClipboardContentSignature({
        kind: remoteHasFiles ? "files" : remoteHasText ? "text" : "image",
        text: remoteHasText ? params.remote.text : "",
        files: remoteHasFiles ? params.remote.files : [],
        imagePngBase64: remoteHasImage ? params.remote.imagePngBase64 : null,
        imageSha256: remoteHasImage ? params.remote.imageSha256 : null,
      })
    : "empty";

  const imagesMatch =
    !localHasImage ||
    !remoteHasImage ||
    (params.local.imageSha256 &&
    params.remote.imageSha256 &&
    params.local.imageSha256 === params.remote.imageSha256
      ? true
      : params.local.imagePngBase64 === params.remote.imagePngBase64);

  if (localHasPayload && remoteHasPayload && localSig === remoteSig) {
    if (
      (!localHasText || !remoteHasText || params.local.text === params.remote.text) &&
      imagesMatch
    ) {
      return { action: "none", reason: "already_equal", signature: localSig };
    }
  }

  const localAgeMs = resolveClipboardAgeMs(
    params.local,
    params.nowMs,
    params.inferredLocalAgeMs
  );
  const remoteAgeMs = resolveClipboardAgeMs(params.remote, params.nowMs, null);

  const unlimited = params.windowMinutes <= 0;
  const localFresh =
    localHasPayload &&
    !params.viewOnly &&
    (isAgeWithinFreshnessWindow(localAgeMs, params.windowMinutes) ||
      (unlimited && localAgeMs === null && !remoteHasPayload));
  const remoteFresh =
    remoteHasPayload &&
    (isAgeWithinFreshnessWindow(remoteAgeMs, params.windowMinutes) ||
      (unlimited && remoteAgeMs === null && !localHasPayload));

  let winner: "local" | "remote" | "none" = "none";
  if (localFresh && remoteFresh) {
    const effLocalAge = localAgeMs ?? Number.POSITIVE_INFINITY;
    const effRemoteAge = remoteAgeMs ?? Number.POSITIVE_INFINITY;
    winner = effLocalAge <= effRemoteAge ? "local" : "remote";
  } else if (localFresh) {
    winner = "local";
  } else if (remoteFresh) {
    winner = "remote";
  }

  if (winner === "none") {
    return { action: "none", reason: "outside_freshness_window" };
  }

  if (winner === "local") {
    const decisionSig =
      params.local.seq > 0 ? `L>${params.local.seq}:${localSig}` : `L>${localSig}`;
    if (params.lastReconciledSignature && params.lastReconciledSignature === decisionSig) {
      return {
        action: "none",
        reason: "already_synced_signature",
        signature: decisionSig,
      };
    }
    if (localHasFiles) {
      const totalBytes = params.local.files.reduce(
        (acc, f) => acc + Math.max(0, f.sizeBytes || 0),
        0
      );
      return {
        action: "prompt_local_files",
        files: params.local.files,
        totalBytes,
        ageMs: localAgeMs,
        signature: decisionSig,
      };
    }
    if (localHasOpaqueFiles) {
      return {
        action: "none",
        reason: "local_files_preserved",
        signature: decisionSig,
      };
    }
    if (localHasImage && params.local.imagePngBase64) {
      return {
        action: "push_local_image",
        imagePngBase64: params.local.imagePngBase64,
        imageSha256: params.local.imageSha256 ?? null,
        ageMs: localAgeMs,
        signature: decisionSig,
      };
    }
    return {
      action: "push_local_text",
      text: params.local.text,
      ageMs: localAgeMs,
      signature: decisionSig,
    };
  }

  const decisionSig =
    params.remote.seq > 0 ? `R>${params.remote.seq}:${remoteSig}` : `R>${remoteSig}`;
  if (params.lastReconciledSignature && params.lastReconciledSignature === decisionSig) {
    return {
      action: "none",
      reason: "already_synced_signature",
      signature: decisionSig,
    };
  }
  if (remoteHasFiles) {
    const totalBytes = params.remote.files.reduce(
      (acc, f) => acc + Math.max(0, f.sizeBytes || 0),
      0
    );
    return {
      action: "prompt_remote_files",
      files: params.remote.files,
      totalBytes,
      ageMs: remoteAgeMs,
      signature: decisionSig,
    };
  }
  if (remoteHasImage && params.remote.imagePngBase64) {
    return {
      action: "pull_remote_image",
      imagePngBase64: params.remote.imagePngBase64,
      ageMs: remoteAgeMs,
      signature: decisionSig,
    };
  }
  return {
    action: "pull_remote_text",
    text: params.remote.text,
    ageMs: remoteAgeMs,
    signature: decisionSig,
  };
}

/**
 * Returns `true` when an incoming remote text push carries identical content to the last text
 * applied for this host and either `remoteSeq` did not advance or the local clipboard still holds
 * that same text (preventing redundant writes and repeated auto-sync toasts when another app such
 * as RustDesk bumps the OS clipboard sequence number without changing content).
 */
export function shouldSkipDuplicateRemoteClipboardText(
  prevApplied: { seq: number; hash: string } | undefined,
  remoteSeq: number,
  textHash: string,
  lastLocalTextMatches: boolean
): boolean {
  if (!prevApplied || prevApplied.hash !== textHash) {
    return false;
  }
  return remoteSeq <= 0 || remoteSeq === prevApplied.seq || lastLocalTextMatches;
}

export function shouldShowAutoClipSyncedToast(
  prev: { sig: string; atMs: number },
  sig: string,
  nowMs: number,
  cooldownMs = 3_000
): boolean {
  return !(prev.sig === sig && prev.atMs > 0 && nowMs - prev.atMs < cooldownMs);
}

/**
 * Cooldown windows guarding against GNOME Wayland (`wl-paste` / `wl-copy` invisible helper surface)
 * focus/blur oscillation loops when Smart Clipboard reads or writes the local OS clipboard
 * (GitHub Issue #133).
 */
export const LINUX_WAYLAND_CLIPBOARD_FOCUS_COOLDOWN_MS = 1200;
export const LINUX_BLUR_CLIPBOARD_COOLDOWN_MS = 1500;
export const DEFAULT_CLIPBOARD_FOCUS_COOLDOWN_MS = 250;

/**
 * Detects whether the current client is running on a Linux desktop OS while excluding
 * Android, HarmonyOS, iOS, ChromeOS, and other mobile user agents (whose `navigator.platform`
 * often contains `"Linux armv8l"` / `"Linux aarch64"`).
 */
export function isLinuxDesktopClient(platform?: string, userAgent?: string): boolean {
  const rawPlatform = (
    platform !== undefined
      ? platform
      : typeof navigator !== "undefined"
        ? (navigator.platform ?? "")
        : ""
  )
    .trim()
    .toLowerCase();
  const rawUa = (
    userAgent !== undefined
      ? userAgent
      : typeof navigator !== "undefined"
        ? (navigator.userAgent ?? "")
        : ""
  )
    .trim()
    .toLowerCase();

  const mobileOrNonLinuxDesktopRe =
    /android|iphone|ipad|ipod|ios|mobile|openharmony|harmonyos|ohos|cros|chromebook/;
  if (mobileOrNonLinuxDesktopRe.test(rawPlatform) || mobileOrNonLinuxDesktopRe.test(rawUa)) {
    return false;
  }

  if (
    rawPlatform &&
    /(win|mac|darwin|ios|android|ohos|harmony)/.test(rawPlatform) &&
    !rawPlatform.includes("linux")
  ) {
    return false;
  }

  return rawPlatform.includes("linux") || rawUa.includes("linux");
}

export interface StageBlurClipboardGuardParams {
  isLinuxDesktop: boolean;
  isMobile: boolean;
  remoteIsLinuxDesktop: boolean;
  nowMs: number;
  lastClipIoDoneAtMs: number;
  clipIoInFlight: boolean;
}

/**
 * Decides whether the stage window `blur` / `visibilitychange(hidden)` handler is allowed to
 * read the local OS clipboard.
 *
 * On Linux desktop (especially GNOME Wayland where `wl-paste` spawns a transient focus-stealing
 * surface):
 * - When controlling a non-Linux host (Windows/macOS), reading local clipboard on blur only
 *   snapshots stale state while risking a `blur -> wl-paste -> focus -> blur` infinite loop, so
 *   blur reads are skipped unconditionally (`false`).
 * - When controlling another Linux desktop host, blur pull is still supported once at least
 *   `LINUX_BLUR_CLIPBOARD_COOLDOWN_MS` has elapsed since the last local clipboard I/O.
 * - On macOS/Windows desktop, existing behavior is preserved whenever `!clipIoInFlight`.
 */
export function shouldReadLocalClipboardOnStageBlur(
  params: StageBlurClipboardGuardParams
): boolean {
  if (params.isMobile || params.clipIoInFlight) {
    return false;
  }
  if (params.isLinuxDesktop) {
    if (!params.remoteIsLinuxDesktop) {
      return false;
    }
    if (
      params.lastClipIoDoneAtMs > 0 &&
      params.nowMs - params.lastClipIoDoneAtMs < LINUX_BLUR_CLIPBOARD_COOLDOWN_MS
    ) {
      return false;
    }
    return true;
  }
  return true;
}

export interface FocusClipboardReconcileGuardParams {
  isLinuxDesktop: boolean;
  nowMs: number;
  lastClipIoDoneAtMs: number;
  clipIoInFlight: boolean;
}

/**
 * Decides whether a stage window `focus` / `visibilitychange(visible)` event may trigger
 * `reconcileSmartClipboard()`. Suppresses self-oscillation caused by local clipboard I/O
 * momentarily bouncing Wayland window focus.
 */
export function shouldRunFocusSmartClipboardReconcile(
  params: FocusClipboardReconcileGuardParams
): boolean {
  if (params.clipIoInFlight) {
    return false;
  }
  if (params.lastClipIoDoneAtMs <= 0) {
    return true;
  }
  const cooldownMs = params.isLinuxDesktop
    ? LINUX_WAYLAND_CLIPBOARD_FOCUS_COOLDOWN_MS
    : DEFAULT_CLIPBOARD_FOCUS_COOLDOWN_MS;
  return params.nowMs - params.lastClipIoDoneAtMs >= cooldownMs;
}
