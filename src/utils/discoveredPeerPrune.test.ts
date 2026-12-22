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

import type { DiscoveredPeer, MeshNodeSummary } from "../types/remote.ts";
import { pruneDiscoveredPeersOnCloudOffline } from "./discoveredPeerPrune.ts";

function makeNode(
  device_id: string,
  online: boolean
): Pick<MeshNodeSummary, "device_id" | "online"> {
  return { device_id, online };
}

function makePeer(host_id: string, addr = "192.168.1.20:17560"): DiscoveredPeer {
  return {
    addr,
    beacon: {
      protocol_version: 1,
      host_id,
      host_name: host_id,
      platform: "windows",
      krp_port: 17560,
      requires_pin: false,
      target_count: 1,
      running_count: 1,
    },
  };
}

await describe("pruneDiscoveredPeersOnCloudOffline", async () => {
  await it("prunes matching LAN peer when cloud node transitions online -> offline", () => {
    const prevNodes = [makeNode("win-a", true), makeNode("win-b", true)];
    const nextNodes = [makeNode("win-a", false), makeNode("win-b", true)];
    const peers = [makePeer("win-a"), makePeer("win-b")];

    const result = pruneDiscoveredPeersOnCloudOffline(prevNodes, nextNodes, peers);
    assert.deepEqual(
      result.map((p) => p.beacon.host_id),
      ["win-b"]
    );
  });

  await it("keeps LAN-only peer untouched when cloud node stays offline", () => {
    const prevNodes = [makeNode("win-a", false)];
    const nextNodes = [makeNode("win-a", false)];
    const peers = [makePeer("win-a"), makePeer("lan-only")];

    const result = pruneDiscoveredPeersOnCloudOffline(prevNodes, nextNodes, peers);
    assert.equal(result, peers);
  });

  await it("keeps peer and preserves array reference when node stays online", () => {
    const prevNodes = [makeNode("win-a", true)];
    const nextNodes = [makeNode("win-a", true)];
    const peers = [makePeer("win-a")];

    const result = pruneDiscoveredPeersOnCloudOffline(prevNodes, nextNodes, peers);
    assert.equal(result, peers);
  });

  await it("preserves array reference when newly offline node is not in discovered list", () => {
    const prevNodes = [makeNode("win-a", true)];
    const nextNodes = [makeNode("win-a", false)];
    const peers = [makePeer("win-b")];

    const result = pruneDiscoveredPeersOnCloudOffline(prevNodes, nextNodes, peers);
    assert.equal(result, peers);
  });
});
