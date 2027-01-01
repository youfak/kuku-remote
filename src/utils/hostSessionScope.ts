import type { RemoteTargetSummary } from "../types/remote";

export type HostSessionChannel = "desktop" | "terminal" | "transfer" | "background";

export interface HostSessionScope {
  desktop: boolean;
  terminal: boolean;
  transfer: boolean;
}

export type HostSessionScopeMap = Record<string, HostSessionScope>;

export type HostConnectDestination = "window" | "wall" | "transfer" | "terminal" | "none";

export type TargetScopeProbe = Pick<RemoteTargetSummary, "resolution" | "capabilities">;

export function isHeadlessTarget(target?: TargetScopeProbe | null): boolean {
  if (!target) return false;
  return target.capabilities.node_kind === "linux_server" || target.resolution[0] === 0;
}

/**
 * Resolves the active session channel for a host activation/connection destination.
 * Headless (`linux_server` / `resolution[0] === 0`) targets always resolve `"window"` to `"terminal"`.
 */
export function resolveHostConnectChannel(
  dest: HostConnectDestination,
  target?: TargetScopeProbe | null
): HostSessionChannel {
  if (dest === "terminal") return "terminal";
  if (dest === "transfer") return "transfer";
  if (dest === "wall") return "desktop";
  if (dest === "window") {
    return isHeadlessTarget(target) ? "terminal" : "desktop";
  }
  return "background";
}

/**
 * Records a channel opened for `hostId`, returning the original map reference
 * unchanged if the flags are already identical.
 */
export function recordHostSessionChannel(
  scopes: HostSessionScopeMap,
  hostId: string,
  channel: HostSessionChannel
): HostSessionScopeMap {
  if (!hostId) return scopes;
  const prev = scopes[hostId];
  const nextScope: HostSessionScope = {
    desktop: Boolean(prev?.desktop) || channel === "desktop",
    terminal: Boolean(prev?.terminal) || channel === "terminal",
    transfer: Boolean(prev?.transfer) || channel === "transfer",
  };
  if (
    prev &&
    prev.desktop === nextScope.desktop &&
    prev.terminal === nextScope.terminal &&
    prev.transfer === nextScope.transfer
  ) {
    return scopes;
  }
  return {
    ...scopes,
    [hostId]: nextScope,
  };
}

/** Removes `hostId` from the session scope map, preserving identity on no-op. */
export function removeHostSessionScope(
  scopes: HostSessionScopeMap,
  hostId: string
): HostSessionScopeMap {
  if (!(hostId in scopes)) return scopes;
  const next = { ...scopes };
  delete next[hostId];
  return next;
}

/** Clears a single channel flag (`desktop` / `terminal` / `transfer`) and deletes the entry if idle. */
export function clearHostSessionChannel(
  scopes: HostSessionScopeMap,
  hostId: string,
  channel: "desktop" | "terminal" | "transfer"
): HostSessionScopeMap {
  const prev = scopes[hostId];
  if (!prev || !prev[channel]) return scopes;
  const nextScope: HostSessionScope = {
    ...prev,
    [channel]: false,
  };
  if (!nextScope.desktop && !nextScope.terminal && !nextScope.transfer) {
    return removeHostSessionScope(scopes, hostId);
  }
  return {
    ...scopes,
    [hostId]: nextScope,
  };
}

/** Prunes entries whose host ID is not in `retainHostIds`, preserving identity on no-op. */
export function pruneHostSessionScopes(
  scopes: HostSessionScopeMap,
  retainHostIds: ReadonlySet<string>
): HostSessionScopeMap {
  let changed = false;
  for (const hostId of Object.keys(scopes)) {
    if (!retainHostIds.has(hostId)) {
      changed = true;
      break;
    }
  }
  if (!changed) return scopes;
  const next: HostSessionScopeMap = {};
  for (const [hostId, scope] of Object.entries(scopes)) {
    if (retainHostIds.has(hostId)) {
      next[hostId] = scope;
    }
  }
  return next;
}

/** Prunes cached `${hostId}:${targetId}` thumbnails whose host ID is not in `retainHostIds`. */
export function pruneHostThumbnails(
  thumbnails: Record<string, string>,
  retainHostIds: ReadonlySet<string>
): Record<string, string> {
  let changed = false;
  for (const key of Object.keys(thumbnails)) {
    const sep = key.indexOf(":");
    const hostId = sep >= 0 ? key.slice(0, sep) : key;
    if (!retainHostIds.has(hostId)) {
      changed = true;
      break;
    }
  }
  if (!changed) return thumbnails;
  const next: Record<string, string> = {};
  for (const [key, url] of Object.entries(thumbnails)) {
    const sep = key.indexOf(":");
    const hostId = sep >= 0 ? key.slice(0, sep) : key;
    if (retainHostIds.has(hostId)) {
      next[key] = url;
    }
  }
  return next;
}

/** Whether Home cards may display a desktop thumbnail for `hostId`. */
export function shouldShowDesktopThumbnail(
  hostId: string,
  scopes?: HostSessionScopeMap
): boolean {
  return Boolean(scopes?.[hostId]?.desktop);
}

/** Whether the Home periodic `captureTargetThumbnail` poller may query this target. */
export function shouldPollHomeThumbnail(
  hostId: string,
  target: Pick<RemoteTargetSummary, "status" | "resolution" | "capabilities">,
  scopes?: HostSessionScopeMap
): boolean {
  if (target.status !== "running" && target.status !== "online") {
    return false;
  }
  if (isHeadlessTarget(target)) {
    return false;
  }
  return shouldShowDesktopThumbnail(hostId, scopes);
}

/** True when `hostId` has an active terminal session and has NOT opened desktop screen viewing. */
export function isTerminalOnlyConnected(
  hostId: string,
  scopes?: HostSessionScopeMap
): boolean {
  const scope = scopes?.[hostId];
  return Boolean(scope?.terminal && !scope.desktop);
}

/** True when `hostId` is connected only for file transfer (no desktop or terminal). */
export function isTransferOnlyConnected(
  hostId: string,
  scopes?: HostSessionScopeMap
): boolean {
  const scope = scopes?.[hostId];
  return Boolean(scope?.transfer && !scope.desktop && !scope.terminal);
}

export type ConnectedCardResumeDest = "stage" | "terminal" | "transfer";

/**
 * Resolves which workspace view tapping a connected device card should resume:
 * 1. Headless (`linux_server` / `resolution[0] === 0`) targets ALWAYS resume `"terminal"`.
 * 2. A host connected only for terminal (no active `"desktop"` channel) resumes `"terminal"`.
 * 3. A host connected only for file transfer (no active `"desktop"` or `"terminal"`) resumes `"transfer"`.
 * 4. Otherwise resumes `"stage"` (remote desktop).
 */
export function resolveConnectedHostResumeDest(
  hostId: string,
  target?: TargetScopeProbe | null,
  scopes?: HostSessionScopeMap
): ConnectedCardResumeDest {
  if (isHeadlessTarget(target)) {
    return "terminal";
  }
  if (isTerminalOnlyConnected(hostId, scopes)) {
    return "terminal";
  }
  if (isTransferOnlyConnected(hostId, scopes)) {
    return "transfer";
  }
  return "stage";
}
