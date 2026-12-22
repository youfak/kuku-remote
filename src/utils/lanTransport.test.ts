interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  formatCleanPeerAddr,
  formatHostEncryptionDetail,
  formatStageConnectionMode,
  inferEndpointScope,
  isHostDirectWanP2p,
  isHostOnLan,
  isLanEndpointAddr,
  isOverlayMeshAddr,
  normalizeManualEndpointInput,
  resolveHostTransportSummary,
  resolveHostTransportTier,
  resolveIncomingControllerTransport,
  resolveStageTransportBadge,
} from "./lanTransport.ts";

const mockT = (key: string, params?: Record<string, string | number>): string => {
  if (!params) return key;
  return `${key}(${Object.entries(params)
    .map(([k, v]) => `${k}=${v}`)
    .join(",")})`;
};

await describe("lanTransport 3-tier LAN / P2P / Relay classification", async () => {
  await it("distinguishes LAN endpoints from WAN P2P, CGNAT, SD-WAN, and Relay URLs", () => {
    assert.equal(isLanEndpointAddr("192.168.1.25:17582"), true);
    assert.equal(isLanEndpointAddr("udp://10.0.0.8:17582"), true);
    assert.equal(isLanEndpointAddr("tcp://172.16.4.9:17582"), true);
    assert.equal(isLanEndpointAddr("ws://mac-mini.local:17582"), true);
    assert.equal(isLanEndpointAddr("[fe80::1%en0]:17582"), true);
    assert.equal(isLanEndpointAddr("[::ffff:192.168.31.6]:17582"), true);

    assert.equal(isLanEndpointAddr("udp://114.240.10.20:54321"), false);
    assert.equal(isLanEndpointAddr("udp://[2408:8220:4a11:2233::88]:17582"), false);
    assert.equal(isLanEndpointAddr("100.64.12.9:17582"), false);
    assert.equal(isLanEndpointAddr("198.18.0.2:17582"), false);
    assert.equal(isLanEndpointAddr("198.19.12.34:17582"), false);
    assert.equal(isLanEndpointAddr("172.19.0.1:17582"), false);
    assert.equal(isLanEndpointAddr("ws://[fd12:3456::1]:17582"), false);
    assert.equal(isLanEndpointAddr("[fd7a:115c:a1e0::12]:17582"), false);
    assert.equal(isLanEndpointAddr("wss://relay.kukuvm.com/v1/relay/sess"), false);
    assert.equal(isLanEndpointAddr("ws://192.168.1.50:17690/v1/self-relay?room=abc"), false);
    assert.equal(isLanEndpointAddr("relay://dev-123"), false);
  });

  await it("classifies LAN, WAN P2P (TCP & UDP), Official Relay, and Self-Hosted Relay into distinct tiers and tones", () => {
    const lanHost = {
      host_name: "Office-Mac",
      addr: "udp://192.168.31.18:17582",
      transport_kind: "direct_p2p" as const,
      direct_network: "lan" as const,
      is_lan: true,
      rtt_ms: 2,
    };
    const wanP2pUdpHost = {
      host_name: "Home-PC",
      addr: "udp://114.240.10.20:54321",
      transport_kind: "direct_p2p" as const,
      direct_network: "wan" as const,
      is_lan: false,
      rtt_ms: 14,
    };
    const wanP2pIpv6Host = {
      host_name: "Studio-Win",
      addr: "ws://[2408:8220:4a11:2233::88]:17582",
      transport_kind: "direct_p2p" as const,
      direct_network: "wan" as const,
      is_lan: false,
      rtt_ms: 18,
    };
    const officialRelayHost = {
      host_name: "Cloud-PC",
      addr: "relay://dev-001",
      transport_kind: "official_relay" as const,
      is_lan: false,
      rtt_ms: 42,
    };
    const selfRelayHost = {
      host_name: "NAS-PC",
      addr: "wss://node.example.com/v1/self-relay?room=xyz",
      transport_kind: "self_hosted_relay" as const,
      is_lan: false,
      rtt_ms: 23,
    };

    assert.equal(resolveHostTransportTier(lanHost), "lan");
    assert.equal(isHostOnLan(lanHost), true);
    assert.equal(isHostDirectWanP2p(lanHost), false);

    assert.equal(resolveHostTransportTier(wanP2pUdpHost), "p2p");
    assert.equal(isHostOnLan(wanP2pUdpHost), false);
    assert.equal(isHostDirectWanP2p(wanP2pUdpHost), true);

    assert.equal(resolveHostTransportTier(officialRelayHost), "relay");
    assert.equal(resolveHostTransportTier(selfRelayHost), "relay");

    const lanBadge = resolveStageTransportBadge(mockT, lanHost, true);
    assert.equal(lanBadge.tone, "lan");
    assert.equal(lanBadge.label, "stage.badgeSameSubnetDirect · UDP");

    const p2pUdpBadge = resolveStageTransportBadge(mockT, wanP2pUdpHost, true);
    assert.equal(p2pUdpBadge.tone, "p2p");
    assert.equal(p2pUdpBadge.label, "stage.badgeWanDirect · UDP");

    const p2pWsBadge = resolveStageTransportBadge(mockT, wanP2pIpv6Host, false);
    assert.equal(p2pWsBadge.tone, "p2p");
    assert.equal(p2pWsBadge.label, "stage.badgeWanDirect");

    const relayBadge = resolveStageTransportBadge(mockT, officialRelayHost, false);
    assert.equal(relayBadge.tone, "relay");
    assert.equal(relayBadge.label, "stage.badgeRelay · stage.encFullShort");

    const selfRelayBadge = resolveStageTransportBadge(mockT, selfRelayHost, true);
    assert.equal(selfRelayBadge.tone, "relay");
    assert.equal(selfRelayBadge.label, "stage.badgeSelfRelayUdp · stage.encFullShort");

    assert.equal(
      formatStageConnectionMode(mockT, wanP2pUdpHost, true),
      "kuku.signalDualChannelDirectUdp(path=stage.badgeWanDirect)"
    );
    assert.equal(
      formatStageConnectionMode(mockT, selfRelayHost, false),
      "kuku.signalDualChannelSelfRelay"
    );

    const p2pSummary = resolveHostTransportSummary(mockT, wanP2pUdpHost, {
      compact: true,
      includeRtt: true,
    });
    assert.deepEqual(p2pSummary, {
      tier: "p2p",
      tone: "p2p",
      label: "hosts.badgeP2pShort · 14ms",
      shortLabel: "hosts.badgeP2pShort",
      peerAddr: "114.240.10.20:54321",
    });
    assert.equal(formatCleanPeerAddr(officialRelayHost.addr), "");
    assert.equal(formatCleanPeerAddr(selfRelayHost.addr), "");
  });

  await it("classifies incoming controller sessions on the controlled host side into LAN, P2P, and Relay", () => {
    assert.deepEqual(
      resolveIncomingControllerTransport(mockT, {
        is_relay: false,
        is_lan: true,
        peer_addr: "192.168.1.9:51234",
      }),
      { tier: "lan", tone: "lan", label: "hosts.badgeLanShort" }
    );

    assert.deepEqual(
      resolveIncomingControllerTransport(mockT, {
        is_relay: false,
        is_lan: false,
        peer_addr: "udp://203.0.113.45:60123",
      }),
      { tier: "p2p", tone: "p2p", label: "hosts.badgeP2pShort" }
    );

    assert.deepEqual(
      resolveIncomingControllerTransport(mockT, {
        is_relay: true,
        is_lan: false,
        peer_addr: "192.168.1.9:51234",
      }),
      { tier: "relay", tone: "relay", label: "hosts.badgeRelayShort" }
    );
  });

  await it("honors authoritative host.is_lan === false over private/TUN/ULA addresses to prevent false LAN Direct badges", () => {
    const wanAddrsWithFalseIsLan = [
      "10.120.12.34:17582",
      "172.19.0.1:17582",
      "[fd12:3456::1]:17582",
      "[2409:8949::1]:17582",
    ];
    for (const addr of wanAddrsWithFalseIsLan) {
      const host = {
        host_name: "Remote-Win",
        addr,
        transport_kind: "direct_p2p" as const,
        is_lan: false,
      };
      assert.equal(isHostOnLan(host), false, `expected isHostOnLan === false for ${addr}`);
      assert.equal(isHostDirectWanP2p(host), true);
      assert.equal(resolveHostTransportTier(host), "p2p");
      const badge = resolveStageTransportBadge(mockT, host, false);
      assert.equal(badge.tone, "p2p");
      assert.equal(badge.label, "stage.badgeP2pDirect");
    }

    const verifiedLanHost = {
      host_name: "LAN-PC",
      addr: "192.168.1.20:17582",
      transport_kind: "direct_p2p" as const,
      is_lan: true,
    };
    assert.equal(isHostOnLan(verifiedLanHost), true);
    assert.equal(resolveHostTransportTier(verifiedLanHost), "lan");
    const lanBadge = resolveStageTransportBadge(mockT, verifiedLanHost, false);
    assert.equal(lanBadge.tone, "lan");
    assert.equal(lanBadge.label, "stage.badgeLanDirect");

    // Fallback when `is_lan` is undefined: RFC1918 LAN stays true, TUN `172.19.0.0/16` & arbitrary ULA `fd00::/8` stay false
    assert.equal(
      isHostOnLan({ addr: "192.168.1.20:17582", transport_kind: "direct_p2p" }),
      true
    );
    assert.equal(
      isHostOnLan({ addr: "172.19.0.1:17582", transport_kind: "direct_p2p" }),
      false
    );
    assert.equal(
      isHostOnLan({ addr: "[fd12:3456::1]:17582", transport_kind: "direct_p2p" }),
      false
    );
  });

  await it("surfaces active encryption tier on direct links and enforces Full E2EE display on relays", () => {
    const lanWeak = resolveStageTransportBadge(
      mockT,
      {
        host_name: "LAN-Mac",
        addr: "192.168.1.8:17582",
        transport_kind: "direct_p2p",
        direct_network: "lan",
        is_lan: true,
        effective_encryption_mode: "weak",
      },
      true
    );
    assert.equal(
      lanWeak.label,
      "stage.badgeSameSubnetDirect · UDP · stage.encWeakShort"
    );

    const lanClear = resolveStageTransportBadge(
      mockT,
      {
        host_name: "LAN-NAS",
        addr: "192.168.1.9:17582",
        transport_kind: "direct_p2p",
        direct_network: "lan",
        is_lan: true,
        effective_encryption_mode: "none",
      },
      false
    );
    assert.equal(
      lanClear.label,
      "stage.badgeSameSubnetDirect · stage.encNoneShort"
    );

    // Relay tier always clamps effective badge display to Full E2EE even if passed a stale mode.
    const relayForcedFull = resolveStageTransportBadge(
      mockT,
      {
        host_name: "Relay-PC",
        addr: "relay://dev-9",
        transport_kind: "official_relay",
        is_lan: false,
        effective_encryption_mode: "none",
      },
      false
    );
    assert.equal(
      relayForcedFull.label,
      "stage.badgeRelay · stage.encFullShort"
    );

    // Relay tier defaults to Full E2EE suffix even when effective_encryption_mode is omitted.
    const relayOmittedMode = resolveStageTransportBadge(
      mockT,
      {
        host_name: "Relay-PC-Omitted",
        addr: "relay://dev-10",
        transport_kind: "official_relay",
        is_lan: false,
      },
      false
    );
    assert.equal(
      relayOmittedMode.label,
      "stage.badgeRelay · stage.encFullShort"
    );
  });

  await it("honors direct_network across other, wan, routed_lan, and lan inputs", () => {
    // "other" and "wan" always resolve to p2p even if legacy is_lan was true
    for (const dn of ["other", "wan"] as const) {
      const host = {
        addr: "udp://192.168.20.240:17582",
        transport_kind: "direct_p2p" as const,
        is_lan: true,
        direct_network: dn,
        rtt_ms: 16,
      };
      assert.equal(isHostOnLan(host), false);
      assert.equal(isHostDirectWanP2p(host), true);
      assert.equal(resolveHostTransportTier(host), "p2p");
      const summary = resolveHostTransportSummary(mockT, host, {
        compact: false,
        includeRtt: true,
      });
      assert.equal(summary.tier, "p2p");
      assert.equal(summary.tone, "p2p");
      assert.equal(summary.label, "hosts.pathDirectP2p · 16ms");
    }

    // "routed_lan" resolves to lan tier with distinct routed label (not plain pathLanDirect)
    const routedHost = {
      addr: "10.2.0.5:17582",
      transport_kind: "direct_p2p" as const,
      is_lan: true,
      direct_network: "routed_lan" as const,
      rtt_ms: 4,
    };
    assert.equal(isHostOnLan(routedHost), true);
    assert.equal(isHostDirectWanP2p(routedHost), false);
    assert.equal(resolveHostTransportTier(routedHost), "lan");
    const routedSummary = resolveHostTransportSummary(mockT, routedHost, {
      compact: false,
      includeRtt: true,
    });
    assert.equal(routedSummary.tier, "lan");
    assert.equal(routedSummary.tone, "lan");
    assert.equal(routedSummary.label, "stage.badgeRoutedLanDirect · 4ms");

    // "lan" resolves to lan tier with hosts.pathLanDirect
    const lanHost = {
      addr: "192.168.1.20:17582",
      transport_kind: "direct_p2p" as const,
      is_lan: false,
      direct_network: "lan" as const,
      rtt_ms: 2,
    };
    assert.equal(isHostOnLan(lanHost), true);
    assert.equal(resolveHostTransportTier(lanHost), "lan");
    const lanSummary = resolveHostTransportSummary(mockT, lanHost, {
      compact: false,
      includeRtt: true,
    });
    assert.equal(lanSummary.tier, "lan");
    assert.equal(lanSummary.label, "hosts.pathLanDirect · 2ms");
  });

  await it("classifies overlay mesh P2P tier and formats accurate transport encryption detail", () => {
    assert.equal(isOverlayMeshAddr("100.64.12.9:17582"), true);
    assert.equal(isOverlayMeshAddr("udp://100.127.255.1:17582"), true);
    assert.equal(isOverlayMeshAddr("[fd7a:115c:a1e0::12]:17582"), true);
    assert.equal(isOverlayMeshAddr("192.168.1.10:17582"), false);
    assert.equal(inferEndpointScope("192.168.1.10:17582"), "local_lan");
    assert.equal(inferEndpointScope("100.92.14.8:17582"), "overlay_mesh");
    assert.equal(inferEndpointScope("203.0.113.5:17582"), "custom");

    const overlayHost = {
      host_name: "TS-Mac",
      addr: "udp://100.92.14.8:17582",
      transport_kind: "direct_p2p" as const,
      direct_network: "overlay" as const,
      is_lan: false,
      rtt_ms: 9,
    };
    assert.equal(resolveHostTransportTier(overlayHost), "overlay");
    assert.equal(isHostOnLan(overlayHost), false);
    assert.equal(isHostDirectWanP2p(overlayHost), true);
    const overlayBadge = resolveStageTransportBadge(mockT, overlayHost, true);
    assert.equal(overlayBadge.tone, "p2p");
    assert.equal(overlayBadge.label, "stage.badgeOverlayDirect · UDP");
    const overlaySummary = resolveHostTransportSummary(mockT, overlayHost, {
      compact: false,
      includeRtt: true,
    });
    assert.equal(overlaySummary.tier, "overlay");
    assert.equal(overlaySummary.tone, "p2p");
    assert.equal(overlaySummary.label, "stage.badgeOverlayDirect · 9ms");
    assert.equal(overlaySummary.shortLabel, "hosts.badgeOverlayShort");

    assert.equal(
      formatHostEncryptionDetail(mockT, {
        addr: "192.168.1.5:17582",
        transport_kind: "direct_p2p",
        direct_network: "lan",
        effective_encryption_mode: "none",
      }),
      "proHome.telemEncryptionNoneVal"
    );
    assert.equal(
      formatHostEncryptionDetail(mockT, {
        addr: "192.168.1.5:17582",
        transport_kind: "direct_p2p",
        direct_network: "lan",
        effective_encryption_mode: "weak",
      }),
      "proHome.telemEncryptionWeakVal"
    );
    assert.equal(
      formatHostEncryptionDetail(mockT, {
        addr: "192.168.1.5:17582",
        transport_kind: "direct_p2p",
        direct_network: "lan",
        effective_encryption_mode: "full",
      }),
      "proHome.telemEncryptionFullVal"
    );
    assert.equal(
      formatHostEncryptionDetail(mockT, {
        addr: "192.168.1.5:17582",
        transport_kind: "direct_p2p",
        direct_network: "lan",
      }),
      "proHome.telemEncryptionNegotiatedVal"
    );
    assert.equal(
      formatHostEncryptionDetail(mockT, {
        addr: "relay://dev-9",
        transport_kind: "official_relay",
        effective_encryption_mode: "none",
      }),
      "proHome.telemEncryptionFullVal"
    );
  });

  await it("validates and normalizes manual direct endpoint inputs", () => {
    assert.deepEqual(normalizeManualEndpointInput(" 100.92.14.8 "), {
      ok: true,
      value: "100.92.14.8:17582",
    });
    assert.deepEqual(normalizeManualEndpointInput("192.168.1.5:18000"), {
      ok: true,
      value: "192.168.1.5:18000",
    });
    assert.deepEqual(normalizeManualEndpointInput("fd7a:115c::1"), {
      ok: true,
      value: "[fd7a:115c::1]:17582",
    });
    assert.deepEqual(normalizeManualEndpointInput("udp://[FD7A:115C::1]:17582"), {
      ok: true,
      value: "[fd7a:115c::1]:17582",
    });
    assert.deepEqual(normalizeManualEndpointInput("My-Host.local"), {
      ok: true,
      value: "my-host.local:17582",
    });
    assert.deepEqual(normalizeManualEndpointInput("   "), {
      ok: false,
      reason: "empty",
    });
    for (const bad of [
      "bad addr",
      "192.168.1.5:99999",
      "192.168.1.5:0",
      "192.168.1.999",
      "ws://192.168.1.5:17582",
      "peer:123456789",
      "[fd7a::1",
    ]) {
      assert.deepEqual(normalizeManualEndpointInput(bad), {
        ok: false,
        reason: "invalid",
      });
    }
  });

  await it("returns false for isHostOnLan and isHostDirectWanP2p when connected is false", () => {
    assert.equal(
      isHostOnLan({
        connected: false,
        addr: "192.168.1.20:17582",
        transport_kind: "direct_p2p",
        direct_network: "lan",
        is_lan: true,
      }),
      false
    );
    assert.equal(
      isHostDirectWanP2p({
        connected: false,
        addr: "114.240.10.20:54321",
        transport_kind: "direct_p2p",
        direct_network: "wan",
        is_lan: false,
      }),
      false
    );
    // Partial objects omitting `connected` remain backward-compatible
    assert.equal(
      isHostOnLan({
        addr: "192.168.1.20:17582",
        transport_kind: "direct_p2p",
        direct_network: "lan",
      }),
      true
    );
    assert.equal(
      isHostDirectWanP2p({
        addr: "114.240.10.20:54321",
        transport_kind: "direct_p2p",
        direct_network: "wan",
      }),
      true
    );
  });
});
