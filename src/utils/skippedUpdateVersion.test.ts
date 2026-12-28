interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(
  NODE_TEST_SPEC
)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  clearLastStartupUpdatePrompt,
  clearSkippedUpdateVersion,
  isUpdateVersionSkipped,
  loadLastStartupUpdatePromptAtMs,
  loadSkippedUpdateVersion,
  normalizeUpdateVersionTag,
  recordStartupUpdatePromptShown,
  saveSkippedUpdateVersion,
  shouldSuppressStartupUpdatePrompt,
  SKIPPED_UPDATE_VERSION_STORAGE_KEY,
  STABLE_UPDATE_PROMPT_COOLDOWN_MS,
  type StorageLike,
} from "./skippedUpdateVersion.ts";

function createMemoryStorage(): StorageLike {
  const map = new Map<string, string>();
  return {
    getItem(key: string) {
      return map.has(key) ? (map.get(key) ?? null) : null;
    },
    setItem(key: string, value: string) {
      map.set(key, value);
    },
    removeItem(key: string) {
      map.delete(key);
    },
  };
}

function createThrowingStorage(): StorageLike {
  return {
    getItem() {
      throw new Error("read denied");
    },
    setItem() {
      throw new Error("write denied");
    },
    removeItem() {
      throw new Error("remove denied");
    },
  };
}

await describe("skippedUpdateVersion", async () => {
  await it("normalizes version tags consistently", () => {
    assert.equal(normalizeUpdateVersionTag("v0.1.9.020"), "0.1.9.020");
    assert.equal(normalizeUpdateVersionTag("V0.1.9.020"), "0.1.9.020");
    assert.equal(normalizeUpdateVersionTag(" 0.1.9.020 "), "0.1.9.020");
    assert.equal(normalizeUpdateVersionTag("  v 0.1.9.020 "), "0.1.9.020");
    assert.equal(normalizeUpdateVersionTag(""), "");
    assert.equal(normalizeUpdateVersionTag(null), "");
    assert.equal(normalizeUpdateVersionTag(undefined), "");
  });

  await it("persists, loads, and clears skipped version with storage resilience", () => {
    const storage = createMemoryStorage();
    assert.equal(loadSkippedUpdateVersion(storage), null);

    const saved = saveSkippedUpdateVersion("v0.1.9.020", storage);
    assert.equal(saved, "0.1.9.020");
    assert.equal(storage.getItem(SKIPPED_UPDATE_VERSION_STORAGE_KEY), "0.1.9.020");
    assert.equal(loadSkippedUpdateVersion(storage), "0.1.9.020");

    assert.equal(saveSkippedUpdateVersion("   ", storage), null);
    assert.equal(loadSkippedUpdateVersion(storage), "0.1.9.020");

    clearSkippedUpdateVersion(storage);
    assert.equal(loadSkippedUpdateVersion(storage), null);

    const broken = createThrowingStorage();
    assert.equal(loadSkippedUpdateVersion(broken), null);
    assert.equal(saveSkippedUpdateVersion("v0.1.9.020", broken), "0.1.9.020");
    clearSkippedUpdateVersion(broken);
  });

  await it("matches exact skipped version and resumes prompting on newer versions", () => {
    assert.equal(isUpdateVersionSkipped("0.1.9.020", "v0.1.9.020"), true);
    assert.equal(isUpdateVersionSkipped("v0.1.9.020", "0.1.9.020"), true);
    assert.equal(isUpdateVersionSkipped("0.1.9.021", "0.1.9.020"), false);
    assert.equal(isUpdateVersionSkipped("", "0.1.9.020"), false);
    assert.equal(isUpdateVersionSkipped("0.1.9.020", null), false);

    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.020",
        skippedVersion: "v0.1.9.020",
      }),
      true
    );
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.021",
        skippedVersion: "0.1.9.020",
      }),
      false
    );
  });

  await it("never suppresses forced official updates and respects rollback suppression", () => {
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.020",
        skippedVersion: "0.1.9.020",
        rollbackSuppressedVersions: ["v0.1.9.020"],
        forcedOfficialUpdate: true,
      }),
      false
    );
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.022",
        skippedVersion: null,
        rollbackSuppressedVersions: ["v0.1.9.022"],
      }),
      true
    );
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.023",
        skippedVersion: null,
        rollbackSuppressedVersions: ["v0.1.9.022"],
      }),
      false
    );
  });

  await it("enforces quiet mode and 7-day stable cooldown while allowing dev and major updates", () => {
    const storage = createMemoryStorage();
    const t0 = 1_700_000_000_000;
    recordStartupUpdatePromptShown("0.1.9.039", t0, storage);
    assert.equal(loadLastStartupUpdatePromptAtMs(storage), t0);

    // Quiet mode suppresses non-forced startup prompts on both channels
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.040",
        skippedVersion: null,
        updateChannel: "dev",
        updatePromptMode: "quiet",
      }),
      true
    );
    // Forced updates always break through quiet mode and cooldown
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.040",
        skippedVersion: null,
        updateChannel: "stable",
        updatePromptMode: "quiet",
        lastPromptShownAtMs: t0,
        nowMs: t0 + 1000,
        forcedOfficialUpdate: true,
      }),
      false
    );
    // Stable channel suppresses non-major prompts inside 7-day cooldown
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.040",
        skippedVersion: null,
        updateChannel: "stable",
        updatePromptMode: "normal",
        isMajorBaselineUpdate: false,
        lastPromptShownAtMs: t0,
        nowMs: t0 + STABLE_UPDATE_PROMPT_COOLDOWN_MS - 1000,
      }),
      true
    );
    // Stable channel prompts again after 7-day cooldown expires
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.040",
        skippedVersion: null,
        updateChannel: "stable",
        updatePromptMode: "normal",
        isMajorBaselineUpdate: false,
        lastPromptShownAtMs: t0,
        nowMs: t0 + STABLE_UPDATE_PROMPT_COOLDOWN_MS + 1000,
      }),
      false
    );
    // Major baseline update bypasses stable cooldown
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.2.0.001",
        skippedVersion: null,
        updateChannel: "stable",
        updatePromptMode: "normal",
        isMajorBaselineUpdate: true,
        lastPromptShownAtMs: t0,
        nowMs: t0 + 1000,
      }),
      false
    );
    // Dev channel prompts immediately without 7-day cooldown
    assert.equal(
      shouldSuppressStartupUpdatePrompt({
        latestVersion: "0.1.9.040",
        skippedVersion: null,
        updateChannel: "dev",
        updatePromptMode: "normal",
        lastPromptShownAtMs: t0,
        nowMs: t0 + 1000,
      }),
      false
    );

    clearLastStartupUpdatePrompt(storage);
    assert.equal(loadLastStartupUpdatePromptAtMs(storage), null);
  });
});
