export const SMART_AUTO_LOCK_DEBOUNCE_MS = 250;
export const SMART_AUTO_LOCK_ESCAPE_COOLDOWN_MS = 8000;
export const SMART_AUTO_LOCK_HINT_CLEAR_MS = 1500;

export interface SmartAutoLockCheckInput {
  isMobile: boolean;
  desktopCursorMode: string;
  isDesktopTarget: boolean;
  viewOnly: boolean;
  hasFocus: boolean;
  pointerInsideCanvas: boolean;
  hasOpenOverlay: boolean;
  paused: boolean;
  nowMs: number;
  cooldownUntilMs: number;
}

export function canAutoLockSmartCursor(input: SmartAutoLockCheckInput): boolean {
  return (
    !input.isMobile &&
    input.desktopCursorMode === "smart" &&
    input.isDesktopTarget &&
    !input.viewOnly &&
    input.hasFocus &&
    input.pointerInsideCanvas &&
    !input.hasOpenOverlay &&
    !input.paused &&
    input.nowMs >= input.cooldownUntilMs
  );
}
