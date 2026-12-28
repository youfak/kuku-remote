import type { ConnectedHostView, MeshNodeSummary, RemoteTargetSummary } from "../types/remote";
import type { DesktopTouchMode } from "./kukuDesktopInput";

export interface WirelessDesktopHostOption {
  id: string;
  name: string;
  osPlatform: string;
  online: boolean;
  connectedHost?: ConnectedHostView;
  cloudNode?: MeshNodeSummary;
  virtualDisplayReady: boolean | null;
  supportsHideHostCursor: boolean;
}

export interface WirelessSecondDisplayLaunchParams {
  option: WirelessDesktopHostOption;
  width: number;
  height: number;
  refreshRate: number;
  hiDpi: boolean;
  touchMode: DesktopTouchMode;
  hidePhysicalCursor: boolean;
}

const DESKTOP_NODE_KINDS = new Set([
  "windows_desktop",
  "mac_os_desktop",
  "linux_desktop",
]);

function isExcludedNonDesktopKind(kind?: string | null): boolean {
  return (
    kind === "android_device" ||
    kind === "kuku_vm_instance" ||
    kind === "linux_server" ||
    kind === "harmony_os_mobile" ||
    kind === "harmony_os_desktop"
  );
}

function isDesktopOsName(osPlatform: string): boolean {
  const p = osPlatform.toLowerCase();
  if (
    p.includes("android") ||
    p.includes("ios") ||
    p.includes("iphone") ||
    p.includes("ipad") ||
    p.includes("harmony") ||
    p.includes("ohos")
  ) {
    return false;
  }
  return p.includes("win") || p.includes("mac") || p.includes("darwin") || p.includes("linux");
}

export function isDesktopTargetSecondDisplayEligible(
  target: RemoteTargetSummary | null | undefined
): boolean {
  if (!target) return false;
  const kind = target.capabilities.node_kind;
  if (isExcludedNonDesktopKind(kind)) return false;
  if (target.capabilities.android?.supports_vm_lifecycle) return false;
  const isDesktopKind = DESKTOP_NODE_KINDS.has(kind) || Boolean(target.capabilities.desktop);
  if (!isDesktopKind) return false;
  return target.capabilities.desktop?.supports_virtual_display !== false;
}

export function isConnectedHostSecondDisplayEligible(host: ConnectedHostView): boolean {
  if (!isDesktopOsName(host.host_platform)) return false;
  if (
    host.targets.some(
      (tg) =>
        tg.capabilities.node_kind === "kuku_vm_instance" ||
        tg.capabilities.android?.supports_vm_lifecycle
    )
  ) {
    return false;
  }
  if (host.targets.length === 0) {
    return true;
  }
  return host.targets.some((tg) => isDesktopTargetSecondDisplayEligible(tg));
}

export function isMeshNodeSecondDisplayEligible(node: MeshNodeSummary): boolean {
  if (isExcludedNonDesktopKind(node.node_kind)) return false;
  if (!isDesktopOsName(node.os_platform)) return false;
  if (
    node.targets.some(
      (tg) =>
        tg.capabilities.node_kind === "kuku_vm_instance" ||
        tg.capabilities.android?.supports_vm_lifecycle
    )
  ) {
    return false;
  }
  if (node.targets.length > 0) {
    return node.targets.some((tg) => isDesktopTargetSecondDisplayEligible(tg));
  }
  return DESKTOP_NODE_KINDS.has(node.node_kind);
}

export function buildEligibleSecondDisplayHosts(
  hosts: ConnectedHostView[],
  cloudNodes: MeshNodeSummary[],
  selfDeviceId?: string | null
): WirelessDesktopHostOption[] {
  const out: WirelessDesktopHostOption[] = [];
  const seen = new Set<string>();

  for (const h of hosts) {
    if (!h.connected) continue;
    if (selfDeviceId && h.host_id === selfDeviceId) continue;
    if (!isConnectedHostSecondDisplayEligible(h)) continue;
    seen.add(h.host_id);
    const primary = h.targets.find((tg) => isDesktopTargetSecondDisplayEligible(tg)) ?? h.targets[0];
    const readyRaw = primary?.capabilities.desktop?.virtual_display_ready;
    out.push({
      id: h.host_id,
      name: h.host_name,
      osPlatform: h.host_platform,
      online: true,
      connectedHost: h,
      virtualDisplayReady: readyRaw === undefined ? null : readyRaw,
      supportsHideHostCursor: primary?.capabilities.desktop?.supports_hide_host_cursor !== false,
    });
  }

  for (const n of cloudNodes) {
    if (seen.has(n.device_id)) continue;
    if (selfDeviceId && n.device_id === selfDeviceId) continue;
    if (!n.online || n.krp_port <= 0) continue;
    if (!isMeshNodeSecondDisplayEligible(n)) continue;
    seen.add(n.device_id);
    const primary = n.targets.find((tg) => isDesktopTargetSecondDisplayEligible(tg)) ?? n.targets[0];
    const readyRaw = primary?.capabilities.desktop?.virtual_display_ready;
    out.push({
      id: n.device_id,
      name: n.display_name,
      osPlatform: n.os_platform,
      online: n.online,
      cloudNode: n,
      virtualDisplayReady: readyRaw === undefined ? null : readyRaw,
      supportsHideHostCursor: primary?.capabilities.desktop?.supports_hide_host_cursor !== false,
    });
  }

  return out;
}

export function shouldAutoEnableHiDpi(isMacHost = false): boolean {
  if (isMacHost) return true;
  if (typeof window === "undefined") return true;
  return (window.devicePixelRatio || 1) >= 1.25;
}

export const STANDARD_SECOND_DISPLAY_PRESETS: ReadonlyArray<readonly [number, number]> = [
  [1280, 720],
  [1600, 900],
  [1920, 1080],
  [1920, 1200],
  [2560, 1440],
  [2560, 1600],
  [3840, 2160],
];

export function snapDesktopSecondDisplayResolution(
  width: number,
  height: number,
  tolerance = 0.08,
  heightTolerance = 0.11
): { width: number; height: number } {
  let best: readonly [number, number] | null = null;
  let bestErr = Number.POSITIVE_INFINITY;
  for (const preset of STANDARD_SECOND_DISPLAY_PRESETS) {
    const dw = Math.abs(width - preset[0]) / preset[0];
    const dh = Math.abs(height - preset[1]) / preset[1];
    const allowedHeightTol = dw <= 0.05 ? Math.max(tolerance, heightTolerance) : tolerance;
    if (dw <= tolerance && dh <= allowedHeightTol) {
      const err = dw + dh;
      if (err < bestErr) {
        bestErr = err;
        best = preset;
      }
    }
  }
  return best ? { width: best[0], height: best[1] } : { width, height };
}

export function computeMatchedSecondDisplayResolution(isMacHost = false): {
  width: number;
  height: number;
  hiDpi: boolean;
} {
  if (typeof window === "undefined" || !window.screen) {
    return { width: 1920, height: 1080, hiDpi: shouldAutoEnableHiDpi(isMacHost) };
  }
  const dpr = Math.min(4, Math.max(1, window.devicePixelRatio || 1));
  const winW = window.innerWidth || window.screen.width || 1280;
  const winH = window.innerHeight || window.screen.height || 720;
  if (Math.min(winW, winH) >= 540) {
    let w = winW * dpr;
    let h = winH * dpr;
    if (w > 3840 || h > 3840) {
      const scale = Math.min(3840 / w, 3840 / h);
      w *= scale;
      h *= scale;
    }
    const evenW = Math.max(800, Math.min(3840, Math.round(w / 2) * 2));
    const evenH = Math.max(600, Math.min(3840, Math.round(h / 2) * 2));
    const snapped = snapDesktopSecondDisplayResolution(evenW, evenH);
    return { width: snapped.width, height: snapped.height, hiDpi: shouldAutoEnableHiDpi(isMacHost) };
  }
  const rawW = Math.max(window.screen.width || 1280, window.screen.height || 720) * dpr;
  const rawH = Math.min(window.screen.width || 1280, window.screen.height || 720) * dpr;
  let w = rawW;
  let h = rawH;
  if (w > 3840 || h > 2400) {
    const scale = Math.min(3840 / w, 2400 / h);
    w *= scale;
    h *= scale;
  }
  const evenW = Math.max(1280, Math.min(3840, Math.round(w / 2) * 2));
  const evenH = Math.max(720, Math.min(2400, Math.round(h / 2) * 2));
  return { width: evenW, height: evenH, hiDpi: shouldAutoEnableHiDpi(isMacHost) };
}
