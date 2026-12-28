import type { DiscoveredPeer, MeshNodeSummary } from "../types/remote.ts";

/**
 * Prunes stale LAN discovery peers when the authoritative cloud directory transitions
 * a node from `online: true` to `online: false`.
 *
 * Keeps:
 * - LAN-only peers that never appeared as online in `prevNodes`
 * - Peers whose cloud node stayed online or stayed offline
 * - Returns the exact `prevDiscovered` array reference when nothing is pruned.
 */
export function pruneDiscoveredPeersOnCloudOffline(
  prevNodes: readonly Pick<MeshNodeSummary, "device_id" | "online">[],
  nextNodes: readonly Pick<MeshNodeSummary, "device_id" | "online">[],
  prevDiscovered: DiscoveredPeer[]
): DiscoveredPeer[] {
  if (prevDiscovered.length === 0 || prevNodes.length === 0 || nextNodes.length === 0) {
    return prevDiscovered;
  }

  const prevOnlineIds = new Set<string>();
  for (const node of prevNodes) {
    if (node.online && node.device_id) {
      prevOnlineIds.add(node.device_id);
    }
  }
  if (prevOnlineIds.size === 0) {
    return prevDiscovered;
  }

  const newlyOfflineIds = new Set<string>();
  for (const node of nextNodes) {
    if (!node.online && prevOnlineIds.has(node.device_id)) {
      newlyOfflineIds.add(node.device_id);
    }
  }
  if (newlyOfflineIds.size === 0) {
    return prevDiscovered;
  }

  const filtered = prevDiscovered.filter((peer) => {
    const hid = peer.beacon.host_id?.trim();
    return !hid || !newlyOfflineIds.has(hid);
  });

  return filtered.length === prevDiscovered.length ? prevDiscovered : filtered;
}

export interface EffectiveDeviceOnlineInput {
  cloudOnline?: boolean;
  cloudKrpPort?: number | null;
  verifiedDirectReachable?: boolean;
  activeSessionConnected?: boolean;
  lanBeaconFresh?: boolean;
}

/**
 * S11 / GH #71: Single authoritative online-state computation shared between Home device cards
 * and Account Settings device list:
 * - A host with `cloudKrpPort <= 0` (agent paused / controller-only) is NEVER online solely via
 *   cloud directory unless a verified KRP endpoint probe or active session confirms reachability.
 * - Any verified direct KRP probe (`X-KuKu-Host-Proof` checked) or live session marks online.
 * - Unverified bookmarks (merely having a `peerCode` or historical IP) NEVER force `online: true`.
 */
export function computeEffectiveDeviceOnlineState(
  input: EffectiveDeviceOnlineInput
): boolean {
  if (input.activeSessionConnected) return true;
  if (input.verifiedDirectReachable) return true;
  if (input.lanBeaconFresh) return true;
  if (input.cloudOnline) {
    if (typeof input.cloudKrpPort === "number" && input.cloudKrpPort <= 0) {
      return false;
    }
    return true;
  }
  return false;
}

/**
 * S11: Prevents transient empty cloud poll responses or transient network errors from wiping
 * the rendered device list (anti-flicker guard). Only replaces a non-empty list with empty when
 * `authoritativeEmpty === true` (e.g. explicit sign-out or confirmed 0-device account).
 */
export function mergeDeviceListPreservingTransientEmpty<T>(
  prev: readonly T[],
  next: readonly T[] | null | undefined,
  opts?: { authoritativeEmpty?: boolean; hadTransientError?: boolean }
): readonly T[] {
  if (opts?.hadTransientError || next == null) {
    return prev;
  }
  if (next.length === 0 && prev.length > 0 && !opts?.authoritativeEmpty) {
    return prev;
  }
  return next;
}
