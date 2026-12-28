interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import { buildWsUrlFromHostAndPort } from "./relayUrl.ts";

describe("buildWsUrlFromHostAndPort", () => {
  it("keeps default TLS port for https:// and wss:// without explicit port", () => {
    assert.equal(
      buildWsUrlFromHostAndPort("https://relay.example.com", 17690),
      "wss://relay.example.com"
    );
    assert.equal(
      buildWsUrlFromHostAndPort("wss://relay.example.com/", 17690),
      "wss://relay.example.com"
    );
  });

  it("preserves explicit paths and strips trailing slashes", () => {
    assert.equal(
      buildWsUrlFromHostAndPort("wss://relay.example.com/ws", 17690),
      "wss://relay.example.com/ws"
    );
    assert.equal(
      buildWsUrlFromHostAndPort("https://relay.example.com/kuku/relay/", 17690),
      "wss://relay.example.com/kuku/relay"
    );
    assert.equal(
      buildWsUrlFromHostAndPort("https://relay.example.com:8443/ws", 17690),
      "wss://relay.example.com:8443/ws"
    );
  });

  it("preserves explicit port on http:// and ws:// URLs", () => {
    assert.equal(
      buildWsUrlFromHostAndPort("http://1.2.3.4:17690", 17690),
      "ws://1.2.3.4:17690"
    );
    assert.equal(
      buildWsUrlFromHostAndPort("http://1.2.3.4:9000/ws", 17690),
      "ws://1.2.3.4:9000/ws"
    );
    assert.equal(
      buildWsUrlFromHostAndPort("http://1.2.3.4", 17690),
      "ws://1.2.3.4:17690"
    );
  });

  it("handles bare hosts, explicit host:port, paths, and IPv6", () => {
    assert.equal(buildWsUrlFromHostAndPort("", 17690), "");
    assert.equal(buildWsUrlFromHostAndPort("1.2.3.4", 17690), "ws://1.2.3.4:17690");
    assert.equal(buildWsUrlFromHostAndPort("1.2.3.4:18000", 17690), "ws://1.2.3.4:18000");
    assert.equal(
      buildWsUrlFromHostAndPort("relay.example.com/ws", 17690, "wss"),
      "wss://relay.example.com:17690/ws"
    );
    assert.equal(buildWsUrlFromHostAndPort("::1", 17690), "ws://[::1]:17690");
    assert.equal(buildWsUrlFromHostAndPort("[::1]:18000/ws", 17690), "ws://[::1]:18000/ws");
  });
});
