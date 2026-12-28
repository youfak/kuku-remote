/**
 * KuKu Remote 3-Layer Desktop Stage Viewport Engine (`StageViewportEngine`).
 *
 * Separates:
 * 1. `displayFrameSize` (available CSS viewport container in pixels)
 * 2. `contentSize` (remote stream resolution `frameW x frameH` in pixels)
 * 3. `scaleMode` (`adaptive` | `cover` | `actual_1_1` | `stretch` | `custom`) + `customPhysicalScale` + pixel `panOffset`
 *
 * Guarantees exact `1:1` physical Retina/HiDPI pixel mapping (`renderedCssWidth = frameW / dpr`),
 * integer physical device pixel grid snapping across all fractional Windows/Linux DPIs (`125%`/`150%`/`175%`),
 * automatic point (`pixelated` / `gl.NEAREST`) vs linear (`gl.LINEAR`) sampling detection,
 * focal-point zoom anchoring, minimap viewport geometry, and locked-mouse 8% edge auto-push pan
 * with reverse displacement compensation.
 */

export type StageScaleMode = "adaptive" | "cover" | "actual_1_1" | "stretch" | "custom";

export type StageRotationDeg = 0 | 90 | 180 | -90;

export function normalizeStageRotationDeg(rot?: boolean | number | null): StageRotationDeg {
  if (rot === -90 || rot === 270) return -90;
  if (rot === 180) return 180;
  if (rot === 90 || rot === true) return 90;
  return 0;
}

export function rotateDeltaForStage(
  dx: number,
  dy: number,
  rot?: boolean | StageRotationDeg
): { dx: number; dy: number } {
  const deg = normalizeStageRotationDeg(rot);
  if (deg === 90) return { dx: dy, dy: -dx };
  if (deg === -90) return { dx: -dy, dy: dx };
  if (deg === 180) return { dx: -dx, dy: -dy };
  return { dx, dy };
}

export interface StagePanOffset {
  x: number;
  y: number;
}

export interface StageViewportState {
  scaleMode: StageScaleMode;
  customPhysicalScale: number;
  panOffset: StagePanOffset;
}

export interface StageViewportMetrics {
  displayWidth: number;
  displayHeight: number;
  frameWidth: number;
  frameHeight: number;
  dpr: number;
  scaleMode: StageScaleMode;
  logicalScale: number;
  effectivePhysicalScale: number;
  renderedCssWidth: number;
  renderedCssHeight: number;
  renderedLeft: number;
  renderedTop: number;
  maxPanX: number;
  maxPanY: number;
  panOffset: StagePanOffset;
  isOverflowing: boolean;
  isPixelated: boolean;
}

export interface EdgePushGlowState {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

export const STAGE_CUSTOM_SCALE_PRESETS: readonly number[] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

export const DEFAULT_STAGE_VIEWPORT_STATE: StageViewportState = {
  scaleMode: "adaptive",
  customPhysicalScale: 1.0,
  panOffset: { x: 0, y: 0 },
};

export function clampPhysicalScale(scale: number): number {
  if (!Number.isFinite(scale)) return 1.0;
  return Math.min(4.0, Math.max(0.25, Math.round(scale * 1000) / 1000));
}

export function isIntegerPhysicalScale(effectivePhysicalScale: number): boolean {
  if (!Number.isFinite(effectivePhysicalScale) || effectivePhysicalScale <= 0) return false;
  const nearestInt = Math.round(effectivePhysicalScale);
  return nearestInt >= 1 && Math.abs(effectivePhysicalScale - nearestInt) < 0.02;
}

export function clampStagePanOffset(
  pan: StagePanOffset,
  renderedCssWidth: number,
  renderedCssHeight: number,
  displayWidth: number,
  displayHeight: number
): { panOffset: StagePanOffset; maxPanX: number; maxPanY: number; isOverflowing: boolean } {
  const overflowX = Math.max(0, renderedCssWidth - displayWidth);
  const overflowY = Math.max(0, renderedCssHeight - displayHeight);
  const maxPanX = overflowX / 2;
  const maxPanY = overflowY / 2;
  const isOverflowing =
    renderedCssWidth > displayWidth + 2 || renderedCssHeight > displayHeight + 2;

  return {
    panOffset: {
      x: maxPanX > 0.5 ? Math.min(maxPanX, Math.max(-maxPanX, pan.x)) : 0,
      y: maxPanY > 0.5 ? Math.min(maxPanY, Math.max(-maxPanY, pan.y)) : 0,
    },
    maxPanX,
    maxPanY,
    isOverflowing,
  };
}

export function computeStageViewportMetrics(params: {
  displayWidth: number;
  displayHeight: number;
  frameWidth: number;
  frameHeight: number;
  logicalFrameWidth?: number;
  logicalFrameHeight?: number;
  dpr: number;
  state: StageViewportState;
  fitWindowResolution?: boolean;
  cssRotated90?: boolean | StageRotationDeg;
}): StageViewportMetrics {
  const displayWidth = Math.max(1, params.displayWidth || 1);
  const displayHeight = Math.max(1, params.displayHeight || 1);
  const frameWidth = Math.max(1, params.frameWidth || 1920);
  const frameHeight = Math.max(1, params.frameHeight || 1080);
  const dpr = Math.max(0.5, params.dpr || 1);
  const { state } = params;

  let renderedCssWidth: number;
  let renderedCssHeight: number;
  let logicalScale: number;
  let effectivePhysicalScale: number;
  let isPixelated: boolean;

  if (state.scaleMode === "stretch") {
    renderedCssWidth = displayWidth;
    renderedCssHeight = displayHeight;
    logicalScale = Math.min(displayWidth / frameWidth, displayHeight / frameHeight);
    const physScaleX = (displayWidth * dpr) / frameWidth;
    const physScaleY = (displayHeight * dpr) / frameHeight;
    effectivePhysicalScale = Math.min(physScaleX, physScaleY);
    isPixelated = isIntegerPhysicalScale(physScaleX) && isIntegerPhysicalScale(physScaleY);
  } else {
    let rawCssWidth: number;
    let rawCssHeight: number;
    if (state.scaleMode === "actual_1_1") {
      logicalScale = 1 / dpr;
      const lw = params.logicalFrameWidth ?? 0;
      const lh = params.logicalFrameHeight ?? 0;
      const frameAspect = frameWidth / frameHeight;
      const useLogical =
        lw > 0 &&
        lh > 0 &&
        lw > frameWidth &&
        Number.isFinite(frameAspect) &&
        frameAspect > 0 &&
        Math.abs(lw / lh - frameAspect) / frameAspect <= 0.03;
      rawCssWidth = (useLogical ? lw : frameWidth) / dpr;
      rawCssHeight = (useLogical ? lh : frameHeight) / dpr;
    } else if (state.scaleMode === "custom") {
      const phys = clampPhysicalScale(state.customPhysicalScale);
      logicalScale = phys / dpr;
      rawCssWidth = (frameWidth * phys) / dpr;
      rawCssHeight = (frameHeight * phys) / dpr;
    } else if (state.scaleMode === "cover") {
      logicalScale = Math.max(displayWidth / frameWidth, displayHeight / frameHeight);
      rawCssWidth = frameWidth * logicalScale;
      rawCssHeight = frameHeight * logicalScale;
    } else {
      logicalScale = Math.min(displayWidth / frameWidth, displayHeight / frameHeight);
      rawCssWidth = frameWidth * logicalScale;
      rawCssHeight = frameHeight * logicalScale;
    }
    const physW = Math.max(1, Math.round(rawCssWidth * dpr));
    const physH = Math.max(1, Math.round(rawCssHeight * dpr));
    renderedCssWidth = physW / dpr;
    renderedCssHeight = physH / dpr;
    effectivePhysicalScale = physW / frameWidth;
    isPixelated = isIntegerPhysicalScale(effectivePhysicalScale);
  }

  const clamped =
    state.scaleMode === "stretch"
      ? {
          panOffset: { x: 0, y: 0 },
          maxPanX: 0,
          maxPanY: 0,
          isOverflowing: false,
        }
      : clampStagePanOffset(
          state.scaleMode === "adaptive" ? { x: 0, y: 0 } : state.panOffset,
          renderedCssWidth,
          renderedCssHeight,
          displayWidth,
          displayHeight
        );

  const rawLeft =
    state.scaleMode === "stretch"
      ? 0
      : (displayWidth - renderedCssWidth) / 2 + clamped.panOffset.x;
  const rawTop =
    state.scaleMode === "stretch"
      ? 0
      : (displayHeight - renderedCssHeight) / 2 + clamped.panOffset.y;
  const renderedLeft = Math.round(rawLeft * dpr) / dpr || 0;
  const renderedTop = Math.round(rawTop * dpr) / dpr || 0;

  return {
    displayWidth,
    displayHeight,
    frameWidth,
    frameHeight,
    dpr,
    scaleMode: state.scaleMode,
    logicalScale,
    effectivePhysicalScale,
    renderedCssWidth,
    renderedCssHeight,
    renderedLeft,
    renderedTop,
    maxPanX: clamped.maxPanX,
    maxPanY: clamped.maxPanY,
    panOffset: clamped.panOffset,
    isOverflowing: clamped.isOverflowing,
    isPixelated,
  };
}

/**
 * Zooms to `nextPhysicalScale` in `custom` mode while keeping the remote pixel currently under
 * `(anchorViewX, anchorViewY)` (in `displayFrameSize` coordinates) stationary on screen.
 */
export function zoomStageAtAnchor(params: {
  prevMetrics: StageViewportMetrics;
  nextPhysicalScale: number;
  anchorViewX: number;
  anchorViewY: number;
}): StageViewportState {
  const { prevMetrics, anchorViewX, anchorViewY } = params;
  const nextScale = clampPhysicalScale(params.nextPhysicalScale);
  const nextW = Math.max(1, Math.round(prevMetrics.frameWidth * nextScale)) / prevMetrics.dpr;
  const nextH = Math.max(1, Math.round(prevMetrics.frameHeight * nextScale)) / prevMetrics.dpr;

  const anchorNx = Math.min(
    1,
    Math.max(0, (anchorViewX - prevMetrics.renderedLeft) / Math.max(1, prevMetrics.renderedCssWidth))
  );
  const anchorNy = Math.min(
    1,
    Math.max(0, (anchorViewY - prevMetrics.renderedTop) / Math.max(1, prevMetrics.renderedCssHeight))
  );

  // Maintain: renderedLeft' + anchorNx * nextW === anchorViewX
  // Since renderedLeft' = (displayW - nextW) / 2 + nextPanX:
  const rawPanX = anchorViewX - anchorNx * nextW - (prevMetrics.displayWidth - nextW) / 2;
  const rawPanY = anchorViewY - anchorNy * nextH - (prevMetrics.displayHeight - nextH) / 2;

  const clamped = clampStagePanOffset(
    { x: rawPanX, y: rawPanY },
    nextW,
    nextH,
    prevMetrics.displayWidth,
    prevMetrics.displayHeight
  );

  return {
    scaleMode: "custom",
    customPhysicalScale: nextScale,
    panOffset: clamped.panOffset,
  };
}

export function stepCustomPhysicalScale(currentScale: number, direction: 1 | -1): number {
  const s = clampPhysicalScale(currentScale);
  const step = s < 1.0 ? 0.125 : 0.25;
  if (direction > 0) {
    for (const preset of STAGE_CUSTOM_SCALE_PRESETS) {
      if (preset > s + 0.02) return preset;
    }
    return clampPhysicalScale(Math.round((s + step) * 100) / 100);
  }
  for (let i = STAGE_CUSTOM_SCALE_PRESETS.length - 1; i >= 0; i--) {
    const preset = STAGE_CUSTOM_SCALE_PRESETS[i];
    if (preset < s - 0.02) return preset;
  }
  return clampPhysicalScale(Math.round((s - step) * 100) / 100);
}

/**
 * Exact linear coordinate projection from client pointer position `(clientX, clientY)` to
 * normalized `[0..1, 0..1]` remote coordinates across `adaptive`, `actual_1_1`, and `custom`
 * scale modes with any `panOffset`.
 */
export function projectClientToStageNorm(params: {
  clientX: number;
  clientY: number;
  viewportClientLeft: number;
  viewportClientTop: number;
  viewportClientWidth: number;
  viewportClientHeight: number;
  metrics: StageViewportMetrics;
  cssRotated90?: boolean | StageRotationDeg;
}): { rawNx: number; rawNy: number; nx: number; ny: number } {
  const {
    clientX,
    clientY,
    viewportClientLeft,
    viewportClientTop,
    viewportClientWidth,
    viewportClientHeight,
    metrics,
    cssRotated90 = false,
  } = params;

  const rotDeg = normalizeStageRotationDeg(cssRotated90);
  let localViewX: number;
  let localViewY: number;
  if (rotDeg === 90) {
    localViewX = clientY - viewportClientTop;
    localViewY = viewportClientLeft + viewportClientWidth - clientX;
  } else if (rotDeg === -90) {
    localViewX = viewportClientTop + viewportClientHeight - clientY;
    localViewY = clientX - viewportClientLeft;
  } else if (rotDeg === 180) {
    localViewX = viewportClientLeft + viewportClientWidth - clientX;
    localViewY = viewportClientTop + viewportClientHeight - clientY;
  } else {
    localViewX = clientX - viewportClientLeft;
    localViewY = clientY - viewportClientTop;
  }

  const rawNx = (localViewX - metrics.renderedLeft) / Math.max(1, metrics.renderedCssWidth);
  const rawNy = (localViewY - metrics.renderedTop) / Math.max(1, metrics.renderedCssHeight);

  return {
    rawNx,
    rawNy,
    nx: Math.min(1, Math.max(0, rawNx)),
    ny: Math.min(1, Math.max(0, rawNy)),
  };
}

/**
 * Computes normalized `[0..1]` minimap viewport indicator rectangle for the currently visible
 * slice of the overflowing remote stage.
 */
export function computeMinimapViewportRect(metrics: StageViewportMetrics): {
  leftPct: number;
  topPct: number;
  widthPct: number;
  heightPct: number;
} {
  const visLeft = Math.max(0, Math.min(1, -metrics.renderedLeft / Math.max(1, metrics.renderedCssWidth)));
  const visTop = Math.max(0, Math.min(1, -metrics.renderedTop / Math.max(1, metrics.renderedCssHeight)));
  const visW = Math.min(
    1 - visLeft,
    Math.max(0.04, metrics.displayWidth / Math.max(1, metrics.renderedCssWidth))
  );
  const visH = Math.min(
    1 - visTop,
    Math.max(0.04, metrics.displayHeight / Math.max(1, metrics.renderedCssHeight))
  );
  return {
    leftPct: visLeft * 100,
    topPct: visTop * 100,
    widthPct: visW * 100,
    heightPct: visH * 100,
  };
}

/**
 * Converts a normalized `[0..1, 0..1]` click/drag position on the minimap into a clamped
 * `panOffset` centering that point inside `displayFrameSize`.
 */
export function minimapNormToPanOffset(
  targetNx: number,
  targetNy: number,
  metrics: StageViewportMetrics
): StagePanOffset {
  const nx = Math.min(1, Math.max(0, targetNx));
  const ny = Math.min(1, Math.max(0, targetNy));
  const rawPanX = (0.5 - nx) * metrics.renderedCssWidth;
  const rawPanY = (0.5 - ny) * metrics.renderedCssHeight;
  return clampStagePanOffset(
    { x: rawPanX, y: rawPanY },
    metrics.renderedCssWidth,
    metrics.renderedCssHeight,
    metrics.displayWidth,
    metrics.displayHeight
  ).panOffset;
}

function easeInQuad(depth: number): number {
  const c = Math.min(1, Math.max(0, depth));
  return c * c;
}

/**
 * Locked-mouse 8% outer hot-zone auto-push pan + reverse displacement compensation.
 *
 * `maxSpeed = 1200 px/s * easeInQuad(depth)`.
 * Returns updated `panOffset`, directional edge glow `[0..1]`, and reverse remote pixel
 * compensation `(compRemoteDx, compRemoteDy)` so remote cursor & canvas pan stay 1:1 locked to
 * content without drift.
 */
export function stepLockedEdgeAutoPan(params: {
  remoteCursorNx: number;
  remoteCursorNy: number;
  metrics: StageViewportMetrics;
  dtSec: number;
  maxSpeedPxPerSec?: number;
}): {
  nextPanOffset: StagePanOffset;
  compRemoteDx: number;
  compRemoteDy: number;
  glow: EdgePushGlowState;
  didPan: boolean;
} {
  const { remoteCursorNx, remoteCursorNy, metrics } = params;
  const dt = Math.min(0.05, Math.max(0, params.dtSec));
  const maxSpeed = params.maxSpeedPxPerSec ?? 1200;

  if (!metrics.isOverflowing || dt <= 0) {
    return {
      nextPanOffset: metrics.panOffset,
      compRemoteDx: 0,
      compRemoteDy: 0,
      glow: { left: 0, right: 0, top: 0, bottom: 0 },
      didPan: false,
    };
  }

  const viewX = metrics.renderedLeft + remoteCursorNx * metrics.renderedCssWidth;
  const viewY = metrics.renderedTop + remoteCursorNy * metrics.renderedCssHeight;

  const zoneW = Math.max(24, metrics.displayWidth * 0.08);
  const zoneH = Math.max(24, metrics.displayHeight * 0.08);

  let velPanX = 0;
  let velPanY = 0;
  let glowLeft = 0;
  let glowRight = 0;
  let glowTop = 0;
  let glowBottom = 0;

  if (metrics.maxPanX > 0.5) {
    if (viewX < zoneW && metrics.panOffset.x < metrics.maxPanX - 0.25) {
      const depth = Math.min(1, Math.max(0, (zoneW - viewX) / zoneW));
      glowLeft = depth;
      velPanX = maxSpeed * easeInQuad(depth);
    } else if (
      viewX > metrics.displayWidth - zoneW &&
      metrics.panOffset.x > -metrics.maxPanX + 0.25
    ) {
      const depth = Math.min(1, Math.max(0, (viewX - (metrics.displayWidth - zoneW)) / zoneW));
      glowRight = depth;
      velPanX = -maxSpeed * easeInQuad(depth);
    }
  }

  if (metrics.maxPanY > 0.5) {
    if (viewY < zoneH && metrics.panOffset.y < metrics.maxPanY - 0.25) {
      const depth = Math.min(1, Math.max(0, (zoneH - viewY) / zoneH));
      glowTop = depth;
      velPanY = maxSpeed * easeInQuad(depth);
    } else if (
      viewY > metrics.displayHeight - zoneH &&
      metrics.panOffset.y > -metrics.maxPanY + 0.25
    ) {
      const depth = Math.min(1, Math.max(0, (viewY - (metrics.displayHeight - zoneH)) / zoneH));
      glowBottom = depth;
      velPanY = -maxSpeed * easeInQuad(depth);
    }
  }

  if (velPanX === 0 && velPanY === 0) {
    return {
      nextPanOffset: metrics.panOffset,
      compRemoteDx: 0,
      compRemoteDy: 0,
      glow: { left: glowLeft, right: glowRight, top: glowTop, bottom: glowBottom },
      didPan: false,
    };
  }

  const clamped = clampStagePanOffset(
    {
      x: metrics.panOffset.x + velPanX * dt,
      y: metrics.panOffset.y + velPanY * dt,
    },
    metrics.renderedCssWidth,
    metrics.renderedCssHeight,
    metrics.displayWidth,
    metrics.displayHeight
  );

  const actualDPanX = clamped.panOffset.x - metrics.panOffset.x;
  const actualDPanY = clamped.panOffset.y - metrics.panOffset.y;
  const didPan = Math.abs(actualDPanX) > 0.01 || Math.abs(actualDPanY) > 0.01;

  // Reverse displacement compensation: advance remote cursor by `-actualDPan * (frame / renderedCss)`
  // so `viewPos = renderedPos + remoteNorm * renderedCss` remains stationary in the window while
  // the remote cursor traverses the overflowing desktop 1:1 with the pan!
  const compRemoteDx = -actualDPanX * (metrics.frameWidth / Math.max(1, metrics.renderedCssWidth));
  const compRemoteDy = -actualDPanY * (metrics.frameHeight / Math.max(1, metrics.renderedCssHeight));

  return {
    nextPanOffset: clamped.panOffset,
    compRemoteDx,
    compRemoteDy,
    glow: {
      left: actualDPanX > 0.01 ? glowLeft : 0,
      right: actualDPanX < -0.01 ? glowRight : 0,
      top: actualDPanY > 0.01 ? glowTop : 0,
      bottom: actualDPanY < -0.01 ? glowBottom : 0,
    },
    didPan,
  };
}

export interface PendingNativeRecenterWarp {
  at: number;
  fromX: number;
  fromY: number;
  targetX: number;
  targetY: number;
}

export function shouldAllowUnlockedEdgeAutoPan(params: {
  isLocked: boolean;
  active: boolean;
  buttons: number;
  handToolActive: boolean;
  spacePanHeld: boolean;
  isMobile: boolean;
}): boolean {
  if (params.isLocked) return false;
  if (!params.active) return false;
  // Never auto-pan the stage while a mouse button is held down (e.g. dragging a window
  // titlebar or selecting text near the viewport edge), otherwise the viewport scrolls
  // under a stationary mouse and continuously drifts both the remote cursor and window.
  if ((params.buttons & 0x1f) !== 0) return false;
  if (params.handToolActive || params.spacePanHeld || params.isMobile) return false;
  return true;
}

/**
 * Cancels the synthetic `SetCursorPos` jump vector emitted by Windows/Linux non-DOM-locked
 * `ClipCursor` recenter warps while preserving real 500Hz–1000Hz user deltas accumulated in the
 * same event frame.
 */
export const NATIVE_RECENTER_WARP_EXPIRY_MS = 600;

export function compensateNativeRecenterWarpDelta(params: {
  rawMoveX: number;
  rawMoveY: number;
  clientX: number;
  clientY: number;
  nowMs: number;
  warp: PendingNativeRecenterWarp | null;
}): {
  moveX: number;
  moveY: number;
  consumedWarp: boolean;
  expiredWarp: boolean;
} {
  const { rawMoveX, rawMoveY, clientX, clientY, nowMs, warp } = params;
  if (!warp) {
    return { moveX: rawMoveX, moveY: rawMoveY, consumedWarp: false, expiredWarp: false };
  }
  if (nowMs - warp.at >= NATIVE_RECENTER_WARP_EXPIRY_MS) {
    return { moveX: rawMoveX, moveY: rawMoveY, consumedWarp: false, expiredWarp: true };
  }
  const expDx = warp.targetX - warp.fromX;
  const expDy = warp.targetY - warp.fromY;
  const expDist = Math.hypot(expDx, expDy);
  if (expDist > 32) {
    const vectorMatch =
      rawMoveX * expDx + rawMoveY * expDy >= expDist * expDist * 0.45 &&
      Math.hypot(rawMoveX - expDx, rawMoveY - expDy) <= Math.max(140, expDist * 0.65);
    const nearTargetSnap =
      Math.abs(clientX - warp.targetX) <= 96 &&
      Math.abs(clientY - warp.targetY) <= 96 &&
      Math.hypot(rawMoveX, rawMoveY) > 32;
    if (vectorMatch || nearTargetSnap) {
      return {
        moveX: rawMoveX - Math.round(expDx),
        moveY: rawMoveY - Math.round(expDy),
        consumedWarp: true,
        expiredWarp: false,
      };
    }
  }
  return { moveX: rawMoveX, moveY: rawMoveY, consumedWarp: false, expiredWarp: false };
}

/**
 * Distinguishes visual-mutating remote input from passive unlocked mouse hover or non-mutating
 * simulated-mouse touch moves over a static desktop (where local cursor mode emits 0 host video
 * frames), preventing false `video.watchdog` stall recovery and UDP video drought demotion.
 */
export function isVisualMutatingDesktopPointerInput(params: {
  activeIsDesktop: boolean;
  phase: "down" | "move" | "up";
  pointerType: string;
  buttons: number;
  heldButtons: number;
  relativeMouseLocked: boolean;
  remoteCursorEmbedded: boolean;
  desktopTouchMode?: "multitouch" | "trackpad" | "touch";
}): boolean {
  const {
    activeIsDesktop,
    phase,
    pointerType,
    buttons,
    heldButtons,
    relativeMouseLocked,
    remoteCursorEmbedded,
    desktopTouchMode,
  } = params;
  if (
    activeIsDesktop &&
    phase === "move" &&
    (buttons & 0x1f) === 0 &&
    (heldButtons & 0x1f) === 0 &&
    !relativeMouseLocked &&
    !remoteCursorEmbedded
  ) {
    if (pointerType === "mouse") {
      return false;
    }
    if (pointerType === "touch" && desktopTouchMode !== "multitouch") {
      return false;
    }
  }
  return true;
}
