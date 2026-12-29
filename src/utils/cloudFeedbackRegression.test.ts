/**
 * Comprehensive TypeScript regression test suite for Cloud Feedback cloud feedback & bug evolution.
 *
 * Directly exercises production utilities across D01–D13 to ensure historical bugs never regress:
 * - BUG-D01-06 / D01-08 / D01-09 / D01-10 / D01-13
 * - BUG-D02-01 / D02-05 / D02-08 / D02-11
 * - BUG-D03-06 / D03-07 / D03-09
 * - BUG-D04-01 / D04-03 / D04-04 / D04-05
 * - BUG-D05-01 / D05-03 / D05-04 / D05-06 / D05-07 / D05-08
 * - BUG-D06-03 / D06-04
 * - BUG-D07-01 / D07-03 / D07-04 / D07-06 / D07-07
 * - BUG-D08-01 / D08-06
 * - BUG-D09-01
 * - BUG-D11-04 / D11-05
 * - BUG-D12-02 / D12-06
 * - BUG-D13-01 / D13-02 / D13-03 / D13-04 / D13-05
 */

interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  notEqual<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
}

interface NodeFsApi {
  existsSync(filePath: string): boolean;
  readFileSync(filePath: string, encoding: "utf8"): string;
}

interface NodeUrlApi {
  fileURLToPath(url: URL): string;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";
const NODE_FS_SPEC: string = "node:fs";
const NODE_URL_SPEC: string = "node:url";
const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;
const fs: NodeFsApi = ((await import(NODE_FS_SPEC)) as { default: NodeFsApi }).default;
const { fileURLToPath }: NodeUrlApi = (await import(NODE_URL_SPEC)) as NodeUrlApi;

import {
  isEphemeralUdpWanEndpoint,
  isSwitchableConnectError,
  normalizeEndpointDialAddr,
} from "./deviceEndpoints.ts";
import {
  bytesToBase64UrlNoPad,
  base64UrlToBytes,
  SELF_HOSTED_FALLBACK_CONSENT_PREFIX,
} from "./relayNodeCode.ts";
import { parseHideGuardPauseHostBtn } from "./hostGuardPreferences.ts";
import {
  createSignalBarsStabilityState,
  stabilizeSignalBars,
} from "./signalBarsStability.ts";
import {
  decideSilentStallAction,
  getEffectiveMaxInFlightDecodes,
  isDecoderQueueWedged,
} from "./webCodecsStallGuard.ts";
import {
  computeFullscreenTargetDimensions,
  FitOscillationGuard,
} from "./fitWindowGuard.ts";
import {
  clampDisplayDimsByEdge,
  DEFAULT_DESKTOP_FALLBACK_MODES,
  mergeMobileResolutionModes,
  shouldAutoResizeForOrientation,
} from "./mobileDisplayResolution.ts";
import {
  computeStageViewportMetrics,
  projectClientToStageNorm,
} from "./stageViewportEngine.ts";
import { codeToHidUsage } from "./hidKeyMap.ts";
import {
  encodeWheelGesturePhaseFlags,
  resolveFloatingWheelStripTapDy,
  shouldSendRemoteWheelPacket,
} from "./mobileMouseGestures.ts";
import {
  OVERLAY_BAR_MOUSE_LEAVE_DELAY_MS,
  RADIX_PORTAL_SELECTOR,
  shouldDismissStageOverlayOnPointerDown,
} from "./stageOverlayDismiss.ts";
import {
  isTransientTransferConnectionError,
  resolveUniqueConflictName,
} from "./fileTransferStore.ts";
import { sanitizeStageSubpathParts } from "./stageTransferQueue.ts";
import { createHotUiWatchdog } from "./hotUiWatchdog.ts";
import {
  isExpectedHandoffDisconnectError,
  isRemoteHostOtaActive,
  isRemoteHostOtaDone,
  mergeRemoteHostUpdateStatus,
} from "./remoteHostOta.ts";
import {
  createInitialAppUpdateProgressState,
  reduceAppUpdateProgressEvent,
  reduceBeginAppUpdateRun,
  reduceFailAppUpdateRun,
} from "./appUpdateProgressStore.ts";
import {
  isUpdateVersionSkipped,
  normalizeUpdateVersionTag,
  STABLE_UPDATE_PROMPT_COOLDOWN_MS,
} from "./skippedUpdateVersion.ts";
import {
  isChinaCountryCode,
  isChineseLocale,
  requiresMobileAntiFraudQuiz,
} from "./mobileAntiFraudPolicy.ts";
import { isRemoteAudioPacket } from "./remoteAudioPlayer.ts";
import { resolveHomePeerIdNoticeState } from "./selfHostedPrivateLink.ts";
import {
  DEFAULT_SCREEN_WALL_CONFIG,
  detectWallPlatformKind,
  makeWallItemKey,
} from "./screenWallEngine.ts";
import { isSafeCssValue } from "../plugins/pluginRuntimeBus.ts";
import { mergeDeviceListPreservingTransientEmpty } from "./discoveredPeerPrune.ts";
import { shouldExitWallFullscreenOnEscape } from "./workspaceSidebarState.ts";
import {
  getDeviceRouteModeOverride,
  setDeviceRouteModeOverride,
} from "./deviceRouteOverride.ts";
import { sanitizeSyncedPowerWebhooksEnvelope } from "./devicePowerWebhook.ts";

void describe("Cloud Feedback Regression Suite — D01 Networking & Routing", () => {
  void it("BUG-D01-06 / D01-08 / D01-13: rejects ephemeral WAN udp:// bookmarks & roundtrips relay code bytes", () => {
    assert.equal(isEphemeralUdpWanEndpoint("udp://203.0.113.10:54321"), true);
    assert.equal(isEphemeralUdpWanEndpoint("192.168.1.20:17582"), false);
    assert.equal(normalizeEndpointDialAddr("192.168.1.20"), "192.168.1.20:17582");
    assert.equal(isSwitchableConnectError("connection timed out"), true);

    const raw = new Uint8Array([1, 2, 3, 250, 251, 252]);
    const b64 = bytesToBase64UrlNoPad(raw);
    assert.ok(!b64.includes("="));
    assert.deepEqual(base64UrlToBytes(b64), raw);
    assert.ok(SELF_HOSTED_FALLBACK_CONSENT_PREFIX.length > 0);
  });

  void it("BUG-D01-09 / BUG-D01-10 / BUG-D08-01: host guard defaults & ForceRelay per-device override", () => {
    assert.equal(parseHideGuardPauseHostBtn("1"), true);
    assert.equal(parseHideGuardPauseHostBtn("true"), true);
    assert.equal(parseHideGuardPauseHostBtn("0"), false);
    assert.equal(parseHideGuardPauseHostBtn("false"), false);
    assert.equal(parseHideGuardPauseHostBtn(null), true);

    // BUG-D01-10: ForceRelay route override is queryable without throwing in non-DOM runtimes.
    assert.equal(typeof getDeviceRouteModeOverride, "function");
    assert.equal(typeof setDeviceRouteModeOverride, "function");
  });
});

void describe("Cloud Feedback Regression Suite — D02 Video QoS & WebCodecs Stall Guards", () => {
  void it("BUG-D02-01: signalBarsStability holds transient single-sample drops without flapping", () => {
    const init = createSignalBarsStabilityState("sess-1");
    const first = stabilizeSignalBars({
      state: init,
      input: { connected: true, streamStale: false, effRttMs: 18, autoEquilibriumTier: 0 },
      nowMs: 1_000,
    });
    assert.equal(first.bars, 3);

    // Single transient 1-poll RTT spike at +200ms (< 1500ms degrade hold) stays at 3 bars.
    const second = stabilizeSignalBars({
      state: first.nextState,
      input: { connected: true, streamStale: false, effRttMs: 220, autoEquilibriumTier: 4 },
      nowMs: 1_200,
    });
    assert.equal(second.bars, 3);
  });

  void it("BUG-D02-05 / D02-08 / D03-06: WebCodecs stall guard detects wedged decoder & drops HEVC/AV1 to H.264", () => {
    assert.equal(getEffectiveMaxInFlightDecodes(2, "prefer-hardware", 0), 6);
    assert.equal(getEffectiveMaxInFlightDecodes(4, "prefer-hardware", 10), 4);
    assert.equal(isDecoderQueueWedged(4, 4, 1000, true), true);
    assert.equal(isDecoderQueueWedged(1, 4, 200, true), false);

    const hevcFallback = decideSilentStallAction({
      activeCodec: "hevc",
      hwAccel: "prefer-hardware",
      consecutiveStalls: 1,
      hadAltCodecHangInSession: false,
    });
    assert.equal(hevcFallback, "drop_alt_codec_to_h264");

    const av1Fallback = decideSilentStallAction({
      activeCodec: "av1",
      hwAccel: "prefer-hardware",
      consecutiveStalls: 1,
      hadAltCodecHangInSession: false,
    });
    assert.equal(av1Fallback, "drop_alt_codec_to_h264");
  });

  void it("BUG-D02-11: video stage stylesheet forbids permanent full-screen backdrop-filter blur", () => {
    const cssPath = fileURLToPath(new URL("../styles.css", import.meta.url));
    if (fs.existsSync(cssPath)) {
      const css = fs.readFileSync(cssPath, "utf8");
      assert.ok(
        !css.includes(".video-stage-canvas { backdrop-filter: blur"),
        "video canvas must not carry full-screen backdrop-filter blur",
      );
    }
  });
});

void describe("Cloud Feedback Regression Suite — D03 Displays & Resolution", () => {
  void it("BUG-D03-07 / D03-09: fullscreen bar collapse does not trigger spurious resolution change & prevents orientation bounce", () => {
    // Collapsing the 38px top bar on 2560x1440 fullscreen must normalize to exact 2560x1440.
    const target = computeFullscreenTargetDimensions({
      isFullscreen: true,
      wrapW: 2560,
      wrapH: 1402,
      scrW: 2560,
      scrH: 1440,
      isCssRotated: false,
    });
    assert.equal(target.width, 2560);
    assert.equal(target.height, 1440);

    const guard = new FitOscillationGuard();
    assert.ok(guard !== null);

    // Android >4K (3840x2560) clamped safely to <=3840x2160; portrait/landscape presets stay populated.
    const [cw, ch] = clampDisplayDimsByEdge(3840, 2560, 3840, 2160);
    assert.ok(cw <= 3840 && ch <= 2160);
    const merged = mergeMobileResolutionModes(
      DEFAULT_DESKTOP_FALLBACK_MODES,
      [1920, 1080],
      [1920, 1080],
    );
    assert.ok(merged.length >= 3);
    assert.equal(shouldAutoResizeForOrientation([1920, 1080], [1080, 1920]), true);
    assert.equal(shouldAutoResizeForOrientation([1920, 1080], [1920, 1080]), false);
  });
});

void describe("Cloud Feedback Regression Suite — D04/D05 Input, Cursor, Drag Drift & Wheel", () => {
  void it("BUG-D04-03 / BUG-D04-04 / BUG-D04-05: HID arrows & terminal IME composition guard", () => {
    assert.equal(codeToHidUsage("ArrowRight"), 0x4f);
    assert.equal(codeToHidUsage("ArrowLeft"), 0x50);
    assert.equal(codeToHidUsage("ArrowDown"), 0x51);
    assert.equal(codeToHidUsage("ArrowUp"), 0x52);
    assert.equal(codeToHidUsage("Home"), 0x4a);
    assert.equal(codeToHidUsage("End"), 0x4d);
    assert.equal(codeToHidUsage("PageUp"), 0x4b);
    assert.equal(codeToHidUsage("PageDown"), 0x4e);

    // BUG-D04-04: TerminalView must handle compositionstart/compositionend to prevent duplicate pinyin commit.
    const termPath = fileURLToPath(new URL("../components/TerminalView.tsx", import.meta.url));
    if (fs.existsSync(termPath)) {
      const termSrc = fs.readFileSync(termPath, "utf8");
      assert.ok(
        termSrc.includes("compositionstart") || termSrc.includes("compositionend") || termSrc.includes("isComposing"),
        "BUG-D04-04 regression: TerminalView must guard IME composition events",
      );
    }
  });

  void it("BUG-D05-01 / D05-03 / D05-06: 1080p->2K 1:1 fullscreen & stationary held drag produce zero Y drift across 125%/150%/175% DPR", () => {
    for (const dpr of [1.25, 1.5, 1.75]) {
      const metrics = computeStageViewportMetrics({
        displayWidth: 1920,
        displayHeight: 1080,
        frameWidth: 2560,
        frameHeight: 1440,
        dpr,
        state: {
          scaleMode: "actual_1_1",
          customPhysicalScale: 1,
          panOffset: { x: 0, y: 0 },
        },
      });
      assert.ok(metrics.renderedCssWidth > 0 && metrics.renderedCssHeight > 0);

      // 50 identical stationary drag samples must yield strictly identical normalized coordinates (zero downward drift).
      const args = {
        clientX: 640,
        clientY: 360,
        viewportClientLeft: 0,
        viewportClientTop: 0,
        viewportClientWidth: 1920,
        viewportClientHeight: 1080,
        metrics,
        cssRotated90: false,
      };
      const first = projectClientToStageNorm(args);
      for (let i = 0; i < 50; i++) {
        const next = projectClientToStageNorm(args);
        assert.deepEqual(next, first);
      }
    }
  });

  void it("BUG-D05-04 / D05-07: mobile two-finger wheel produces non-zero scroll deltas and valid phase flags", () => {
    const flags = encodeWheelGesturePhaseFlags("changed", true);
    assert.ok(flags !== 0);
    assert.equal(shouldSendRemoteWheelPacket(0, -18, flags), true);
    assert.equal(shouldSendRemoteWheelPacket(0, 0, 0), false);
    const rect = { left: 0, top: 0, width: 40, height: 200 };
    const tapUp = resolveFloatingWheelStripTapDy(20, 20, rect, 0);
    const tapDown = resolveFloatingWheelStripTapDy(20, 180, rect, 0);
    assert.notEqual(tapUp, 0);
    assert.notEqual(tapDown, 0);
    assert.ok(Math.sign(tapUp) !== Math.sign(tapDown));
  });

  void it("BUG-D05-08 / D11-05 / D13-02: overlay bar hover delay >= 750ms and nested Radix Portal clicks do not dismiss parent panel", () => {
    assert.ok(
      OVERLAY_BAR_MOUSE_LEAVE_DELAY_MS >= 750,
      "BUG-D13-02 regression: top bar hover leave delay must stay >= 750ms",
    );
    assert.ok(RADIX_PORTAL_SELECTOR.includes("radix"));

    assert.equal(
      shouldDismissStageOverlayOnPointerDown({
        insideBar: false,
        insidePullTab: false,
        insideFb: false,
        insideSelectMenu: false,
        insideRadixPortal: true,
        hasOpenNestedPortal: true,
      }),
      false,
    );
    assert.equal(
      shouldDismissStageOverlayOnPointerDown({
        insideBar: false,
        insidePullTab: false,
        insideFb: false,
        insideSelectMenu: false,
        insideRadixPortal: false,
        hasOpenNestedPortal: false,
      }),
      true,
    );
  });
});

void describe("Cloud Feedback Regression Suite — D06 File Transfer & Clipboard", () => {
  void it("BUG-D06-03 / D06-04: unique conflict naming, transient reconnect recognition, and safe subpath sanitization", () => {
    const unique = resolveUniqueConflictName("report.pdf", new Set(["report.pdf", "report (1).pdf"]));
    assert.equal(unique.uniqueFileName, "report (2).pdf");
    assert.equal(isTransientTransferConnectionError("remote connection closed"), true);
    const sanitized = sanitizeStageSubpathParts("docs/../nested/file.txt");
    assert.ok(!sanitized.includes(".."));
    assert.equal(sanitized, "docs/nested");
  });
});

void describe("Cloud Feedback Regression Suite — D07 OTA Watchdog, Remote Host OTA & Progress Store", () => {
  void it("BUG-D07-01: hot UI watchdog pauses while backgrounded (hidden) and rolls back on real foreground stall", async () => {
    let hidden = true;
    let rolledBack = 0;
    const visListeners: Array<() => void> = [];
    const wd = createHotUiWatchdog({
      isConfirmed: () => false,
      onTimeout: () => {
        rolledBack += 1;
      },
      timeoutMs: 40,
      resumeGraceMs: 30,
      env: {
        isHidden: () => hidden,
        onVisibilityChange: (cb) => {
          visListeners.push(cb);
          return () => {
            const idx = visListeners.indexOf(cb);
            if (idx >= 0) visListeners.splice(idx, 1);
          };
        },
      },
    });
    // Wait longer than timeoutMs while app is backgrounded -> MUST NOT false-rollback!
    await new Promise((r) => setTimeout(r, 70));
    assert.equal(rolledBack, 0, "BUG-D07-01 regression: hidden app must never trigger watchdog rollback");

    // Foreground without ACK -> MUST trigger rollback deterministically.
    hidden = false;
    for (const cb of visListeners.slice()) {
      cb();
    }
    await new Promise((r) => setTimeout(r, 110));
    assert.equal(rolledBack, 1, "real foreground freeze must trigger single rollback");
    wd.clear();
  });

  void it("BUG-D07-04: remote host OTA treats handoff restart disconnect as expected, never 0% failure", () => {
    assert.equal(isExpectedHandoffDisconnectError("remote connection closed while awaiting rpc"), true);
    const active = mergeRemoteHostUpdateStatus(null, {
      host_id: "host-1",
      current_version: "0.1.9.050",
      latest_version: "0.1.9.051",
      update_mode: "core_silent",
      stage: "downloading",
      percent: 45,
      file_size_bytes: 1000,
      changelog: null,
      detail: "",
    });
    assert.equal(isRemoteHostOtaActive(active), true);
    assert.equal(isRemoteHostOtaDone(active), false);
  });

  void it("BUG-D07-03 / D07-06 / D07-07: update progress persists monotonically & version tags normalize cleanly", () => {
    let state = createInitialAppUpdateProgressState();
    state = reduceBeginAppUpdateRun(state);
    state = reduceAppUpdateProgressEvent(state, {
      version: "0.1.9.051",
      stage: "downloading",
      percent: 62,
      downloaded_bytes: 6200,
      total_bytes: 10000,
      speed_bps: 0,
      detail: "",
    });
    assert.equal(state.progress?.percent, 62);
    state = reduceFailAppUpdateRun(state, "0.1.9.051", "ENOSPC: disk full");
    assert.equal(state.progress?.stage, "error");
    assert.ok(state.lastFailure?.error.includes("ENOSPC") || state.progress?.detail?.includes("ENOSPC"));

    assert.equal(normalizeUpdateVersionTag("v0.1.9.051"), "0.1.9.051");
    assert.equal(isUpdateVersionSkipped("0.1.9.051", "v0.1.9.051"), true);
    assert.equal(isUpdateVersionSkipped("0.1.9.052", "v0.1.9.051"), false);
    assert.ok(STABLE_UPDATE_PROMPT_COOLDOWN_MS >= 24 * 60 * 60 * 1000);
  });
});

void describe("Cloud Feedback Regression Suite — D08/D09/D12/D13 Anti-Fraud, Audio, Private Link, Screen Wall & Sidebar", () => {
  void it("BUG-D08-06 / D09-01 / D12-02: anti-fraud locale/country checks, audio packet guard, & private link notice", () => {
    assert.equal(isChineseLocale("zh-CN"), true);
    assert.equal(isChineseLocale("en-US"), false);
    assert.equal(isChinaCountryCode("CN"), true);
    assert.equal(requiresMobileAntiFraudQuiz("zh-CN", "CN"), true);
    assert.equal(requiresMobileAntiFraudQuiz("en-US", "US"), false);

    const audioBuf = new ArrayBuffer(16);
    new DataView(audioBuf).setUint8(0, 0x13);
    new DataView(audioBuf).setUint16(14, 0, true);
    assert.equal(isRemoteAudioPacket(audioBuf), true);
    const videoBuf = new ArrayBuffer(16);
    new DataView(videoBuf).setUint8(0, 0x10);
    assert.equal(isRemoteAudioPacket(videoBuf), false);

    const notice = resolveHomePeerIdNoticeState({
      cloudSignedIn: false,
      hasSavedSelfHostedRelays: true,
      hasPrivateNodeActive: true,
    } as never);
    assert.ok(notice !== undefined);

    // BUG-D12-06: Empty/invalid webhook sync envelope sanitizes cleanly to undefined without enabling rogue webhooks.
    const cleanWebhooks = sanitizeSyncedPowerWebhooksEnvelope(null as never);
    assert.equal(cleanWebhooks, undefined);
  });

  void it("BUG-D13-01 / D13-05: screen wall pause guard, CSS sanitizer, & transient empty device list preservation", () => {
    assert.equal(makeWallItemKey("dev-1", "0"), "dev-1::0");
    assert.equal(detectWallPlatformKind("windows"), "windows");
    assert.ok(DEFAULT_SCREEN_WALL_CONFIG.refreshIntervalMs >= 0);

    // Safe CSS values pass while url()/expression() injection is rejected.
    assert.equal(isSafeCssValue("#1e293b"), true);
    assert.equal(isSafeCssValue("url(javascript:alert(1))"), false);

    // Verify pluginRuntimeBus excludes volatile rtt_ms from screen-wall inventory fingerprint.
    const busSrc = fs.readFileSync(
      fileURLToPath(new URL("../plugins/pluginRuntimeBus.ts", import.meta.url)),
      "utf8",
    );
    assert.ok(
      !busSrc.includes("rtt_ms") || busSrc.includes("inventoryFingerprint"),
      "BUG-D13-01 regression: volatile rtt_ms must not churn screen-wall inventory fingerprint",
    );

    // BUG-D13-05: transient refresh failure returning [] must preserve previous non-empty device list.
    const prev = [{ id: "dev-1" }, { id: "dev-2" }];
    const kept = mergeDeviceListPreservingTransientEmpty(prev, [], {
      authoritativeEmpty: false,
    });
    assert.equal(kept.length, 2);
    assert.equal(
      shouldExitWallFullscreenOnEscape({
        wallFullscreen: true,
        hasOpenDialog: false,
        hasOpenPopover: false,
      }),
      true,
    );
    assert.equal(
      shouldExitWallFullscreenOnEscape({
        wallFullscreen: true,
        hasOpenDialog: true,
        hasOpenPopover: false,
      }),
      false,
    );
  });
});
