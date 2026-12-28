import { OFFICIAL_RELAY_OVERRIDE_ID, PRIVATE_RELAY_POOL_ID } from "../types/remote.ts";
import {
  canRetryPrivatePool,
  poolEventRoute,
  poolRetryDelay,
  resolveSelfHostedPriority,
  shouldReconnectViaPrivatePool,
} from "./privateRelayPriority.ts";

const testModule: string = "node:test";
const assertModule: string = "node:assert/strict";
const { test } = await import(testModule);
const { default: assert } = await import(assertModule);

const nodes = [{ id: "one" }, { id: "two", access_token: "test-key" }];

test("preserve explicit relay policies while loading, adding or clearing nodes", () => {
  for (const preference of [PRIVATE_RELAY_POOL_ID, OFFICIAL_RELAY_OVERRIDE_ID]) {
    assert.equal(resolveSelfHostedPriority(preference, []), preference);
    assert.equal(resolveSelfHostedPriority(preference, nodes), preference);
  }
  assert.equal(resolveSelfHostedPriority("one", nodes), "one");
  assert.equal(resolveSelfHostedPriority("", nodes), "two");
  assert.equal(resolveSelfHostedPriority("deleted", nodes), "two");
  assert.equal(resolveSelfHostedPriority("", []), null);
});

test("only previously private, unpinned WAN sessions may reconnect via a selected pool", () => {
  const pool = PRIVATE_RELAY_POOL_ID;
  assert.equal(shouldReconnectViaPrivatePool(pool, "self_hosted_relay", false, false), true);
  assert.equal(shouldReconnectViaPrivatePool(pool, "self_hosted_relay", true, false), false);
  assert.equal(shouldReconnectViaPrivatePool(pool, "self_hosted_relay", false, true), false);
  assert.equal(shouldReconnectViaPrivatePool(pool, "official_relay", false, false), false);
  assert.equal(shouldReconnectViaPrivatePool(pool, "direct_p2p", false, false), false);
  assert.equal(shouldReconnectViaPrivatePool("two", "self_hosted_relay", false, false), false);
});

test("permit network retries but stop on identity, authorization and cancellation errors", () => {
  for (const failure of [
    "invalid_pin_or_token", "AUTH_HOST_KEY_MISMATCH", "HOST_IDENTITY_MISMATCH",
    "host_key_changed", "HTTP 401", "HTTP 403", "rate_limited", "manual_rejected",
    "connection_cancelled", "SELF_HOSTED_FALLBACK_CONSENT_REQUIRED",
  ]) assert.equal(canRetryPrivatePool(new Error(failure)), false, failure);
  assert.equal(canRetryPrivatePool("connection timed out"), true);
  assert.equal(canRetryPrivatePool("WebSocket upgrade rejected: HTTP/1.1 503"), true);
  assert.equal(canRetryPrivatePool("target_offline_signaling"), true);
  assert.equal(canRetryPrivatePool("PRIVATE_POOL_UNAUTHORIZED"), false);
  assert.equal(canRetryPrivatePool("PRIVATE_POOL_UNAVAILABLE"), true);
});

test("pool retries spread out with jitter and stay bounded", () => {
  assert.equal(poolRetryDelay(1, 0), 80);
  assert.equal(poolRetryDelay(2, 0), 1000);
  assert.equal(poolRetryDelay(3, 0), 2000);
  assert.equal(poolRetryDelay(4, 0), 4000);
  assert.ok(poolRetryDelay(5, .9) > poolRetryDelay(5, .1));
  assert.ok(poolRetryDelay(24, .99) <= 12000);
});

test("history references the current list by ordinal, never by ID, token or URL", () => {
  assert.equal(poolEventRoute(nodes, "two", "one"), "#1 → #2");
  assert.equal(poolEventRoute(nodes, "two", "two"), "#2");
  assert.equal(poolEventRoute(nodes, "two", "unknown"), "— → #2");
  assert.equal(poolEventRoute(nodes, "wss://example.invalid?token=hidden"), "—");
});
