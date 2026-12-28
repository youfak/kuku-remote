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

import type { RemoteHostUpdateStatus } from "../types/remote.ts";
import {
  buildCompletedRemoteHostOtaStatus,
  getRemoteHostOtaStageLabel,
  isExpectedHandoffDisconnectError,
  isRemoteHostOtaActive,
  isRemoteHostOtaIndeterminate,
  mergeRemoteHostUpdateStatus,
} from "./remoteHostOta.ts";

function makeStatus(overrides: Partial<RemoteHostUpdateStatus> = {}): RemoteHostUpdateStatus {
  return {
    host_id: "host-1",
    current_version: "0.1.9.009",
    latest_version: "0.1.9.010",
    update_mode: "full_installer",
    stage: "available",
    percent: 0,
    file_size_bytes: 12_345_678,
    changelog: "Release notes",
    detail: "",
    ...overrides,
  };
}

const tMock = (key: string): string => key;

describe("remoteHostOta", () => {
  it("treats downloading, verifying, applying, handoff_ready, preparing, and installing as active", () => {
    for (const stage of [
      "checking",
      "downloading",
      "verifying",
      "staging",
      "preparing",
      "applying",
      "installing",
      "handoff",
      "handoff_ready",
      "restarting",
      "in_progress",
    ]) {
      assert.equal(isRemoteHostOtaActive(makeStatus({ stage })), true, stage);
    }
    assert.equal(isRemoteHostOtaActive(makeStatus({ stage: "available" })), false);
    assert.equal(isRemoteHostOtaActive(makeStatus({ stage: "applied" })), false);
    assert.equal(isRemoteHostOtaActive(makeStatus({ stage: "error" })), false);
  });

  it("shows indeterminate animated loading whenever active/triggering and percent <= 0", () => {
    assert.equal(isRemoteHostOtaIndeterminate(makeStatus({ stage: "available", percent: 0 }), false), false);
    assert.equal(isRemoteHostOtaIndeterminate(makeStatus({ stage: "available", percent: 0 }), true), true);
    assert.equal(isRemoteHostOtaIndeterminate(makeStatus({ stage: "downloading", percent: 0 }), false), true);
    assert.equal(isRemoteHostOtaIndeterminate(makeStatus({ stage: "downloading", percent: 28 }), true), false);
    assert.equal(isRemoteHostOtaIndeterminate(makeStatus({ stage: "error", percent: 0 }), false), false);
  });

  it("preserves changelog, version, and file size across streamed intermediate updates", () => {
    const prev = makeStatus({
      current_version: "0.1.9.009",
      latest_version: "0.1.9.010",
      file_size_bytes: 42_000_000,
      changelog: "Fixes & QoS v3",
    });
    const streamed = makeStatus({
      current_version: "",
      latest_version: null,
      file_size_bytes: 0,
      changelog: null,
      stage: "downloading",
      percent: 45,
      detail: "Downloading update (18.9 / 40.1 MB)",
    });
    const merged = mergeRemoteHostUpdateStatus(prev, streamed);
    assert.equal(merged.current_version, "0.1.9.009");
    assert.equal(merged.latest_version, "0.1.9.010");
    assert.equal(merged.file_size_bytes, 42_000_000);
    assert.equal(merged.changelog, "Fixes & QoS v3");
    assert.equal(merged.percent, 45);
    assert.equal(merged.detail, "Downloading update (18.9 / 40.1 MB)");
  });

  it("resolves active, detail-rich, handoff_ready, and available labels cleanly", () => {
    assert.equal(
      getRemoteHostOtaStageLabel(
        makeStatus({ stage: "downloading", detail: "12.0 / 40.0 MB" }),
        tMock
      ),
      "12.0 / 40.0 MB"
    );
    assert.equal(
      getRemoteHostOtaStageLabel(makeStatus({ stage: "handoff_ready", detail: "" }), tMock),
      "stage.hostOtaStageHandoff"
    );
    assert.equal(
      getRemoteHostOtaStageLabel(makeStatus({ stage: "available", detail: "" }), tMock),
      "stage.hostOtaUpdatingBtn"
    );
  });

  it("prevents late disconnect errors from clobbering handoff_ready and builds completed status", () => {
    const handoff = makeStatus({
      stage: "handoff_ready",
      percent: 100,
      latest_version: "0.1.9.036",
    });
    const lateErr = makeStatus({
      stage: "error",
      percent: 0,
      detail: "remote connection closed while awaiting RPC",
    });
    const merged = mergeRemoteHostUpdateStatus(handoff, lateErr);
    assert.equal(merged.stage, "handoff_ready");
    assert.equal(merged.percent, 100);

    for (const activeApplyStage of ["applying", "installing"]) {
      const prevApply = makeStatus({ stage: activeApplyStage, percent: 90 });
      const discAfter = mergeRemoteHostUpdateStatus(prevApply, lateErr);
      assert.equal(discAfter.stage, activeApplyStage, activeApplyStage);
      const realErr = makeStatus({ stage: "error", percent: 0, detail: "insufficient disk space" });
      const realAfter = mergeRemoteHostUpdateStatus(prevApply, realErr);
      assert.equal(realAfter.stage, "error", `${activeApplyStage} must allow real error`);
    }

    assert.equal(isExpectedHandoffDisconnectError("remote connection closed while awaiting RPC"), true);
    assert.equal(isExpectedHandoffDisconnectError("\u7b49\u5f85\u88ab\u63a7\u7aef\u54cd\u5e94\u65f6\u8fde\u63a5\u5df2\u65ad\u5f00\uff0c\u8bf7\u91cd\u8bd5"), true);
    assert.equal(isExpectedHandoffDisconnectError("insufficient disk space"), false);

    const done = buildCompletedRemoteHostOtaStatus(handoff, "host-1", "0.1.9.036");
    assert.equal(done.stage, "done");
    assert.equal(done.percent, 100);
    assert.equal(done.current_version, "0.1.9.036");
    assert.equal(done.latest_version, null);
    assert.equal(done.update_mode, "none");
  });
});
