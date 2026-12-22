import {
  decideSilentStallAction,
  getEffectiveMaxInFlightDecodes,
  isDecoderQueueWedged,
} from "./webCodecsStallGuard.ts";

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

describe("webCodecsStallGuard.isDecoderQueueWedged", () => {
  it("detects wedged queue at desktop maxInFlight=2 after 900ms", () => {
    assert.equal(isDecoderQueueWedged(2, 2, 899, true), false);
    assert.equal(isDecoderQueueWedged(2, 2, 900, true), true);
    assert.equal(isDecoderQueueWedged(1, 2, 1200, true), false);
  });

  it("detects zero-frame initial hang when queue > 0 after 1200ms", () => {
    assert.equal(isDecoderQueueWedged(1, 4, 1199, false), false);
    assert.equal(isDecoderQueueWedged(1, 4, 1200, false), true);
    assert.equal(isDecoderQueueWedged(0, 4, 5000, false), false);
  });

  it("never triggers when queue is empty", () => {
    assert.equal(isDecoderQueueWedged(0, 2, 10000, true), false);
    assert.equal(isDecoderQueueWedged(0, 2, 10000, false), false);
  });
});

describe("webCodecsStallGuard.decideSilentStallAction", () => {
  it("drops alt codecs immediately to H.264 on silent stall", () => {
    for (const codec of ["hevc", "av1", "vp9"] as const) {
      assert.equal(
        decideSilentStallAction({
          activeCodec: codec,
          hwAccel: "prefer-hardware",
          consecutiveStalls: 1,
          hadAltCodecHangInSession: false,
        }),
        "drop_alt_codec_to_h264"
      );
      assert.equal(
        decideSilentStallAction({
          activeCodec: codec,
          hwAccel: "prefer-software",
          consecutiveStalls: 3,
          hadAltCodecHangInSession: true,
        }),
        "drop_alt_codec_to_h264"
      );
    }
  });

  it("escalates hardware H.264 stall from reopen to software decode", () => {
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-hardware",
        consecutiveStalls: 1,
        hadAltCodecHangInSession: false,
      }),
      "reopen_same"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-hardware",
        consecutiveStalls: 2,
        hadAltCodecHangInSession: false,
      }),
      "switch_to_software_h264"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "no-preference",
        consecutiveStalls: 1,
        hadAltCodecHangInSession: true,
      }),
      "reopen_same"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "no-preference",
        consecutiveStalls: 2,
        hadAltCodecHangInSession: true,
      }),
      "switch_to_software_h264"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-hardware",
        consecutiveStalls: 2,
        hadAltCodecHangInSession: true,
        allowSoftwareFallback: false,
      }),
      "reopen_same"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-hardware",
        consecutiveStalls: 3,
        hadAltCodecHangInSession: false,
        allowSoftwareFallback: false,
      }),
      "reopen_same"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-hardware",
        consecutiveStalls: 4,
        hadAltCodecHangInSession: false,
        allowSoftwareFallback: false,
      }),
      "fatal_fallback"
    );
  });

  it("only falls back fatally after repeated software H.264 stalls", () => {
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-software",
        consecutiveStalls: 1,
        hadAltCodecHangInSession: false,
      }),
      "reopen_same"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-software",
        consecutiveStalls: 2,
        hadAltCodecHangInSession: true,
      }),
      "reopen_same"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-software",
        consecutiveStalls: 3,
        hadAltCodecHangInSession: false,
      }),
      "fatal_fallback"
    );
  });

  it("never falls back fatally mid-session once H.264 has decoded frames", () => {
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-hardware",
        consecutiveStalls: 4,
        hadAltCodecHangInSession: false,
        allowSoftwareFallback: false,
        hasDecodedAnyFrame: true,
      }),
      "reopen_same"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-software",
        consecutiveStalls: 3,
        hadAltCodecHangInSession: false,
        hasDecodedAnyFrame: true,
      }),
      "reopen_same"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-software",
        consecutiveStalls: 10,
        hadAltCodecHangInSession: true,
        hasDecodedAnyFrame: true,
      }),
      "reopen_same"
    );
    assert.equal(
      decideSilentStallAction({
        activeCodec: "h264",
        hwAccel: "prefer-hardware",
        consecutiveStalls: 2,
        hadAltCodecHangInSession: false,
        hasDecodedAnyFrame: true,
      }),
      "switch_to_software_h264"
    );
  });
});

describe("webCodecsStallGuard.getEffectiveMaxInFlightDecodes", () => {
  it("grants priming headroom on fresh decoders and software decode", () => {
    assert.equal(getEffectiveMaxInFlightDecodes(2, "prefer-hardware", 0), 6);
    assert.equal(getEffectiveMaxInFlightDecodes(2, "prefer-hardware", 1), 2);
    assert.equal(getEffectiveMaxInFlightDecodes(4, "prefer-hardware", 1), 4);
    assert.equal(getEffectiveMaxInFlightDecodes(2, "prefer-software", 0), 6);
    assert.equal(getEffectiveMaxInFlightDecodes(2, "prefer-software", 10), 6);
    assert.equal(getEffectiveMaxInFlightDecodes(4, "prefer-software", 10), 6);
  });
});
