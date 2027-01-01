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

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  computeIosNativeUnderlayRect,
  isIosNativeUnderlayRectEqual,
  LIVE_H264_FLAG_HYBRID_MASK,
  LIVE_H264_FLAG_NATIVE_RENDERED,
  LIVE_H264_PACKET_MAGIC,
  parseNativeRenderedMetaPacket,
} from "./h264Decoder.ts";

function buildMetaPacket(params: {
  magic?: number;
  width: number;
  height: number;
  seq: number;
  flags: number;
  origPayloadLen: number;
  byteLength?: number;
}): ArrayBuffer {
  const buf = new ArrayBuffer(params.byteLength ?? 24);
  const dv = new DataView(buf);
  dv.setUint32(0, params.magic ?? LIVE_H264_PACKET_MAGIC, true);
  dv.setUint32(4, params.width, true);
  dv.setUint32(8, params.height, true);
  dv.setUint32(12, params.seq, true);
  dv.setUint32(16, params.flags, true);
  if (buf.byteLength >= 24) {
    dv.setUint32(20, params.origPayloadLen, true);
  }
  return buf;
}

void describe("iOS < 17 native video underlay helpers (#127)", () => {
  void it("parses 24-byte LIVE_H264_FLAG_NATIVE_RENDERED metadata packets for H.264 and HEVC", () => {
    assert.equal(LIVE_H264_FLAG_NATIVE_RENDERED, 0x8000);
    assert.equal(LIVE_H264_FLAG_NATIVE_RENDERED & LIVE_H264_FLAG_HYBRID_MASK, 0);

    const h264Idr = buildMetaPacket({
      width: 1920,
      height: 1080,
      seq: 101,
      flags: 1 | LIVE_H264_FLAG_NATIVE_RENDERED,
      origPayloadLen: 64_321,
    });
    assert.deepEqual(parseNativeRenderedMetaPacket(h264Idr), {
      width: 1920,
      height: 1080,
      seq: 101,
      flags: 1 | LIVE_H264_FLAG_NATIVE_RENDERED,
      isKeyframe: true,
      isHevc: false,
      origPayloadLen: 64_321,
    });

    const hevcPFrame = buildMetaPacket({
      width: 2560,
      height: 1440,
      seq: 102,
      flags: 2 | LIVE_H264_FLAG_NATIVE_RENDERED,
      origPayloadLen: 12_345,
    });
    assert.deepEqual(parseNativeRenderedMetaPacket(hevcPFrame), {
      width: 2560,
      height: 1440,
      seq: 102,
      flags: 2 | LIVE_H264_FLAG_NATIVE_RENDERED,
      isKeyframe: false,
      isHevc: true,
      origPayloadLen: 12_345,
    });
  });

  void it("ignores regular Annex-B packets, non-magic packets, and short buffers", () => {
    const normalAnnexB = buildMetaPacket({
      width: 1920,
      height: 1080,
      seq: 7,
      flags: 1, // bit 15 NOT set
      origPayloadLen: 1024,
      byteLength: 1044,
    });
    assert.equal(parseNativeRenderedMetaPacket(normalAnnexB), null);

    const wrongMagic = buildMetaPacket({
      magic: 0x454c4954,
      width: 1920,
      height: 1080,
      seq: 7,
      flags: 1 | LIVE_H264_FLAG_NATIVE_RENDERED,
      origPayloadLen: 1024,
    });
    assert.equal(parseNativeRenderedMetaPacket(wrongMagic), null);

    const shortBuf = new ArrayBuffer(20);
    const dv = new DataView(shortBuf);
    dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
    dv.setUint32(16, 1 | LIVE_H264_FLAG_NATIVE_RENDERED, true);
    assert.equal(parseNativeRenderedMetaPacket(shortBuf), null);
  });

  void it("projects underlay clip/video rects, normalizes rotation, and gates tiny/missing rects", () => {
    const portrait = computeIosNativeUnderlayRect({
      clipRect: { left: 0, top: 44, width: 390, height: 760 },
      vidRect: { left: 0, top: 200, width: 390, height: 220 },
      rotDeg: 0,
      stretch: false,
      visible: true,
    });
    assert.deepEqual(portrait, {
      clipX: 0,
      clipY: 44,
      clipW: 390,
      clipH: 760,
      vidX: 0,
      vidY: 200,
      vidW: 390,
      vidH: 220,
      rotDeg: 0,
      stretch: false,
      visible: true,
    });

    const rot270 = computeIosNativeUnderlayRect({
      clipRect: { left: 0, top: 0, width: 390, height: 844 },
      vidRect: { left: 10, top: 20, width: 370, height: 804 },
      rotDeg: 270,
      stretch: true,
      visible: true,
    });
    assert.equal(rot270.rotDeg, -90);
    assert.equal(rot270.stretch, true);
    assert.equal(rot270.visible, true);

    const rotNeg270 = computeIosNativeUnderlayRect({
      clipRect: { left: 0, top: 0, width: 390, height: 844 },
      vidRect: { left: 10, top: 20, width: 370, height: 804 },
      rotDeg: -270,
      stretch: false,
      visible: true,
    });
    assert.equal(rotNeg270.rotDeg, 90);

    const hiddenZeroSize = computeIosNativeUnderlayRect({
      clipRect: { left: 0, top: 0, width: 390, height: 844 },
      vidRect: { left: 0, top: 0, width: 0, height: 0 },
      rotDeg: Number.NaN,
      stretch: false,
      visible: true,
    });
    assert.equal(hiddenZeroSize.rotDeg, 0);
    assert.equal(hiddenZeroSize.visible, false);

    const nullRects = computeIosNativeUnderlayRect({
      clipRect: null,
      vidRect: null,
      rotDeg: 180,
      stretch: false,
      visible: true,
    });
    assert.equal(nullRects.visible, false);
    assert.equal(nullRects.rotDeg, 180);
  });

  void it("deduplicates underlay rect updates within 0.5pt tolerance", () => {
    const base = computeIosNativeUnderlayRect({
      clipRect: { left: 0, top: 0, width: 390, height: 844 },
      vidRect: { left: 0, top: 100, width: 390, height: 220 },
      rotDeg: 0,
      stretch: false,
      visible: true,
    });
    assert.equal(isIosNativeUnderlayRectEqual(null, base, 0.5), false);

    const jitter = { ...base, vidX: 0.4, vidY: 100.3, vidW: 390.2 };
    assert.equal(isIosNativeUnderlayRectEqual(base, jitter, 0.5), true);

    const moved = { ...base, vidY: 100.6 };
    assert.equal(isIosNativeUnderlayRectEqual(base, moved, 0.5), false);

    assert.equal(isIosNativeUnderlayRectEqual(base, { ...base, rotDeg: 90 }, 0.5), false);
    assert.equal(isIosNativeUnderlayRectEqual(base, { ...base, stretch: true }, 0.5), false);
    assert.equal(isIosNativeUnderlayRectEqual(base, { ...base, visible: false }, 0.5), false);
  });
});
