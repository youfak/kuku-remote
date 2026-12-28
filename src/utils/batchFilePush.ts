import type { ConnectedHostView, MeshNodeSummary, RemoteTargetSummary } from "../types/remote.ts";

export type BatchDestPreset = "default" | "downloads" | "desktop" | "custom";

const DESKTOP_NODE_KINDS = new Set<string>([
  "windows_desktop",
  "mac_os_desktop",
  "linux_desktop",
  "linux_server",
  "harmony_os_desktop",
]);

const MOBILE_NODE_KINDS = new Set<string>([
  "android_device",
  "kuku_vm_instance",
  "harmony_os_mobile",
]);

/**
 * Sanitizes a user-provided custom relative destination subpath across Windows/macOS/Linux/Android:
 * normalizes `\` to `/`, strips leading/trailing slashes, removes empty / `.` / `..` segments,
 * and drops illegal path characters (`:`, `*`, `?`, `"`, `<`, `>`, `|`).
 */
export function sanitizeBatchCustomSubpath(raw: string): string {
  const normalized = raw.replace(/\\/g, "/").trim();
  if (!normalized) return "";
  return normalized
    .split("/")
    .map((seg) => seg.trim().replace(/[:*?"<>|]/g, ""))
    .filter((seg) => Boolean(seg) && seg !== "." && seg !== "..")
    .join("/");
}

/**
 * Resolves the cross-OS destination directory for a target host given a logical preset.
 */
export function resolveBatchDestDir(
  preset: BatchDestPreset,
  customSubpath: string,
  isDesktop: boolean
): string {
  const cleanSub = sanitizeBatchCustomSubpath(customSubpath);
  if (isDesktop) {
    switch (preset) {
      case "downloads":
        return "@downloads";
      case "desktop":
        return "@desktop";
      case "custom":
        return cleanSub ? `@downloads/${cleanSub}` : "@downloads/KukuShare";
      case "default":
      default:
        return "@downloads/KukuShare";
    }
  }
  switch (preset) {
    case "downloads":
    case "desktop":
      return "/sdcard/Download";
    case "custom":
      return cleanSub ? `/sdcard/Download/${cleanSub}` : "/sdcard/Download/KukuShare";
    case "default":
    default:
      return "/sdcard/Download/KukuShare";
  }
}

/**
 * Determines whether a target host/node uses desktop logical roots (`@downloads`, `@desktop`)
 * versus Android/VM storage paths (`/sdcard/Download`).
 */
export function isDesktopBatchTarget(params: {
  hostPlatform?: string | null;
  nodeKind?: string | null;
  targets?: readonly RemoteTargetSummary[] | null;
}): boolean {
  const kind = (params.nodeKind ?? "").trim();
  if (DESKTOP_NODE_KINDS.has(kind)) return true;
  if (MOBILE_NODE_KINDS.has(kind)) return false;

  const targets = params.targets ?? [];
  if (targets.some((tg) => Boolean(tg.capabilities?.desktop))) return true;
  if (
    targets.some(
      (tg) =>
        tg.capabilities?.node_kind === "kuku_vm_instance" ||
        tg.capabilities?.node_kind === "android_device" ||
        Boolean(tg.capabilities?.android)
    )
  ) {
    return false;
  }

  const plat = (params.hostPlatform ?? "").toLowerCase();
  if (
    plat.includes("android") ||
    plat.includes("ios") ||
    plat.includes("iphone") ||
    plat.includes("ipad")
  ) {
    return false;
  }
  if (plat.includes("harmony") || plat.includes("ohos")) {
    return targets.some((tg) => tg.capabilities?.node_kind === "harmony_os_desktop");
  }
  return true;
}

/**
 * Picks the best default file-transfer target ID for a connected host or cloud node.
 */
export function pickDefaultTransferTargetId(
  host: ConnectedHostView | null,
  node: MeshNodeSummary | null
): string {
  const targets = host?.targets?.length ? host.targets : node?.targets ?? [];
  const running = targets.find((tg) => tg.status === "running" || tg.status === "online");
  return running?.id ?? targets[0]?.id ?? "desktop";
}

export function formatBatchBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}
