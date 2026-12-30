export interface DesktopUnlockPreference {
  enabled: boolean;
  password: string;
  // Legacy entries may be bound when the paired host identity resolves.
  hostKey?: string;
}

export type DesktopUnlockOutcome = "submitted" | "not_ready" | "unpaired";

export function isDesktopUnlockHostKind(nodeKind: string | undefined | null): boolean {
  return (
    nodeKind === "windows_desktop" ||
    nodeKind === "mac_os_desktop" ||
    nodeKind === "macos_desktop" ||
    nodeKind === "linux_desktop"
  );
}

export function buildUpdatedDesktopUnlockPreference(params: {
  host: string;
  enabled: boolean;
  password: string;
  previous?: DesktopUnlockPreference;
  unlockPair?: { host: string; key: string } | null;
}): DesktopUnlockPreference {
  const { host, enabled, password, previous, unlockPair } = params;
  const hostKey =
    enabled && password && unlockPair?.host === host
      ? previous?.hostKey && password === previous.password
        ? previous.hostKey
        : unlockPair.key
      : undefined;
  return { enabled, password, hostKey };
}

export const DESKTOP_UNLOCK_PROBE_BUDGET_MS = 6500;
export const DESKTOP_UNLOCK_WAIT_MS = 18000;

export function resolveEffectiveDesktopUnlockPreference(
  host: string,
  preference: DesktopUnlockPreference | undefined,
  unlockPair: { host: string; key: string } | null | undefined
): DesktopUnlockPreference | undefined {
  if (!preference) return undefined;
  if (
    preference.enabled &&
    preference.password &&
    !preference.hostKey &&
    unlockPair?.host === host &&
    unlockPair.key
  ) {
    return { ...preference, hostKey: unlockPair.key };
  }
  return preference;
}

type Submit = (
  host: string,
  target: string,
  key: string,
  password: string | null
) => Promise<boolean | null>;

export async function unlockOnFirstFrame(
  host: string,
  target: string,
  preference: DesktopUnlockPreference | undefined,
  current: () => boolean,
  submit: Submit,
  deadline = Infinity
): Promise<"retry_probe" | void> {
  if (!preference?.enabled || !preference.hostKey || !preference.password || !current()) return;
  const { hostKey, password } = preference;
  const started = performance.now();
  const ready = await submit(host, target, hostKey, null);
  const now = performance.now();
  if (now >= deadline || now - started >= DESKTOP_UNLOCK_PROBE_BUDGET_MS || !current()) return;
  // False includes legacy "skipped", authorization failures and ambiguous RPC outcomes.
  if (ready === null) return "retry_probe";
  if (ready !== true) return;
  await submit(host, target, hostKey, password);
}

export async function unlockDesktopVerified(
  host: string,
  target: string,
  hostKey: string | undefined,
  password: string | undefined,
  submit: Submit
): Promise<DesktopUnlockOutcome> {
  if (!hostKey || !password) return "unpaired";
  const started = performance.now();
  const ready = await submit(host, target, hostKey, null);
  if (!ready || performance.now() - started >= DESKTOP_UNLOCK_PROBE_BUDGET_MS) return "not_ready";
  const submitted = await submit(host, target, hostKey, password);
  return submitted ? "submitted" : "not_ready";
}
