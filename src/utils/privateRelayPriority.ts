import {
  OFFICIAL_RELAY_OVERRIDE_ID,
  isPrivateRelayPool,
  type PoolNodeKind,
  type PoolRoutePolicy,
  type SelfHostedRelayNode,
  type TransportPathKind,
} from "../types/remote.ts";
import { isSwitchableConnectError } from "./deviceEndpoints.ts";

export const POOL_ROUTE_LABELS = {
  balanced: "hosts.poolBalanced",
  latency: "hosts.poolLatency",
  quality: "hosts.poolQuality",
  economy: "hosts.poolEconomy",
  stability: "hosts.poolStability",
  vps_only: "hosts.poolVpsOnly",
  cloudflare_only: "hosts.poolCloudflareOnly",
} satisfies Record<PoolRoutePolicy, string>;

export function poolRoutePolicy(value: string | undefined): PoolRoutePolicy {
  return value && Object.hasOwn(POOL_ROUTE_LABELS, value) ? value as PoolRoutePolicy : "balanced";
}

// 各节点按本机存储的显式标记分类，不根据协议、域名或名称推断。
export function poolNodeKind(kinds: Record<string, string> | undefined, id: string): PoolNodeKind {
  const kind = kinds?.[id];
  return kind === "cloudflare" || kind === "vps" ? kind : "unknown";
}

export function poolBindingKey(value: string | null | undefined, web: boolean): string | null {
  return !web && value && /^[a-f0-9]{64}$/i.test(value) ? value.toLowerCase() : null;
}

// 授权只适用于本机已保存的明文地址。弹窗只展示主机和端口，不拼接路径或凭据。
export function poolWsApproval(
  node: Pick<SelfHostedRelayNode, "id" | "ws_url">,
  approvedIds: readonly string[] | undefined,
  web: boolean
): { host: string; approved: boolean } | null {
  if (web || !node.id || node.id.startsWith("__") ||
      !/^ws:\/\/[^/]/i.test(node.ws_url) || /[\s\\@?#\p{Cc}]/u.test(node.ws_url)) return null;
  try {
    const url = new URL(node.ws_url);
    if (!url.hostname || url.port === "0" || url.username || url.password) return null;
    return { host: url.host, approved: approvedIds?.includes(node.id) ?? false };
  } catch {
    return null;
  }
}

// 策略标识不是节点 ID。启动时列表尚未读入、节点被移除时都要保留显式选择。
export function resolveSelfHostedPriority(
  selectedId: string,
  nodes: ReadonlyArray<Pick<SelfHostedRelayNode, "id" | "access_token">>
): string | null {
  if (isPrivateRelayPool(selectedId) || selectedId === OFFICIAL_RELAY_OVERRIDE_ID) {
    return selectedId;
  }
  if (selectedId && nodes.some((n) => n.id === selectedId)) return selectedId;
  return nodes.find((n) => n.access_token?.trim())?.id ?? nodes[0]?.id ?? null;
}

export function shouldReconnectViaPrivatePool(
  selectedId: string | null,
  previous: TransportPathKind | null | undefined,
  lanOnly: boolean,
  pinnedEndpoint: boolean
): boolean {
  return isPrivateRelayPool(selectedId) && previous === "self_hosted_relay" &&
    !lanOnly && !pinnedEndpoint;
}

// 节点池负责自己的退避；Android 仅在上次实际拨号失败后才重置网络。
export function shouldResetNetworkOnRetry(
  attempt: number, usePool: boolean, isAndroidMobile: boolean, dialFailed: boolean
): boolean {
  return attempt >= 2 && !usePool && (!isAndroidMobile || dialFailed);
}

export function canRetryPrivatePool(error: unknown): boolean {
  if (!isSwitchableConnectError(error)) return false;
  const message = String(error);
  return !/\b(?:401|403|429)\b|unauthorized|forbidden|host_key_changed|identity_mismatch|invalid_controller_signature/i.test(message) &&
    !/auth_cooldown|brute_force|token_expired|cancel|password|auth_rejected|shield_paused|pubkey_mismatch/i.test(message);
}

// 多个会话同时掉线时错峰重试，不重置节点池的熔断状态。
export function poolRetryDelay(attempt: number, random = Math.random()): number {
  if (attempt <= 1) return 80;
  const delay = Math.min(10000, 1000 * 2 ** Math.min(4, attempt - 2));
  return delay + Math.floor(delay * random * .2);
}

// 只按当前列表序号展示，已删除节点用占位符，绝不直接回显服务地址或未知 ID。
export function poolEventRoute(
  nodes: ReadonlyArray<Pick<SelfHostedRelayNode, "id">>,
  nodeId: string,
  previous?: string | null
): string {
  const label = (id: string) => {
    const index = nodes.findIndex(n => n.id === id);
    return index < 0 ? "—" : "#" + (index + 1);
  };
  return previous && previous !== nodeId ? label(previous) + " → " + label(nodeId) : label(nodeId);
}
