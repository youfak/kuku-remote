/**
 * Pure layout persistence, zero-jump initial anchor resolution, and viewport-safe clamping for
 * mobile trackpad-mode floating mouse buttons (`left`, `right`) and the paired `[middle + wheel]`
 * composite group (`docs/kuku-remote/ui-spec.md` §3.2).
 */

export interface MouseBtnCoord {
  xPct: number;
  yPct: number;
}

export interface SavedMouseBtnOrientLayout {
  left: MouseBtnCoord;
  right: MouseBtnCoord;
  /**
   * Optional persisted center percentage for the composite `[middle button + vertical scroll wheel]`
   * group. When `undefined`, the group renders at its responsive CSS `right`/`bottom` default anchor
   * until the user long-presses and drags the middle mouse button.
   */
  wheelGroup?: MouseBtnCoord;
}

export interface SavedMouseBtnLayout {
  portrait: SavedMouseBtnOrientLayout;
  landscape: SavedMouseBtnOrientLayout;
}

export const DEFAULT_MOUSE_BTN_LAYOUT: SavedMouseBtnLayout = {
  portrait: {
    left: { xPct: 38, yPct: 79 },
    right: { xPct: 62, yPct: 79 },
  },
  landscape: {
    left: { xPct: 64, yPct: 76 },
    right: { xPct: 74, yPct: 76 },
  },
};

function clampCoord(
  pt: Partial<MouseBtnCoord> | undefined,
  fallback: MouseBtnCoord,
  minX: number,
  maxX: number,
  minY: number,
  maxY: number
): MouseBtnCoord {
  const x =
    typeof pt?.xPct === "number" && Number.isFinite(pt.xPct)
      ? Math.min(maxX, Math.max(minX, pt.xPct))
      : fallback.xPct;
  const y =
    typeof pt?.yPct === "number" && Number.isFinite(pt.yPct)
      ? Math.min(maxY, Math.max(minY, pt.yPct))
      : fallback.yPct;
  return { xPct: x, yPct: y };
}

function clampOptionalCoord(
  pt: Partial<MouseBtnCoord> | undefined,
  minX: number,
  maxX: number,
  minY: number,
  maxY: number
): MouseBtnCoord | undefined {
  if (
    typeof pt?.xPct !== "number" ||
    !Number.isFinite(pt.xPct) ||
    typeof pt?.yPct !== "number" ||
    !Number.isFinite(pt.yPct)
  ) {
    return undefined;
  }
  return {
    xPct: Math.min(maxX, Math.max(minX, pt.xPct)),
    yPct: Math.min(maxY, Math.max(minY, pt.yPct)),
  };
}

/**
 * Parses persisted `localStorage` JSON for mobile floating mouse buttons while preserving
 * backward compatibility with layouts saved before `wheelGroup` was added.
 */
export function parseSavedMouseBtnLayout(raw: string | null | undefined): SavedMouseBtnLayout {
  if (!raw) return DEFAULT_MOUSE_BTN_LAYOUT;
  try {
    const p = JSON.parse(raw) as Partial<SavedMouseBtnLayout>;
    return {
      portrait: {
        left: clampCoord(p.portrait?.left, DEFAULT_MOUSE_BTN_LAYOUT.portrait.left, 2, 98, 3, 97),
        right: clampCoord(p.portrait?.right, DEFAULT_MOUSE_BTN_LAYOUT.portrait.right, 2, 98, 3, 97),
        wheelGroup: clampOptionalCoord(p.portrait?.wheelGroup, 4, 96, 5, 95),
      },
      landscape: {
        left: clampCoord(p.landscape?.left, DEFAULT_MOUSE_BTN_LAYOUT.landscape.left, 2, 98, 3, 97),
        right: clampCoord(p.landscape?.right, DEFAULT_MOUSE_BTN_LAYOUT.landscape.right, 2, 98, 3, 97),
        wheelGroup: clampOptionalCoord(p.landscape?.wheelGroup, 4, 96, 5, 95),
      },
    };
  } catch {
    return DEFAULT_MOUSE_BTN_LAYOUT;
  }
}

/**
 * Resolves the starting center percentage `(xPct, yPct)` of the `[middle button + vertical wheel]`
 * group in unrotated `floatingLayer` local space so transitioning from default CSS `right`/`bottom`
 * positioning to percentage dragging has zero visual jump.
 */
export function resolveInitialWheelGroupCoord(
  savedWheelGroup: MouseBtnCoord | undefined,
  measured: {
    layerWidth: number;
    layerHeight: number;
    groupOffsetLeft: number;
    groupOffsetTop: number;
    groupWidth: number;
    groupHeight: number;
  } | null,
  isLandscapeStage: boolean
): MouseBtnCoord {
  if (savedWheelGroup) {
    return savedWheelGroup;
  }
  if (measured && measured.layerWidth > 0 && measured.layerHeight > 0) {
    const cx = measured.groupOffsetLeft + measured.groupWidth / 2;
    const cy = measured.groupOffsetTop + measured.groupHeight / 2;
    return {
      xPct: (cx / measured.layerWidth) * 100,
      yPct: (cy / measured.layerHeight) * 100,
    };
  }
  return isLandscapeStage ? { xPct: 82, yPct: 80 } : { xPct: 83, yPct: 76 };
}

/**
 * Projects raw pointer screen delta `(rawDx, rawDy)` into the stage's local unrotated axis system
 * (`cssRotDeg` = `0 | 90 | -90`) and clamps the target percentage so neither single circular buttons
 * nor the wider `[middle + vertical wheel]` assembly can clip outside the stage viewport.
 */
export function computeDraggedFloatingCoord(params: {
  which: "left" | "right" | "middle";
  startCoord: MouseBtnCoord;
  rawDx: number;
  rawDy: number;
  cssRotDeg: 0 | 90 | -90;
  spanW: number;
  spanH: number;
  isLandscapeStage: boolean;
  groupWidthPx?: number;
  groupHeightPx?: number;
}): MouseBtnCoord {
  const {
    which,
    startCoord,
    rawDx,
    rawDy,
    cssRotDeg,
    isLandscapeStage,
    groupWidthPx,
    groupHeightPx,
  } = params;
  const safeW = Math.max(1, params.spanW);
  const safeH = Math.max(1, params.spanH);
  const effDx = cssRotDeg === 90 ? rawDy : cssRotDeg === -90 ? -rawDy : rawDx;
  const effDy = cssRotDeg === 90 ? -rawDx : cssRotDeg === -90 ? rawDx : rawDy;

  const circleHalf = 24;
  const edgeMargin = 4;
  let minXPct = Math.min(20, Math.max(2, ((circleHalf + edgeMargin) / safeW) * 100));
  let maxXPct = Math.max(80, Math.min(98, 100 - ((circleHalf + edgeMargin) / safeW) * 100));
  let minYPct = Math.min(20, Math.max(3, ((circleHalf + edgeMargin) / safeH) * 100));
  let maxYPct = Math.max(80, Math.min(97, 100 - ((circleHalf + edgeMargin) / safeH) * 100));

  if (which === "middle") {
    const halfW = (groupWidthPx && groupWidthPx > 0 ? groupWidthPx : 106) / 2;
    const halfH =
      (groupHeightPx && groupHeightPx > 0 ? groupHeightPx : isLandscapeStage ? 92 : 112) / 2;
    minXPct = Math.min(45, Math.max(4, ((halfW + edgeMargin) / safeW) * 100));
    maxXPct = Math.max(55, Math.min(96, 100 - ((halfW + edgeMargin) / safeW) * 100));
    minYPct = Math.min(45, Math.max(5, ((halfH + edgeMargin) / safeH) * 100));
    maxYPct = Math.max(55, Math.min(95, 100 - ((halfH + edgeMargin) / safeH) * 100));
  }

  const nextXPct = Math.min(maxXPct, Math.max(minXPct, startCoord.xPct + (effDx / safeW) * 100));
  const nextYPct = Math.min(maxYPct, Math.max(minYPct, startCoord.yPct + (effDy / safeH) * 100));
  return {
    xPct: Math.round(nextXPct * 10) / 10,
    yPct: Math.round(nextYPct * 10) / 10,
  };
}
