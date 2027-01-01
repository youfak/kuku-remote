interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  strictEqual<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import type { RemoteTargetSummary } from "../types/remote.ts";
import {
  isHeadlessTarget,
  isTerminalOnlyConnected,
  isTransferOnlyConnected,
  clearHostSessionChannel,
  pruneHostSessionScopes,
  pruneHostThumbnails,
  recordHostSessionChannel,
  removeHostSessionScope,
  resolveConnectedHostResumeDest,
  resolveHostConnectChannel,
  shouldPollHomeThumbnail,
  shouldShowDesktopThumbnail,
  type HostSessionScopeMap,
} from "./hostSessionScope.ts";

function makeTarget(
  overrides: Partial<Pick<RemoteTargetSummary, "status" | "resolution" | "capabilities">> = {}
): Pick<RemoteTargetSummary, "status" | "resolution" | "capabilities"> {
  return {
    status: overrides.status ?? "online",
    resolution: overrides.resolution ?? [2560, 1440],
    capabilities: overrides.capabilities ?? {
      node_kind: "windows_desktop",
      media: {
        codecs: ["h264"],
        supports_yuv444: false,
        supports_audio_capture: true,
        max_refresh_rate: 144,
      },
      input: {
        multitouch_slots: 0,
        hid_keyboard: true,
        gamepad: false,
        relative_mouse: true,
        cursor_shape_sync: true,
      },
      transfer: {
        clipboard_sync: true,
        chunked_file_transfer: true,
      },
      android: null,
      desktop: null,
      terminal: null,
      mcp: null,
      port_mapping: null,
    },
  };
}

describe("hostSessionScope", () => {
  it("never polls or shows desktop thumbnails for terminal-only connections", () => {
    const desktopTarget = makeTarget();
    let scopes: HostSessionScopeMap = {};
    scopes = recordHostSessionChannel(
      scopes,
      "win-host-1",
      resolveHostConnectChannel("terminal", desktopTarget)
    );

    assert.equal(isTerminalOnlyConnected("win-host-1", scopes), true);
    assert.equal(isTransferOnlyConnected("win-host-1", scopes), false);
    assert.equal(shouldShowDesktopThumbnail("win-host-1", scopes), false);
    assert.equal(shouldPollHomeThumbnail("win-host-1", desktopTarget, scopes), false);
  });

  it("enables desktop thumbnails once a terminal-only host upgrades to desktop", () => {
    const desktopTarget = makeTarget();
    let scopes: HostSessionScopeMap = {};
    scopes = recordHostSessionChannel(scopes, "win-host-1", "terminal");
    assert.equal(shouldPollHomeThumbnail("win-host-1", desktopTarget, scopes), false);

    scopes = recordHostSessionChannel(
      scopes,
      "win-host-1",
      resolveHostConnectChannel("window", desktopTarget)
    );
    assert.equal(isTerminalOnlyConnected("win-host-1", scopes), false);
    assert.equal(shouldShowDesktopThumbnail("win-host-1", scopes), true);
    assert.equal(shouldPollHomeThumbnail("win-host-1", desktopTarget, scopes), true);
  });

  it("keeps headless linux_server and zero-resolution targets out of screen capture even with desktop flag", () => {
    const linuxServer = makeTarget({
      resolution: [0, 0],
      capabilities: {
        ...makeTarget().capabilities,
        node_kind: "linux_server",
      },
    });
    const zeroRes = makeTarget({ resolution: [0, 0] });

    assert.equal(resolveHostConnectChannel("window", linuxServer), "terminal");
    assert.equal(resolveHostConnectChannel("window", zeroRes), "terminal");

    const scopes = recordHostSessionChannel({}, "srv-1", "desktop");
    assert.equal(shouldPollHomeThumbnail("srv-1", linuxServer, scopes), false);
    assert.equal(shouldPollHomeThumbnail("srv-1", zeroRes, scopes), false);
    assert.equal(shouldPollHomeThumbnail("srv-1", makeTarget({ status: "stopped" }), scopes), false);
  });

  it("handles transfer-only and background connections without screen capture", () => {
    const desktopTarget = makeTarget();
    let scopes: HostSessionScopeMap = {};
    scopes = recordHostSessionChannel(
      scopes,
      "host-transfer",
      resolveHostConnectChannel("transfer", desktopTarget)
    );
    scopes = recordHostSessionChannel(
      scopes,
      "host-bg",
      resolveHostConnectChannel("none", desktopTarget)
    );

    assert.equal(isTransferOnlyConnected("host-transfer", scopes), true);
    assert.equal(isTerminalOnlyConnected("host-transfer", scopes), false);
    assert.equal(shouldShowDesktopThumbnail("host-transfer", scopes), false);
    assert.equal(shouldPollHomeThumbnail("host-transfer", desktopTarget, scopes), false);

    assert.equal(isTransferOnlyConnected("host-bg", scopes), false);
    assert.equal(isTerminalOnlyConnected("host-bg", scopes), false);
    assert.equal(shouldShowDesktopThumbnail("host-bg", scopes), false);
    assert.equal(shouldPollHomeThumbnail("host-bg", desktopTarget, scopes), false);
  });

  it("cleans up scopes and host thumbnails on disconnect/prune while preserving referential identity on no-ops", () => {
    let scopes: HostSessionScopeMap = {};
    scopes = recordHostSessionChannel(scopes, "h1", "terminal");
    const sameRef = recordHostSessionChannel(scopes, "h1", "terminal");
    assert.strictEqual(sameRef, scopes);

    scopes = recordHostSessionChannel(scopes, "h2", "desktop");
    assert.strictEqual(removeHostSessionScope(scopes, "missing"), scopes);

    const afterRemove = removeHostSessionScope(scopes, "h1");
    assert.equal("h1" in afterRemove, false);
    assert.equal(shouldShowDesktopThumbnail("h2", afterRemove), true);

    const retain = new Set(["h2"]);
    assert.strictEqual(pruneHostSessionScopes(afterRemove, retain), afterRemove);
    const prunedScopes = pruneHostSessionScopes(scopes, retain);
    assert.deepEqual(Object.keys(prunedScopes), ["h2"]);

    const thumbs = {
      "h1:display-0": "data:image/png;base64,aaa",
      "h1:display-1": "data:image/png;base64,bbb",
      "h2:display-0": "data:image/png;base64,ccc",
    };
    const prunedThumbs = pruneHostThumbnails(thumbs, retain);
    assert.deepEqual(prunedThumbs, { "h2:display-0": "data:image/png;base64,ccc" });
    assert.strictEqual(pruneHostThumbnails(prunedThumbs, retain), prunedThumbs);
  });

  it("clears terminal-only flag cleanly when all terminal tabs are closed", () => {
    let scopes: HostSessionScopeMap = {};
    scopes = recordHostSessionChannel(scopes, "h-term", "terminal");
    assert.equal(isTerminalOnlyConnected("h-term", scopes), true);
    assert.strictEqual(clearHostSessionChannel(scopes, "h-term", "desktop"), scopes);

    const cleared = clearHostSessionChannel(scopes, "h-term", "terminal");
    assert.equal(isTerminalOnlyConnected("h-term", cleared), false);
    assert.equal("h-term" in cleared, false);

    let mixed = recordHostSessionChannel({}, "h-mix", "terminal");
    mixed = recordHostSessionChannel(mixed, "h-mix", "transfer");
    const afterTerm = clearHostSessionChannel(mixed, "h-mix", "terminal");
    assert.equal(isTerminalOnlyConnected("h-mix", afterTerm), false);
    assert.equal(isTransferOnlyConnected("h-mix", afterTerm), true);
  });

  it("resumes terminal or transfer instead of remote desktop when re-entering a connected card (fb_b609fe37)", () => {
    const baseCaps = makeTarget().capabilities;
    const headlessWithDummyRes = makeTarget({
      resolution: [1920, 1080],
      capabilities: { ...baseCaps, node_kind: "linux_server" },
    });
    assert.equal(isHeadlessTarget(headlessWithDummyRes), true);
    assert.equal(
      resolveConnectedHostResumeDest("kcsrv-0e15b094220e", headlessWithDummyRes, {}),
      "terminal"
    );
    assert.equal(
      resolveConnectedHostResumeDest(
        "kcsrv-0e15b094220e",
        headlessWithDummyRes,
        recordHostSessionChannel({}, "kcsrv-0e15b094220e", "desktop")
      ),
      "terminal"
    );

    const normalDesktop = makeTarget({
      resolution: [1920, 1080],
      capabilities: { ...baseCaps, node_kind: "linux_desktop" },
    });
    const termScopes = recordHostSessionChannel({}, "linux-desk-1", "terminal");
    assert.equal(
      resolveConnectedHostResumeDest("linux-desk-1", normalDesktop, termScopes),
      "terminal"
    );

    const transferScopes = recordHostSessionChannel({}, "win-desk-1", "transfer");
    assert.equal(
      resolveConnectedHostResumeDest("win-desk-1", normalDesktop, transferScopes),
      "transfer"
    );

    const bothScopes = recordHostSessionChannel(termScopes, "linux-desk-1", "desktop");
    assert.equal(
      resolveConnectedHostResumeDest("linux-desk-1", normalDesktop, bothScopes),
      "stage"
    );

    assert.equal(
      resolveConnectedHostResumeDest("linux-desk-1", normalDesktop, {}),
      "stage"
    );
  });
});
