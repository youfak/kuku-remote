export interface MobileDisplayModeOption {
  width: number;
  height: number;
  is_native?: boolean;
  has_hi_dpi?: boolean;
  has_lo_dpi?: boolean;
}

export const DEFAULT_DESKTOP_FALLBACK_MODES: readonly MobileDisplayModeOption[] = [
  { width: 1280, height: 720, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 1280, height: 800, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 1366, height: 768, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 1440, height: 900, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 1600, height: 900, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 1680, height: 1050, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 1920, height: 1080, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 1920, height: 1200, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 2048, height: 1152, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 2160, height: 1440, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 2560, height: 1080, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 2560, height: 1440, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 2560, height: 1600, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 2880, height: 1800, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 3440, height: 1440, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
  { width: 3840, height: 2160, is_native: false, has_hi_dpi: false, has_lo_dpi: true },
];

export function clampDisplayDimsByEdge(
  rawW: number,
  rawH: number,
  maxLong = 3840,
  maxShort = 2160,
  minW = 800,
  minH = 600
): [number, number] {
  const safeW = Math.max(1, Math.round(rawW));
  const safeH = Math.max(1, Math.round(rawH));
  const isPortrait = safeH > safeW;
  let long = Math.max(safeW, safeH);
  let short = Math.min(safeW, safeH);
  const minLong = Math.max(minW, minH);
  const minShort = Math.min(minW, minH);
  const capLong = Math.max(minLong, maxLong);
  const capShort = Math.max(minShort, maxShort);

  const scaleDown = Math.min(1, capLong / long, capShort / short);
  long = Math.round(long * scaleDown) & ~1;
  short = Math.round(short * scaleDown) & ~1;

  if (long < minLong || short < minShort) {
    const scaleUp = Math.max(
      minLong / Math.max(1, long),
      minShort / Math.max(1, short)
    );
    const maxScaleUp = Math.min(
      capLong / Math.max(1, long),
      capShort / Math.max(1, short)
    );
    const effUp = Math.min(scaleUp, maxScaleUp);
    long = Math.min(capLong, Math.max(minLong, Math.round(long * effUp) & ~1));
    short = Math.min(capShort, Math.max(minShort, Math.round(short * effUp) & ~1));
  }

  long = Math.max(2, long & ~1);
  short = Math.max(2, short & ~1);
  return isPortrait ? [short, long] : [long, short];
}

export function shouldAutoResizeForOrientation(
  currentRes: [number, number],
  targetRes: [number, number]
): boolean {
  const [curW, curH] = currentRes;
  const [tgtW, tgtH] = targetRes;
  if (curW <= 0 || curH <= 0 || tgtW <= 0 || tgtH <= 0) {
    return false;
  }
  const curLandscape = curW >= curH;
  const tgtLandscape = tgtW >= tgtH;
  if (curLandscape !== tgtLandscape) {
    return true;
  }
  const relW = Math.abs(curW - tgtW) / Math.max(1, tgtW);
  const relH = Math.abs(curH - tgtH) / Math.max(1, tgtH);
  return relW > 0.02 || relH > 0.02;
}

export function mergeMobileResolutionModes(
  modes: readonly MobileDisplayModeOption[] | null | undefined,
  orig: [number, number],
  cur: [number, number]
): MobileDisplayModeOption[] {
  const byKey = new Map<string, MobileDisplayModeOption>();
  const add = (mode: MobileDisplayModeOption) => {
    const w = Math.round(mode.width);
    const h = Math.round(mode.height);
    if (w <= 0 || h <= 0) return;
    const key = `${w}x${h}`;
    if (!byKey.has(key)) {
      byKey.set(key, { ...mode, width: w, height: h });
    }
  };

  const incoming = modes ?? [];
  for (const m of incoming) {
    add(m);
  }
  if (orig[0] > 0 && orig[1] > 0) {
    const origKey = `${Math.round(orig[0])}x${Math.round(orig[1])}`;
    const existing = byKey.get(origKey);
    if (existing) {
      byKey.set(origKey, { ...existing, is_native: true });
    } else {
      add({ width: orig[0], height: orig[1], is_native: true });
    }
  }
  if (cur[0] > 0 && cur[1] > 0) {
    add({ width: cur[0], height: cur[1], is_native: false });
  }
  if (incoming.length <= 1) {
    for (const preset of DEFAULT_DESKTOP_FALLBACK_MODES) {
      add(preset);
    }
  }
  if (cur[0] > 0 && cur[1] > 0 && cur[0] < cur[1]) {
    const swappedKey = `${Math.round(cur[1])}x${Math.round(cur[0])}`;
    if (!byKey.has(swappedKey)) {
      byKey.set(swappedKey, {
        width: Math.round(cur[1]),
        height: Math.round(cur[0]),
        is_native: false,
        has_hi_dpi: false,
        has_lo_dpi: true,
      });
    }
  }

  return [...byKey.values()].sort((a, b) => {
    const areaDiff = b.width * b.height - a.width * a.height;
    if (areaDiff !== 0) return areaDiff;
    return b.width - a.width;
  });
}
