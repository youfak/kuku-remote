export const WORKSPACE_RAIL_COLLAPSED_KEY = "kuku-remote.workspace-rail-collapsed";

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function defaultStorage(): StorageLike | null {
  try {
    return typeof window !== "undefined" ? window.localStorage : null;
  } catch {
    return null;
  }
}

export function loadWorkspaceRailCollapsed(storage: StorageLike | null = defaultStorage()): boolean {
  if (!storage) return false;
  try {
    const raw = storage.getItem(WORKSPACE_RAIL_COLLAPSED_KEY);
    return raw === "1" || raw === "true";
  } catch {
    return false;
  }
}

export function saveWorkspaceRailCollapsed(
  collapsed: boolean,
  storage: StorageLike | null = defaultStorage()
): void {
  if (!storage) return;
  try {
    storage.setItem(WORKSPACE_RAIL_COLLAPSED_KEY, collapsed ? "1" : "0");
  } catch {
    // ignore storage quota / privacy mode errors
  }
}

export function shouldExitWallFullscreenOnEscape(opts: {
  wallFullscreen: boolean;
  hasOpenDialog: boolean;
  hasOpenPopover: boolean;
}): boolean {
  return opts.wallFullscreen && !opts.hasOpenDialog && !opts.hasOpenPopover;
}
