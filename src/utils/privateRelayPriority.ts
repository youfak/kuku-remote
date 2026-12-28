import {
  OFFICIAL_RELAY_OVERRIDE_ID,
  PRIVATE_RELAY_POOL_ID,
  type SelfHostedRelayNode,
  type TransportPathKind,
} from "../types/remote.ts";
import { isSwitchableConnectError } from "./deviceEndpoints.ts";

// 策略标识不是节点 ID。启动时列表尚未读入、节点被移除时都要保留显式选择。
export function resolveSelfHostedPriority(
  selectedId: string,
  nodes: ReadonlyArray<Pick<SelfHostedRelayNode, "id" | "access_token">>
): string | null {
  if (selectedId === PRIVATE_RELAY_POOL_ID || selectedId === OFFICIAL_RELAY_OVERRIDE_ID) {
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
  return selectedId === PRIVATE_RELAY_POOL_ID && previous === "self_hosted_relay" &&
    !lanOnly && !pinnedEndpoint;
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
