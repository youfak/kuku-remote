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

import type { LocalClipboardBundle, RemoteClipboardBundle } from "../types/remote.ts";
import {
  DEFAULT_CLIPBOARD_FOCUS_COOLDOWN_MS,
  decodedBase64ByteLength,
  evaluateSmartClipboardEntrySync,
  formatClipboardRelativeAge,
  isLinuxDesktopClient,
  LINUX_BLUR_CLIPBOARD_COOLDOWN_MS,
  LINUX_WAYLAND_CLIPBOARD_FOCUS_COOLDOWN_MS,
  MAX_CLIPBOARD_IMAGE_PNG_BYTES,
  shouldReadLocalClipboardOnStageBlur,
  shouldRunFocusSmartClipboardReconcile,
  shouldShowAutoClipSyncedToast,
  shouldSkipDuplicateRemoteClipboardText,
  normalizeSmartClipboardWindowMinutes,
  resolveClipboardAgeMs,
} from "./smartClipboard.ts";
import {
  loadStageShortcutPreferences,
  saveStageShortcutPreferences,
} from "./stageViewportPreferences.ts";

function installMockStorage(): Map<string, string> {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    writable: true,
    value: {
      localStorage: {
        getItem: (k: string) => (store.has(k) ? (store.get(k) ?? null) : null),
        setItem: (k: string, v: string) => {
          store.set(k, String(v));
        },
        removeItem: (k: string) => {
          store.delete(k);
        },
      },
      dispatchEvent: () => true,
    },
  });
  Object.defineProperty(globalThis, "CustomEvent", {
    configurable: true,
    writable: true,
    value: class MockCustomEvent {
      type: string;
      detail: unknown;
      constructor(type: string, init?: { detail?: unknown }) {
        this.type = type;
        this.detail = init?.detail;
      }
    },
  });
  return store;
}

function makeLocalText(
  text: string,
  opts?: { seq?: number; updatedAtMs?: number; ageMs?: number | null }
): LocalClipboardBundle {
  return {
    kind: text ? "text" : "empty",
    text,
    files: [],
    seq: opts?.seq ?? 1,
    updatedAtMs: opts?.updatedAtMs ?? 0,
    ageMs: opts?.ageMs ?? null,
  };
}

function makeRemoteText(
  text: string,
  opts?: { seq?: number; updatedAtMs?: number; ageMs?: number | null }
): RemoteClipboardBundle {
  return {
    kind: text ? "text" : "empty",
    text,
    files: [],
    seq: opts?.seq ?? 1,
    updatedAtMs: opts?.updatedAtMs ?? 0,
    ageMs: opts?.ageMs ?? null,
  };
}

await describe("Smart Clipboard Timestamp & Entry Reconciliation", async () => {
  await it("defaults smartClipboardEnabled=true and smartClipboardWindowMinutes=5 in stage preferences", () => {
    installMockStorage();
    const defaults = loadStageShortcutPreferences();
    assert.equal(defaults.smartClipboardEnabled, true);
    assert.equal(defaults.smartClipboardWindowMinutes, 5);

    const updated = saveStageShortcutPreferences({
      smartClipboardEnabled: false,
      smartClipboardWindowMinutes: 15,
    });
    assert.equal(updated.smartClipboardEnabled, false);
    assert.equal(updated.smartClipboardWindowMinutes, 15);
    assert.equal(normalizeSmartClipboardWindowMinutes(999, 5), 5);
    assert.equal(normalizeSmartClipboardWindowMinutes(0, 5), 0);
  });

  await it("pushes newer local clipboard text on entry when within 5-minute freshness window", () => {
    const nowMs = 1_800_000_000_000;
    const res = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: makeLocalText("local-fresh-url", { ageMs: 4_000, updatedAtMs: nowMs - 4_000 }),
      remote: makeRemoteText("remote-older-text", { ageMs: 42_000, updatedAtMs: nowMs - 42_000 }),
      nowMs,
    });
    assert.equal(res.action, "push_local_text");
    if (res.action === "push_local_text") {
      assert.equal(res.text, "local-fresh-url");
      assert.equal(res.ageMs, 4_000);
    }
  });

  await it("pulls newer remote clipboard text on entry and remains immune to host clock skew", () => {
    const nowMs = 1_800_000_000_000;
    // Simulate remote system clock skewed 10 minutes BEHIND local wall clock,
    // while source-measured `ageMs` accurately proves remote was copied 3s ago vs local 50s ago!
    const res = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: makeLocalText("local-50s-ago", {
        updatedAtMs: nowMs - 50_000,
        ageMs: 50_000,
      }),
      remote: makeRemoteText("remote-3s-ago", {
        updatedAtMs: nowMs - 603_000,
        ageMs: 3_000,
      }),
      nowMs,
    });
    assert.equal(res.action, "pull_remote_text");
    if (res.action === "pull_remote_text") {
      assert.equal(res.text, "remote-3s-ago");
      assert.equal(res.ageMs, 3_000);
    }
  });

  await it("skips stale clipboards outside freshness window unless windowMinutes === 0 (unlimited)", () => {
    const nowMs = 1_800_000_000_000;
    const staleLocal = makeLocalText("copied-20m-ago", { ageMs: 20 * 60_000 });
    const emptyRemote = makeRemoteText("", { seq: 0 });

    const blocked5m = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: staleLocal,
      remote: emptyRemote,
      nowMs,
    });
    assert.equal(blocked5m.action, "none");
    if (blocked5m.action === "none") {
      assert.equal(blocked5m.reason, "outside_freshness_window");
    }

    const allowedUnlimited = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 0,
      viewOnly: false,
      supportsFileClipboard: true,
      local: staleLocal,
      remote: emptyRemote,
      nowMs,
    });
    assert.equal(allowedUnlimited.action, "push_local_text");
  });

  await it("suppresses echo when both sides already match or signature was already reconciled", () => {
    const nowMs = 1_800_000_000_000;
    const equalRes = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: makeLocalText("identical-code", { ageMs: 10_000 }),
      remote: makeRemoteText("identical-code", { ageMs: 2_000 }),
      nowMs,
    });
    assert.equal(equalRes.action, "none");
    if (equalRes.action === "none") {
      assert.equal(equalRes.reason, "already_equal");
    }

    const firstPush = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: makeLocalText("copy-once", { ageMs: 3_000 }),
      remote: makeRemoteText("old", { ageMs: 120_000 }),
      nowMs,
    });
    assert.equal(firstPush.action, "push_local_text");
    if (firstPush.action === "push_local_text") {
      const secondFocus = evaluateSmartClipboardEntrySync({
        enabled: true,
        windowMinutes: 5,
        viewOnly: false,
        supportsFileClipboard: true,
        local: makeLocalText("copy-once", { ageMs: 8_000 }),
        remote: makeRemoteText("old", { ageMs: 125_000 }),
        nowMs: nowMs + 5_000,
        lastReconciledSignature: firstPush.signature,
      });
      assert.equal(secondFocus.action, "none");
      if (secondFocus.action === "none") {
        assert.equal(secondFocus.reason, "already_synced_signature");
      }
    }
  });

  await it("prompts lightweight confirmation banner for file clipboards on entry instead of silent background transfer", () => {
    const nowMs = 1_800_000_000_000;
    const localFiles: LocalClipboardBundle = {
      kind: "files",
      text: "",
      files: [
        {
          localPath: "/Users/demo/video.mp4",
          name: "video.mp4",
          sizeBytes: 42 * 1024 * 1024,
          isDir: false,
        },
      ],
      seq: 9,
      ageMs: 6_000,
    };
    const res = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: localFiles,
      remote: makeRemoteText("older-text", { ageMs: 40_000 }),
      nowMs,
    });
    assert.equal(res.action, "prompt_local_files");
    if (res.action === "prompt_local_files") {
      assert.equal(res.files.length, 1);
      assert.equal(res.totalBytes, 42 * 1024 * 1024);
    }
  });

  await it("never mutates remote clipboard in viewOnly mode while still allowing newer remote pull", () => {
    const nowMs = 1_800_000_000_000;
    const blockedPush = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: true,
      supportsFileClipboard: true,
      local: makeLocalText("local-only", { ageMs: 2_000 }),
      remote: makeRemoteText("", { seq: 0 }),
      nowMs,
    });
    assert.equal(blockedPush.action, "none");

    const allowedPull = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: true,
      supportsFileClipboard: true,
      local: makeLocalText("local-newer-but-viewonly", { ageMs: 2_000 }),
      remote: makeRemoteText("remote-allowed", { ageMs: 15_000 }),
      nowMs,
    });
    assert.equal(allowedPull.action, "pull_remote_text");
  });

  await it("uses inferredLocalAgeMs fallback and formats localized relative ages cleanly", () => {
    const nowMs = 1_800_000_000_000;
    const mockT = (key: string, params?: Record<string, string | number>) =>
      params && "count" in params ? `${key}:${params.count}` : key;
    assert.equal(resolveClipboardAgeMs({ updatedAtMs: 0, ageMs: null }, nowMs, 3_500), 3_500);
    assert.equal(formatClipboardRelativeAge(1_200, mockT), "stage.clipAgeJustNow");
    assert.equal(formatClipboardRelativeAge(15_000, mockT), "stage.clipAgeSeconds:15");
    assert.equal(formatClipboardRelativeAge(180_000, mockT), "stage.clipAgeMinutes:3");
  });

  await it("pushes newer local clipboard image and pulls newer remote clipboard image within window", () => {
    const nowMs = 1_800_000_000_000;
    const pngA = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const pngB = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    const pushDecision = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: {
        kind: "image",
        text: "",
        imagePngBase64: pngA,
        imageSha256: "sha-local-a",
        files: [],
        seq: 11,
        ageMs: 3_000,
      } satisfies LocalClipboardBundle,
      remote: makeRemoteText("older-remote-text", { ageMs: 60_000 }),
      nowMs,
    });
    assert.equal(pushDecision.action, "push_local_image");
    if (pushDecision.action === "push_local_image") {
      assert.equal(pushDecision.imagePngBase64, pngA);
      assert.equal(pushDecision.imageSha256, "sha-local-a");
    }

    const pullDecision = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: makeLocalText("older-local-text", { ageMs: 90_000 }),
      remote: {
        kind: "image",
        text: "",
        imagePngBase64: pngB,
        files: [],
        seq: 22,
        ageMs: 4_000,
      } satisfies RemoteClipboardBundle,
      nowMs,
    });
    assert.equal(pullDecision.action, "pull_remote_image");
    if (pullDecision.action === "pull_remote_image") {
      assert.equal(pullDecision.imagePngBase64, pngB);
    }
  });

  await it("skips sync with already_equal when local and remote clipboard images match", () => {
    const nowMs = 1_800_000_000_000;
    const pngSame = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const res = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: {
        kind: "image",
        text: "",
        imagePngBase64: pngSame,
        imageSha256: "sha-same",
        files: [],
        seq: 12,
        ageMs: 2_000,
      } satisfies LocalClipboardBundle,
      remote: {
        kind: "image",
        text: "",
        imagePngBase64: pngSame,
        files: [],
        seq: 30,
        ageMs: 5_000,
      } satisfies RemoteClipboardBundle,
      nowMs,
    });
    assert.equal(res.action, "none");
    if (res.action === "none") {
      assert.equal(res.reason, "already_equal");
    }
  });

  await it("calculates padded base64 byte lengths accurately at exact 4 MiB boundary", () => {
    // 4,194,304 bytes encodes to ceil(4194304/3)*4 = 5,592,408 base64 chars with "==" padding.
    const exact4MibB64 = `${"A".repeat(5_592_406)}==`;
    assert.equal(decodedBase64ByteLength(exact4MibB64), MAX_CLIPBOARD_IMAGE_PNG_BYTES);

    // 4,194,305 bytes (mod 3 == 2) encodes to 5,592,408 base64 chars with "=" padding.
    const over4MibB64 = `${"A".repeat(5_592_407)}=`;
    assert.equal(decodedBase64ByteLength(over4MibB64), MAX_CLIPBOARD_IMAGE_PNG_BYTES + 1);
    assert.ok(decodedBase64ByteLength(over4MibB64) > MAX_CLIPBOARD_IMAGE_PNG_BYTES);
  });

  await it("treats matching imageSha256 with identical PNG base64 as already_equal", () => {
    const nowMs = 1_800_000_000_000;
    const pngSame = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const res = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: {
        kind: "image",
        text: "",
        imagePngBase64: pngSame,
        imageSha256: "abc123",
        files: [],
        seq: 15,
        ageMs: 1_000,
      } satisfies LocalClipboardBundle,
      remote: {
        kind: "image",
        text: "",
        imagePngBase64: pngSame,
        imageSha256: "abc123",
        files: [],
        seq: 42,
        ageMs: 2_000,
      } satisfies RemoteClipboardBundle,
      nowMs,
    });
    assert.equal(res.action, "none");
    if (res.action === "none") {
      assert.equal(res.reason, "already_equal");
    }
  });

  await it("pushes re-copied identical text when local seq advances while suppressing unchanged seq on re-focus", () => {
    const nowMs = 1_800_000_000_000;
    const initialPush = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: makeLocalText("same-payload", { seq: 10, ageMs: 2_000 }),
      remote: makeRemoteText("older-remote", { seq: 5, ageMs: 30_000 }),
      nowMs,
    });
    assert.equal(initialPush.action, "push_local_text");
    if (initialPush.action !== "push_local_text") return;

    // Re-focusing with the same local seq=10 stays suppressed.
    const refocusSameSeq = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: makeLocalText("same-payload", { seq: 10, ageMs: 5_000 }),
      remote: makeRemoteText("changed-on-b", { seq: 6, ageMs: 20_000 }),
      nowMs: nowMs + 3_000,
      lastReconciledSignature: initialPush.signature,
    });
    assert.equal(refocusSameSeq.action, "none");
    if (refocusSameSeq.action === "none") {
      assert.equal(refocusSameSeq.reason, "already_synced_signature");
    }

    // Re-copying the exact same text on Host A / local produces a new seq=11 and MUST push again.
    const recopiedNewSeq = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: true,
      local: makeLocalText("same-payload", { seq: 11, ageMs: 1_000 }),
      remote: makeRemoteText("changed-on-b", { seq: 6, ageMs: 20_000 }),
      nowMs: nowMs + 4_000,
      lastReconciledSignature: initialPush.signature,
    });
    assert.equal(recopiedNewSeq.action, "push_local_text");
    if (recopiedNewSeq.action === "push_local_text") {
      assert.equal(recopiedNewSeq.text, "same-payload");
      assert.ok(recopiedNewSeq.signature !== initialPush.signature);
    }
  });

  await it("preserves unenumerated local file clipboard (kind='files', files=[]) instead of overwriting with older remote text", () => {
    const nowMs = 1_800_000_000_000;
    // Step 1: Copy text A locally and push to remote.
    const pushTextA = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: false,
      local: makeLocalText("text-A", { seq: 1, ageMs: 1_000 }),
      remote: makeRemoteText("", { seq: 0 }),
      nowMs,
    });
    assert.equal(pushTextA.action, "push_local_text");
    if (pushTextA.action !== "push_local_text") return;

    // Step 2: Copy local file B while include_files=false -> local bundle has kind="files", files=[], seq=2, ageMs=300.
    // Reconciling against remote text A (now 15s old) MUST preserve local files (action="none") and never pull text A.
    const localOpaqueFiles: LocalClipboardBundle = {
      kind: "files",
      text: "",
      files: [],
      seq: 2,
      ageMs: 300,
    };
    const res = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: false,
      supportsFileClipboard: false,
      local: localOpaqueFiles,
      remote: makeRemoteText("text-A", { seq: 1, ageMs: 15_000 }),
      nowMs: nowMs + 15_000,
      lastReconciledSignature: pushTextA.signature,
    });
    assert.equal(res.action, "none");
    if (res.action === "none") {
      assert.equal(res.reason, "local_files_preserved");
    }
  });

  await it("skips duplicate remote clipboard text across seq bumps while allowing A->B->A", () => {
    const prev = { seq: 10, hash: "hash-a" };
    // Same hash + same seq -> skip.
    assert.equal(shouldSkipDuplicateRemoteClipboardText(prev, 10, "hash-a", false), true);
    // Same hash + bumped seq while local clipboard still holds A (e.g. RustDesk echo) -> skip.
    assert.equal(shouldSkipDuplicateRemoteClipboardText(prev, 11, "hash-a", true), true);
    // Same hash + bumped seq after user copied something else locally (A->B->A) -> allow.
    assert.equal(shouldSkipDuplicateRemoteClipboardText(prev, 11, "hash-a", false), false);
    // Different content -> allow.
    assert.equal(shouldSkipDuplicateRemoteClipboardText(prev, 11, "hash-b", true), false);
    // No prior applied entry -> allow.
    assert.equal(shouldSkipDuplicateRemoteClipboardText(undefined, 11, "hash-a", true), false);

    // Toast cooldown suppresses identical content inside 3s window.
    assert.equal(
      shouldShowAutoClipSyncedToast({ sig: "text:hash-a", atMs: 1_000 }, "text:hash-a", 3_999),
      false
    );
    assert.equal(
      shouldShowAutoClipSyncedToast({ sig: "text:hash-a", atMs: 1_000 }, "text:hash-a", 4_000),
      true
    );
    assert.equal(
      shouldShowAutoClipSyncedToast({ sig: "text:hash-a", atMs: 1_000 }, "text:hash-b", 1_100),
      true
    );
  });

  await it("Issue #133: isLinuxDesktopClient distinguishes Linux desktop from Android/mobile/macOS/Windows", () => {
    assert.equal(
      isLinuxDesktopClient("linux", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15"),
      true
    );
    assert.equal(
      isLinuxDesktopClient("Linux x86_64", "Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:126.0)"),
      true
    );
    assert.equal(
      isLinuxDesktopClient("web", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36"),
      true
    );
    assert.equal(
      isLinuxDesktopClient("", "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36"),
      true
    );
    // Android WebView reports platform "Linux armv8l" / "Linux aarch64" -> MUST return false.
    assert.equal(
      isLinuxDesktopClient(
        "Linux armv8l",
        "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Mobile Safari/537.36"
      ),
      false
    );
    assert.equal(
      isLinuxDesktopClient("android", "Mozilla/5.0 (Linux; Android 13; SM-G991B)"),
      false
    );
    assert.equal(
      isLinuxDesktopClient("linux", "Mozilla/5.0 (Linux; Android 14; Pixel 8)"),
      false
    );
    assert.equal(
      isLinuxDesktopClient("macos", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)"),
      false
    );
    assert.equal(
      isLinuxDesktopClient("windows", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)"),
      false
    );
    assert.equal(
      isLinuxDesktopClient("ios", "Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X)"),
      false
    );
    assert.equal(
      isLinuxDesktopClient("ohos", "Mozilla/5.0 (OpenHarmony; Linux x86_64)"),
      false
    );
  });

  await it("Issue #133: shouldReadLocalClipboardOnStageBlur breaks Linux->Win/macOS blur loop and rate-limits Linux->Linux", () => {
    const baseNow = 1_800_000_000_000;
    // Linux desktop controlling Windows/macOS host -> ALWAYS false on blur (breaks wl-paste focus/blur loop 100%).
    assert.equal(
      shouldReadLocalClipboardOnStageBlur({
        isLinuxDesktop: true,
        isMobile: false,
        remoteIsLinuxDesktop: false,
        nowMs: baseNow,
        lastClipIoDoneAtMs: 0,
        clipIoInFlight: false,
      }),
      false
    );
    assert.equal(
      shouldReadLocalClipboardOnStageBlur({
        isLinuxDesktop: true,
        isMobile: false,
        remoteIsLinuxDesktop: false,
        nowMs: baseNow + 60_000,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: false,
      }),
      false
    );

    // Linux desktop controlling Linux desktop -> allowed when no prior I/O or cooldown (1500ms) expired.
    assert.equal(LINUX_BLUR_CLIPBOARD_COOLDOWN_MS, 1500);
    assert.equal(
      shouldReadLocalClipboardOnStageBlur({
        isLinuxDesktop: true,
        isMobile: false,
        remoteIsLinuxDesktop: true,
        nowMs: baseNow,
        lastClipIoDoneAtMs: 0,
        clipIoInFlight: false,
      }),
      true
    );
    assert.equal(
      shouldReadLocalClipboardOnStageBlur({
        isLinuxDesktop: true,
        isMobile: false,
        remoteIsLinuxDesktop: true,
        nowMs: baseNow + LINUX_BLUR_CLIPBOARD_COOLDOWN_MS - 1,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: false,
      }),
      false
    );
    assert.equal(
      shouldReadLocalClipboardOnStageBlur({
        isLinuxDesktop: true,
        isMobile: false,
        remoteIsLinuxDesktop: true,
        nowMs: baseNow + LINUX_BLUR_CLIPBOARD_COOLDOWN_MS,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: false,
      }),
      true
    );

    // Any platform blocks blur clipboard read while clipboard I/O is in flight or on mobile.
    assert.equal(
      shouldReadLocalClipboardOnStageBlur({
        isLinuxDesktop: false,
        isMobile: false,
        remoteIsLinuxDesktop: false,
        nowMs: baseNow,
        lastClipIoDoneAtMs: 0,
        clipIoInFlight: true,
      }),
      false
    );
    assert.equal(
      shouldReadLocalClipboardOnStageBlur({
        isLinuxDesktop: false,
        isMobile: true,
        remoteIsLinuxDesktop: false,
        nowMs: baseNow,
        lastClipIoDoneAtMs: 0,
        clipIoInFlight: false,
      }),
      false
    );

    // macOS/Windows desktop preserves existing blur snapshot behavior when idle.
    assert.equal(
      shouldReadLocalClipboardOnStageBlur({
        isLinuxDesktop: false,
        isMobile: false,
        remoteIsLinuxDesktop: false,
        nowMs: baseNow + 10,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: false,
      }),
      true
    );
  });

  await it("Issue #133: shouldRunFocusSmartClipboardReconcile blocks Wayland focus bounces during/after clipboard I/O", () => {
    const baseNow = 1_800_000_000_000;
    assert.equal(LINUX_WAYLAND_CLIPBOARD_FOCUS_COOLDOWN_MS, 1200);
    assert.equal(DEFAULT_CLIPBOARD_FOCUS_COOLDOWN_MS, 250);

    // Always blocked while clipboard I/O is in flight.
    assert.equal(
      shouldRunFocusSmartClipboardReconcile({
        isLinuxDesktop: true,
        nowMs: baseNow + 10_000,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: true,
      }),
      false
    );
    assert.equal(
      shouldRunFocusSmartClipboardReconcile({
        isLinuxDesktop: false,
        nowMs: baseNow + 10_000,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: true,
      }),
      false
    );

    // First focus before any clipboard I/O ran -> allowed.
    assert.equal(
      shouldRunFocusSmartClipboardReconcile({
        isLinuxDesktop: true,
        nowMs: baseNow,
        lastClipIoDoneAtMs: 0,
        clipIoInFlight: false,
      }),
      true
    );

    // Linux desktop: suppressed inside 1200ms cooldown, allowed at >= 1200ms.
    assert.equal(
      shouldRunFocusSmartClipboardReconcile({
        isLinuxDesktop: true,
        nowMs: baseNow + LINUX_WAYLAND_CLIPBOARD_FOCUS_COOLDOWN_MS - 1,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: false,
      }),
      false
    );
    assert.equal(
      shouldRunFocusSmartClipboardReconcile({
        isLinuxDesktop: true,
        nowMs: baseNow + LINUX_WAYLAND_CLIPBOARD_FOCUS_COOLDOWN_MS,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: false,
      }),
      true
    );

    // Non-Linux desktop: uses short 250ms cooldown when prior I/O exists, allowed when none.
    assert.equal(
      shouldRunFocusSmartClipboardReconcile({
        isLinuxDesktop: false,
        nowMs: baseNow,
        lastClipIoDoneAtMs: 0,
        clipIoInFlight: false,
      }),
      true
    );
    assert.equal(
      shouldRunFocusSmartClipboardReconcile({
        isLinuxDesktop: false,
        nowMs: baseNow + DEFAULT_CLIPBOARD_FOCUS_COOLDOWN_MS - 1,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: false,
      }),
      false
    );
    assert.equal(
      shouldRunFocusSmartClipboardReconcile({
        isLinuxDesktop: false,
        nowMs: baseNow + DEFAULT_CLIPBOARD_FOCUS_COOLDOWN_MS,
        lastClipIoDoneAtMs: baseNow,
        clipIoInFlight: false,
      }),
      true
    );
  });
});
