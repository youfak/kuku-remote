export interface FullscreenTargetDimensionInput {
  isFullscreen: boolean;
  wrapW: number;
  wrapH: number;
  scrW: number;
  scrH: number;
  isCssRotated: boolean;
  settleAttempt?: number;
}

export interface FullscreenTargetDimensionResult {
  width: number;
  height: number;
  needsSettleRetry: boolean;
}

/**
 * Computes effective logical viewport dimensions for Fit-Window / 1:1 Fullscreen.
 *
 * In fullscreen, collapsing or pinning the 38px `DesktopStageBar` shrinks `wrapH` by 38px
 * (e.g. 1402px on a 2560x1440 screen), which previously crossed the 4px deadband and triggered
 * spurious `SetDisplayResolution` calls (or EDID snap-backs to 1080p). Normalizing fullscreen
 * dimensions near `window.screen.{width,height}` keeps the requested host mode stable.
 */
export function computeFullscreenTargetDimensions(
  input: FullscreenTargetDimensionInput
): FullscreenTargetDimensionResult {
  const { isFullscreen, wrapW, wrapH, scrW, scrH, isCssRotated } = input;
  if (!isFullscreen || scrW <= 0 || scrH <= 0) {
    return { width: wrapW, height: wrapH, needsSettleRetry: false };
  }
  const effScrW = isCssRotated ? scrH : scrW;
  const effScrH = isCssRotated ? scrW : scrH;
  const sameOrientation = (effScrW >= effScrH) === (wrapW >= wrapH);
  if (!sameOrientation) {
    return { width: wrapW, height: wrapH, needsSettleRetry: false };
  }
  const settleAttempt = input.settleAttempt ?? 0;
  const withinUpperBound = wrapW <= effScrW * 1.05 && wrapH <= effScrH * 1.05;
  const nearFullScreen = wrapW >= effScrW * 0.88 && wrapH >= effScrH * 0.88;
  const withinTransitionBounds = wrapW >= effScrW * 0.5 && wrapH >= effScrH * 0.5;
  const stillTransitioning =
    settleAttempt < 4 &&
    withinTransitionBounds &&
    (wrapW < effScrW * 0.94 || wrapH < effScrH * 0.94);
  if (withinUpperBound && (nearFullScreen || stillTransitioning)) {
    return {
      width: effScrW,
      height: effScrH,
      needsSettleRetry: stillTransitioning && !nearFullScreen,
    };
  }
  return { width: wrapW, height: wrapH, needsSettleRetry: false };
}

export const FIT_WINDOW_RETRY_DELAYS_MS = [450, 900, 1600] as const;

export interface FitWindowApplyOutcomeInput {
  requestedWidth: number;
  requestedHeight: number;
  requestedHiDpi: boolean | null | undefined;
  appliedWidth?: number | null;
  appliedHeight?: number | null;
  appliedHiDpi?: boolean | null;
  isVirtualDisplay: boolean;
  detail?: string | null;
  error?: unknown;
}

export type FitWindowApplyOutcome = "accepted" | "retry";

/**
 * Classifies a `setRemoteDisplayResolution` + `listRemoteDisplayModes` round-trip for Fit-Window.
 *
 * Returns `"retry"` when:
 * - the RPC failed (`error` present),
 * - the host reported `detail === "superseded"`, or
 * - a virtual display (`isVirtualDisplay === true`) stayed on a stale mode whose logical size
 *   (within a 24px deadband) or HiDPI scale clearly does not match the request (e.g. an unpatched
 *   macOS host staying on `1920x1080 1x` when `1200x674 2x` was requested).
 *
 * Non-virtual physical displays legitimately snap to EDID modes, so they return `"accepted"` as
 * long as there was no RPC error and the request was not superseded.
 */
export function classifyFitWindowApplyOutcome(
  input: FitWindowApplyOutcomeInput
): FitWindowApplyOutcome {
  if (input.error !== undefined && input.error !== null) {
    return "retry";
  }
  const normalizedDetail =
    typeof input.detail === "string" ? input.detail.trim().toLowerCase() : "";
  if (normalizedDetail === "superseded") {
    return "retry";
  }
  if (!input.isVirtualDisplay) {
    return "accepted";
  }
  const appliedW = Number(input.appliedWidth ?? 0);
  const appliedH = Number(input.appliedHeight ?? 0);
  if (
    !Number.isFinite(appliedW) ||
    !Number.isFinite(appliedH) ||
    appliedW <= 0 ||
    appliedH <= 0
  ) {
    return "accepted";
  }
  const reqW = Math.max(0, Number(input.requestedWidth) || 0);
  const reqH = Math.max(0, Number(input.requestedHeight) || 0);
  if (reqW <= 0 || reqH <= 0) {
    return "accepted";
  }
  const logicalMatch =
    Math.abs(appliedW - reqW) <= 24 && Math.abs(appliedH - reqH) <= 24;
  const hiDpi2xMatch =
    input.requestedHiDpi === true &&
    Math.abs(appliedW - reqW * 2) <= 48 &&
    Math.abs(appliedH - reqH * 2) <= 48;

  if (input.requestedHiDpi === true) {
    if (input.appliedHiDpi === false) {
      return "retry";
    }
    return logicalMatch || hiDpi2xMatch ? "accepted" : "retry";
  }
  if (input.requestedHiDpi === false) {
    if (input.appliedHiDpi === true) {
      return "retry";
    }
    return logicalMatch ? "accepted" : "retry";
  }
  return logicalMatch ? "accepted" : "retry";
}

export interface FitOscillationAppliedOptions {
  allowHiDpi2x?: boolean;
  inFlight?: boolean;
  graceMs?: number;
}

interface SessionOscillationState {
  lastRequestedW: number;
  lastRequestedH: number;
  allowHiDpi2x: boolean;
  sawRequestedAfterApply: boolean;
  lastAppliedAtMs: number;
  inFlight: boolean;
  inFlightStartedAtMs: number;
  graceMs: number;
  windowStartMs: number;
  reversionCount: number;
  lastObservedW: number;
  lastObservedH: number;
  tripped: boolean;
}

const OSCILLATION_WINDOW_MS = 15_000;
const IN_FLIGHT_GRACE_MS = 900;
const IN_FLIGHT_RPC_MAX_MS = 3_000;
const REVERSION_TRIP_THRESHOLD = 2;

/**
 * Detects external resolution ping-pong (e.g. a background remote app like UU Remote forcing
 * a virtual display back to 1080p right after KuKu sets 2K) and trips a circuit breaker so
 * KuKu falls back cleanly to local `actual_1_1` scaling instead of looping forever.
 */
export class FitOscillationGuard {
  private readonly sessions = new Map<string, SessionOscillationState>();

  recordApplied(
    sessionKey: string,
    reqW: number,
    reqH: number,
    nowMs = Date.now(),
    allowHiDpi2xOrOpts: boolean | FitOscillationAppliedOptions = false
  ): void {
    if (!sessionKey || reqW <= 0 || reqH <= 0) return;
    const opts: FitOscillationAppliedOptions =
      typeof allowHiDpi2xOrOpts === "boolean"
        ? { allowHiDpi2x: allowHiDpi2xOrOpts }
        : allowHiDpi2xOrOpts ?? {};
    const allowHiDpi2x = Boolean(opts.allowHiDpi2x);
    const inFlight = Boolean(opts.inFlight);
    const graceMs =
      typeof opts.graceMs === "number" && Number.isFinite(opts.graceMs) && opts.graceMs >= 0
        ? opts.graceMs
        : IN_FLIGHT_GRACE_MS;
    const prev = this.sessions.get(sessionKey);
    const inWindow = prev && nowMs - prev.windowStartMs <= OSCILLATION_WINDOW_MS;
    this.sessions.set(sessionKey, {
      lastRequestedW: reqW,
      lastRequestedH: reqH,
      allowHiDpi2x,
      sawRequestedAfterApply: false,
      lastAppliedAtMs: nowMs,
      inFlight,
      inFlightStartedAtMs: inFlight ? nowMs : 0,
      graceMs,
      windowStartMs: inWindow ? prev.windowStartMs : nowMs,
      reversionCount: inWindow ? prev.reversionCount : 0,
      lastObservedW: reqW,
      lastObservedH: reqH,
      tripped: prev?.tripped ?? false,
    });
  }

  markApplied(
    sessionKey: string,
    reqW: number,
    reqH: number,
    nowMs = Date.now(),
    allowHiDpi2xOrOpts: boolean | FitOscillationAppliedOptions = false
  ): void {
    this.recordApplied(sessionKey, reqW, reqH, nowMs, allowHiDpi2xOrOpts);
  }

  markAppliedSettled(sessionKey: string, nowMs = Date.now()): void {
    if (!sessionKey) return;
    const st = this.sessions.get(sessionKey);
    if (!st || st.tripped) return;
    st.inFlight = false;
    st.lastAppliedAtMs = nowMs;
  }

  observeHostResolution(
    sessionKey: string,
    hostW: number,
    hostH: number,
    nowMs = Date.now()
  ): { tripped: boolean; justTripped: boolean } {
    if (!sessionKey || hostW <= 0 || hostH <= 0) {
      return { tripped: false, justTripped: false };
    }
    const st = this.sessions.get(sessionKey);
    if (!st) return { tripped: false, justTripped: false };
    if (st.tripped) return { tripped: true, justTripped: false };
    if (nowMs - st.windowStartMs > OSCILLATION_WINDOW_MS) {
      st.windowStartMs = nowMs;
      st.reversionCount = 0;
      st.lastObservedW = hostW;
      st.lastObservedH = hostH;
      return { tripped: false, justTripped: false };
    }
    const matchesRequested =
      Math.abs(hostW - st.lastRequestedW) <= 64 &&
      Math.abs(hostH - st.lastRequestedH) <= 64;
    const matchesHiDpi2x =
      st.allowHiDpi2x &&
      Math.abs(hostW - st.lastRequestedW * 2) <= 64 &&
      Math.abs(hostH - st.lastRequestedH * 2) <= 64;
    if (matchesRequested || matchesHiDpi2x) {
      st.sawRequestedAfterApply = true;
      st.lastObservedW = hostW;
      st.lastObservedH = hostH;
      return { tripped: false, justTripped: false };
    }
    if (st.inFlight) {
      if (nowMs - st.inFlightStartedAtMs < IN_FLIGHT_RPC_MAX_MS) {
        return { tripped: false, justTripped: false };
      }
      st.inFlight = false;
    }
    if (!st.sawRequestedAfterApply && nowMs - st.lastAppliedAtMs < st.graceMs) {
      return { tripped: false, justTripped: false };
    }
    const sameAsPreviousObservation =
      Math.abs(hostW - st.lastObservedW) <= 16 &&
      Math.abs(hostH - st.lastObservedH) <= 16;
    if (sameAsPreviousObservation) {
      return { tripped: false, justTripped: false };
    }
    st.lastObservedW = hostW;
    st.lastObservedH = hostH;
    st.reversionCount += 1;
    if (st.reversionCount >= REVERSION_TRIP_THRESHOLD) {
      st.tripped = true;
      return { tripped: true, justTripped: true };
    }
    return { tripped: false, justTripped: false };
  }

  isTripped(sessionKey: string): boolean {
    return Boolean(this.sessions.get(sessionKey)?.tripped);
  }

  /**
   * Aligns the guard's expected target resolution with a synchronous physical-monitor EDID
   * snap (`!is_virtual`) so consecutive window resizes never count legitimate EDID snaps
   * as an external virtual display conflict.
   */
  acknowledgeSnappedResolution(
    sessionKey: string,
    snappedW: number,
    snappedH: number,
    allowHiDpi2x?: boolean
  ): void {
    if (!sessionKey || snappedW <= 0 || snappedH <= 0) return;
    const st = this.sessions.get(sessionKey);
    if (!st || st.tripped) return;
    st.lastRequestedW = snappedW;
    st.lastRequestedH = snappedH;
    st.lastObservedW = snappedW;
    st.lastObservedH = snappedH;
    st.sawRequestedAfterApply = true;
    st.inFlight = false;
    if (typeof allowHiDpi2x === "boolean") {
      st.allowHiDpi2x = allowHiDpi2x;
    }
  }

  reset(sessionKey: string): void {
    if (sessionKey) {
      this.sessions.delete(sessionKey);
    }
  }

  resetAll(): void {
    this.sessions.clear();
  }
}

export function hasActiveFitWindowForSession(
  fitWindowMap: Readonly<Record<string, boolean>>,
  hostId: string | null | undefined,
  targetId?: string | null
): boolean {
  if (!hostId) return false;
  if (targetId && fitWindowMap[`${hostId}::${targetId}`]) {
    return true;
  }
  const prefix = `${hostId}::`;
  for (const [key, active] of Object.entries(fitWindowMap)) {
    if (active && key.startsWith(prefix)) {
      return true;
    }
  }
  return false;
}

export function resolveScaleModeWithActiveFitWindow<T extends string>(
  persistedScaleMode: T,
  fitWindowMap: Readonly<Record<string, boolean>>,
  hostId: string | null | undefined,
  targetId?: string | null,
  hasPendingFitWindowOnConnect?: boolean
): T | "adaptive" {
  if (hasPendingFitWindowOnConnect) {
    return "adaptive";
  }
  return hasActiveFitWindowForSession(fitWindowMap, hostId, targetId)
    ? "adaptive"
    : persistedScaleMode;
}

export function shouldAcceptFitOscillationStreamSample(params: {
  activeSessionKey: string;
  sampleSessionKey: string | null | undefined;
  hasFirstFrame: boolean;
  streamW: number;
  streamH: number;
}): boolean {
  const { activeSessionKey, sampleSessionKey, hasFirstFrame, streamW, streamH } = params;
  if (!activeSessionKey || !hasFirstFrame || streamW <= 0 || streamH <= 0) {
    return false;
  }
  if (!sampleSessionKey) {
    return false;
  }
  return sampleSessionKey === activeSessionKey;
}
