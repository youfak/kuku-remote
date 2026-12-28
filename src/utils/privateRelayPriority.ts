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
  return !/\b(?:401|403|429)\b|forbidden|host_key_changed|identity_mismatch|invalid_controller_signature/i.test(message) &&
    !/auth_cooldown|brute_force|token_expired|cancel|password|auth_rejected|shield_paused|pubkey_mismatch/i.test(message);
}
