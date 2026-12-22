import { clientToRemoteNorm, MAX_MOBILE_VIEWPORT_ZOOM, type ViewportTransform } from "./kukuDesktopInput.ts";

/**
 * Pure, zero-dependency geometry, physics & persistence engine for KuKu Remote's
 * Mobile Direct-Touch Virtual Mouse (Silent FAB -> Ergonomic Split-Wing Mouse -> 4-Way Wheel Cross).
 */

export const SILENT_FAB_SIZE_PX = 48;
export const MOUSE_BODY_WIDTH_PX = 104;
export const MOUSE_BODY_HEIGHT_PX = 120;
/** Pointer hotspot tip sits 26px to the left of `bodyLeft`. */
export const CURSOR_TIP_OFFSET_X_PX = -26;
/** Pointer hotspot tip sits 2px above `bodyTop`. */
export const CURSOR_TIP_OFFSET_Y_PX = -2;
export const CROSS_PAD_SIZE_PX = 132;
export const CROSS_PUCK_MAX_RADIUS_PX = 36;
export const CROSS_DEADZONE_PX = 5;
export const DIRECT_WHEEL_DRAG_SLOP_PX = 3;
export const WHEEL_CROSS_DRAG_SLOP_PX = 4;
export const WHEEL_CROSS_TICK_MS = 200;
export const VIRTUAL_MOUSE_DPI_PRESETS = [1, 1.2, 1.5, 2, 0.7] as const;

const ASCENDING_DPI_PRESETS = [0.7, 1, 1.2, 1.5, 2] as const;

/** Cycles the virtual mouse pointer speed through 1 -> 1.2 -> 1.5 -> 2 -> 0.7 -> 1. */
export function cycleVirtualMouseDpi(currentSpeed: number): number {
  const speed = Number.isFinite(currentSpeed) ? currentSpeed : 1;
  const matchIdx = VIRTUAL_MOUSE_DPI_PRESETS.findIndex(
    (preset) => Math.abs(speed - preset) < 0.05
  );
  if (matchIdx !== -1) {
    return VIRTUAL_MOUSE_DPI_PRESETS[(matchIdx + 1) % VIRTUAL_MOUSE_DPI_PRESETS.length];
  }
  const nextAsc = ASCENDING_DPI_PRESETS.find((preset) => preset > speed + 0.05);
  return nextAsc ?? 0.7;
}

/** Formats pointer speed for the compact center DPI badge ("1", "1.2", "1.5", "2", "0.7"). */
export function formatVirtualMouseDpiLabel(speed: number): string {
  const clamped = Number.isFinite(speed) ? Math.min(3.0, Math.max(0.4, speed)) : 1;
  const rounded = Math.round(clamped * 10) / 10;
  return Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(1);
}

/** Computes incremental 2D wheel deltas directly while dragging the virtual mouse scroll wheel. */
export function computeDirectWheelDragDelta(
  rawDx: number,
  rawDy: number,
  cssRotated90: boolean | 0 | 90 | 180 | -90
): { wheelDx: number; wheelDy: number } {
  const { dx, dy } = computeToggleMoveDelta(rawDx, rawDy, cssRotated90);
  if (!Number.isFinite(dx) || !Number.isFinite(dy)) {
    return { wheelDx: 0, wheelDy: 0 };
  }
  if (Math.abs(dx) < 0.35 && Math.abs(dy) < 0.35) {
    return { wheelDx: 0, wheelDy: 0 };
  }
  if (Math.abs(dx) > Math.abs(dy) * 1.45) {
    return { wheelDx: -dx * 2.4, wheelDy: 0 };
  }
  return { wheelDx: 0, wheelDy: -dy * 2.6 };
}

export const TOUCH_VMOUSE_ENABLED_KEY = "kuku.remote.touchVirtualMouseEnabled.v1";
export const TOUCH_VMOUSE_LAYOUT_KEY = "kuku.remote.touchVirtualMouseLayout.v1";

export type VirtualMouseRect = Pick<
  DOMRect,
  "left" | "top" | "right" | "bottom" | "width" | "height"
>;

export interface VirtualMouseRatioPoint {
  xRatio: number;
  yRatio: number;
}

export interface VirtualMouseOrientationLayout {
  silent: VirtualMouseRatioPoint;
  expanded: VirtualMouseRatioPoint;
}

export interface TouchVirtualMouseSavedLayout {
  portrait: VirtualMouseOrientationLayout;
  landscape: VirtualMouseOrientationLayout;
}

export const DEFAULT_TOUCH_VMOUSE_LAYOUT: TouchVirtualMouseSavedLayout = {
  portrait: {
    silent: { xRatio: 0.96, yRatio: 0.48 },
    expanded: { xRatio: 0.72, yRatio: 0.44 },
  },
  landscape: {
    silent: { xRatio: 0.98, yRatio: 0.48 },
    expanded: { xRatio: 0.72, yRatio: 0.44 },
  },
};

export interface VirtualMouseContainerBounds {
  wrapWidth: number;
  wrapHeight: number;
  safeLeft: number;
  safeTop: number;
  safeRight: number;
  safeBottom: number;
  rightRailWidth: number;
  bottomBarHeight: number;
  stageOffsetLeft?: number;
  stageOffsetTop?: number;
}

export type WheelCrossDirection = "up" | "down" | "left" | "right" | null;

export interface WheelCrossVector {
  puckX: number;
  puckY: number;
  wheelDx: number;
  wheelDy: number;
  activeDir: WheelCrossDirection;
}

export interface VirtualMouseEdgePanParams {
  bodyLeftPx: number;
  bodyTopPx: number;
  overflowDxPx?: number;
  overflowDyPx?: number;
  viewport: ViewportTransform;
  bounds: VirtualMouseContainerBounds;
  wrapRect?: VirtualMouseRect;
  stageRect?: VirtualMouseRect;
  cssRotated90?: boolean | 0 | 90 | 180 | -90;
}

function clamp01(v: number, fallback: number): number {
  if (!Number.isFinite(v)) return fallback;
  return Math.min(1, Math.max(0, v));
}

function normalizeZero(v: number): number {
  return Object.is(v, -0) ? 0 : v;
}

function getStorageSafe(): Storage | null {
  if (typeof window !== "undefined") {
    try {
      return window.localStorage ?? null;
    } catch {
      return null;
    }
  }
  if (typeof globalThis !== "undefined") {
    const desc = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    if (desc && "value" in desc && desc.value) {
      return desc.value as Storage;
    }
  }
  return null;
}

export function loadTouchVirtualMouseEnabled(): boolean {
  try {
    const storage = getStorageSafe();
    if (!storage) return true;
    const raw = storage.getItem(TOUCH_VMOUSE_ENABLED_KEY);
    if (raw === null) return true;
    const trimmed = raw.trim().toLowerCase();
    if (trimmed === "false" || trimmed === "0") return false;
    if (trimmed === "true" || trimmed === "1") return true;
    return true;
  } catch {
    return true;
  }
}

export function saveTouchVirtualMouseEnabled(enabled: boolean): void {
  try {
    const storage = getStorageSafe();
    if (!storage) return;
    storage.setItem(TOUCH_VMOUSE_ENABLED_KEY, enabled ? "true" : "false");
  } catch {
    // Ignore storage quota or private-mode security errors.
  }
}

function sanitizeRatioPoint(
  candidate: Partial<VirtualMouseRatioPoint> | undefined,
  fallback: VirtualMouseRatioPoint
): VirtualMouseRatioPoint {
  return {
    xRatio:
      typeof candidate?.xRatio === "number"
        ? clamp01(candidate.xRatio, fallback.xRatio)
        : fallback.xRatio,
    yRatio:
      typeof candidate?.yRatio === "number"
        ? clamp01(candidate.yRatio, fallback.yRatio)
        : fallback.yRatio,
  };
}

function sanitizeOrientationLayout(
  candidate: Partial<VirtualMouseOrientationLayout> | undefined,
  fallback: VirtualMouseOrientationLayout
): VirtualMouseOrientationLayout {
  return {
    silent: sanitizeRatioPoint(candidate?.silent, fallback.silent),
    expanded: sanitizeRatioPoint(candidate?.expanded, fallback.expanded),
  };
}

export function loadTouchVirtualMouseLayout(): TouchVirtualMouseSavedLayout {
  try {
    const storage = getStorageSafe();
    if (!storage) {
      return structuredCloneLayout(DEFAULT_TOUCH_VMOUSE_LAYOUT);
    }
    const raw = storage.getItem(TOUCH_VMOUSE_LAYOUT_KEY);
    if (!raw) {
      return structuredCloneLayout(DEFAULT_TOUCH_VMOUSE_LAYOUT);
    }
    const parsed = JSON.parse(raw) as Partial<TouchVirtualMouseSavedLayout>;
    return {
      portrait: sanitizeOrientationLayout(
        parsed?.portrait,
        DEFAULT_TOUCH_VMOUSE_LAYOUT.portrait
      ),
      landscape: sanitizeOrientationLayout(
        parsed?.landscape,
        DEFAULT_TOUCH_VMOUSE_LAYOUT.landscape
      ),
    };
  } catch {
    return structuredCloneLayout(DEFAULT_TOUCH_VMOUSE_LAYOUT);
  }
}

export function saveTouchVirtualMouseLayout(layout: TouchVirtualMouseSavedLayout): void {
  try {
    const storage = getStorageSafe();
    if (!storage) return;
    const sanitized: TouchVirtualMouseSavedLayout = {
      portrait: sanitizeOrientationLayout(
        layout.portrait,
        DEFAULT_TOUCH_VMOUSE_LAYOUT.portrait
      ),
      landscape: sanitizeOrientationLayout(
        layout.landscape,
        DEFAULT_TOUCH_VMOUSE_LAYOUT.landscape
      ),
    };
    storage.setItem(TOUCH_VMOUSE_LAYOUT_KEY, JSON.stringify(sanitized));
  } catch {
    // Ignore storage quota or private-mode security errors.
  }
}

function structuredCloneLayout(
  src: TouchVirtualMouseSavedLayout
): TouchVirtualMouseSavedLayout {
  return {
    portrait: {
      silent: { ...src.portrait.silent },
      expanded: { ...src.portrait.expanded },
    },
    landscape: {
      silent: { ...src.landscape.silent },
      expanded: { ...src.landscape.expanded },
    },
  };
}

/**
 * Returns bounds for the draggable 48px collapsed mouse FAB. In landscape fullscreen,
 * zero out horizontal cutout insets so the FAB can sit flush along both screen edges.
 */
export function resolveSilentFabBounds(
  bounds: VirtualMouseContainerBounds,
  isLandscapeStage: boolean
): VirtualMouseContainerBounds {
  if (!isLandscapeStage) return bounds;
  return { ...bounds, safeLeft: 0, safeRight: 0 };
}

export function computeSilentClampRange(bounds: VirtualMouseContainerBounds): {
  minLeft: number;
  maxLeft: number;
  minTop: number;
  maxTop: number;
} {
  const pad = 6;
  const safeL = Math.max(0, bounds.safeLeft || 0);
  const safeT = Math.max(0, bounds.safeTop || 0);
  const safeR = Math.max(0, bounds.safeRight || 0);
  const safeB = Math.max(0, bounds.safeBottom || 0);
  const railW = Math.max(0, bounds.rightRailWidth || 0);
  const barH = Math.max(0, bounds.bottomBarHeight || 0);
  const wrapW = Math.max(SILENT_FAB_SIZE_PX, bounds.wrapWidth || 0);
  const wrapH = Math.max(SILENT_FAB_SIZE_PX, bounds.wrapHeight || 0);

  const minLeft = safeL + pad;
  const maxLeft = Math.max(minLeft, wrapW - safeR - railW - SILENT_FAB_SIZE_PX - pad);
  const minTop = safeT + pad;
  const maxTop = Math.max(minTop, wrapH - safeB - barH - SILENT_FAB_SIZE_PX - pad);
  return { minLeft, maxLeft, minTop, maxTop };
}

export function clampSilentButtonPos(
  leftPx: number,
  topPx: number,
  bounds: VirtualMouseContainerBounds
): { leftPx: number; topPx: number } {
  const { minLeft, maxLeft, minTop, maxTop } = computeSilentClampRange(bounds);
  return {
    leftPx: Math.min(maxLeft, Math.max(minLeft, Number.isFinite(leftPx) ? leftPx : maxLeft)),
    topPx: Math.min(maxTop, Math.max(minTop, Number.isFinite(topPx) ? topPx : minTop)),
  };
}

export function computeExpandedClampRange(bounds: VirtualMouseContainerBounds): {
  minLeft: number;
  maxLeft: number;
  minTop: number;
  maxTop: number;
} {
  const safeL = Math.max(0, bounds.safeLeft || 0);
  const safeT = Math.max(0, bounds.safeTop || 0);
  const safeR = Math.max(0, bounds.safeRight || 0);
  const safeB = Math.max(0, bounds.safeBottom || 0);
  const wrapW = Math.max(MOUSE_BODY_WIDTH_PX, bounds.wrapWidth || 0);
  const wrapH = Math.max(MOUSE_BODY_HEIGHT_PX, bounds.wrapHeight || 0);

  const stageOffL = Math.max(0, bounds.stageOffsetLeft ?? 0);
  const stageOffT = Math.max(0, bounds.stageOffsetTop ?? 0);

  // Clamp the logical origin by its tip. The visible controls stop sooner, so
  // the tip can reach the last pixel without pushing the video off screen.
  const minLeft = Math.max(safeL, stageOffL) + Math.abs(CURSOR_TIP_OFFSET_X_PX);
  const maxLeft = Math.max(
    minLeft,
    wrapW - safeR + Math.abs(CURSOR_TIP_OFFSET_X_PX)
  );
  const minTop = Math.max(safeT, stageOffT) + Math.abs(CURSOR_TIP_OFFSET_Y_PX);
  const maxTop = Math.max(
    minTop,
    wrapH - safeB + Math.abs(CURSOR_TIP_OFFSET_Y_PX)
  );
  return { minLeft, maxLeft, minTop, maxTop };
}

export function clampExpandedMousePos(
  bodyLeftPx: number,
  bodyTopPx: number,
  bounds: VirtualMouseContainerBounds
): { leftPx: number; topPx: number } {
  const { minLeft, maxLeft, minTop, maxTop } = computeExpandedClampRange(bounds);
  return {
    leftPx: Math.min(
      maxLeft,
      Math.max(minLeft, Number.isFinite(bodyLeftPx) ? bodyLeftPx : maxLeft)
    ),
    topPx: Math.min(
      maxTop,
      Math.max(minTop, Number.isFinite(bodyTopPx) ? bodyTopPx : minTop)
    ),
  };
}

/** Keep all six controls reachable even when the pointer reaches the last pixel. */
export function clampMousePanelPos(leftPx: number, topPx: number, bounds: VirtualMouseContainerBounds) {
  const { minLeft, minTop } = computeExpandedClampRange(bounds);
  const right = bounds.wrapWidth - bounds.safeRight - bounds.rightRailWidth - 6;
  const bottom = bounds.wrapHeight - bounds.safeBottom - bounds.bottomBarHeight - 6;
  return {
    leftPx: Math.max(minLeft, Math.min(leftPx, right - MOUSE_BODY_WIDTH_PX)),
    topPx: Math.max(minTop, Math.min(topPx, bottom - MOUSE_BODY_HEIGHT_PX)),
  };
}

export function ratioToSilentButtonPos(
  point: VirtualMouseRatioPoint,
  bounds: VirtualMouseContainerBounds
): { leftPx: number; topPx: number } {
  const { minLeft, maxLeft, minTop, maxTop } = computeSilentClampRange(bounds);
  const rx = clamp01(point.xRatio, DEFAULT_TOUCH_VMOUSE_LAYOUT.portrait.silent.xRatio);
  const ry = clamp01(point.yRatio, DEFAULT_TOUCH_VMOUSE_LAYOUT.portrait.silent.yRatio);
  return {
    leftPx: minLeft + rx * (maxLeft - minLeft),
    topPx: minTop + ry * (maxTop - minTop),
  };
}

export function silentButtonPosToRatio(
  leftPx: number,
  topPx: number,
  bounds: VirtualMouseContainerBounds
): VirtualMouseRatioPoint {
  const { minLeft, maxLeft, minTop, maxTop } = computeSilentClampRange(bounds);
  const clamped = clampSilentButtonPos(leftPx, topPx, bounds);
  const spanX = maxLeft - minLeft;
  const spanY = maxTop - minTop;
  return {
    xRatio: spanX > 0.5 ? clamp01((clamped.leftPx - minLeft) / spanX, 0.88) : 0.88,
    yRatio: spanY > 0.5 ? clamp01((clamped.topPx - minTop) / spanY, 0.48) : 0.48,
  };
}

export function ratioToExpandedMousePos(
  point: VirtualMouseRatioPoint,
  bounds: VirtualMouseContainerBounds
): { leftPx: number; topPx: number } {
  const { minLeft, maxLeft, minTop, maxTop } = computeExpandedClampRange(bounds);
  const rx = clamp01(point.xRatio, DEFAULT_TOUCH_VMOUSE_LAYOUT.portrait.expanded.xRatio);
  const ry = clamp01(point.yRatio, DEFAULT_TOUCH_VMOUSE_LAYOUT.portrait.expanded.yRatio);
  return {
    leftPx: minLeft + rx * (maxLeft - minLeft),
    topPx: minTop + ry * (maxTop - minTop),
  };
}

export function expandedMousePosToRatio(
  leftPx: number,
  topPx: number,
  bounds: VirtualMouseContainerBounds
): VirtualMouseRatioPoint {
  const { minLeft, maxLeft, minTop, maxTop } = computeExpandedClampRange(bounds);
  const clamped = clampExpandedMousePos(leftPx, topPx, bounds);
  const spanX = maxLeft - minLeft;
  const spanY = maxTop - minTop;
  return {
    xRatio: spanX > 0.5 ? clamp01((clamped.leftPx - minLeft) / spanX, 0.72) : 0.72,
    yRatio: spanY > 0.5 ? clamp01((clamped.topPx - minTop) / spanY, 0.44) : 0.44,
  };
}

function toRotDeg(rot: boolean | 0 | 90 | 180 | -90 | undefined): 0 | 90 | 180 | -90 {
  if (rot === -90) return -90;
  if (rot === 180) return 180;
  if (rot === 90 || rot === true) return 90;
  return 0;
}

/**
 * Rotate client deltas into the local stage axes for mouse controls and the collapsed button.
 */
export function computeToggleMoveDelta(
  rawDxPx: number,
  rawDyPx: number,
  cssRotated90: boolean | 0 | 90 | 180 | -90
): { dx: number; dy: number } {
  const rotDeg = toRotDeg(cssRotated90);
  const dx =
    rotDeg === 90 ? rawDyPx : rotDeg === -90 ? -rawDyPx : rotDeg === 180 ? -rawDxPx : rawDxPx;
  const dy =
    rotDeg === 90 ? -rawDxPx : rotDeg === -90 ? rawDxPx : rotDeg === 180 ? -rawDyPx : rawDyPx;
  return {
    dx: normalizeZero(dx),
    dy: normalizeZero(dy),
  };
}

/** All parts of the floating mouse share one linear movement scale. */
export function computePalmQuickDragDelta(
  rawDxPx: number, rawDyPx: number, pointerSpeed: number,
  cssRotated90: boolean | 0 | 90 | 180 | -90
): { dx: number; dy: number } {
  const { dx, dy } = computeToggleMoveDelta(rawDxPx, rawDyPx, cssRotated90);
  const gain = Number.isFinite(pointerSpeed) ? Math.min(3, Math.max(0.4, pointerSpeed)) : 1;
  return { dx: dx * gain, dy: dy * gain };
}

/**
 * Projects `(bodyLeftPx, bodyTopPx)` in `stageWrap` local coordinates to physical viewport
 * `(clientX, clientY)` at the cursor arrow's top-left tip (`CURSOR_TIP_OFFSET_X_PX`, `CURSOR_TIP_OFFSET_Y_PX`).
 */
export function resolveCursorTipClientPoint(
  bodyLeftPx: number,
  bodyTopPx: number,
  wrapRect: VirtualMouseRect,
  cssRotated90: boolean | 0 | 90 | 180 | -90
): { clientX: number; clientY: number } {
  const rotDeg = toRotDeg(cssRotated90);
  const tipLocalX = bodyLeftPx + CURSOR_TIP_OFFSET_X_PX;
  const tipLocalY = bodyTopPx + CURSOR_TIP_OFFSET_Y_PX;
  if (rotDeg === 90) {
    return {
      clientX: normalizeZero(wrapRect.right - tipLocalY),
      clientY: normalizeZero(wrapRect.top + tipLocalX),
    };
  }
  if (rotDeg === -90) {
    return {
      clientX: normalizeZero(wrapRect.left + tipLocalY),
      clientY: normalizeZero(wrapRect.bottom - tipLocalX),
    };
  }
  if (rotDeg === 180) {
    return {
      clientX: normalizeZero(wrapRect.right - tipLocalX),
      clientY: normalizeZero(wrapRect.bottom - tipLocalY),
    };
  }
  return {
    clientX: normalizeZero(wrapRect.left + tipLocalX),
    clientY: normalizeZero(wrapRect.top + tipLocalY),
  };
}

/**
 * Resolves the remote desktop normalized coordinate `(nx, ny)` in `[0..1]^2` directly under
 * the virtual mouse's top-left cursor tip, inverting zoom, pan, and CSS ±90° / 180° rotation.
 */
export function resolveCursorTipRemoteNorm(
  bodyLeftPx: number,
  bodyTopPx: number,
  wrapRect: VirtualMouseRect,
  stageRect: VirtualMouseRect,
  viewport: ViewportTransform,
  cssRotated90: boolean | 0 | 90 | 180 | -90
): { nx: number; ny: number } {
  const { clientX, clientY } = resolveCursorTipClientPoint(
    bodyLeftPx,
    bodyTopPx,
    wrapRect,
    cssRotated90
  );
  return clientToRemoteNorm(
    clientX,
    clientY,
    stageRect as DOMRect,
    viewport,
    cssRotated90
  );
}

function resolveLocalStageBox(
  bounds: VirtualMouseContainerBounds,
  wrapRect?: VirtualMouseRect,
  stageRect?: VirtualMouseRect,
  cssRotated90: boolean | 0 | 90 | 180 | -90 = false
): {
  stageLeft: number;
  stageTop: number;
  stageWidth: number;
  stageHeight: number;
} {
  const rotDeg = toRotDeg(cssRotated90);
  if (wrapRect && stageRect) {
    if (rotDeg === 90) {
      return {
        stageLeft: stageRect.top - wrapRect.top,
        stageTop: wrapRect.right - stageRect.right,
        stageWidth: Math.max(1, stageRect.height),
        stageHeight: Math.max(1, stageRect.width),
      };
    }
    if (rotDeg === -90) {
      return {
        stageLeft: wrapRect.bottom - stageRect.bottom,
        stageTop: stageRect.left - wrapRect.left,
        stageWidth: Math.max(1, stageRect.height),
        stageHeight: Math.max(1, stageRect.width),
      };
    }
    if (rotDeg === 180) {
      return {
        stageLeft: wrapRect.right - stageRect.right,
        stageTop: wrapRect.bottom - stageRect.bottom,
        stageWidth: Math.max(1, stageRect.width),
        stageHeight: Math.max(1, stageRect.height),
      };
    }
    return {
      stageLeft: stageRect.left - wrapRect.left,
      stageTop: stageRect.top - wrapRect.top,
      stageWidth: Math.max(1, stageRect.width),
      stageHeight: Math.max(1, stageRect.height),
    };
  }
  return {
    stageLeft: Math.max(0, bounds.stageOffsetLeft ?? 0),
    stageTop: Math.max(0, bounds.stageOffsetTop ?? 0),
    stageWidth: Math.max(1, bounds.wrapWidth),
    stageHeight: Math.max(1, bounds.wrapHeight),
  };
}

/** Keep the projected tip on video even when the phone has wide letterboxing. */
export function clampMouseToVideo(params: VirtualMouseEdgePanParams) {
  const { bounds, viewport: vp, wrapRect, stageRect, cssRotated90 } = params;
  const box = resolveLocalStageBox(bounds, wrapRect, stageRect, cssRotated90);
  const axis = (v: number, offset: number, size: number, pan: number, tip: number) => {
    const low = offset + (0.5 + (pan - 0.5) * vp.zoom) * size - tip;
    return Math.min(low + size * vp.zoom, Math.max(low, v));
  };
  const tipBounds: VirtualMouseContainerBounds = {
    ...bounds,
    safeLeft: Math.min(bounds.safeLeft, Math.max(0, box.stageLeft)),
    safeRight: Math.min(
      bounds.safeRight,
      Math.max(0, bounds.wrapWidth - (box.stageLeft + box.stageWidth))
    ),
  };
  return clampExpandedMousePos(
    axis(params.bodyLeftPx, box.stageLeft, box.stageWidth, vp.panX, CURSOR_TIP_OFFSET_X_PX),
    axis(params.bodyTopPx, box.stageTop, box.stageHeight, vp.panY, CURSOR_TIP_OFFSET_Y_PX),
    tipBounds
  );
}

/** Follow the pointer within the zoomed video, keeping a 1x desktop centered. */
export function computeVirtualMouseEdgePan(
  params: VirtualMouseEdgePanParams
): ViewportTransform {
  const {
    bodyLeftPx,
    bodyTopPx,
    overflowDxPx = 0,
    overflowDyPx = 0,
    viewport,
    bounds,
    wrapRect,
    stageRect,
    cssRotated90 = false,
  } = params;

  const zoom = Math.min(
    MAX_MOBILE_VIEWPORT_ZOOM,
    Math.max(1, Number.isFinite(viewport.zoom) ? viewport.zoom : 1)
  );
  const { stageLeft, stageTop, stageWidth, stageHeight } = resolveLocalStageBox(
    bounds,
    wrapRect,
    stageRect,
    cssRotated90
  );
  const hasStageOverflow =
    (bounds.wrapWidth > 0 && stageWidth > bounds.wrapWidth + 2) ||
    (bounds.wrapHeight > 0 && stageHeight > bounds.wrapHeight + 2);
  if (zoom <= 1.005 && !hasStageOverflow) {
    return viewport;
  }

  if (Math.abs(overflowDxPx) < 1e-6 && Math.abs(overflowDyPx) < 1e-6) {
    return viewport;
  }

  const effZoom = zoom <= 1.005 ? 1 : zoom;
  const zoomBoundX = (effZoom - 1) / (2 * effZoom);
  const zoomBoundY = (effZoom - 1) / (2 * effZoom);
  const overflowBoundX =
    bounds.wrapWidth > 0 && stageWidth * effZoom > bounds.wrapWidth + 2
      ? Math.max(0, (stageWidth * effZoom - bounds.wrapWidth) / (2 * stageWidth * effZoom))
      : 0;
  const overflowBoundY =
    bounds.wrapHeight > 0 && stageHeight * effZoom > bounds.wrapHeight + 2
      ? Math.max(0, (stageHeight * effZoom - bounds.wrapHeight) / (2 * stageHeight * effZoom))
      : 0;

  const minPanX = -Math.max(zoomBoundX, overflowBoundX);
  const maxPanX = Math.max(zoomBoundX, overflowBoundX);
  const minPanY = -Math.max(zoomBoundY, overflowBoundY);
  const maxPanY = Math.max(zoomBoundY, overflowBoundY);

  let nextPanX = viewport.panX - overflowDxPx / Math.max(1, stageWidth * effZoom);
  let nextPanY = viewport.panY - overflowDyPx / Math.max(1, stageHeight * effZoom);

  // Follow the cursor tip smoothly when zoomed (> 1.005x) or overflowing (cover mode) on the
  // active overflow axis, while preserving any blank-margin pan on orthogonal stationary axes.
  const clampedBody = clampExpandedMousePos(bodyLeftPx, bodyTopPx, bounds);
  const tipX = clampedBody.leftPx + CURSOR_TIP_OFFSET_X_PX;
  const tipY = clampedBody.topPx + CURSOR_TIP_OFFSET_Y_PX;
  const sx = (tipX - stageLeft) / Math.max(1, stageWidth);
  const sy = (tipY - stageTop) / Math.max(1, stageHeight);

  if (Math.abs(overflowDxPx) >= 1e-6) {
    const nxUnclamped = 0.5 + (sx - 0.5) / effZoom - nextPanX;
    if (nxUnclamped > 1) {
      nextPanX += nxUnclamped - 1;
    } else if (nxUnclamped < 0) {
      nextPanX -= 0 - nxUnclamped;
    }
    nextPanX = Math.min(maxPanX, Math.max(minPanX, nextPanX));
  }

  if (Math.abs(overflowDyPx) >= 1e-6) {
    const nyUnclamped = 0.5 + (sy - 0.5) / effZoom - nextPanY;
    if (nyUnclamped > 1) {
      nextPanY += nyUnclamped - 1;
    } else if (nyUnclamped < 0) {
      nextPanY -= 0 - nyUnclamped;
    }
    nextPanY = Math.min(maxPanY, Math.max(minPanY, nextPanY));
  }

  return {
    zoom: effZoom,
    panX: normalizeZero(nextPanX),
    panY: normalizeZero(nextPanY),
  };
}

/**
 * Resets temporary 1.0x edge over-pan back to `{ zoom: 1, panX: 0, panY: 0 }` upon collapsing
 * the virtual mouse to Silent State, while preserving overflow pan bounds (e.g. Cover mode)
 * and user pinch-zoom (`zoom > 1.005`).
 */
export function resetZoom1EdgePan(
  vp: ViewportTransform,
  stageWidth = 0,
  stageHeight = 0,
  wrapWidth = 0,
  wrapHeight = 0
): ViewportTransform {
  if (vp.zoom <= 1.005) {
    const overflowX =
      stageWidth > 0 && wrapWidth > 0 && stageWidth > wrapWidth + 2
        ? Math.max(0, (stageWidth - wrapWidth) / (2 * stageWidth))
        : 0;
    const overflowY =
      stageHeight > 0 && wrapHeight > 0 && stageHeight > wrapHeight + 2
        ? Math.max(0, (stageHeight - wrapHeight) / (2 * stageHeight))
        : 0;
    if (overflowX === 0 && overflowY === 0) {
      return { zoom: 1, panX: 0, panY: 0 };
    }
    return {
      zoom: 1,
      panX: normalizeZero(Math.min(overflowX, Math.max(-overflowX, vp.panX))),
      panY: normalizeZero(Math.min(overflowY, Math.max(-overflowY, vp.panY))),
    };
  }
  return vp;
}

/** The thumb controls speed, not distance. Return near center before changing axes. */
export function computeWheelCrossVector(
  rawOffsetXPx: number, rawOffsetYPx: number, cssRotated90: boolean | 0 | 90 | 180 | -90,
  previous?: WheelCrossVector
): WheelCrossVector {
  const { dx, dy } = computeToggleMoveDelta(rawOffsetXPx, rawOffsetYPx, cssRotated90);
  const zero = { puckX: 0, puckY: 0, wheelDx: 0, wheelDy: 0, activeDir: null };
  if (!Number.isFinite(dx) || !Number.isFinite(dy)) return zero;
  if (Math.hypot(dx, dy) <= CROSS_DEADZONE_PX) return { ...zero, puckX: dx, puckY: dy };
  if (Math.abs(dx) === Math.abs(dy)) return previous ?? zero;
  let horizontal = Math.abs(dx) > Math.abs(dy);
  if (previous?.activeDir) {
    const wasHorizontal = previous.puckX !== 0;
    if (horizontal !== wasHorizontal && Math.abs(wasHorizontal ? dx : dy) > 8) {
      horizontal = wasHorizontal;
    }
  }
  const offset = horizontal ? dx : dy;
  const value = Math.max(-CROSS_PUCK_MAX_RADIUS_PX, Math.min(CROSS_PUCK_MAX_RADIUS_PX, offset));
  const units = Math.trunc(-120 * value / CROSS_PUCK_MAX_RADIUS_PX);
  return horizontal
    ? { ...zero, puckX: value, wheelDx: units, activeDir: value < 0 ? "left" : "right" }
    : { ...zero, puckY: value, wheelDy: units, activeDir: value < 0 ? "up" : "down" };
}

/** Computes the cross-pad position relative to the logical mouse origin, anchored on the visible panel. */
export function computeWheelCrossPadOffset(
  mouseLeftPx: number,
  mouseTopPx: number,
  bounds: VirtualMouseContainerBounds
): { left: number; top: number } {
  const panel = clampMousePanelPos(mouseLeftPx, mouseTopPx, bounds);
  const idealLeft = panel.leftPx + (MOUSE_BODY_WIDTH_PX - CROSS_PAD_SIZE_PX) / 2;
  const idealTop = panel.topPx + (MOUSE_BODY_HEIGHT_PX - CROSS_PAD_SIZE_PX) / 2;

  const minLeft = Math.max(4, Math.max(0, bounds.safeLeft || 0) + 4);
  const maxLeft = Math.max(
    minLeft,
    bounds.wrapWidth - Math.max(0, bounds.safeRight || 0) - Math.max(0, bounds.rightRailWidth || 0) - CROSS_PAD_SIZE_PX - 4
  );
  const minTop = Math.max(4, Math.max(0, bounds.safeTop || 0) + 4);
  const maxTop = Math.max(
    minTop,
    bounds.wrapHeight - Math.max(0, bounds.safeBottom || 0) - Math.max(0, bounds.bottomBarHeight || 0) - CROSS_PAD_SIZE_PX - 4
  );

  const clampedLeft = Math.min(maxLeft, Math.max(minLeft, idealLeft));
  const clampedTop = Math.min(maxTop, Math.max(minTop, idealTop));
  return {
    left: normalizeZero(clampedLeft - mouseLeftPx),
    top: normalizeZero(clampedTop - mouseTopPx),
  };
}

/** Refresh-rate-independent integer wheel delta accumulator for cross-wheel scrolling. */
export function computeWheelCrossFrameStep(
  vec: WheelCrossVector,
  dtMs: number,
  carryX: number,
  carryY: number
): { emitDx: number; emitDy: number; nextCarryX: number; nextCarryY: number } {
  if (!vec.activeDir || !Number.isFinite(dtMs)) {
    return { emitDx: 0, emitDy: 0, nextCarryX: 0, nextCarryY: 0 };
  }
  const clampedDt = Math.min(48, Math.max(4, dtMs));
  const scale = clampedDt / WHEEL_CROSS_TICK_MS;
  const rawX = (Number.isFinite(carryX) ? carryX : 0) + vec.wheelDx * scale;
  const rawY = (Number.isFinite(carryY) ? carryY : 0) + vec.wheelDy * scale;
  const emitDx = normalizeZero(Math.trunc(rawX));
  const emitDy = normalizeZero(Math.trunc(rawY));
  return {
    emitDx,
    emitDy,
    nextCarryX: normalizeZero(rawX - emitDx),
    nextCarryY: normalizeZero(rawY - emitDy),
  };
}

/** Resolves a client pointer coordinate into the rotated local frame centered on the cross pad. */
export function resolveWheelCrossLocalPoint(
  clientX: number,
  clientY: number,
  padRect: VirtualMouseRect,
  cssRotated90: boolean | 0 | 90 | 180 | -90
): { localX: number; localY: number } {
  const centerX = padRect.left + padRect.width / 2;
  const centerY = padRect.top + padRect.height / 2;
  const { dx, dy } = computeToggleMoveDelta(clientX - centerX, clientY - centerY, cssRotated90);
  return { localX: dx, localY: dy };
}
