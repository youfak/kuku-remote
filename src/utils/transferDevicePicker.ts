import {
  dedupeBookmarks,
  extractBookmarkPeerCode,
  formatBookmarkAddressLabel,
  type ConnectedHostView,
  type DiscoveredPeer,
  type MeshNodeSummary,
  type RemoteTargetSummary,
  type SavedHostBookmark,
} from "../types/remote.ts";
import {
  resolveBookmarkConnectAction,
  resolveDiscoveredPeerConnectAction,
  type BookmarkConnectAction,
} from "./bookmarkConnectRouting.ts";

export interface ConnectedPickerTargetEntry {
  key: string;
  host: ConnectedHostView;
  target: RemoteTargetSummary;
  isSelected: boolean;
}

export interface OnlinePickerNodeEntry {
  key: string;
  node: MeshNodeSummary;
  targetId?: string;
  targetName?: string;
}

export interface OfflinePickerNodeEntry {
  key: string;
  node: MeshNodeSummary;
  targetId?: string;
  subtitle: string;
}

interface DirectPickerEntry {
  key: string;
  name: string;
  addressLabel: string;
  action: BookmarkConnectAction;
}

export interface TransferDevicePickerGroups {
  connected: ConnectedPickerTargetEntry[];
  withoutTargets: ConnectedHostView[];
  online: OnlinePickerNodeEntry[];
  direct: DirectPickerEntry[];
  offline: OfflinePickerNodeEntry[];
  totalCount: number;
}

/**
 * Formats a concise display label for a host + target pair without duplicating identical names.
 */
export function formatTransferTargetDisplayName(hostName: string, targetName?: string | null): string {
  const host = hostName.trim();
  const target = (targetName ?? "").trim();
  if (!target || target === host) {
    return host || target;
  }
  return host ? `${host} · ${target}` : target;
}

/** Prefer live KRP sessions, then online mesh nodes, nearby peers and saved addresses. */
export function buildTransferDevicePickerGroups(
  hosts: ConnectedHostView[],
  cloudNodes: MeshNodeSummary[],
  activeHost: ConnectedHostView | null,
  activeTarget: RemoteTargetSummary | null,
  sources: {
    discovered?: DiscoveredPeer[];
    bookmarks?: SavedHostBookmark[];
    localDeviceId?: string;
    smartConnectAvailable?: boolean;
  } = {}
): TransferDevicePickerGroups {
  const { discovered = [], bookmarks = [], localDeviceId, smartConnectAvailable = false } = sources;
  const connected: ConnectedPickerTargetEntry[] = [];
  const withoutTargets: ConnectedHostView[] = [];
  const seen = new Set(localDeviceId ? [localDeviceId] : []);

  for (const host of hosts) {
    if (!host.connected || seen.has(host.host_id)) continue;
    seen.add(host.host_id);
    if (!host.targets.length) withoutTargets.push(host);
    for (const target of host.targets) {
      connected.push({
        key: `${host.host_id}::${target.id}`,
        host,
        target,
        isSelected:
          activeHost?.host_id === host.host_id && activeTarget?.id === target.id,
      });
    }
  }

  const lanPeers = new Map<string, DiscoveredPeer>();
  for (const peer of discovered) {
    const id = peer.beacon.host_id;
    if (id && peer.beacon.krp_port > 0 && peer.addr.trim() && !lanPeers.has(id)) {
      lanPeers.set(id, peer);
    }
  }

  const online: OnlinePickerNodeEntry[] = [];
  for (const cloud of cloudNodes) {
    const id = cloud.device_id;
    if (seen.has(id)) continue;
    const peer = lanPeers.get(id);
    if (!cloud.online && !peer) continue;
    seen.add(id);
    const node = peer && !cloud.online
      ? {
          ...cloud,
          online: true,
          krp_port: peer.beacon.krp_port,
          lan_addrs: [peer.addr, ...cloud.lan_addrs.filter((addr) => addr !== peer.addr)],
        }
      : cloud;
    if (node.targets.length > 0) {
      for (const tg of node.targets) {
        online.push({
          key: `${node.device_id}:${tg.id}`,
          node,
          targetId: tg.id,
          targetName: tg.name,
        });
      }
    } else {
      online.push({
        key: `${node.device_id}:primary`,
        node,
        targetName: node.os_platform,
      });
    }
  }

  const direct: DirectPickerEntry[] = [];
  const saved = dedupeBookmarks(bookmarks);
  for (const [id, peer] of lanPeers) {
    if (seen.has(id)) continue;
    seen.add(id);
    const matchedBookmark = saved.find((bm) => bm.host_id === id);
    direct.push({
      key: `lan:${id}`,
      name: peer.beacon.host_name,
      addressLabel: peer.addr,
      action: resolveDiscoveredPeerConnectAction({
        hostId: id,
        lanAddr: peer.addr,
        requiresPin: peer.beacon.requires_pin,
        matchedBookmark,
        peerCode: matchedBookmark && extractBookmarkPeerCode(matchedBookmark),
        smartConnectAvailable,
      }),
    });
  }
  for (const bookmark of saved) {
    if (seen.has(bookmark.host_id)) continue;
    const action = resolveBookmarkConnectAction({
      bookmark,
      peerCode: extractBookmarkPeerCode(bookmark),
      smartConnectAvailable,
    });
    if (action.mode === "addr" && !action.addr) continue;
    seen.add(bookmark.host_id);
    direct.push({
      key: `saved:${bookmark.host_id}`,
      name: bookmark.host_name,
      addressLabel: formatBookmarkAddressLabel(bookmark),
      action,
    });
  }

  const offline: OfflinePickerNodeEntry[] = [];
  for (const node of cloudNodes) {
    if (seen.has(node.device_id)) continue;
    seen.add(node.device_id);
    offline.push({
      key: `offline:${node.device_id}`,
      node,
      targetId: node.targets[0]?.id,
      subtitle: node.os_platform,
    });
  }

  return {
    connected,
    withoutTargets,
    online,
    direct,
    offline,
    totalCount: connected.length + withoutTargets.length + online.length + direct.length + offline.length,
  };
}
