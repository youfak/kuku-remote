export type AppMainSection =
  | "devices"
  | "wall"
  | "stage"
  | "apps"
  | "transfer"
  | "settings"
  | "terminal"
  | "assist";

export function nextSectionAfterHostCleared<T extends string>(sec: T): T | "devices" {
  return sec === "stage" || sec === "terminal" ? "devices" : sec;
}

export type ReconnectCompletionAction = "disconnect_stale" | "abort_retry" | "continue";

export interface ReconnectCompletionParams {
  cancelled: boolean;
  manuallyDisconnected: boolean;
  reconnectedConnected: boolean;
}

/**
 * Decides how an auto-reconnect loop should react after an async connect attempt resolves.
 *
 * Crucially, effect cleanup (`cancelled = true`) is NOT a signal to disconnect a freshly
 * established session: on Tauri/mobile, `install_connected_client` emits
 * `remote-hosts-transport-updated` before `connectRemoteHost` resolves, which triggers
 * `refreshHosts()` -> `needsStageAutoReconnect = false` -> cleanup.
 */
export function resolveReconnectCompletionAction(
  params: ReconnectCompletionParams
): ReconnectCompletionAction {
  if (params.manuallyDisconnected) {
    return params.reconnectedConnected ? "disconnect_stale" : "abort_retry";
  }
  if (params.cancelled) {
    return params.reconnectedConnected ? "continue" : "abort_retry";
  }
  return "continue";
}

export interface OrphanStageParams {
  isMainWindow: boolean;
  isStandalone: boolean;
  activeSection: string;
  hasActiveHost: boolean;
  hasActiveTarget: boolean;
  hasPendingStageConnect: boolean;
  hasHandoffHold: boolean;
  /** S15: True while mobile/tab is paused in background or auto-resuming from background. */
  isBackgroundPaused?: boolean;
}

/**
 * Belt-and-suspenders guard: main window must never remain stranded on the empty `"stage"`
 * card when there is no active host/target, pending connect, handoff hold, or background pause.
 */
export function shouldAutoExitOrphanStage(params: OrphanStageParams): boolean {
  if (params.isBackgroundPaused) {
    return false;
  }
  return (
    params.isMainWindow &&
    !params.isStandalone &&
    params.activeSection === "stage" &&
    (!params.hasActiveHost || !params.hasActiveTarget) &&
    !params.hasPendingStageConnect &&
    !params.hasHandoffHold
  );
}

/**
 * S18: Guards `mid-session stall` recovery against false positives on healthy low-RTT idle
 * desktops or hidden/occluded browser tabs where `requestAnimationFrame` is paused.
 */
export function shouldTriggerMidSessionStallRecovery(params: {
  pageVisible: boolean;
  waitingForKey: boolean;
  waitingForKeyElapsedMs?: number;
  recentPacketsWithoutRender: boolean;
  consecutiveStallTicks: number;
  liveRttMs?: number | null;
  hasRecentFrameOrIdleStatic?: boolean;
}): boolean {
  if (!params.pageVisible) return false;
  if (params.waitingForKey && (params.waitingForKeyElapsedMs ?? 0) < 3000) return false;
  if (!params.recentPacketsWithoutRender) return false;
  if (params.hasRecentFrameOrIdleStatic) return false;
  return params.consecutiveStallTicks >= 3;
}

export const ZERO_FRAME_RECONNECT_RELAY_FAILOVER_MIN_ELAPSED_MS = 5000;

export interface ZeroFrameReconnectRelayFailoverParams {
  transportKind: string | null | undefined;
  hasFirstFrame: boolean;
  renderedFrames: number;
  lastSeq: number;
  elapsedMs: number;
  minElapsedMs?: number;
  /** Optional transport health metadata (SEAM-8 / S01). */
  isLanDirect?: boolean;
  liveRttMs?: number | null;
  lastPongAgeMs?: number | null;
  controlPlaneHealthy?: boolean;
}

export const HEALTHY_LAN_CONTROL_MAX_RTT_MS = 25;
export const HEALTHY_LAN_CONTROL_MAX_PONG_AGE_MS = 3000;

export function isHealthyLanControlPlane(params: {
  isLanDirect?: boolean;
  liveRttMs?: number | null;
  lastPongAgeMs?: number | null;
  controlPlaneHealthy?: boolean;
}): boolean {
  if (params.isLanDirect !== true) return false;
  if (params.controlPlaneHealthy === false) return false;
  if (
    typeof params.liveRttMs !== "number" ||
    !Number.isFinite(params.liveRttMs) ||
    params.liveRttMs <= 0 ||
    params.liveRttMs >= HEALTHY_LAN_CONTROL_MAX_RTT_MS
  ) {
    return false;
  }
  if (
    typeof params.lastPongAgeMs === "number" &&
    Number.isFinite(params.lastPongAgeMs) &&
    params.lastPongAgeMs >= HEALTHY_LAN_CONTROL_MAX_PONG_AGE_MS
  ) {
    return false;
  }
  return true;
}

/**
 * Guards `onReconnect` and zero-frame watchdogs against prematurely escalating a newly
 * connected `direct_p2p` session to Relay (and tripping the media-blackhole cooldown):
 * 1. Before `minElapsedMs` (5s), let pre-first-frame UDP->TCP demote and Frame-0 IDR arrive.
 * 2. S01: When the LAN TCP control plane itself is demonstrably healthy (`isLanDirect`,
 *    `0 < liveRttMs < 25`, `lastPongAgeMs < 3000`), NEVER tear down the healthy LAN link to
 *    switch to Relay (which can hit 403 or high latency) — recover capture/keyframe in-place.
 */
export function shouldEscalateZeroFrameReconnectToRelay(
  params: ZeroFrameReconnectRelayFailoverParams
): boolean {
  if (isHealthyLanControlPlane(params)) {
    return false;
  }
  const threshold =
    params.minElapsedMs ?? ZERO_FRAME_RECONNECT_RELAY_FAILOVER_MIN_ELAPSED_MS;
  return (
    params.transportKind === "direct_p2p" &&
    !params.hasFirstFrame &&
    params.renderedFrames === 0 &&
    params.lastSeq === 0 &&
    Number.isFinite(params.elapsedMs) &&
    params.elapsedMs >= threshold
  );
}
