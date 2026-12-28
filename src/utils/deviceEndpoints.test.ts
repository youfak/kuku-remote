interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  collectDeviceEndpointCandidates,
  isEphemeralUdpWanEndpoint,
  isSwitchableConnectError,
  normalizeEndpointDialAddr,
  parsePinnedDirectFailedError,
} from "./deviceEndpoints.ts";
import type { ConnectedHostView, MeshNodeSummary } from "../types/remote.ts";

function makeNode(partial: Partial<MeshNodeSummary> = {}): MeshNodeSummary {
  return {
    device_id: "dev-1",
    user_id: "user-1",
    display_name: "Office PC",
    os_platform: "windows",
    node_kind: "windows_desktop",
    online: true,
    krp_port: 17582,
    lan_addrs: [],
    wan_addrs: [],
    requires_pin: false,
    targets: [],
    last_seen_ms: 0,
    ...partial,
  };
}

await describe("deviceEndpoints", async () => {
  await it("normalizes bare IPs, IPv6, and rejects relay URLs", () => {
    assert.equal(normalizeEndpointDialAddr("192.168.1.20", 17582), "192.168.1.20:17582");
    assert.equal(normalizeEndpointDialAddr("192.168.1.20:19000", 17582), "192.168.1.20:19000");
    assert.equal(normalizeEndpointDialAddr("2408:8207::1", 17582), "[2408:8207::1]:17582");
    assert.equal(normalizeEndpointDialAddr("udp://100.64.1.9:17582", 17582), "100.64.1.9:17582");
    assert.equal(normalizeEndpointDialAddr("wss://relay.kukuvm.com/v1/relay/1", 17582), null);
    assert.equal(normalizeEndpointDialAddr("peer:123456789", 17582), null);
    assert.equal(normalizeEndpointDialAddr("udp://112.90.1.2:54321", 17582), null);
    assert.equal(normalizeEndpointDialAddr("udp://[2408:8207::1]:54321", 17582), null);
    assert.equal(normalizeEndpointDialAddr("udp://192.168.1.5:17582", 17582), "192.168.1.5:17582");
    assert.equal(normalizeEndpointDialAddr("udp://100.64.0.1:17582", 17582), "100.64.0.1:17582");
    assert.equal(isEphemeralUdpWanEndpoint("udp://112.90.1.2:54321"), true);
    assert.equal(isEphemeralUdpWanEndpoint("udp://[2408:8207::1]:54321"), true);
    assert.equal(isEphemeralUdpWanEndpoint("udp://192.168.1.5:17582"), false);
    assert.equal(isEphemeralUdpWanEndpoint("udp://100.64.0.1:17582"), false);
    assert.equal(isEphemeralUdpWanEndpoint("udp://[fd7a:115c::1]:17582"), false);
    assert.equal(isEphemeralUdpWanEndpoint("udp://[fe80::1%en0]:17582"), false);
    assert.equal(isEphemeralUdpWanEndpoint("udp://[fd00::1]:17582"), false);
    assert.equal(isEphemeralUdpWanEndpoint("udp://[fdfe:dcba:9876::1]:17582"), true);
    assert.equal(isEphemeralUdpWanEndpoint("udp://[240e:1234::1]:54321"), true);
    assert.equal(normalizeEndpointDialAddr("udp://[fd00::1]:17582", 17582), "[fd00::1]:17582");
    assert.equal(normalizeEndpointDialAddr("udp://[fdfe:dcba:9876::1]:17582", 17582), null);
    assert.equal(normalizeEndpointDialAddr("udp://[240e:1234::1]:54321", 17582), null);
    assert.equal(isEphemeralUdpWanEndpoint("112.90.1.2:17582"), false);
    assert.equal(isEphemeralUdpWanEndpoint("tcp://112.90.1.2:17582"), false);
  });

  await it("filters ephemeral STUN UDP WAN endpoints and ignores disconnected or relay connectedHost", () => {
    const node = makeNode({
      lan_addrs: ["192.168.1.5:17582", "udp://192.168.1.5:17582"],
      wan_addrs: ["udp://112.90.1.2:54321", "udp://[2408:8207::9]:54321", "203.0.113.20:17582"],
    });
    const disconnectedHost = {
      host_id: "dev-1",
      connected: false,
      addr: "198.51.100.99:17582",
      transport_kind: "direct_p2p",
    } as unknown as ConnectedHostView;
    const relayHost = {
      host_id: "dev-1",
      connected: true,
      addr: "198.51.100.77:17582",
      transport_kind: "official_relay",
    } as unknown as ConnectedHostView;
    const udpWanHost = {
      host_id: "dev-1",
      connected: true,
      addr: "udp://112.90.1.2:54321",
      transport_kind: "direct_p2p",
    } as unknown as ConnectedHostView;

    for (const connectedHost of [disconnectedHost, relayHost, udpWanHost]) {
      const list = collectDeviceEndpointCandidates({
        node,
        connectedHost,
        pinnedAddr: "udp://112.90.1.2:60000",
        bookmark: {
          host_id: "dev-1",
          host_name: "Office PC",
          addr: "udp://112.90.1.2:54322",
          endpoints: [
            { addr: "udp://112.90.1.2:54323", scope: "custom" },
            { addr: "100.64.0.1:17582", scope: "overlay_mesh" },
          ],
        } as never,
        discoveredPeers: [
          {
            addr: "udp://112.90.1.2:54324",
            beacon: {
              host_id: "dev-1",
              candidate_addrs: ["udp://112.90.1.2:54325", "[2408:8207::1]:17582"],
            },
          },
        ] as never,
      });

      assert.deepEqual(
        list.map((c) => `${c.kind}:${c.displayAddr}:${Boolean(c.isActive)}`),
        [
          "lan:192.168.1.5:false",
          "overlay:100.64.0.1:false",
          "ipv6:2408:8207::1:false",
          "wan:203.0.113.20:false",
        ]
      );
    }
  });

  await it("deduplicates, classifies, and sorts active -> lan -> overlay -> ipv6 -> wan", () => {
    const node = makeNode({
      lan_addrs: ["192.168.1.10", "udp://192.168.1.10:17582", "100.64.2.3:17582", "[2408:8207::5]:17582"],
      wan_addrs: ["203.0.113.8:17582"],
    });
    const host = {
      host_id: "dev-1",
      connected: true,
      addr: "100.64.2.3:17582",
      transport_kind: "direct_p2p",
    } as unknown as ConnectedHostView;

    const list = collectDeviceEndpointCandidates({
      node,
      connectedHost: host,
      pinnedAddr: "192.168.1.10:17582",
    });

    assert.equal(list.length, 4);
    assert.deepEqual(
      list.map((c) => `${c.kind}:${c.displayAddr}:${Boolean(c.isActive)}`),
      [
        "overlay:100.64.2.3:true",
        "lan:192.168.1.10:false",
        "ipv6:2408:8207::5:false",
        "wan:203.0.113.8:false",
      ]
    );
  });

  await it("parses PINNED_DIRECT_FAILED and filters out auth errors from switchable fallback", () => {
    assert.deepEqual(
      parsePinnedDirectFailedError("PINNED_DIRECT_FAILED|100.64.2.3:17582|timeout"),
      { addr: "100.64.2.3:17582", reason: "timeout" }
    );
    assert.equal(parsePinnedDirectFailedError("connection timed out"), null);

    assert.equal(isSwitchableConnectError("PINNED_DIRECT_FAILED|10.0.0.1:17582|refused"), true);
    assert.equal(isSwitchableConnectError("connection timed out"), true);
    assert.equal(isSwitchableConnectError("pin_or_token_required"), false);
    assert.equal(isSwitchableConnectError("invalid_pin_or_token"), false);
    assert.equal(isSwitchableConnectError("AUTH_HOST_KEY_MISMATCH"), false);
    assert.equal(isSwitchableConnectError("self_connection_forbidden"), false);
    assert.equal(isSwitchableConnectError("circular_control_forbidden"), false);
    assert.equal(isSwitchableConnectError("HOST_TOTP_REQUIRED"), false);
    assert.equal(isSwitchableConnectError("SELF_HOSTED_FALLBACK_CONSENT|my-relay|timeout"), false);
    assert.equal(
      isSwitchableConnectError("OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY"),
      false
    );
    assert.equal(
      isSwitchableConnectError(
        "OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY: \u76ee\u6807\u88ab\u63a7\u7aef\u7248\u672c\u8fc7\u4f4e\u6216\u672a\u901a\u8fc7\u5b98\u65b9\u6784\u5efa\u6821\u9a8c\uff0c\u8bf7\u5c06\u76ee\u6807\u88ab\u63a7\u7aef\u66f4\u65b0\u81f3\u5b98\u65b9\u6700\u65b0\u7248\u672c"
      ),
      false
    );
    assert.equal(
      isSwitchableConnectError(
        "\u76ee\u6807\u88ab\u63a7\u7aef\u7248\u672c\u8fc7\u4f4e\u6216\u672a\u901a\u8fc7\u5b98\u65b9\u6784\u5efa\u6821\u9a8c\uff0c\u8bf7\u5c06\u76ee\u6807\u88ab\u63a7\u7aef\u66f4\u65b0\u81f3\u5b98\u65b9\u6700\u65b0\u7248\u672c"
      ),
      false
    );
    assert.equal(isSwitchableConnectError("mobile_version_too_old"), false);
    assert.equal(isSwitchableConnectError("unofficial_mobile_blocked"), false);
    assert.equal(isSwitchableConnectError("legacy_mobile_disabled"), false);
  });
});
