export const WORKSPACE_RAIL_COLLAPSED_KEY = "kuku-remote.workspace-rail-collapsed";
export const WORKSPACE_COLLAPSED_RAIL_WIDTH_PX = 64;
export const WORKSPACE_COLLAPSED_QUICK_DEVICE_LIMIT = 4;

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

/**
 * Computes visibility and accessibility lock state for the desktop Vega navigation rail.
 * Collapsed mode keeps a 64px interactive icon rail (never `0px` or `inert`);
 * only true screen-wall fullscreen hides and locks the rail to `0px`.
 */
export function resolveWorkspaceRailVisibility(opts: {
  railCollapsed: boolean;
  wallFullscreen: boolean;
}): {
  isIconRailMode: boolean;
  isRailHiddenFromAssistiveTech: boolean;
  railColumnWidthPx: number | null;
} {
  if (opts.wallFullscreen) {
    return {
      isIconRailMode: false,
      isRailHiddenFromAssistiveTech: true,
      railColumnWidthPx: 0,
    };
  }
  if (opts.railCollapsed) {
    return {
      isIconRailMode: true,
      isRailHiddenFromAssistiveTech: false,
      railColumnWidthPx: WORKSPACE_COLLAPSED_RAIL_WIDTH_PX,
    };
  }
  return {
    isIconRailMode: false,
    isRailHiddenFromAssistiveTech: false,
    railColumnWidthPx: null,
  };
}

/**
 * Selects the top prioritized devices for the 64px collapsed icon rail quick-switch stack
 * and reports how many additional devices remain available via the zero-reflow search flyout.
 */
export function selectCollapsedRailQuickDevices<T>(
  prioritizedDevices: readonly T[],
  maxCount: number = WORKSPACE_COLLAPSED_QUICK_DEVICE_LIMIT
): {
  pinned: T[];
  overflowCount: number;
  totalCount: number;
} {
  const safeLimit = Math.max(0, Math.floor(maxCount));
  const pinned = prioritizedDevices.slice(0, safeLimit);
  return {
    pinned,
    overflowCount: Math.max(0, prioritizedDevices.length - pinned.length),
    totalCount: prioritizedDevices.length,
  };
}

/**
 * Picks the active VM target for a single-slot `KuKuVM` host entry:
 * honors an explicit user-selected `preferredTargetId`, then prefers the first
 * running/online VM instance, and finally falls back to `targets[0]`.
 */
export function pickPreferredVmTarget<T extends { id: string; status?: string | null }>(
  targets: readonly T[],
  preferredTargetId?: string | null
): T | null {
  if (targets.length === 0) return null;
  if (preferredTargetId) {
    const exact = targets.find((tg) => tg.id === preferredTargetId);
    if (exact) return exact;
  }
  return (
    targets.find((tg) => tg.status === "running" || tg.status === "online") ??
    targets[0] ??
    null
  );
}

/**
 * Computes dashboard device counts where each `KuKuVM` host occupies strictly ONE
 * device slot (`visibleVmHostCount` / `onlineVmHostCount`), regardless of how many
 * virtual machines (`0..N`) are mounted inside that `KuKuVM` host.
 */
export function summarizeDashboardDeviceCounts(input: {
  vmHostsOnlineFlags: readonly boolean[];
  desktopHostsOnlineFlags: readonly boolean[];
  phoneHostsOnlineFlags: readonly boolean[];
  unconnectedDiscoveredCount: number;
  unconnectedBookmarksCount: number;
  onlineBookmarkCount: number;
  emulatorSupportEnabled: boolean;
}): {
  totalDevices: number;
  onlineDevices: number;
  visibleVmHostCount: number;
  onlineVmHostCount: number;
} {
  const visibleVmHosts = input.emulatorSupportEnabled ? input.vmHostsOnlineFlags : [];
  const visibleVmHostCount = visibleVmHosts.length;
  const onlineVmHostCount = visibleVmHosts.filter(Boolean).length;
  const totalDevices =
    visibleVmHostCount +
    input.desktopHostsOnlineFlags.length +
    input.phoneHostsOnlineFlags.length +
    input.unconnectedDiscoveredCount +
    input.unconnectedBookmarksCount;
  const onlineDevices =
    onlineVmHostCount +
    input.desktopHostsOnlineFlags.filter(Boolean).length +
    input.phoneHostsOnlineFlags.filter(Boolean).length +
    input.unconnectedDiscoveredCount +
    input.onlineBookmarkCount;
  return {
    totalDevices,
    onlineDevices,
    visibleVmHostCount,
    onlineVmHostCount,
  };
}

export function isAppleShortcutPlatform(platformHint?: string): boolean {
  const hint =
    platformHint ??
    (typeof navigator !== "undefined"
      ? `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`
      : "");
  return /Mac|iPhone|iPad|iPod/i.test(hint);
}

export function formatWorkspaceRailShortcutLabel(
  isMac: boolean = isAppleShortcutPlatform()
): string {
  return isMac ? "⌘B" : "Ctrl+B";
}

export function formatWorkspaceRailAriaKeyShortcuts(
  isMac: boolean = isAppleShortcutPlatform()
): string {
  return isMac ? "Meta+B" : "Control+B";
}

export function isEditableKeyboardTarget(target: EventTarget | null): boolean {
  if (!target || typeof target !== "object") return false;
  const el = target as {
    tagName?: unknown;
    isContentEditable?: unknown;
    getAttribute?: (name: string) => string | null;
    closest?: (selector: string) => unknown;
  };
  const tag = typeof el.tagName === "string" ? el.tagName.toUpperCase() : "";
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
    return true;
  }
  if (el.isContentEditable === true) {
    return true;
  }
  if (typeof el.getAttribute === "function") {
    const ce = el.getAttribute("contenteditable");
    if (ce === "" || ce === "true" || ce === "plaintext-only") {
      return true;
    }
    const role = el.getAttribute("role");
    if (role === "textbox" || role === "searchbox" || role === "combobox") {
      return true;
    }
  }
  if (typeof el.closest === "function") {
    return Boolean(
      el.closest(
        'input, textarea, select, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"], [role="textbox"], [role="searchbox"], [role="combobox"], .xterm'
      )
    );
  }
  return false;
}

export function shouldToggleWorkspaceRailOnKeydown(opts: {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  repeat?: boolean;
  defaultPrevented?: boolean;
  isComposing?: boolean;
  isMac: boolean;
  wallFullscreen: boolean;
  hasOpenDialog: boolean;
  isEditableTarget: boolean;
}): boolean {
  if (opts.defaultPrevented || opts.isComposing || opts.repeat) return false;
  if (opts.wallFullscreen || opts.hasOpenDialog || opts.isEditableTarget) return false;
  if (opts.altKey || opts.shiftKey) return false;
  if (typeof opts.key !== "string" || opts.key.toLowerCase() !== "b") return false;
  return opts.isMac
    ? opts.metaKey && !opts.ctrlKey
    : opts.ctrlKey && !opts.metaKey;
}
