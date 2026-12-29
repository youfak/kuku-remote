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

interface SessionOscillationState {
  lastRequestedW: number;
  lastRequestedH: number;
  allowHiDpi2x: boolean;
  sawRequestedAfterApply: boolean;
  lastAppliedAtMs: number;
  windowStartMs: number;
  reversionCount: number;
  lastObservedW: number;
  lastObservedH: number;
  tripped: boolean;
}

const OSCILLATION_WINDOW_MS = 15_000;
const IN_FLIGHT_GRACE_MS = 900;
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
    allowHiDpi2x = false
  ): void {
    if (!sessionKey || reqW <= 0 || reqH <= 0) return;
    const prev = this.sessions.get(sessionKey);
    const inWindow = prev && nowMs - prev.windowStartMs <= OSCILLATION_WINDOW_MS;
    this.sessions.set(sessionKey, {
      lastRequestedW: reqW,
      lastRequestedH: reqH,
      allowHiDpi2x,
      sawRequestedAfterApply: false,
      lastAppliedAtMs: nowMs,
      windowStartMs: inWindow ? prev.windowStartMs : nowMs,
      reversionCount: inWindow ? prev.reversionCount : 0,
      lastObservedW: reqW,
      lastObservedH: reqH,
      tripped: prev?.tripped ?? false,
    });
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
    if (!st.sawRequestedAfterApply && nowMs - st.lastAppliedAtMs < IN_FLIGHT_GRACE_MS) {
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
  targetId?: string | null
): T | "adaptive" {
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
