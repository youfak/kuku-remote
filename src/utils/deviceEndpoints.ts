import type {
  ConnectedHostView,
  DeviceEndpointCandidate,
  DeviceEndpointKind,
  DiscoveredPeer,
  MeshNodeSummary,
  SavedHostBookmark,
} from "../types/remote";
import { isLanEndpointAddr, isOverlayMeshAddr } from "./lanTransport.ts";

const DEFAULT_KRP_PORT = 17582;

function isRelayOrVirtualEndpoint(raw: string): boolean {
  const lower = raw.trim().toLowerCase();
  return (
    !lower ||
    lower === "relay" ||
    lower === "cloud-relay" ||
    lower === "self-hosted-relay" ||
    lower.startsWith("peer:") ||
    lower.startsWith("relay://") ||
    lower.startsWith("ws://") ||
    lower.startsWith("wss://") ||
    lower.startsWith("http://") ||
    lower.startsWith("https://") ||
    lower.includes("/v1/relay") ||
    lower.includes("/v1/self-relay") ||
    lower.includes("kukuvm.com")
  );
}

function splitHostPort(raw: string): { host: string; port: number | null; isIpv6: boolean } | null {
  const stripped = raw
    .trim()
    .replace(/^udp:\/\//i, "")
    .replace(/^tcp:\/\//i, "");
  if (!stripped || stripped.includes("/") || stripped.includes("?")) return null;

  if (stripped.startsWith("[")) {
    const closeIdx = stripped.indexOf("]");
    if (closeIdx <= 1) return null;
    const host = stripped.slice(1, closeIdx);
    const rest = stripped.slice(closeIdx + 1);
    if (!rest) return { host, port: null, isIpv6: true };
    if (!rest.startsWith(":")) return null;
    const port = Number(rest.slice(1));
    if (!Number.isInteger(port) || port <= 0 || port > 65535) return null;
    return { host, port, isIpv6: true };
  }

  const colonCount = (stripped.match(/:/g) ?? []).length;
  if (colonCount === 0) {
    return { host: stripped, port: null, isIpv6: false };
  }
  if (colonCount === 1) {
    const idx = stripped.indexOf(":");
    const host = stripped.slice(0, idx).trim();
    const portStr = stripped.slice(idx + 1).trim();
    const port = Number(portStr);
    if (!host || !Number.isInteger(port) || port <= 0 || port > 65535) return null;
    return { host, port, isIpv6: false };
  }
  // Bare IPv6 address without brackets
  return { host: stripped, port: null, isIpv6: true };
}

function isNonFakeIpIpv6Ula(raw: string): boolean {
  const parsed = splitHostPort(raw);
  if (!parsed || !parsed.isIpv6) return false;
  const host = parsed.host.split("%")[0].trim().toLowerCase();
  return /^f[cd][0-9a-f]{2}:/.test(host) && !host.startsWith("fdfe:dcba:");
}

export function isEphemeralUdpWanEndpoint(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed.toLowerCase().startsWith("udp://")) return false;
  return (
    !isLanEndpointAddr(trimmed) &&
    !isOverlayMeshAddr(trimmed) &&
    !isNonFakeIpIpv6Ula(trimmed)
  );
}

export function normalizeEndpointDialAddr(raw: string, defaultPort = DEFAULT_KRP_PORT): string | null {
  const trimmed = raw.trim();
  if (!trimmed || isRelayOrVirtualEndpoint(trimmed) || isEphemeralUdpWanEndpoint(trimmed)) {
    return null;
  }
  const parsed = splitHostPort(trimmed);
  if (!parsed) return null;
  const effectivePort = parsed.port ?? (defaultPort > 0 ? defaultPort : DEFAULT_KRP_PORT);
  if (parsed.isIpv6) {
    return `[${parsed.host}]:${effectivePort}`;
  }
  return `${parsed.host}:${effectivePort}`;
}

export function formatEndpointDisplayAddr(raw: string, defaultPort = DEFAULT_KRP_PORT): string {
  const parsed = splitHostPort(raw);
  if (!parsed) return raw.trim();
  const effectiveDefault = defaultPort > 0 ? defaultPort : DEFAULT_KRP_PORT;
  if (parsed.port === null || parsed.port === effectiveDefault) {
    return parsed.host;
  }
  return parsed.isIpv6 ? `[${parsed.host}]:${parsed.port}` : `${parsed.host}:${parsed.port}`;
}

function classifyEndpointKind(
  canonicalAddr: string,
  parsed: { host: string; isIpv6: boolean },
  isCustomBookmark: boolean
): DeviceEndpointKind {
  if (isOverlayMeshAddr(canonicalAddr) || isOverlayMeshAddr(parsed.host)) {
    return "overlay";
  }
  if (parsed.isIpv6) {
    return "ipv6";
  }
  if (isLanEndpointAddr(canonicalAddr) || isLanEndpointAddr(parsed.host)) {
    return "lan";
  }
  if (isCustomBookmark && !/^\d{1,3}(\.\d{1,3}){3}$/.test(parsed.host)) {
    return "custom";
  }
  return "wan";
}

const KIND_PRIORITY: Record<DeviceEndpointKind, number> = {
  lan: 1,
  overlay: 2,
  ipv6: 3,
  wan: 4,
  custom: 5,
};

export interface CollectDeviceEndpointsOptions {
  node?: MeshNodeSummary | null;
  connectedHost?: ConnectedHostView | null;
  bookmark?: SavedHostBookmark | null;
  discoveredPeers?: DiscoveredPeer[];
  pinnedAddr?: string | null;
  defaultPort?: number;
}

export function collectDeviceEndpointCandidates(
  opts: CollectDeviceEndpointsOptions
): DeviceEndpointCandidate[] {
  const defaultPort =
    opts.defaultPort && opts.defaultPort > 0
      ? opts.defaultPort
      : opts.node?.krp_port && opts.node.krp_port > 0
      ? opts.node.krp_port
      : DEFAULT_KRP_PORT;

  const activeCanonical =
    opts.connectedHost?.connected &&
    opts.connectedHost.transport_kind === "direct_p2p" &&
    !isRelayOrVirtualEndpoint(opts.connectedHost.addr) &&
    !isEphemeralUdpWanEndpoint(opts.connectedHost.addr)
      ? normalizeEndpointDialAddr(opts.connectedHost.addr, defaultPort)
      : null;

  const byKey = new Map<string, DeviceEndpointCandidate>();
  const register = (raw: string | null | undefined, source: { isCustom?: boolean; isWan?: boolean } = {}) => {
    if (!raw) return;
    const trimmed = raw.trim();
    if (!trimmed || isRelayOrVirtualEndpoint(trimmed) || isEphemeralUdpWanEndpoint(trimmed)) return;
    const parsed = splitHostPort(trimmed);
    if (!parsed) return;
    const canonical = normalizeEndpointDialAddr(trimmed, defaultPort);
    if (!canonical) return;
    const key = canonical.toLowerCase();
    const isActive = activeCanonical !== null && activeCanonical.toLowerCase() === key;
    const existing = byKey.get(key);
    if (existing) {
      if (isActive) existing.isActive = true;
      if (source.isCustom) existing.isCustom = true;
      return;
    }
    const kind: DeviceEndpointKind = source.isWan
      ? isOverlayMeshAddr(canonical)
        ? "overlay"
        : parsed.isIpv6
        ? "ipv6"
        : isLanEndpointAddr(canonical)
        ? "lan"
        : "wan"
      : classifyEndpointKind(canonical, parsed, Boolean(source.isCustom));
    byKey.set(key, {
      addr: canonical,
      displayAddr: formatEndpointDisplayAddr(canonical, defaultPort),
      kind,
      ...(isActive ? { isActive: true } : {}),
      ...(source.isCustom ? { isCustom: true } : {}),
    });
  };

  if (activeCanonical) {
    register(activeCanonical);
  }

  const deviceId = opts.node?.device_id || opts.connectedHost?.host_id || opts.bookmark?.host_id || "";
  if (deviceId && opts.discoveredPeers?.length) {
    for (const peer of opts.discoveredPeers) {
      if (peer.beacon.host_id !== deviceId) continue;
      register(peer.addr);
      for (const cand of peer.beacon.candidate_addrs ?? []) {
        register(cand);
      }
    }
  }

  if (opts.bookmark) {
    if (
      opts.bookmark.addr &&
      !isRelayOrVirtualEndpoint(opts.bookmark.addr) &&
      !isEphemeralUdpWanEndpoint(opts.bookmark.addr)
    ) {
      register(opts.bookmark.addr, { isCustom: true });
    }
    for (const ep of opts.bookmark.endpoints ?? []) {
      register(ep.addr, { isCustom: ep.scope === "custom" });
    }
  }

  if (opts.node) {
    for (const addr of opts.node.lan_addrs ?? []) {
      register(addr);
    }
    for (const addr of opts.node.wan_addrs ?? []) {
      register(addr, { isWan: true });
    }
  }

  if (opts.pinnedAddr) {
    register(opts.pinnedAddr, { isCustom: true });
  }

  return Array.from(byKey.values()).sort((a, b) => {
    if (Boolean(a.isActive) !== Boolean(b.isActive)) {
      return a.isActive ? -1 : 1;
    }
    const pa = KIND_PRIORITY[a.kind] ?? 99;
    const pb = KIND_PRIORITY[b.kind] ?? 99;
    if (pa !== pb) return pa - pb;
    return a.displayAddr.localeCompare(b.displayAddr);
  });
}

export function parsePinnedDirectFailedError(
  err: unknown
): { addr: string; reason: string } | null {
  const raw = (err instanceof Error ? err.message : String(err ?? ""))
    .replace(/^Error:\s*/i, "")
    .trim();
  if (!raw.startsWith("PINNED_DIRECT_FAILED|")) return null;
  const parts = raw.split("|");
  const addr = parts[1]?.trim() || "";
  const reason = parts.slice(2).join("|").trim() || "unreachable";
  return { addr, reason };
}

/**
 * Returns `true` when a connection error is network/route/timeout related so offering
 * a Switch IP / Route Retry dialog helps the user recover. Returns `false` for
 * authentication, PIN/TOTP, host-key mismatch, kick, or policy rejections.
 */
export function isSwitchableConnectError(err: unknown): boolean {
  const raw = (err instanceof Error ? err.message : String(err ?? ""))
    .replace(/^Error:\s*/i, "")
    .trim();
  if (!raw) return false;
  if (raw.startsWith("PINNED_DIRECT_FAILED|")) return true;
  if (raw.includes("SELF_HOSTED_FALLBACK_CONSENT")) return false;
  if (/\[HOST_KEY_CHANGED/i.test(raw)) return false;
  const lower = raw.toLowerCase();
  const nonSwitchable = [
    "pin_or_token_required",
    "invalid_pin",
    "auth_failed",
    "auth_host_key_mismatch",
    "host_identity_mismatch",
    "reconnect_host_mismatch",
    "totp",
    "kicked_by_host_user",
    "self_connection_forbidden",
    "circular_control_forbidden",
    "agent_shield_paused",
    "agent_only_mode_locked",
    "manual_approval",
    "manual_rejected",
    "connection_cancelled",
    "remote_control_disabled",
    "target_hosting_disabled",
    "rate_limited",
    "permission_denied",
    "piv_required",
    "relay_quota_exceeded",
    "unauthorized",
    "auth_required",
    "official_client_required",
    "mobile_version_too_old",
    "unofficial_mobile_blocked",
    "legacy_mobile_disabled",
    "cross-account",
    "cross_account",
    "\u672a\u901a\u8fc7\u5b98\u65b9\u6784\u5efa\u6821\u9a8c",
    "\u5b89\u5168\u7801",
    "\u5b89\u5168\u5bc6\u7801",
    "\u8fde\u63a5\u5bc6\u7801",
    "\u5b89\u5168\u4ee4\u724c",
    "\u52a8\u6001\u53e3\u4ee4",
    "\u9632\u7206\u7834",
    "\u4fdd\u62a4\u9501\u5b9a",
    "\u88ab\u63a7\u7aef\u5df2\u62d2\u7edd",
    "\u62d2\u7edd\u8fdc\u63a7\u8fde\u63a5",
    "\u8d85\u65f6\u672a\u786e\u8ba4",
    "\u4e0d\u80fd\u8fdc\u7a0b\u8fde\u63a5\u672c\u673a\u81ea\u8eab",
  ];
  if (nonSwitchable.some((token) => lower.includes(token))) {
    return false;
  }
  return true;
}
