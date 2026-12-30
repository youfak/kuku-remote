interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
  beforeEach(fn: () => void): void;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
  rejects(fn: () => Promise<unknown>, regExp?: RegExp): Promise<void>;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";
const { describe, it, beforeEach } = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  applySyncedSessionPrefsBundleToLocal,
  buildSyncedSessionPrefsEnvelope,
  decryptSyncedSessionPrefsEnvelope,
  sanitizeSyncedSessionPrefsBundle,
  sanitizeSyncedSessionPrefsEnvelope,
} from "./sessionPrefsCloudSync.ts";
import { loadStageDisplayPreferencesStore, saveStageDisplayPreferences } from "./stageViewportPreferences.ts";
import {
  commitDisplayResolutionPolicyChoice,
  getSavedDisplayResolutionPolicy,
} from "./displayResolutionPolicy.ts";

function installMockLocalStorage() {
  const map = new Map<string, string>();
  const mockStorage = {
    getItem: (k: string) => (map.has(k) ? map.get(k)! : null),
    setItem: (k: string, v: string) => {
      map.set(k, String(v));
    },
    removeItem: (k: string) => {
      map.delete(k);
    },
    clear: () => {
      map.clear();
    },
    key: (i: number) => Array.from(map.keys())[i] ?? null,
    get length() {
      return map.size;
    },
  };
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: mockStorage,
  });
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: {
      localStorage: mockStorage,
      dispatchEvent: () => true,
    },
  });
}

describe("sessionPrefsCloudSync sanitization, encryption & local apply", () => {
  beforeEach(() => {
    installMockLocalStorage();
  });

  it("sanitizes untrusted cloud bundles: clamps out-of-range fields, drops invalid entries, caps at 64", () => {
    assert.equal(sanitizeSyncedSessionPrefsBundle(null), undefined);
    assert.equal(sanitizeSyncedSessionPrefsBundle("invalid"), undefined);

    const stageByHost: Record<string, unknown> = {};
    for (let i = 0; i < 80; i++) {
      stageByHost[`host-${i}`] = {
        qualityPreset: "ultra",
        preferredCodec: "hevc",
        fps: i === 79 ? 999 : i === 78 ? 1 : 60,
        customBitrateMbps: i === 79 ? 9999 : 0.01,
        customPhysicalScale: i === 79 ? 50 : 0.05,
        viewMode: "original",
        updatedAtMs: 1000 + i,
      };
    }

    const sanitized = sanitizeSyncedSessionPrefsBundle({
      v: 1,
      stageByHost,
      resolutionByKey: {
        "valid-key": { mode: "on_connect", width: 2560, height: 1440, scalePercent: 999, updatedAtMs: 500 },
        "zero-width": { mode: "on_connect", width: 0, height: 1080, updatedAtMs: 999 },
        "neg-height": { mode: "on_connect", width: 1920, height: -10, updatedAtMs: 999 },
      },
      scaleByKey: {
        "scale-valid": { scalePercent: 25, updatedAtMs: 300 },
      },
      deletedResolutionKeys: {
        "del-1": 12345,
        "del-bad": -5,
      },
    });
    assert.ok(sanitized);
    // Cap at 64 keeping the NEWEST updatedAtMs entries (host-16..host-79)
    assert.equal(Object.keys(sanitized.stageByHost).length, 64);
    assert.ok(sanitized.stageByHost["host-79"]);
    assert.equal(sanitized.stageByHost["host-0"], undefined);
    // Clamped bounds
    assert.equal(sanitized.stageByHost["host-79"].fps, 240);
    assert.equal(sanitized.stageByHost["host-78"].fps, 5);
    assert.equal(sanitized.stageByHost["host-79"].customBitrateMbps, 200);
    assert.equal(sanitized.stageByHost["host-78"].customBitrateMbps, 0.2);
    assert.equal(sanitized.stageByHost["host-79"].customPhysicalScale, 8);
    assert.equal(sanitized.stageByHost["host-78"].customPhysicalScale, 0.25);
    // Invalid resolutions dropped, valid resolution scale clamped to <= 500
    assert.equal(Object.keys(sanitized.resolutionByKey).length, 1);
    assert.equal(sanitized.resolutionByKey["valid-key"].scalePercent, 500);
    // Invalid negative tombstone dropped
    assert.deepEqual(sanitized.deletedResolutionKeys, { "del-1": 12345 });
  });

  it("sanitizes envelopes and rejects oversized or malformed encryptedBundle values", () => {
    assert.equal(sanitizeSyncedSessionPrefsEnvelope(null), undefined);
    assert.equal(sanitizeSyncedSessionPrefsEnvelope({ enabled: "yes" }), undefined);

    const env = sanitizeSyncedSessionPrefsEnvelope({
      enabled: true,
      authMode: "unknown_mode",
      updatedAtMs: 4200,
      encryptedBundle: "not-a-valid-prefix",
    });
    assert.ok(env);
    assert.equal(env.authMode, "passphrase");
    assert.equal(env.encryptedBundle, undefined);

    // Oversized > 22_000 chars encryptedBundle is stripped
    const huge = sanitizeSyncedSessionPrefsEnvelope({
      enabled: true,
      authMode: "passphrase",
      updatedAtMs: 4200,
      encryptedBundle: "kuku-prefs://enc1/" + "a".repeat(25_000),
    });
    assert.ok(huge);
    assert.equal(huge.encryptedBundle, undefined);
  });

  it("builds encrypted passphrase envelope, fails closed on wrong passphrase, and applies decrypted bundle locally", async () => {
    saveStageDisplayPreferences(
      "host-cloud-1",
      {
        qualityPreset: "ultra",
        userStreamFps: 120,
        preferYuv444: true,
        scaleMode: "actual_1_1",
      },
      1_750_000_000_000
    );
    commitDisplayResolutionPolicyChoice({
      hostId: "host-cloud-1",
      targetId: "display-0",
      scope: "on_connect",
      spec: {
        kind: "fixed",
        width: 2560,
        height: 1440,
        hiDpi: true,
      },
    });

    const disabled = await buildSyncedSessionPrefsEnvelope({
      enabled: false,
      authMode: "passphrase",
    });
    assert.equal(disabled.enabled, false);
    assert.equal(disabled.encryptedBundle, undefined);
    assert.equal(disabled.bundle, undefined);

    const encryptedEnv = await buildSyncedSessionPrefsEnvelope({
      enabled: true,
      authMode: "passphrase",
      passphrase: "Sync-Passphrase-2026!",
    });
    assert.equal(encryptedEnv.enabled, true);
    assert.ok(encryptedEnv.encryptedBundle);
    assert.equal(encryptedEnv.bundle, undefined);

    // Wrong passphrase fails closed
    await assert.rejects(
      () => decryptSyncedSessionPrefsEnvelope(encryptedEnv, "Wrong-Passphrase"),
      /SESSION_PREFS_DECRYPT_FAILED/
    );
    // Missing encryptedBundle fails closed
    await assert.rejects(
      () => decryptSyncedSessionPrefsEnvelope({ enabled: true, authMode: "passphrase", updatedAtMs: 1 }, "Sync-Passphrase-2026!"),
      /SESSION_PREFS_DECRYPT_FAILED/
    );

    const decrypted = await decryptSyncedSessionPrefsEnvelope(
      encryptedEnv,
      "Sync-Passphrase-2026!"
    );
    assert.equal(decrypted.stageByHost["host-cloud-1"]?.fps, 120);

    // Clear localStorage (simulating fresh secondary device) and apply decrypted bundle
    installMockLocalStorage();
    const changed = applySyncedSessionPrefsBundleToLocal(decrypted);
    assert.equal(changed, true);
    const restoredStage = loadStageDisplayPreferencesStore().byHost["host-cloud-1"];
    assert.equal(restoredStage?.userStreamFps, 120);
    assert.equal(restoredStage?.preferYuv444, true);
    const restoredRes = getSavedDisplayResolutionPolicy("host-cloud-1", "display-0");
    assert.equal(restoredRes?.width, 2560);
    assert.equal(restoredRes?.height, 1440);
  });
});
