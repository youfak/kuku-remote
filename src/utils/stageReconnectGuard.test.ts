import {
  nextSectionAfterHostCleared,
  resolveReconnectCompletionAction,
  shouldAutoExitOrphanStage,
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
});
