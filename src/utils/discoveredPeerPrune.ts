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
