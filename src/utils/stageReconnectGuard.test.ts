import type { DirectNetwork } from "../types/remote.ts";
import {
  nextSectionAfterHostCleared,
  resolveReconnectCompletionAction,
  shouldAutoExitOrphanStage,
  shouldEscalateZeroFrameReconnectToRelay,
  shouldTriggerMidSessionStallRecovery,
  ZERO_FRAME_RECONNECT_RELAY_FAILOVER_MIN_ELAPSED_MS,
} from "./stageReconnectGuard.ts";

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it } = (await import(NODE_TEST_SPEC)) as {
  describe: (name: string, fn: () => void | Promise<void>) => void;
  it: (name: string, fn: () => void | Promise<void>) => void;
};
const assert = ((await import(NODE_ASSERT_SPEC)) as {
  default: {
    equal: (actual: unknown, expected: unknown, message?: string) => void;
  };
}).default;

describe("stageReconnectGuard", () => {
  it("never disconnects a newly succeeded reconnect solely because effect cancelled flipped true", () => {
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: true,
        manuallyDisconnected: false,
        reconnectedConnected: true,
      }),
      "continue"
    );
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: false,
        manuallyDisconnected: false,
        reconnectedConnected: true,
      }),
      "continue"
    );
  });

  it("disconnects only when the user manually disconnected a connected host", () => {
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: false,
        manuallyDisconnected: true,
        reconnectedConnected: true,
      }),
      "disconnect_stale"
    );
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: true,
        manuallyDisconnected: true,
        reconnectedConnected: false,
      }),
      "abort_retry"
    );
  });

  it("aborts cleanly without disconnecting when cancelled before a connection succeeded", () => {
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: true,
        manuallyDisconnected: false,
        reconnectedConnected: false,
      }),
      "abort_retry"
    );
  });

  it("exits both stage and terminal back to devices when active host is cleared", () => {
    assert.equal(nextSectionAfterHostCleared("stage"), "devices");
    assert.equal(nextSectionAfterHostCleared("terminal"), "devices");
    assert.equal(nextSectionAfterHostCleared("devices"), "devices");
    assert.equal(nextSectionAfterHostCleared("settings"), "settings");
    assert.equal(nextSectionAfterHostCleared("files"), "files");
  });

  it("detects orphan stage in main window when either host or target is missing", () => {
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      true
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: true,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      true
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: true,
        hasHandoffHold: false,
      }),
      false
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: true,
      }),
      false
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: false,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      false
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: true,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      false
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "devices",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      false
    );
  });

  it("blocks zero-frame direct_p2p relay failover in onReconnect before 5000ms elapsed", () => {
    assert.equal(ZERO_FRAME_RECONNECT_RELAY_FAILOVER_MIN_ELAPSED_MS, 5000);
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 0,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 3540,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 4999,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: Number.NaN,
      }),
      false
    );
  });

  it("allows zero-frame direct_p2p relay failover at >= 5000ms only when still zero-frame", () => {
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 5000,
      }),
      true
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 8200,
      }),
      true
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "official_relay",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 6000,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: true,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 6000,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 1,
        lastSeq: 0,
        elapsedMs: 6000,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 1,
        elapsedMs: 6000,
      }),
      false
    );
  });

  it("tc_003_zero_frame_watchdog_distinguishes_healthy_lan_vs_dead_wan", () => {
    // Healthy 4ms LAN TCP control plane with 0 frames must NEVER be torn down to Relay
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 8500,
        isLanDirect: true,
        liveRttMs: 4,
        lastPongAgeMs: 400,
        controlPlaneHealthy: true,
      }),
      false
    );
    // Dead WAN (no live RTT / not LAN) at >= 5000ms still allows relay failover
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 5500,
        isLanDirect: false,
        liveRttMs: 0,
        controlPlaneHealthy: false,
      }),
      true
    );
  });

  it("tc_005_manual_disconnect_or_back_clears_cross_window_auto_reconnect", () => {
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: true,
        manuallyDisconnected: true,
        reconnectedConnected: true,
      }),
      "disconnect_stale"
    );
    assert.equal(
      resolveReconnectCompletionAction({
        cancelled: true,
        manuallyDisconnected: true,
        reconnectedConnected: false,
      }),
      "abort_retry"
    );
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
      }),
      true
    );
  });

  it("tc_035_mobile_background_pause_preserves_stage_session_for_auto_resume", () => {
    assert.equal(
      shouldAutoExitOrphanStage({
        isMainWindow: true,
        isStandalone: false,
        activeSection: "stage",
        hasActiveHost: false,
        hasActiveTarget: false,
        hasPendingStageConnect: false,
        hasHandoffHold: false,
        isBackgroundPaused: true,
      }),
      false
    );
  });

  it("tc_039_low_rtt_idle_desktop_never_triggers_false_mid_session_stall_recovery", () => {
    // Hidden/occluded tab with rAF paused must NEVER trigger mid-session stall recovery
    assert.equal(
      shouldTriggerMidSessionStallRecovery({
        pageVisible: false,
        waitingForKey: false,
        recentPacketsWithoutRender: true,
        consecutiveStallTicks: 5,
        liveRttMs: 6,
      }),
      false
    );
    // Low-RTT idle static desktop must NEVER trigger false stall reconnect
    assert.equal(
      shouldTriggerMidSessionStallRecovery({
        pageVisible: true,
        waitingForKey: false,
        recentPacketsWithoutRender: true,
        consecutiveStallTicks: 4,
        liveRttMs: 8,
        hasRecentFrameOrIdleStatic: true,
      }),
      false
    );
    // Waiting for keyframe within first 3s must not trigger stall recovery
    assert.equal(
      shouldTriggerMidSessionStallRecovery({
        pageVisible: true,
        waitingForKey: true,
        waitingForKeyElapsedMs: 1500,
        recentPacketsWithoutRender: true,
        consecutiveStallTicks: 4,
      }),
      false
    );
    // Real visible stuck renderer >= 3 ticks DOES trigger recovery
    assert.equal(
      shouldTriggerMidSessionStallRecovery({
        pageVisible: true,
        waitingForKey: false,
        recentPacketsWithoutRender: true,
        consecutiveStallTicks: 3,
      }),
      true
    );
  });

  it("tc_063_direct_network_lan_literal_and_app_tsx_s01_contract", async () => {
    // Blind Spot #1: Pin exact `DirectNetwork` union (`"lan" | "routed_lan" | "overlay" | "wan" | "other"`),
    // ensuring `"lan"` activates S01 healthy-LAN zero-frame protection while `"wan"`/`"other"` escalate,
    // and statically guard `App.tsx` against non-existent `"physical_lan"` literals or 2-arg
    // `requestRemoteKeyframe(hostId, ...)` regressions.
    const lanNet: DirectNetwork = "lan";
    const wanNet: DirectNetwork = "wan";
    const otherNet: DirectNetwork = "other";

    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 9000,
        isLanDirect: lanNet === "lan",
        liveRttMs: 4,
        lastPongAgeMs: 250,
        controlPlaneHealthy: true,
      }),
      false
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 6000,
        isLanDirect: (wanNet as string) === "lan",
        liveRttMs: 4,
        lastPongAgeMs: 250,
        controlPlaneHealthy: true,
      }),
      true
    );
    assert.equal(
      shouldEscalateZeroFrameReconnectToRelay({
        transportKind: "direct_p2p",
        hasFirstFrame: false,
        renderedFrames: 0,
        lastSeq: 0,
        elapsedMs: 6000,
        isLanDirect: (otherNet as string) === "lan",
        liveRttMs: 4,
        lastPongAgeMs: 250,
        controlPlaneHealthy: true,
      }),
      true
    );

    const NODE_FS_SPEC: string = "node:fs";
    const NODE_URL_SPEC: string = "node:url";
    const fsMod = (await import(NODE_FS_SPEC)) as {
      readFileSync: (p: string, enc: string) => string;
    };
    const urlMod = (await import(NODE_URL_SPEC)) as {
      fileURLToPath: (u: URL) => string;
    };
    const appPath = urlMod.fileURLToPath(new URL("../App.tsx", import.meta.url));
    const appSrc = fsMod.readFileSync(appPath, "utf8");
    assert.equal(
      appSrc.includes('"physical_lan"') || appSrc.includes("'physical_lan'"),
      false,
      "App.tsx must use DirectNetwork literal \"lan\", never non-existent \"physical_lan\""
    );
    const twoArgKeyframeCall = /requestRemoteKeyframe\([^,)]+,[^)]+\)/.test(appSrc);
    assert.equal(
      twoArgKeyframeCall,
      false,
      "App.tsx must call remoteApi.requestRemoteKeyframe(hostId) with exactly 1 argument"
    );
  });
});
