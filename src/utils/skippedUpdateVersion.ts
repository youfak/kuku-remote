export const SKIPPED_UPDATE_VERSION_STORAGE_KEY = "kuku_remote_skipped_update_version_v1";
export const SKIPPED_UPDATE_VERSION_EVENT = "kuku-update-skipped-version-changed";
export const LAST_UPDATE_PROMPT_AT_STORAGE_KEY = "kuku_remote_last_update_prompt_at_ms_v1";
export const STABLE_UPDATE_PROMPT_COOLDOWN_MS = 7 * 24 * 60 * 60 * 1000;

export type StorageLike = Pick<Storage, "getItem" | "setItem" | "removeItem">;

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

function notifySkippedVersionChanged(): void {
  try {
    if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
      window.dispatchEvent(new CustomEvent(SKIPPED_UPDATE_VERSION_EVENT));
    }
  } catch {
    // ignore event dispatch errors in restricted environments
  }
}

export function normalizeUpdateVersionTag(v: string | null | undefined): string {
  return (v ?? "").trim().replace(/^v/i, "").trim();
}

export function loadSkippedUpdateVersion(storage?: StorageLike | null): string | null {
  const store = resolveStorage(storage);
  if (!store) return null;
  try {
    const raw = store.getItem(SKIPPED_UPDATE_VERSION_STORAGE_KEY);
    const normalized = normalizeUpdateVersionTag(raw);
    return normalized ? normalized : null;
  } catch {
    return null;
  }
}

export function saveSkippedUpdateVersion(
  version: string,
  storage?: StorageLike | null
): string | null {
  const normalized = normalizeUpdateVersionTag(version);
  if (!normalized) return null;
  const store = resolveStorage(storage);
  if (store) {
    try {
      store.setItem(SKIPPED_UPDATE_VERSION_STORAGE_KEY, normalized);
    } catch {
      // ignore storage quota/privacy errors
    }
  }
  notifySkippedVersionChanged();
  return normalized;
}

export function clearSkippedUpdateVersion(storage?: StorageLike | null): void {
  const store = resolveStorage(storage);
  if (store) {
    try {
      store.removeItem(SKIPPED_UPDATE_VERSION_STORAGE_KEY);
    } catch {
      // ignore storage errors
    }
  }
  notifySkippedVersionChanged();
}

export function isUpdateVersionSkipped(
  latestVersion: string | null | undefined,
  skippedVersion: string | null | undefined
): boolean {
  const normLatest = normalizeUpdateVersionTag(latestVersion);
  const normSkipped = normalizeUpdateVersionTag(skippedVersion);
  if (!normLatest || !normSkipped) return false;
  return normLatest === normSkipped;
}

export function loadLastStartupUpdatePromptAtMs(storage?: StorageLike | null): number | null {
  const store = resolveStorage(storage);
  if (!store) return null;
  try {
    const raw = store.getItem(LAST_UPDATE_PROMPT_AT_STORAGE_KEY);
    if (!raw) return null;
    const parsed = Number(raw);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
  } catch {
    return null;
  }
}

export function recordStartupUpdatePromptShown(
  _version?: string | null,
  nowMs: number = Date.now(),
  storage?: StorageLike | null
): void {
  const store = resolveStorage(storage);
  if (!store) return;
  try {
    store.setItem(LAST_UPDATE_PROMPT_AT_STORAGE_KEY, String(Math.floor(nowMs)));
  } catch {
    // ignore storage quota/privacy errors
  }
}

export function clearLastStartupUpdatePrompt(storage?: StorageLike | null): void {
  const store = resolveStorage(storage);
  if (!store) return;
  try {
    store.removeItem(LAST_UPDATE_PROMPT_AT_STORAGE_KEY);
  } catch {
    // ignore storage errors
  }
}

export function shouldSuppressStartupUpdatePrompt(opts: {
  latestVersion: string | null | undefined;
  skippedVersion: string | null | undefined;
  rollbackSuppressedVersions?: readonly string[] | null;
  forcedOfficialUpdate?: boolean;
  updateChannel?: string | null;
  updatePromptMode?: string | null;
  isMajorBaselineUpdate?: boolean;
  lastPromptShownAtMs?: number | null;
  nowMs?: number;
}): boolean {
  if (opts.forcedOfficialUpdate) return false;
  if ((opts.updatePromptMode ?? "normal").trim().toLowerCase() === "quiet") {
    return true;
  }
  if (isUpdateVersionSkipped(opts.latestVersion, opts.skippedVersion)) {
    return true;
  }
  const normLatest = normalizeUpdateVersionTag(opts.latestVersion);
  if (!normLatest) return false;
  if (
    opts.rollbackSuppressedVersions?.some(
      (v) => normalizeUpdateVersionTag(v) === normLatest
    )
  ) {
    return true;
  }
  const ch = (opts.updateChannel ?? "stable").trim().toLowerCase();
  if (
    ch === "stable" &&
    !opts.isMajorBaselineUpdate &&
    typeof opts.lastPromptShownAtMs === "number" &&
    opts.lastPromptShownAtMs > 0
  ) {
    const now = typeof opts.nowMs === "number" ? opts.nowMs : Date.now();
    if (now >= opts.lastPromptShownAtMs && now - opts.lastPromptShownAtMs < STABLE_UPDATE_PROMPT_COOLDOWN_MS) {
      return true;
    }
  }
  return false;
}
