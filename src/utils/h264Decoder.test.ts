interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  notEqual<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  notDeepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  BACKGROUND_RAF_STALL_ESCAPE_MS,
  FOREGROUND_RAF_STALL_ESCAPE_MS,
  HardwareH264StreamDecoder,
  LEGACY_IOS_DIRECT_TIMER_LATCH_MS,
  LIVE_H264_FLAG_HYBRID_MASK,
  LIVE_H264_PACKET_MAGIC,
  buildAvcCDecoderConfig,
  buildHvcCDecoderConfig,
  getMaxInFlightHwDecodes,
  minHevcLevelIdcForResolution,
  nextKeyframeRequestBackoffMs,
  resolveAvcCodecLevelIdc,
  resolveEffectiveMaxInFlightForPlatform,
  parseAv1SequenceHeaderCodec,
  pickAv1CodecForSize,
  pickVp9CodecForSize,
  resolveDecoderHardwareAcceleration,
  resolveMaxPendingJsChunks,
  rewriteH264SpsForZeroLatency,
  rewriteHevcSpsForHybridColor,
  shouldEscapeWedgedRafDraw,
  shouldTriggerHardwareDecodeCapExceeded,
  shouldUseIosLegacyDirectTimer,
} from "./h264Decoder.ts";
import { CrispFrameRenderer } from "./crispCanvas.ts";

class BitWriter {
  private readonly bits: number[] = [];
  writeBit(b: number): void {
    this.bits.push(b & 1);
  }
  writeBits(val: number, count: number): void {
    for (let i = count - 1; i >= 0; i--) {
      this.bits.push((val >>> i) & 1);
    }
  }
  writeUe(val: number): void {
    const code = val + 1;
    const len = 32 - Math.clz32(code);
    for (let i = 0; i < len - 1; i++) this.bits.push(0);
    this.writeBits(code, len);
  }
  toRbsp(): Uint8Array {
    this.bits.push(1);
    while (this.bits.length % 8 !== 0) this.bits.push(0);
    const out = new Uint8Array(this.bits.length / 8);
    for (let i = 0; i < this.bits.length; i++) {
      out[i >> 3] |= this.bits[i] << (7 - (i & 7));
    }
    return out;
  }
}

class BitReader {
  private pos = 0;
  private readonly data: Uint8Array;
  constructor(data: Uint8Array) {
    this.data = data;
  }
  readBit(): number {
    const b = (this.data[this.pos >> 3] >>> (7 - (this.pos & 7))) & 1;
    this.pos++;
    return b;
  }
  readBits(n: number): number {
    let v = 0;
    for (let i = 0; i < n; i++) v = (v << 1) | this.readBit();
    return v >>> 0;
  }
  readUe(): number {
    let zeros = 0;
    while (this.readBit() === 0) zeros++;
    if (zeros === 0) return 0;
    return ((1 << zeros) | this.readBits(zeros)) - 1;
  }
}

function addEpbAndHeader(nalHeader: number, rbsp: Uint8Array): Uint8Array {
  const out: number[] = [nalHeader];
  let zeros = 0;
  for (let i = 0; i < rbsp.length; i++) {
    const b = rbsp[i];
    if (zeros >= 2 && b <= 3) {
      out.push(0x03);
      zeros = 0;
    }
    out.push(b);
    zeros = b === 0 ? zeros + 1 : 0;
  }
  return new Uint8Array(out);
}

function stripEpb(nal: Uint8Array): Uint8Array {
  const out: number[] = [];
  let zeros = 0;
  for (let i = 1; i < nal.length; i++) {
    const b = nal[i];
    if (zeros >= 2 && b === 3) {
      zeros = 0;
      continue;
    }
    out.push(b);
    zeros = b === 0 ? zeros + 1 : 0;
  }
  return new Uint8Array(out);
}

function buildTestSps(opts: {
  profileIdc: number;
  levelIdc?: number;
  widthMbsMinus1?: number;
  heightMapUnitsMinus1?: number;
  cropRight?: number;
  vuiPresent: 0 | 1;
  videoSignalPresent?: 0 | 1;
  colourDescPresent?: 0 | 1;
  fullRange?: 0 | 1;
  primaries?: number;
  transfer?: number;
  matrix?: number;
  maxNumReorderFrames?: number;
  nalHrdBitrateMinus1?: number;
}): Uint8Array {
  const w = new BitWriter();
  w.writeBits(opts.profileIdc, 8);
  w.writeBits(0, 8); // constraint flags
  w.writeBits(opts.levelIdc ?? 31, 8); // default level 3.1
  w.writeUe(0); // sps_id
  if (opts.profileIdc === 100) {
    w.writeUe(1); // chroma_format_idc = 4:2:0
    w.writeUe(0); // bit_depth_luma_minus8
    w.writeUe(0); // bit_depth_chroma_minus8
    w.writeBit(0); // qpprime_y_zero_transform_bypass_flag
    w.writeBit(0); // seq_scaling_matrix_present_flag
  }
  w.writeUe(0); // log2_max_frame_num_minus4
  w.writeUe(0); // pic_order_cnt_type
  w.writeUe(0); // log2_max_pic_order_cnt_lsb_minus4
  w.writeUe(2); // max_num_ref_frames
  w.writeBit(0); // gaps_in_frame_num_value_allowed_flag
  w.writeUe(opts.widthMbsMinus1 ?? 119); // default 1920px
  w.writeUe(opts.heightMapUnitsMinus1 ?? 67); // default 1088px
  w.writeBit(1); // frame_mbs_only_flag
  w.writeBit(1); // direct_8x8_inference_flag
  if (opts.cropRight && opts.cropRight > 0) {
    w.writeBit(1); // frame_cropping_flag
    w.writeUe(0);
    w.writeUe(opts.cropRight);
    w.writeUe(0);
    w.writeUe(0);
  } else {
    w.writeBit(0); // frame_cropping_flag
  }
  w.writeBit(opts.vuiPresent);
  if (opts.vuiPresent === 1) {
    w.writeBit(0); // aspect_ratio_info_present_flag
    w.writeBit(0); // overscan_info_present_flag
    const vst = opts.videoSignalPresent ?? 0;
    w.writeBit(vst);
    if (vst === 1) {
      w.writeBits(5, 3); // video_format = unspecified
      w.writeBit(opts.fullRange ?? 0); // video_full_range_flag
      const cdp = opts.colourDescPresent ?? 0;
      w.writeBit(cdp);
      if (cdp === 1) {
        w.writeBits(opts.primaries ?? 1, 8);
        w.writeBits(opts.transfer ?? 1, 8);
        w.writeBits(opts.matrix ?? 1, 8);
      }
    }
    w.writeBit(0); // chroma_loc_info_present_flag
    w.writeBit(0); // timing_info_present_flag
    if (opts.nalHrdBitrateMinus1 !== undefined) {
      w.writeBit(1); // nal_hrd_parameters_present_flag
      w.writeUe(0); // cpb_cnt_minus1 = 0
      w.writeBits(4, 4); // bit_rate_scale
      w.writeBits(4, 4); // cpb_size_scale
      w.writeUe(opts.nalHrdBitrateMinus1); // bit_rate_value_minus1[0]
      w.writeUe(1023); // cpb_size_value_minus1[0]
      w.writeBit(0); // cbr_flag[0]
      w.writeBits(23, 5); // initial_cpb_removal_delay_length_minus1
      w.writeBits(23, 5); // cpb_removal_delay_length_minus1
      w.writeBits(23, 5); // dpb_output_delay_length_minus1
      w.writeBits(24, 5); // time_offset_length
      w.writeBit(0); // vcl_hrd_parameters_present_flag
      w.writeBit(0); // low_delay_hrd_flag
    } else {
      w.writeBit(0); // nal_hrd_parameters_present_flag
      w.writeBit(0); // vcl_hrd_parameters_present_flag
    }
    w.writeBit(0); // pic_struct_present_flag
    if (opts.maxNumReorderFrames !== undefined) {
      w.writeBit(1); // bitstream_restriction_flag
      w.writeBit(1); // motion_vectors_over_pic_boundaries_flag
      w.writeUe(0);
      w.writeUe(0);
      w.writeUe(13);
      w.writeUe(11);
      w.writeUe(opts.maxNumReorderFrames);
      w.writeUe(2);
    } else {
      w.writeBit(0); // bitstream_restriction_flag
    }
  }
  return addEpbAndHeader(0x67, w.toRbsp());
}

function buildTestHevcSps(opts: {
  vuiPresent: 0 | 1;
  videoSignalPresent?: 0 | 1;
  colourDescPresent?: 0 | 1;
  fullRange?: 0 | 1;
  primaries?: number;
  transfer?: number;
  matrix?: number;
  includeShortTermRps?: boolean;
  levelIdc?: number;
}): Uint8Array {
  const w = new BitWriter();
  w.writeBits(0, 4); // sps_video_parameter_set_id
  w.writeBits(0, 3); // sps_max_sub_layers_minus1
  w.writeBit(1); // sps_temporal_id_nesting_flag
  // profile_tier_level(1, 0): 96 bits (1B profile + 4B compat + 6B constraint + 1B level)
  w.writeBits(1, 8); // general_profile_idc = Main
  w.writeBits(0x60, 8); // compat[0]
  w.writeBits(0, 8); // compat[1]
  w.writeBits(0, 16); // compat[2..3]
  w.writeBits(0xb0, 8); // constraint[0]
  w.writeBits(0, 16); // constraint[1..2]
  w.writeBits(0, 16); // constraint[3..4]
  w.writeBits(0, 8); // constraint[5]
  w.writeBits(opts.levelIdc ?? 120, 8); // general_level_idc (default L4.0)
  w.writeUe(0); // sps_seq_parameter_set_id
  w.writeUe(1); // chroma_format_idc = 4:2:0
  w.writeUe(1920); // pic_width_in_luma_samples
  w.writeUe(1088); // pic_height_in_luma_samples
  w.writeBit(0); // conformance_window_flag
  w.writeUe(0); // bit_depth_luma_minus8
  w.writeUe(0); // bit_depth_chroma_minus8
  w.writeUe(4); // log2_max_pic_order_cnt_lsb_minus4
  w.writeBit(1); // sps_sub_layer_ordering_info_present_flag
  w.writeUe(1); // max_dec_pic_buffering_minus1
  w.writeUe(0); // max_num_reorder_pics
  w.writeUe(0); // max_latency_increase_plus1
  w.writeUe(0); // log2_min_luma_coding_block_size_minus3
  w.writeUe(3); // log2_diff_max_min_luma_coding_block_size
  w.writeUe(0); // log2_min_luma_transform_block_size_minus2
  w.writeUe(3); // log2_diff_max_min_luma_transform_block_size
  w.writeUe(0); // max_transform_hierarchy_depth_inter
  w.writeUe(0); // max_transform_hierarchy_depth_intra
  w.writeBit(0); // scaling_list_enabled_flag
  w.writeBit(1); // amp_enabled_flag
  w.writeBit(1); // sample_adaptive_offset_enabled_flag
  w.writeBit(0); // pcm_enabled_flag
  if (opts.includeShortTermRps) {
    w.writeUe(2); // num_short_term_ref_pic_sets
    // idx=0: 1 negative ref
    w.writeUe(1); // num_negative_pics
    w.writeUe(0); // num_positive_pics
    w.writeUe(0); // delta_poc_s0_minus1
    w.writeBit(1); // used_by_curr_pic_s0_flag
    // idx=1: inter_ref_pic_set_prediction_flag = 1
    w.writeBit(1);
    w.writeBit(0); // delta_rps_sign
    w.writeUe(0); // abs_delta_rps_minus1
    w.writeBit(1); // used_by_curr_pic_flag[0]
    w.writeBit(0); // used_by_curr_pic_flag[1]
    w.writeBit(1); // use_delta_flag[1]
  } else {
    w.writeUe(0); // num_short_term_ref_pic_sets
  }
  w.writeBit(0); // long_term_ref_pics_present_flag
  w.writeBit(1); // sps_temporal_mvp_enabled_flag
  w.writeBit(1); // strong_intra_smoothing_enabled_flag
  w.writeBit(opts.vuiPresent);
  if (opts.vuiPresent === 1) {
    w.writeBit(0); // aspect_ratio_info_present_flag
    w.writeBit(0); // overscan_info_present_flag
    const vst = opts.videoSignalPresent ?? 0;
    w.writeBit(vst);
    if (vst === 1) {
      w.writeBits(5, 3);
      w.writeBit(opts.fullRange ?? 0);
      const cdp = opts.colourDescPresent ?? 0;
      w.writeBit(cdp);
      if (cdp === 1) {
        w.writeBits(opts.primaries ?? 1, 8);
        w.writeBits(opts.transfer ?? 1, 8);
        w.writeBits(opts.matrix ?? 1, 8);
      }
    }
    w.writeBit(0); // chroma_loc_info_present_flag
    w.writeBit(0); // neutral_chroma_indication_flag
    w.writeBit(0); // field_seq_flag
    w.writeBit(0); // frame_field_info_present_flag
    w.writeBit(0); // default_display_window_flag
    w.writeBit(0); // vui_timing_info_present_flag
    w.writeBit(0); // bitstream_restriction_flag
  }
  const rbsp = w.toRbsp();
  // Prefix 2-byte HEVC SPS NAL header (type 33 -> (33 << 1) = 0x42, layer=0, tid=1 -> 0x01)
  const out: number[] = [0x42, 0x01];
  let zeros = 0;
  for (let i = 0; i < rbsp.byteLength; i++) {
    const b = rbsp[i];
    if (zeros >= 2 && b <= 0x03) {
      out.push(0x03);
      zeros = 0;
    }
    out.push(b);
    zeros = b === 0 ? zeros + 1 : 0;
  }
  return new Uint8Array(out);
}

function parseHevcVuiColor(sps: Uint8Array): ParsedVuiColor {
  const rbsp = new Uint8Array(sps.byteLength - 2);
  let rbspLen = 0;
  let zeros = 0;
  for (let i = 2; i < sps.byteLength; i++) {
    const b = sps[i];
    if (zeros >= 2 && b === 0x03) {
      zeros = 0;
      continue;
    }
    rbsp[rbspLen++] = b;
    zeros = b === 0 ? zeros + 1 : 0;
  }
  const r = new BitReader(rbsp.subarray(0, rbspLen));
  r.readBits(4);
  const maxSub = r.readBits(3);
  r.readBit();
  for (let i = 0; i < 6; i++) r.readBits(16); // profile_tier_level(1, 0)
  for (let i = 0; i < maxSub; i++) { r.readBit(); r.readBit(); }
  if (maxSub > 0) for (let i = maxSub; i < 8; i++) r.readBits(2);
  r.readUe(); // sps_id
  const chroma = r.readUe();
  if (chroma === 3) r.readBit();
  r.readUe();
  r.readUe();
  if (r.readBit() === 1) { r.readUe(); r.readUe(); r.readUe(); r.readUe(); }
  r.readUe();
  r.readUe();
  const log2Poc = r.readUe();
  const ord = r.readBit();
  for (let i = ord === 1 ? 0 : maxSub; i <= maxSub; i++) { r.readUe(); r.readUe(); r.readUe(); }
  for (let i = 0; i < 6; i++) r.readUe();
  if (r.readBit() === 1 && r.readBit() === 1) throw new Error("unexpected scaling list");
  r.readBit();
  r.readBit();
  if (r.readBit() === 1) { r.readBits(4); r.readBits(4); r.readUe(); r.readUe(); r.readBit(); }
  const numSt = r.readUe();
  const counts: number[] = [];
  for (let idx = 0; idx < numSt; idx++) {
    const inter = idx !== 0 ? r.readBit() : 0;
    if (inter === 1) {
      r.readBit();
      r.readUe();
      let next = 0;
      for (let j = 0; j <= counts[idx - 1]; j++) {
        const used = r.readBit();
        const useDelta = used === 1 ? 1 : r.readBit();
        if (useDelta === 1) next++;
      }
      counts.push(next);
    } else {
      const neg = r.readUe();
      const pos = r.readUe();
      counts.push(neg + pos);
      for (let j = 0; j < neg + pos; j++) { r.readUe(); r.readBit(); }
    }
  }
  if (r.readBit() === 1) {
    const nLt = r.readUe();
    for (let i = 0; i < nLt; i++) { r.readBits(log2Poc + 4); r.readBit(); }
  }
  r.readBit();
  r.readBit();
  const vuiPresent = r.readBit();
  if (!vuiPresent) {
    return {
      vuiPresent: 0,
      videoSignalPresent: 0,
      videoFullRange: 0,
      colourDescPresent: 0,
      colourPrimaries: 0,
      transferCharacteristics: 0,
      matrixCoefficients: 0,
      bitstreamRestriction: 0,
      maxNumReorderFrames: -1,
    };
  }
  if (r.readBit() === 1) {
    const ar = r.readBits(8);
    if (ar === 255) { r.readBits(16); r.readBits(16); }
  }
  if (r.readBit() === 1) r.readBit();
  const videoSignalPresent = r.readBit();
  let videoFullRange = 0;
  let colourDescPresent = 0;
  let colourPrimaries = 0;
  let transferCharacteristics = 0;
  let matrixCoefficients = 0;
  if (videoSignalPresent === 1) {
    r.readBits(3);
    videoFullRange = r.readBit();
    colourDescPresent = r.readBit();
    if (colourDescPresent === 1) {
      colourPrimaries = r.readBits(8);
      transferCharacteristics = r.readBits(8);
      matrixCoefficients = r.readBits(8);
    }
  }
  return {
    vuiPresent,
    videoSignalPresent,
    videoFullRange,
    colourDescPresent,
    colourPrimaries,
    transferCharacteristics,
    matrixCoefficients,
    bitstreamRestriction: 0,
    maxNumReorderFrames: -1,
  };
}

interface ParsedVuiColor {
  vuiPresent: number;
  videoSignalPresent: number;
  videoFullRange: number;
  colourDescPresent: number;
  colourPrimaries: number;
  transferCharacteristics: number;
  matrixCoefficients: number;
  bitstreamRestriction: number;
  maxNumReorderFrames: number;
}

function parseVuiColor(sps: Uint8Array): ParsedVuiColor {
  const r = new BitReader(stripEpb(sps));
  const profileIdc = r.readBits(8);
  r.readBits(8);
  r.readBits(8);
  r.readUe();
  if (profileIdc === 100) {
    r.readUe();
    r.readUe();
    r.readUe();
    r.readBit();
    r.readBit();
  }
  r.readUe();
  r.readUe();
  r.readUe();
  r.readUe();
  r.readBit();
  r.readUe();
  r.readUe();
  const frameMbsOnly = r.readBit();
  if (frameMbsOnly === 0) r.readBit();
  r.readBit();
  if (r.readBit() === 1) {
    r.readUe();
    r.readUe();
    r.readUe();
    r.readUe();
  }

  const vuiPresent = r.readBit();
  if (!vuiPresent) {
    return {
      vuiPresent: 0,
      videoSignalPresent: 0,
      videoFullRange: 0,
      colourDescPresent: 0,
      colourPrimaries: 0,
      transferCharacteristics: 0,
      matrixCoefficients: 0,
      bitstreamRestriction: 0,
      maxNumReorderFrames: -1,
    };
  }
  r.readBit(); // aspect_ratio
  r.readBit(); // overscan
  const videoSignalPresent = r.readBit();
  let videoFullRange = 0;
  let colourDescPresent = 0;
  let colourPrimaries = 0;
  let transferCharacteristics = 0;
  let matrixCoefficients = 0;
  if (videoSignalPresent) {
    r.readBits(3);
    videoFullRange = r.readBit();
    colourDescPresent = r.readBit();
    if (colourDescPresent) {
      colourPrimaries = r.readBits(8);
      transferCharacteristics = r.readBits(8);
      matrixCoefficients = r.readBits(8);
    }
  }
  r.readBit(); // chroma_loc
  const timingPresent = r.readBit();
  if (timingPresent) {
    r.readBits(32);
    r.readBits(32);
    r.readBit();
  }
  r.readBit(); // nal_hrd
  r.readBit(); // vcl_hrd
  r.readBit(); // pic_struct
  const bitstreamRestriction = r.readBit();
  let maxNumReorderFrames = -1;
  if (bitstreamRestriction) {
    r.readBit(); // motion_vectors_over_pic_boundaries
    r.readUe();
    r.readUe();
    r.readUe();
    r.readUe();
    maxNumReorderFrames = r.readUe();
  }
  return {
    vuiPresent,
    videoSignalPresent,
    videoFullRange,
    colourDescPresent,
    colourPrimaries,
    transferCharacteristics,
    matrixCoefficients,
    bitstreamRestriction,
    maxNumReorderFrames,
  };
}

void describe("rewriteH264SpsForZeroLatency Annex E.1.1 color matrix", () => {
  void it("injects BT.709 Limited with sRGB transfer (13) and zero-reorder on Baseline SPS with vuiPresent=0", () => {
    const sps = buildTestSps({ profileIdc: 66, vuiPresent: 0 });
    const rewritten = rewriteH264SpsForZeroLatency(sps, true, 0);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.vuiPresent, 1);
    assert.equal(parsed.videoSignalPresent, 1);
    assert.equal(parsed.videoFullRange, 0);
    assert.equal(parsed.colourDescPresent, 1);
    assert.equal(parsed.colourPrimaries, 1);
    assert.equal(parsed.transferCharacteristics, 13);
    assert.equal(parsed.matrixCoefficients, 1);
    assert.equal(parsed.bitstreamRestriction, 1);
    assert.equal(parsed.maxNumReorderFrames, 0);

    // Idempotent on second pass
    const twice = rewriteH264SpsForZeroLatency(rewritten, true, 0);
    const parsedTwice = parseVuiColor(twice);
    assert.equal(parsedTwice.colourPrimaries, 1);
    assert.equal(parsedTwice.transferCharacteristics, 13);
    assert.equal(parsedTwice.maxNumReorderFrames, 0);
  });

  void it("overrides existing hardware encoder BT.709 transfer (1) to sRGB (13) even when maxNumReorderFrames=0", () => {
    const sps = buildTestSps({
      profileIdc: 100,
      vuiPresent: 1,
      videoSignalPresent: 1,
      colourDescPresent: 1,
      fullRange: 0,
      primaries: 1,
      transfer: 1,
      matrix: 1,
      maxNumReorderFrames: 0,
    });
    const rewritten = rewriteH264SpsForZeroLatency(sps, false, 0);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.colourDescPresent, 1);
    assert.equal(parsed.colourPrimaries, 1);
    assert.equal(parsed.transferCharacteristics, 13);
    assert.equal(parsed.matrixCoefficients, 1);
    assert.equal(parsed.videoFullRange, 0);
    assert.equal(parsed.maxNumReorderFrames, 0);
  });

  void it("injects BT.709 Full with sRGB transfer (13) on High Profile SPS with vuiPresent=1 and no video_signal_type", () => {
    const sps = buildTestSps({ profileIdc: 100, vuiPresent: 1, videoSignalPresent: 0 });
    const rewritten = rewriteH264SpsForZeroLatency(sps, true, 1);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.videoSignalPresent, 1);
    assert.equal(parsed.videoFullRange, 1);
    assert.equal(parsed.colourDescPresent, 1);
    assert.equal(parsed.colourPrimaries, 1);
    assert.equal(parsed.transferCharacteristics, 13);
    assert.equal(parsed.matrixCoefficients, 1);
    assert.equal(parsed.maxNumReorderFrames, 0);
  });

  void it("injects BT.601 Limited with sRGB transfer (13) on High Profile SPS with video_signal_type=1 and no colour_description", () => {
    const sps = buildTestSps({
      profileIdc: 100,
      vuiPresent: 1,
      videoSignalPresent: 1,
      colourDescPresent: 0,
    });
    const rewritten = rewriteH264SpsForZeroLatency(sps, true, 2);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.videoSignalPresent, 1);
    assert.equal(parsed.videoFullRange, 0);
    assert.equal(parsed.colourDescPresent, 1);
    assert.equal(parsed.colourPrimaries, 6);
    assert.equal(parsed.transferCharacteristics, 13);
    assert.equal(parsed.matrixCoefficients, 6);
    assert.equal(parsed.maxNumReorderFrames, 0);
  });

  void it("rewrites HEVC SPS VUI to sRGB transfer (13) only in HybridGfxV1 mode", () => {
    const rawNoVui = buildTestHevcSps({ vuiPresent: 0, includeShortTermRps: true });
    assert.equal(rewriteHevcSpsForHybridColor(rawNoVui, undefined), rawNoVui);

    const injected = rewriteHevcSpsForHybridColor(rawNoVui, 0);
    const pInjected = parseHevcVuiColor(injected);
    assert.equal(pInjected.vuiPresent, 1);
    assert.equal(pInjected.videoSignalPresent, 1);
    assert.equal(pInjected.videoFullRange, 0);
    assert.equal(pInjected.colourDescPresent, 1);
    assert.equal(pInjected.colourPrimaries, 1);
    assert.equal(pInjected.transferCharacteristics, 13);
    assert.equal(pInjected.matrixCoefficients, 1);

    const rawBt709 = buildTestHevcSps({
      vuiPresent: 1,
      videoSignalPresent: 1,
      colourDescPresent: 1,
      fullRange: 0,
      primaries: 1,
      transfer: 1,
      matrix: 1,
      includeShortTermRps: true,
    });
    const overridden = rewriteHevcSpsForHybridColor(rawBt709, 0);
    const pOver = parseHevcVuiColor(overridden);
    assert.equal(pOver.colourPrimaries, 1);
    assert.equal(pOver.transferCharacteristics, 13);
    assert.equal(pOver.matrixCoefficients, 1);
    assert.equal(pOver.videoFullRange, 0);
  });

  void it("feeds HEVC keyframe + P-frame with HybridVideoPrefix without mid-GOP reconfigure", () => {
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const configureDescs: Uint8Array[] = [];
    const fedChunks: Array<{ type: string }> = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }
    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      public configure(cfg: { description?: Uint8Array }): void {
        this.state = "configured";
        if (cfg.description) configureDescs.push(new Uint8Array(cfg.description));
      }
      public decode(chunk: MockEncodedVideoChunk): void {
        fedChunks.push({ type: chunk.type });
      }
      public close(): void {
        this.state = "closed";
      }
    }
    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    const extractHevcSpsFromHvcC = (hvcC: Uint8Array): Uint8Array => {
      const numArrays = hvcC[22];
      let p = 23;
      for (let i = 0; i < numArrays; i++) {
        const type = hvcC[p] & 0x3f;
        const numNalus = (hvcC[p + 1] << 8) | hvcC[p + 2];
        p += 3;
        for (let j = 0; j < numNalus; j++) {
          const nLen = (hvcC[p] << 8) | hvcC[p + 1];
          p += 2;
          if (type === 33) return hvcC.subarray(p, p + nLen);
          p += nLen;
        }
      }
      throw new Error("SPS not found in hvcC");
    };
    const makeHevcPkt = (
      seq: number,
      isKey: boolean,
      hybridColorFlags: number | null,
      nals: Uint8Array[]
    ): ArrayBuffer => {
      const prefix = hybridColorFlags === null ? [] : [1, 0, hybridColorFlags & 0xff, 1, 0x01];
      let bodyLen = prefix.length;
      for (const n of nals) bodyLen += 4 + n.byteLength;
      const buf = new ArrayBuffer(20 + bodyLen);
      const dv = new DataView(buf);
      const bytes = new Uint8Array(buf);
      dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
      dv.setUint32(4, 128, true);
      dv.setUint32(8, 64, true);
      dv.setUint32(12, seq, true);
      dv.setUint32(
        16,
        (isKey ? 1 : 0) | 2 | (hybridColorFlags === null ? 0 : LIVE_H264_FLAG_HYBRID_MASK),
        true
      );
      let off = 20;
      if (prefix.length > 0) {
        bytes.set(prefix, off);
        off += prefix.length;
      }
      for (const n of nals) {
        bytes.set([0, 0, 0, 1], off);
        off += 4;
        bytes.set(n, off);
        off += n.byteLength;
      }
      return buf;
    };

    try {
      const vps = new Uint8Array([0x40, 0x01, 0x0c, 0x01, 0xff]);
      const sps = buildTestHevcSps({
        vuiPresent: 1,
        videoSignalPresent: 1,
        colourDescPresent: 1,
        fullRange: 0,
        primaries: 1,
        transfer: 1,
        matrix: 1,
      });
      const pps = new Uint8Array([0x44, 0x01, 0xc1, 0x72]);
      const idr = new Uint8Array([0x26, 0x01, 0xaf, 0x01]);
      const trail = new Uint8Array([0x02, 0x01, 0x55, 0x01]);

      const dec = new HardwareH264StreamDecoder("avc1.42e01e", () => {}, () => {}, () => {}, "prefer-hardware", "hvc1.1.6.L120.B0");
      assert.equal(dec.decodePacket(makeHevcPkt(1, true, 0, [vps, sps, pps, idr])), true);
      assert.equal(configureDescs.length, 1);
      const spsColor = parseHevcVuiColor(extractHevcSpsFromHvcC(configureDescs[0]));
      assert.equal(spsColor.transferCharacteristics, 13);
      assert.equal(spsColor.colourPrimaries, 1);
      assert.equal(spsColor.matrixCoefficients, 1);

      // Mid-GOP P-frame with classic (null) prefix must NOT trigger reconfigure
      assert.equal(dec.decodePacket(makeHevcPkt(2, false, null, [trail])), true);
      assert.equal(configureDescs.length, 1);
      assert.equal(fedChunks.length, 2);
      dec.dispose();
    } finally {
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }
  });

  void it("leaves colour description absent in ClassicVideo mode (colorFlags=undefined)", () => {
    const sps = buildTestSps({ profileIdc: 66, vuiPresent: 0 });
    const rewritten = rewriteH264SpsForZeroLatency(sps, true, undefined);
    const parsed = parseVuiColor(rewritten);
    assert.equal(parsed.vuiPresent, 1);
    assert.equal(parsed.colourDescPresent, 0);
    assert.equal(parsed.bitstreamRestriction, 1);
    assert.equal(parsed.maxNumReorderFrames, 0);
  });

  void it("does not reconfigure VideoDecoder mid-GOP on hybrid/classic P-frames", () => {
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;

    const configureDescs: Uint8Array[] = [];
    const fedChunks: Array<{ type: string; data: Uint8Array }> = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }

    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      public configure(cfg: { description?: Uint8Array }): void {
        this.state = "configured";
        if (cfg.description) {
          configureDescs.push(new Uint8Array(cfg.description));
        }
      }
      public decode(chunk: MockEncodedVideoChunk): void {
        fedChunks.push({ type: chunk.type, data: chunk.data });
      }
      public close(): void {
        this.state = "closed";
      }
    }

    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    const extractSpsFromAvcC = (avcC: Uint8Array): Uint8Array => {
      const spsLen = (avcC[6] << 8) | avcC[7];
      return avcC.subarray(8, 8 + spsLen);
    };
    const makePkt = (seq: number, isKey: boolean, hybridColorFlags: number | null, nals: Uint8Array[]): ArrayBuffer => {
      const prefix =
        hybridColorFlags === null
          ? []
          : [1, 0, hybridColorFlags & 0xff, 1, 0x01];
      let bodyLen = prefix.length;
      for (const n of nals) bodyLen += 4 + n.byteLength;
      const buf = new ArrayBuffer(20 + bodyLen);
      const dv = new DataView(buf);
      const bytes = new Uint8Array(buf);
      dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
      dv.setUint32(4, 128, true);
      dv.setUint32(8, 64, true);
      dv.setUint32(12, seq, true);
      dv.setUint32(16, (isKey ? 1 : 0) | (hybridColorFlags === null ? 0 : LIVE_H264_FLAG_HYBRID_MASK), true);
      let off = 20;
      if (prefix.length > 0) {
        bytes.set(prefix, off);
        off += prefix.length;
      }
      for (const n of nals) {
        bytes.set([0, 0, 0, 1], off);
        off += 4;
        bytes.set(n, off);
        off += n.byteLength;
      }
      return buf;
    };

    try {
      const sps = buildTestSps({ profileIdc: 66, vuiPresent: 0 });
      const pps = new Uint8Array([0x68, 0xce, 0x3c, 0x80]);
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const pSlice = new Uint8Array([0x41, 0x9a, 0x22, 0x11]);

      const dec = new HardwareH264StreamDecoder(
        "avc1.42e01e",
        () => {},
        () => {},
        () => {}
      );

      // 1. Masked Keyframe (seq=1) configures once with BT.709 VUI injected into avcC.
      assert.equal(dec.decodePacket(makePkt(1, true, 0, [sps, pps, idr])), true);
      assert.equal(configureDescs.length, 1);
      assert.equal(fedChunks.length, 1);
      assert.equal(fedChunks[0].type, "key");
      const kfColor = parseVuiColor(extractSpsFromAvcC(configureDescs[0]));
      assert.equal(kfColor.colourDescPresent, 1);
      assert.equal(kfColor.colourPrimaries, 1);
      assert.equal(kfColor.transferCharacteristics, 13);
      const kfMask = dec.consumeHybridMaskForSeq(1);
      assert.ok(kfMask, "reconfigure must preserve the current keyframe's hybrid mask");
      assert.equal(kfMask.colorFlags, 0);

      // 2. Masked P-frame (seq=2) feeds cleanly with zero extra configure().
      assert.equal(dec.decodePacket(makePkt(2, false, 0, [pSlice])), true);
      assert.equal(configureDescs.length, 1);
      assert.equal(fedChunks.length, 2);
      assert.equal(fedChunks[1].type, "delta");

      // 3. Unmasked P-frame (seq=3, mid-GOP disable) feeds cleanly with zero configure() reset.
      assert.equal(dec.decodePacket(makePkt(3, false, null, [pSlice])), true);
      assert.equal(configureDescs.length, 1);
      assert.equal(fedChunks.length, 3);
      assert.equal(fedChunks[2].type, "delta");

      // 4. Unmasked Keyframe (seq=4) reconfigures cleanly back to classic VUI (colourDescPresent=0).
      assert.equal(dec.decodePacket(makePkt(4, true, null, [sps, pps, idr])), true);
      assert.equal(configureDescs.length, 2);
      assert.equal(fedChunks.length, 4);
      assert.equal(fedChunks[3].type, "key");
      const classicColor = parseVuiColor(extractSpsFromAvcC(configureDescs[1]));
      assert.equal(classicColor.colourDescPresent, 0);

      // 5. Masked Keyframe (seq=5) with HYBRID_COLOR_FLAG_BYPASS_BRIDGE (0x08) strips bit 0x08
      // from colorFlags so it still configures cleanly as BT.709 Limited (0) and never reconfigures on seq=8.
      assert.equal(dec.decodePacket(makePkt(5, true, 0x08 | 0, [sps, pps, idr])), true);
      assert.equal(configureDescs.length, 3);
      assert.equal(fedChunks.length, 5);
      const bridgeKfColor = parseVuiColor(extractSpsFromAvcC(configureDescs[2]));
      assert.equal(bridgeKfColor.colourDescPresent, 1);
      assert.equal(bridgeKfColor.colourPrimaries, 1);
      assert.equal(bridgeKfColor.videoFullRange, 0);
      const bridgeKfMask = dec.consumeHybridMaskForSeq(5);
      assert.ok(bridgeKfMask);
      assert.equal(bridgeKfMask.colorFlags, 0);

      // 6. Bridged P-frame jumping seq=5 -> seq=8 with bypass-bridge bit 0x08 feeds without gap rejection.
      assert.equal(dec.decodePacket(makePkt(8, false, 0x08 | 0, [pSlice])), true);
      assert.equal(configureDescs.length, 3);
      assert.equal(fedChunks.length, 6);
      assert.equal(fedChunks[5].type, "delta");

      dec.dispose();
    } finally {
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }
  });

  void it("measures marginal per-frame service time when Android AMediaCodec pipelines with decodeQueueSize=0", () => {
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
      VideoFrame?: unknown;
      performance?: { now: () => number };
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const origVideoFrame = g.VideoFrame;
    const origPerfNow = performance.now;

    let fakeNowMs = 1000;
    const recordedDecodeMs: number[] = [];
    let outputCb: ((vf: { timestamp: number; displayWidth: number; displayHeight: number; codedWidth: number; codedHeight: number; close: () => void }) => void) | null = null;
    const inFlightTs: number[] = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }

    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      // Android AMediaCodec drains decodeQueueSize to 0 as soon as NDK input slots accept the chunk.
      public decodeQueueSize = 0;
      constructor(init: { output: typeof outputCb }) {
        outputCb = init.output;
      }
      public configure(): void {
        this.state = "configured";
      }
      public decode(chunk: MockEncodedVideoChunk): void {
        inFlightTs.push(chunk.timestamp);
      }
      public close(): void {
        this.state = "closed";
      }
    }

    const emitFrame = (ts: number) => {
      outputCb?.({
        timestamp: ts,
        displayWidth: 2880,
        displayHeight: 1800,
        codedWidth: 2880,
        codedHeight: 1800,
        close: () => {},
      });
    };

    const makeH264Pkt = (seq: number, isKey: boolean, nals: Uint8Array[]): ArrayBuffer => {
      let bodyLen = 0;
      for (const n of nals) bodyLen += 4 + n.byteLength;
      const buf = new ArrayBuffer(20 + bodyLen);
      const dv = new DataView(buf);
      const bytes = new Uint8Array(buf);
      dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
      dv.setUint32(4, 2880, true);
      dv.setUint32(8, 1800, true);
      dv.setUint32(12, seq, true);
      dv.setUint32(16, isKey ? 1 : 0, true);
      let off = 20;
      for (const n of nals) {
        bytes.set([0, 0, 0, 1], off);
        off += 4;
        bytes.set(n, off);
        off += n.byteLength;
      }
      return buf;
    };

    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;
    performance.now = () => fakeNowMs;

    try {
      const sps = buildTestSps({ profileIdc: 66, vuiPresent: 0 });
      const pps = new Uint8Array([0x68, 0xce, 0x3c, 0x80]);
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const pSlice = new Uint8Array([0x41, 0x9a, 0x22, 0x11]);

      const dec = new HardwareH264StreamDecoder(
        "avc1.42e01e",
        (_vf, _w, _h, _seq, decodeMs) => {
          recordedDecodeMs.push(decodeMs);
        },
        () => {},
        () => {}
      );

      // Simulate 3-frame hardware pipeline: fed every 16ms, each exits 55ms after feed (62.5 FPS throughput).
      for (let i = 0; i < 6; i++) {
        fakeNowMs = 1000 + i * 16;
        dec.decodePacket(makeH264Pkt(i + 1, i === 0, i === 0 ? [sps, pps, idr] : [pSlice]));
        if (i >= 3) {
          fakeNowMs = 1000 + (i - 3) * 16 + 55;
          emitFrame(inFlightTs.shift()!);
        }
      }
      while (inFlightTs.length > 0) {
        const idx = 6 - inFlightTs.length;
        fakeNowMs = 1000 + idx * 16 + 55;
        emitFrame(inFlightTs.shift()!);
      }

      assert.equal(recordedDecodeMs.length, 6);
      assert.ok(recordedDecodeMs[0] <= 32, `cold Frame 0 decodeMs should be clamped <= 32, got ${recordedDecodeMs[0]}`);
      for (let i = 1; i < recordedDecodeMs.length; i++) {
        assert.ok(
          recordedDecodeMs[i] < 20,
          `pipelined Frame ${i} marginal decodeMs should be < 20ms (not 55ms pipeline depth), got ${recordedDecodeMs[i]}`
        );
      }
      dec.dispose();
    } finally {
      performance.now = origPerfNow;
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
      g.VideoFrame = origVideoFrame;
    }
  });

  it("consumeAccumulatedHybridMaskUpToSeq sorts oldest-to-newest across normal and u32 wrap sequences", () => {
    const dec = new HardwareH264StreamDecoder(
      "avc1.42e01e",
      () => {},
      () => {},
      () => {}
    );
    const map = (
      dec as unknown as {
        pendingHybridMasksBySeq: Map<
          number,
          { colorFlags: number; gridCols: number; dirtyTileBitmap: Uint8Array; isKeyframe: boolean }
        >;
      }
    ).pendingHybridMasksBySeq;

    // Normal order inserted shuffled: keyframe at 98 followed by partial dirty masks at 99 & 100.
    // Because 98 is oldest, sorting oldest->newest selects seq=100 as `latest` (`colorFlags=3`)
    // and preserves `isKeyframe=true` (full-frame reset).
    map.set(100, {
      colorFlags: 3,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0100]),
      isKeyframe: false,
    });
    map.set(98, {
      colorFlags: 1,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0001]),
      isKeyframe: true,
    });
    map.set(99, {
      colorFlags: 2,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0010]),
      isKeyframe: false,
    });
    const mergedNormal = dec.consumeAccumulatedHybridMaskUpToSeq(100);
    assert.ok(mergedNormal);
    assert.equal(mergedNormal.isKeyframe, true);
    assert.equal(mergedNormal.colorFlags, 3);
    assert.equal(mergedNormal.dirtyTileBitmap[0], 0b0100);

    // Pure non-keyframe masks union all dirty bits while retaining newest `colorFlags`.
    map.set(100, {
      colorFlags: 7,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0100]),
      isKeyframe: false,
    });
    map.set(98, {
      colorFlags: 5,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0001]),
      isKeyframe: false,
    });
    map.set(99, {
      colorFlags: 6,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0010]),
      isKeyframe: false,
    });
    const mergedUnion = dec.consumeAccumulatedHybridMaskUpToSeq(100);
    assert.ok(mergedUnion);
    assert.equal(mergedUnion.isKeyframe, false);
    assert.equal(mergedUnion.colorFlags, 7);
    assert.equal(mergedUnion.dirtyTileBitmap[0], 0b0111);

    // Wrap-around u32 sequence: 0xffffffff (dirty) -> 0 (dirty) -> 1 (keyframe).
    map.set(1, {
      colorFlags: 9,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0100]),
      isKeyframe: true,
    });
    map.set(0xffffffff, {
      colorFlags: 7,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0001]),
      isKeyframe: false,
    });
    map.set(0, {
      colorFlags: 8,
      gridCols: 4,
      dirtyTileBitmap: new Uint8Array([0b0010]),
      isKeyframe: false,
    });
    const mergedWrap = dec.consumeAccumulatedHybridMaskUpToSeq(1);
    assert.ok(mergedWrap);
    assert.equal(mergedWrap.isKeyframe, true);
    assert.equal(mergedWrap.colorFlags, 9);
    assert.equal(mergedWrap.dirtyTileBitmap[0], 0b0100);

    dec.dispose();
  });

  it("picks resolution-appropriate AV1/VP9 levels and parses AV1 sequence header OBUs", () => {
    // 2560x1440 MUST upgrade Level 4.0 (av01.0.08M.08) to at least Level 5.1 (av01.0.13M.08)
    assert.equal(pickAv1CodecForSize(2560, 1440, "av01.0.08M.08"), "av01.0.13M.08");
    assert.equal(pickAv1CodecForSize(3840, 2160, "av01.0.08M.08"), "av01.0.13M.08");
    assert.equal(pickAv1CodecForSize(2560, 1440, "av01.0.12M.08"), "av01.0.12M.08");
    assert.equal(pickAv1CodecForSize(2560, 1440, "av01.0.13M.08"), "av01.0.13M.08");
    assert.equal(pickAv1CodecForSize(1920, 1080, "av01.0.08M.08"), "av01.0.08M.08");
    assert.equal(pickAv1CodecForSize(1920, 1080, null), "av01.0.09M.08");
    assert.equal(pickAv1CodecForSize(7680, 4320, "av01.0.13M.08"), "av01.0.17M.08");

    // VP9 level scaling
    assert.equal(pickVp9CodecForSize(2560, 1440, "vp09.00.31.08"), "vp09.00.51.08");
    assert.equal(pickVp9CodecForSize(1920, 1080, "vp09.00.31.08"), "vp09.00.41.08");
    assert.equal(pickVp9CodecForSize(1280, 720, "vp09.00.31.08"), "vp09.00.31.08");
    assert.equal(pickVp9CodecForSize(3840, 2160, "vp09.00.50.08"), "vp09.00.50.08");

    // Reduced still-picture AV1 OBU_SEQUENCE_HEADER (profile=0, still=1, reduced=1, level=13 -> av01.0.13M.08)
    // Header byte: 0b0_0001_0_1_0 = 0x0a, size=2, payload bits: 000 1 1 01101 000000 = 0x1b, 0x40
    const reducedSeq = new Uint8Array([0x0a, 0x02, 0x1b, 0x40]);
    assert.equal(parseAv1SequenceHeaderCodec(reducedSeq), "av01.0.13M.08");

    // Non-reduced AV1 OBU_SEQUENCE_HEADER (profile=0, still=0, reduced=0, timing=0, init_delay=0,
    // op_cnt_minus_1=0, idc=0 (12b), level=12 (01100), tier=1 (H) -> av01.0.12H.08)
    const bw = new BitWriter();
    bw.writeBits(0, 3); // profile
    bw.writeBit(0); // still
    bw.writeBit(0); // reduced
    bw.writeBit(0); // timing_info_present_flag
    bw.writeBit(0); // initial_display_delay_present_flag
    bw.writeBits(0, 5); // operating_points_cnt_minus_1
    bw.writeBits(0, 12); // operating_point_idc[0]
    bw.writeBits(12, 5); // seq_level_idx[0] = 5.0
    bw.writeBit(1); // seq_tier[0] = High
    const fullPayload = bw.toRbsp();
    const fullSeq = new Uint8Array(2 + fullPayload.length);
    fullSeq[0] = 0x0a;
    fullSeq[1] = fullPayload.length;
    fullSeq.set(fullPayload, 2);
    assert.equal(parseAv1SequenceHeaderCodec(fullSeq), "av01.0.12H.08");

    // Truncated / non-sequence OBU returns null safely
    assert.equal(parseAv1SequenceHeaderCodec(new Uint8Array([0x32, 0x02, 0x11, 0x22])), null);
    assert.equal(parseAv1SequenceHeaderCodec(new Uint8Array([0x0a, 0x05, 0x1b])), null);
  });

  it("keeps JS pending chunk backlog above Rust MAX_DOWNSTREAM_BURST_FRAMES (8)", () => {
    assert.equal(resolveMaxPendingJsChunks(2), 24);
    assert.equal(resolveMaxPendingJsChunks(1), 24);
    assert.equal(resolveMaxPendingJsChunks(4), 36);
    assert.ok(resolveMaxPendingJsChunks(2) > 8);
    assert.ok(resolveMaxPendingJsChunks(4) > 8);
  });

  it("resolves decoder mode and switches HardwareH264StreamDecoder live", () => {
    assert.equal(resolveDecoderHardwareAcceleration("auto", "prefer-hardware"), "prefer-hardware");
    assert.equal(resolveDecoderHardwareAcceleration("auto", "no-preference"), "no-preference");
    assert.equal(resolveDecoderHardwareAcceleration("hardware", "no-preference"), "prefer-hardware");
    assert.equal(resolveDecoderHardwareAcceleration("software", "prefer-hardware"), "prefer-software");

    let kfRequests = 0;
    const dec = new HardwareH264StreamDecoder(
      "avc1.64002a",
      () => {},
      () => {
        kfRequests += 1;
      },
      () => {},
      "prefer-hardware",
      null,
      undefined,
      { decoderMode: "auto" }
    );
    const internals = dec as unknown as {
      decoderMode: string;
      hardwareAcceleration: HardwareAcceleration;
      initialHardwareAcceleration: HardwareAcceleration;
      errorCount: number;
      consecutiveSilentStalls: number;
    };
    assert.equal(internals.decoderMode, "auto");
    assert.equal(internals.hardwareAcceleration, "prefer-hardware");

    // No-op when unchanged
    dec.setDecoderMode("auto", "prefer-hardware");
    assert.equal(kfRequests, 0);

    // Switching to software forces prefer-software, clears error counters, and requests IDR
    internals.errorCount = 3;
    internals.consecutiveSilentStalls = 2;
    dec.setDecoderMode("software", "prefer-hardware");
    assert.equal(internals.decoderMode, "software");
    assert.equal(internals.hardwareAcceleration, "prefer-software");
    assert.equal(internals.initialHardwareAcceleration, "prefer-software");
    assert.equal(internals.errorCount, 0);
    assert.equal(internals.consecutiveSilentStalls, 0);
    assert.equal(kfRequests, 1);

    // Switching back to hardware restores prefer-hardware
    dec.setDecoderMode("hardware", "no-preference");
    assert.equal(internals.decoderMode, "hardware");
    assert.equal(internals.hardwareAcceleration, "prefer-hardware");
    assert.equal(internals.initialHardwareAcceleration, "prefer-hardware");
    dec.dispose();
  });

  it("clears and restores AV1/VP9/HEVC alternative codecs across software <-> auto mode toggles", () => {
    const dec = new HardwareH264StreamDecoder(
      "avc1.64002a",
      () => {},
      () => {},
      () => {},
      "prefer-hardware",
      "hvc1.1.6.L150.B0",
      undefined,
      {
        av1Codec: "av01.0.08M.08",
        vp9Codec: "vp09.00.41.08",
        decoderMode: "auto",
      }
    );
    const internals = dec as unknown as {
      decoderMode: string;
      hardwareAcceleration: HardwareAcceleration;
      av1FallbackCodec: string | null;
      vp9FallbackCodec: string | null;
      hevcFallbackCodec: string | null;
      cachedHevcCodec: string | null;
    };
    assert.equal(internals.av1FallbackCodec, "av01.0.08M.08");
    assert.equal(internals.vp9FallbackCodec, "vp09.00.41.08");
    assert.equal(internals.hevcFallbackCodec, "hvc1.1.6.L150.B0");
    assert.equal(internals.cachedHevcCodec, "hvc1.1.6.L150.B0");

    dec.setDecoderMode("software", "prefer-hardware");
    dec.setAlternativeCodecs(null, null, null);
    assert.equal(internals.decoderMode, "software");
    assert.equal(internals.hardwareAcceleration, "prefer-software");
    assert.equal(internals.av1FallbackCodec, null);
    assert.equal(internals.vp9FallbackCodec, null);
    assert.equal(internals.hevcFallbackCodec, null);
    assert.equal(internals.cachedHevcCodec, null);

    dec.setDecoderMode("auto", "prefer-hardware");
    dec.setAlternativeCodecs("av01.0.12M.08", "vp09.00.50.08", "hvc1.1.6.L120.B0");
    assert.equal(internals.decoderMode, "auto");
    assert.equal(internals.hardwareAcceleration, "prefer-hardware");
    assert.equal(internals.av1FallbackCodec, "av01.0.12M.08");
    assert.equal(internals.vp9FallbackCodec, "vp09.00.50.08");
    assert.equal(internals.hevcFallbackCodec, "hvc1.1.6.L120.B0");
    assert.equal(internals.cachedHevcCodec, "hvc1.1.6.L120.B0");
    dec.dispose();
  });

  it("raises undersized HEVC general_level_idc to resolution floor in both codec and hvcC[12]", () => {
    assert.equal(minHevcLevelIdcForResolution(640, 360), 90);
    assert.equal(minHevcLevelIdcForResolution(1280, 720), 93);
    assert.equal(minHevcLevelIdcForResolution(720, 1600), 120);
    assert.equal(minHevcLevelIdcForResolution(1080, 2400), 150);
    assert.equal(minHevcLevelIdcForResolution(3840, 2160), 150);
    assert.equal(minHevcLevelIdcForResolution(4096, 2304), 153);

    const vps = new Uint8Array([0x40, 0x01, 0x0c, 0x01, 0xff]);
    const pps = new Uint8Array([0x44, 0x01, 0xc1, 0x72]);

    // MediaTek L93 @ 1080x2400 -> L150
    const sps93 = buildTestHevcSps({ vuiPresent: 0, levelIdc: 93 });
    const raised1080 = buildHvcCDecoderConfig(vps, sps93, pps, undefined, 1080, 2400);
    assert.equal(raised1080.codec, "hvc1.1.6.L150.B0");
    assert.equal(raised1080.hvcC[12], 150);

    // MediaTek L90 @ 720x1600 -> L120
    const sps90 = buildTestHevcSps({ vuiPresent: 0, levelIdc: 90 });
    const raised720 = buildHvcCDecoderConfig(vps, sps90, pps, undefined, 720, 1600);
    assert.equal(raised720.codec, "hvc1.1.6.L120.B0");
    assert.equal(raised720.hvcC[12], 120);

    // Valid higher level L153 @ 1080x2400 stays untouched
    const sps153 = buildTestHevcSps({ vuiPresent: 0, levelIdc: 153 });
    const untouched = buildHvcCDecoderConfig(vps, sps153, pps, undefined, 1080, 2400);
    assert.equal(untouched.codec, "hvc1.1.6.L153.B0");
    assert.equal(untouched.hvcC[12], 153);
  });
});

describe("AVC level floor and keyframe backoff", () => {
  it("raises bogus low AVC levels to the minimum required by size and fps", () => {
    assert.equal(resolveAvcCodecLevelIdc(10, 1080, 2400, 60), 0x33);
    assert.equal(resolveAvcCodecLevelIdc(0x2a, 1920, 1080, 60), 0x2a);
    assert.equal(resolveAvcCodecLevelIdc(0x34, 1080, 2400, 60), 0x34);
    assert.equal(resolveAvcCodecLevelIdc(10, 0, 0), 10);
  });

  it("backs off repeated keyframe requests and resets after a quiet gap", () => {
    assert.equal(nextKeyframeRequestBackoffMs(250, 100), 500);
    assert.equal(nextKeyframeRequestBackoffMs(1000, 100), 2000);
    assert.equal(nextKeyframeRequestBackoffMs(2000, 100), 2000);
    assert.equal(nextKeyframeRequestBackoffMs(2000, 5000), 250);
  });

  it("patches embedded High Profile SPS RBSP level_idc alongside avcC[3] and codec for 1080x2400", () => {
    const pps = new Uint8Array([0x68, 0xce, 0x3c, 0x80]);

    // (a) Bogus Level 1.0 (0x0a) High Profile SPS at 1080x2400 (68x150 MBs, cropRight=4 -> 1080px),
    // tested BOTH without VUI and with existing zero-reorder VUI (exercising the early-return guard).
    for (const vuiPresent of [0, 1] as const) {
      const bogusSps = buildTestSps({
        profileIdc: 100,
        levelIdc: 0x0a,
        widthMbsMinus1: 67,
        heightMapUnitsMinus1: 149,
        cropRight: 4,
        vuiPresent,
        maxNumReorderFrames: vuiPresent === 1 ? 0 : undefined,
      });
      assert.equal(bogusSps[3], 0x0a);

      const built = buildAvcCDecoderConfig(bogusSps, pps, undefined, 1080, 2400);
      assert.equal(built.codec, "avc1.640033");
      assert.ok(built.avcC[3] >= 0x32, `expected avcC[3] >= 0x32, got 0x${built.avcC[3].toString(16)}`);
      assert.equal(built.avcC[3], 0x33);

      const spsLen = (built.avcC[6] << 8) | built.avcC[7];
      const embeddedSps = built.avcC.subarray(8, 8 + spsLen);
      assert.equal(embeddedSps[3], built.avcC[3]);
      assert.ok(embeddedSps[3] >= 0x2a);
      const parsedVui = parseVuiColor(embeddedSps);
      assert.equal(parsedVui.vuiPresent, 1);
      assert.equal(parsedVui.bitstreamRestriction, 1);
      assert.equal(parsedVui.maxNumReorderFrames, 0);
    }

    // End-to-end through HardwareH264StreamDecoder.decodePacket at 1080x2400
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const configuredConfigs: Array<{ codec: string; description?: Uint8Array }> = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }
    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      public configure(cfg: { codec: string; description?: Uint8Array }): void {
        this.state = "configured";
        configuredConfigs.push({
          codec: cfg.codec,
          description: cfg.description ? new Uint8Array(cfg.description) : undefined,
        });
      }
      public decode(): void {}
      public close(): void {
        this.state = "closed";
      }
    }
    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    try {
      const bogusSps = buildTestSps({
        profileIdc: 100,
        levelIdc: 0x0a,
        widthMbsMinus1: 67,
        heightMapUnitsMinus1: 149,
        cropRight: 4,
        vuiPresent: 1,
        maxNumReorderFrames: 0,
      });
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const nals = [bogusSps, pps, idr];
      let bodyLen = 0;
      for (const n of nals) bodyLen += 4 + n.byteLength;
      const pkt = new ArrayBuffer(20 + bodyLen);
      const dv = new DataView(pkt);
      const bytes = new Uint8Array(pkt);
      dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
      dv.setUint32(4, 1080, true);
      dv.setUint32(8, 2400, true);
      dv.setUint32(12, 1, true);
      dv.setUint32(16, 1, true);
      let off = 20;
      for (const n of nals) {
        bytes.set([0, 0, 0, 1], off);
        off += 4;
        bytes.set(n, off);
        off += n.byteLength;
      }

      const dec = new HardwareH264StreamDecoder(
        "avc1.42e01e",
        () => {},
        () => {},
        () => {}
      );
      assert.equal(dec.decodePacket(pkt), true);
      assert.equal(configuredConfigs.length, 1);
      assert.equal(configuredConfigs[0].codec, "avc1.640033");
      const avcC = configuredConfigs[0].description!;
      assert.ok(avcC);
      assert.equal(avcC[3], 0x33);
      const spsLen = (avcC[6] << 8) | avcC[7];
      const embeddedSps = avcC.subarray(8, 8 + spsLen);
      assert.equal(embeddedSps[3], 0x33);
      const parsedVui = parseVuiColor(embeddedSps);
      assert.equal(parsedVui.bitstreamRestriction, 1);
      assert.equal(parsedVui.maxNumReorderFrames, 0);
      dec.dispose();
    } finally {
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }

    // (b) An SPS already at Level 5.1 (0x33) keeps 0x33 unchanged across 1080p and 1080x2400.
    const sps51 = buildTestSps({
      profileIdc: 100,
      levelIdc: 0x33,
      vuiPresent: 0,
    });
    const rewritten51 = rewriteH264SpsForZeroLatency(
      sps51,
      false,
      undefined,
      resolveAvcCodecLevelIdc(0x33, 1920, 1080)
    );
    assert.equal(rewritten51[3], 0x33);
    const built51At1080p = buildAvcCDecoderConfig(sps51, pps, undefined, 1920, 1080);
    assert.equal(built51At1080p.codec, "avc1.640033");
    assert.equal(built51At1080p.avcC[3], 0x33);
    const embedded51Len = (built51At1080p.avcC[6] << 8) | built51At1080p.avcC[7];
    assert.equal(built51At1080p.avcC.subarray(8, 8 + embedded51Len)[3], 0x33);
  });

  it("allows Android software H.264 fallback on 1080x2400 FHD+ while excluding 1440x3200 2K", () => {
    const g = globalThis as unknown as {
      navigator?: { userAgent: string };
    };
    const origDesc = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    Object.defineProperty(globalThis, "navigator", {
      value: { userAgent: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36" },
      configurable: true,
    });

    try {
      const makeDecAt = (w: number, h: number) => {
        const dec = new HardwareH264StreamDecoder(
          "avc1.640033",
          () => {},
          () => {},
          () => {},
          "prefer-hardware"
        );
        const internals = dec as unknown as {
          configuredW: number;
          configuredH: number;
          configuredCodecKind: string;
          chunksSinceLastOutput: number;
          consecutiveSilentStalls: number;
          hardwareAcceleration: HardwareAcceleration;
          handleSilentStall: (reason: string) => boolean;
        };
        internals.configuredW = w;
        internals.configuredH = h;
        internals.configuredCodecKind = "h264";
        internals.chunksSinceLastOutput = 4;
        internals.consecutiveSilentStalls = 1; // next stall is streak=2
        internals.handleSilentStall("zero_output_chunk_watchdog");
        const hwAfter = internals.hardwareAcceleration;
        dec.dispose();
        return hwAfter;
      };

      // 1080x2400 (2,592,000 <= 1200 * 2560 = 3,072,000) -> switches to prefer-software
      assert.equal(makeDecAt(1080, 2400), "prefer-software");
      // 1440x3200 (4,608,000 > 1200 * 2560 = 3,072,000) -> stays prefer-hardware
      assert.equal(makeDecAt(1440, 3200), "prefer-hardware");
    } finally {
      if (origDesc) {
        Object.defineProperty(globalThis, "navigator", origDesc);
      } else {
        delete g.navigator;
      }
    }
  });

  it("uses 4 in-flight hardware decodes on iOS 16.4+, iPadOS and Android while keeping 2 on Desktop (#127)", () => {
    const g = globalThis as unknown as {
      navigator?: { userAgent: string; maxTouchPoints?: number };
    };
    const origDesc = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    try {
      const check = (ua: string, maxTouchPoints: number, expected: number) => {
        Object.defineProperty(globalThis, "navigator", {
          value: { userAgent: ua, maxTouchPoints },
          configurable: true,
        });
        assert.equal(getMaxInFlightHwDecodes(), expected, ua);
      };
      check(
        "Mozilla/5.0 (iPhone; CPU iPhone OS 16_4_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148",
        5,
        4
      );
      check(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.4 Safari/605.1.15",
        5,
        4
      );
      check(
        "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36",
        5,
        4
      );
      check(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
        0,
        2
      );
      check(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0.0.0",
        0,
        2
      );
    } finally {
      if (origDesc) {
        Object.defineProperty(globalThis, "navigator", origDesc);
      } else {
        delete g.navigator;
      }
    }
  });

  it("preserves raw untouched SPS when preserveRawSps=true and escalates mid-session Decoder failure via 60s window (#127)", () => {
    const rawSps = buildTestSps({
      profileIdc: 100,
      levelIdc: 0x2a,
      vuiPresent: 0,
    });
    const pps = new Uint8Array([0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0]);
    const rawBuilt = buildAvcCDecoderConfig(rawSps, pps, 0, 1920, 1080, true);
    assert.equal(rawBuilt.codec, "avc1.64002a");
    const spsLen = (rawBuilt.avcC[6] << 8) | rawBuilt.avcC[7];
    const embeddedSps = rawBuilt.avcC.subarray(8, 8 + spsLen);
    assert.deepEqual(Array.from(embeddedSps), Array.from(rawSps));

    const dec = new HardwareH264StreamDecoder(
      "avc1.64002a",
      () => {},
      () => {},
      () => {},
      "prefer-hardware"
    );
    const internals = dec as unknown as {
      hasDecodedAnyFrame: boolean;
      errorCount: number;
      bypassSpsVuiRewrite: boolean;
      useAnnexBFallback: boolean;
      handleH264DecoderError: (w: number, h: number, closeFirst: boolean) => boolean;
    };
    internals.hasDecodedAnyFrame = true;
    internals.bypassSpsVuiRewrite = false;
    internals.useAnnexBFallback = false;

    // Simulate intermittent mid-session `Decoder failure` where 1 decoded frame resets errorCount=0.
    internals.errorCount = 0;
    internals.handleH264DecoderError(1920, 1080, false);
    assert.equal(internals.bypassSpsVuiRewrite, false);

    internals.errorCount = 0;
    internals.handleH264DecoderError(1920, 1080, false);
    assert.equal(internals.bypassSpsVuiRewrite, true);
    assert.equal(internals.useAnnexBFallback, false);

    internals.errorCount = 0;
    internals.handleH264DecoderError(1920, 1080, false);
    internals.errorCount = 0;
    internals.handleH264DecoderError(1920, 1080, false);
    assert.equal(internals.useAnnexBFallback, true);
    dec.dispose();
  });

  it("keeps optimizeForLatency=false, avcC, prefer-hardware, maxInFlight=2, and steps down >720p on iOS < 17 (fb_7b04c0e6)", () => {
    const g = globalThis as unknown as {
      navigator?: { userAgent: string; maxTouchPoints?: number };
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origNavDesc = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const configuredCfgs: Array<{
      codec: string;
      hardwareAcceleration?: HardwareAcceleration;
      optimizeForLatency?: boolean;
      description?: Uint8Array;
    }> = [];
    const capExceededEvents: Array<{
      width: number;
      height: number;
      codec: string;
      streak: number;
    }> = [];
    let lastMockDecoder: MockVideoDecoder | null = null;
    let decoderCloseCount = 0;

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }
    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      constructor() {
        const trackInstance = (inst: MockVideoDecoder): void => {
          lastMockDecoder = inst;
        };
        trackInstance(this);
      }
      public configure(cfg: {
        codec: string;
        hardwareAcceleration?: HardwareAcceleration;
        optimizeForLatency?: boolean;
        description?: Uint8Array;
      }): void {
        this.state = "configured";
        configuredCfgs.push({
          codec: cfg.codec,
          hardwareAcceleration: cfg.hardwareAcceleration,
          optimizeForLatency: cfg.optimizeForLatency,
          description: cfg.description ? new Uint8Array(cfg.description) : undefined,
        });
      }
      public decode(): void {}
      public close(): void {
        this.state = "closed";
        decoderCloseCount++;
      }
    }

    Object.defineProperty(globalThis, "navigator", {
      value: {
        userAgent:
          "Mozilla/5.0 (iPhone; CPU iPhone OS 16_4_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148",
        maxTouchPoints: 5,
      },
      configurable: true,
    });
    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    try {
      const sps = buildTestSps({ profileIdc: 100, levelIdc: 0x2a, vuiPresent: 0 });
      const pps = new Uint8Array([0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0]);
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const makeH264KeyPkt = (seq: number): ArrayBuffer => {
        const nals = [sps, pps, idr];
        let bodyLen = 0;
        for (const n of nals) bodyLen += 4 + n.byteLength;
        const pkt = new ArrayBuffer(20 + bodyLen);
        const dv = new DataView(pkt);
        const bytes = new Uint8Array(pkt);
        dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
        dv.setUint32(4, 1920, true);
        dv.setUint32(8, 1080, true);
        dv.setUint32(12, seq, true);
        dv.setUint32(16, 1, true);
        let off = 20;
        for (const n of nals) {
          bytes.set([0, 0, 0, 1], off);
          off += 4;
          bytes.set(n, off);
          off += n.byteLength;
        }
        return pkt;
      };

      // In-flight depth is strictly capped to 2 on iOS < 17 (never primes to 6)
      assert.equal(resolveEffectiveMaxInFlightForPlatform(4, "prefer-hardware", 0, true), 2);
      assert.equal(resolveEffectiveMaxInFlightForPlatform(4, "prefer-hardware", 10, true), 2);
      // Non-legacy platforms retain priming to 6 and steady-state baseHwMax
      assert.equal(resolveEffectiveMaxInFlightForPlatform(4, "prefer-hardware", 0, false), 6);
      assert.equal(resolveEffectiveMaxInFlightForPlatform(4, "prefer-hardware", 10, false), 4);

      // Constructor MUST coerce persisted `prefer-software` to `prefer-hardware` on iOS < 17
      const dec = new HardwareH264StreamDecoder(
        "avc1.64002a",
        () => {},
        () => {},
        () => {},
        "prefer-software",
        null,
        undefined,
        {
          decoderMode: "software",
          onHardwareDecodeCapExceeded: (info) => capExceededEvents.push(info),
        }
      );
      const internals = dec as unknown as {
        legacyIosWebKit: boolean;
        bypassSpsVuiRewrite: boolean;
        useAnnexBFallback: boolean;
        hardwareAcceleration: HardwareAcceleration;
        initialHardwareAcceleration: HardwareAcceleration;
        recentH264ErrorTimestamps: number[];
        hasDecodedAnyFrame: boolean;
        errorCount: number;
        configuredW: number;
        configuredH: number;
        configuredCodecKind: string;
        chunksSinceLastOutput: number;
        consecutiveSilentStalls: number;
        lastHwCapExceededKey: string;
        lastHwCapExceededAt: number;
        handleH264DecoderError: (w: number, h: number, closeFirst: boolean) => boolean;
        handleSilentStall: (reason: string) => boolean;
      };

      assert.equal(internals.legacyIosWebKit, true);
      assert.equal(internals.bypassSpsVuiRewrite, true);
      assert.equal(internals.useAnnexBFallback, false);
      assert.equal(internals.hardwareAcceleration, "prefer-hardware");
      assert.equal(internals.initialHardwareAcceleration, "prefer-hardware");

      // Initial configure on iOS < 17 uses `optimizeForLatency: false` + `avcC` + `prefer-hardware`
      assert.equal(dec.decodePacket(makeH264KeyPkt(1)), true);
      assert.equal(configuredCfgs.length, 1);
      assert.equal(configuredCfgs[0].optimizeForLatency, false);
      assert.ok(configuredCfgs[0].description);
      assert.equal(configuredCfgs[0].hardwareAcceleration, "prefer-hardware");

      // Keyframe arriving when decodeQueueSize >= 2 MUST reset the decoder on iOS < 17
      const activeMock = lastMockDecoder as MockVideoDecoder | null;
      assert.ok(activeMock);
      activeMock.decodeQueueSize = 2;
      const closesBeforeKeyframe = decoderCloseCount;
      assert.equal(dec.decodePacket(makeH264KeyPkt(2)), true);
      assert.ok(decoderCloseCount > closesBeforeKeyframe);
      assert.equal(configuredCfgs.length, 2);
      assert.equal(configuredCfgs[1].optimizeForLatency, false);
      assert.equal(configuredCfgs[1].hardwareAcceleration, "prefer-hardware");

      // 1st error keeps avcC + prefer-hardware; 2nd error in 60s STILL keeps `prefer-hardware`
      // (NEVER toggles to `no-preference`, `prefer-software`, or Annex-B) AND triggers host downscale > 720p!
      internals.hasDecodedAnyFrame = true;
      internals.errorCount = 0;
      internals.handleH264DecoderError(1920, 1080, true);
      assert.equal(internals.useAnnexBFallback, false);
      assert.equal(internals.hardwareAcceleration, "prefer-hardware");
      assert.equal(internals.recentH264ErrorTimestamps.length, 1);
      assert.equal(capExceededEvents.length, 0);

      internals.errorCount = 0;
      internals.handleH264DecoderError(1920, 1080, true);
      assert.equal(internals.useAnnexBFallback, false);
      assert.equal(internals.bypassSpsVuiRewrite, true);
      assert.equal(internals.hardwareAcceleration, "prefer-hardware");
      assert.equal(internals.recentH264ErrorTimestamps.length, 2);
      assert.equal(capExceededEvents.length, 1);
      assert.equal(capExceededEvents[0].width, 1920);
      assert.equal(capExceededEvents[0].height, 1080);

      // Next keyframe STILL configures ISO-BMFF avcC with `optimizeForLatency: false` + `prefer-hardware`
      assert.equal(dec.decodePacket(makeH264KeyPkt(3)), true);
      assert.equal(configuredCfgs.length, 3);
      assert.ok(configuredCfgs[2].description);
      assert.equal(configuredCfgs[2].optimizeForLatency, false);
      assert.equal(configuredCfgs[2].hardwareAcceleration, "prefer-hardware");

      // 3rd error STILL stays prefer-hardware (never no-preference, never prefer-software, never Annex-B)
      internals.errorCount = 0;
      internals.handleH264DecoderError(1920, 1080, true);
      assert.equal(internals.useAnnexBFallback, false);
      assert.equal(internals.hardwareAcceleration, "prefer-hardware");

      // 4 consecutive boot errors (before any frame decoded) still NEVER flip to Annex-B on iOS < 17
      internals.hasDecodedAnyFrame = false;
      internals.errorCount = 3;
      internals.handleH264DecoderError(1920, 1080, false);
      assert.equal(internals.useAnnexBFallback, false);
      assert.equal(internals.hardwareAcceleration, "prefer-hardware");

      // `setDecoderMode("software", ...)` coerces to `prefer-hardware` on iOS < 17
      dec.setDecoderMode("software", "prefer-hardware");
      assert.equal(internals.hardwareAcceleration, "prefer-hardware");
      assert.equal(internals.useAnnexBFallback, false);
      assert.equal(internals.bypassSpsVuiRewrite, true);
      dec.setDecoderMode("software", "prefer-software");
      assert.equal(internals.hardwareAcceleration, "prefer-hardware");

      // Silent stall streak >= 1 at > 720p triggers `onHardwareDecodeCapExceeded` immediately on iOS < 17
      internals.hasDecodedAnyFrame = true;
      internals.configuredW = 1920;
      internals.configuredH = 1080;
      internals.configuredCodecKind = "h264";
      internals.chunksSinceLastOutput = 4;
      internals.consecutiveSilentStalls = 0;
      internals.lastHwCapExceededKey = "";
      internals.lastHwCapExceededAt = 0;
      internals.handleSilentStall("output_watchdog");
      assert.equal(internals.hardwareAcceleration, "prefer-hardware");
      assert.equal(internals.useAnnexBFallback, false);
      assert.equal(capExceededEvents.length, 2);
      assert.equal(capExceededEvents[1].height, 1080);

      // Should NOT trigger downscale at <= 720p
      const at720 = shouldTriggerHardwareDecodeCapExceeded({
        action: "reopen_same",
        streak: 1,
        width: 1280,
        height: 720,
        allowSoftwareFallback: false,
        isAndroid: false,
        hardwareAcceleration: "prefer-hardware",
        lastKey: "",
        lastEmittedAtMs: 0,
        nowMs: 10_000,
        legacyIosWebKit: true,
      });
      assert.equal(at720.trigger, false);
      dec.dispose();
    } finally {
      if (origNavDesc) {
        Object.defineProperty(globalThis, "navigator", origNavDesc);
      } else {
        delete g.navigator;
      }
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }
  });

  it("ignores dynamic HRD bitrate SPS changes during bypassSpsVuiRewrite while keeping raw SPS in avcC (#127)", () => {
    const g = globalThis as unknown as {
      navigator?: { userAgent: string; maxTouchPoints?: number };
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origNavDesc = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const configuredDescs: Uint8Array[] = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }
    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      public configure(cfg: { description?: Uint8Array }): void {
        this.state = "configured";
        if (cfg.description) configuredDescs.push(new Uint8Array(cfg.description));
      }
      public decode(): void {}
      public close(): void {
        this.state = "closed";
      }
    }

    Object.defineProperty(globalThis, "navigator", {
      value: {
        userAgent:
          "Mozilla/5.0 (iPhone; CPU iPhone OS 16_4_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148",
        maxTouchPoints: 5,
      },
      configurable: true,
    });
    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    try {
      const spsBitrateA = buildTestSps({
        profileIdc: 100,
        levelIdc: 0x2a,
        vuiPresent: 1,
        nalHrdBitrateMinus1: 6000,
      });
      const spsBitrateB = buildTestSps({
        profileIdc: 100,
        levelIdc: 0x2a,
        vuiPresent: 1,
        nalHrdBitrateMinus1: 12000,
      });
      const sps720p = buildTestSps({
        profileIdc: 100,
        levelIdc: 0x2a,
        widthMbsMinus1: 79,
        heightMapUnitsMinus1: 44,
        vuiPresent: 1,
        nalHrdBitrateMinus1: 6000,
      });
      assert.notDeepEqual(Array.from(spsBitrateA), Array.from(spsBitrateB));

      const pps = new Uint8Array([0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0]);
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const makeKeyPkt = (seq: number, w: number, h: number, sps: Uint8Array): ArrayBuffer => {
        const nals = [sps, pps, idr];
        let bodyLen = 0;
        for (const n of nals) bodyLen += 4 + n.byteLength;
        const pkt = new ArrayBuffer(20 + bodyLen);
        const dv = new DataView(pkt);
        const bytes = new Uint8Array(pkt);
        dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
        dv.setUint32(4, w, true);
        dv.setUint32(8, h, true);
        dv.setUint32(12, seq, true);
        dv.setUint32(16, 1, true);
        let off = 20;
        for (const n of nals) {
          bytes.set([0, 0, 0, 1], off);
          off += 4;
          bytes.set(n, off);
          off += n.byteLength;
        }
        return pkt;
      };

      const dec = new HardwareH264StreamDecoder(
        "avc1.64002a",
        () => {},
        () => {},
        () => {},
        "prefer-hardware"
      );

      // First IDR configures once and embeds exact untouched raw spsBitrateA in avcC
      assert.equal(dec.decodePacket(makeKeyPkt(1, 1920, 1080, spsBitrateA)), true);
      assert.equal(configuredDescs.length, 1);
      const spsLen1 = (configuredDescs[0][6] << 8) | configuredDescs[0][7];
      assert.deepEqual(
        Array.from(configuredDescs[0].subarray(8, 8 + spsLen1)),
        Array.from(spsBitrateA)
      );

      // Dynamic QoS HRD bitrate change MUST NOT trigger a mid-stream VideoDecoder close+reconfigure
      assert.equal(dec.decodePacket(makeKeyPkt(2, 1920, 1080, spsBitrateB)), true);
      assert.equal(configuredDescs.length, 1);

      // Genuine structural resolution change DOES reconfigure with raw sps720p
      assert.equal(dec.decodePacket(makeKeyPkt(3, 1280, 720, sps720p)), true);
      assert.equal(configuredDescs.length, 2);
      const spsLen2 = (configuredDescs[1][6] << 8) | configuredDescs[1][7];
      assert.deepEqual(
        Array.from(configuredDescs[1].subarray(8, 8 + spsLen2)),
        Array.from(sps720p)
      );
      dec.dispose();
    } finally {
      if (origNavDesc) {
        Object.defineProperty(globalThis, "navigator", origNavDesc);
      } else {
        delete g.navigator;
      }
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }
  });

  it("resets VideoDecoder cleanly when an IDR keyframe arrives while decodeQueueSize >= 6 (#127)", () => {
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const createdDecoders: MockVideoDecoder[] = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }
    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      public decodedTypes: string[] = [];
      public closed = false;
      constructor() {
        createdDecoders.push(this);
      }
      public configure(): void {
        this.state = "configured";
      }
      public decode(chunk: MockEncodedVideoChunk): void {
        this.decodeQueueSize += 1;
        this.decodedTypes.push(chunk.type);
      }
      public close(): void {
        this.state = "closed";
        this.closed = true;
      }
    }

    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    try {
      const sps = buildTestSps({ profileIdc: 100, levelIdc: 0x2a, vuiPresent: 0 });
      const pps = new Uint8Array([0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0]);
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const makeKeyPkt = (seq: number): ArrayBuffer => {
        const nals = [sps, pps, idr];
        let bodyLen = 0;
        for (const n of nals) bodyLen += 4 + n.byteLength;
        const pkt = new ArrayBuffer(20 + bodyLen);
        const dv = new DataView(pkt);
        const bytes = new Uint8Array(pkt);
        dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
        dv.setUint32(4, 1920, true);
        dv.setUint32(8, 1080, true);
        dv.setUint32(12, seq, true);
        dv.setUint32(16, 1, true);
        let off = 20;
        for (const n of nals) {
          bytes.set([0, 0, 0, 1], off);
          off += 4;
          bytes.set(n, off);
          off += n.byteLength;
        }
        return pkt;
      };

      const dec = new HardwareH264StreamDecoder(
        "avc1.64002a",
        () => {},
        () => {},
        () => {}
      );

      // Feed 6 IDRs without output -> queue reaches 6 on decoder #1
      for (let i = 1; i <= 6; i++) {
        assert.equal(dec.decodePacket(makeKeyPkt(i)), true);
      }
      assert.equal(createdDecoders.length, 1);
      assert.equal(createdDecoders[0].decodeQueueSize, 6);
      assert.equal(createdDecoders[0].closed, false);

      // 7th IDR arrives when decodeQueueSize == 6 >= max(effectiveMaxInFlight, 6):
      // MUST close old decoder and decode on a fresh qSize===0 decoder instead of stacking to 7..21!
      assert.equal(dec.decodePacket(makeKeyPkt(7)), true);
      assert.equal(createdDecoders.length, 2);
      assert.equal(createdDecoders[0].closed, true);
      assert.equal(createdDecoders[1].decodeQueueSize, 1);
      assert.deepEqual(createdDecoders[1].decodedTypes, ["key"]);
      dec.dispose();
    } finally {
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }
  });

  it("enforces strict H.264 IDR (NAL 5) check so non-IDR slices mislabeled headerKey=1 never feed as type=key (#127)", () => {
    const g = globalThis as unknown as {
      VideoDecoder?: unknown;
      EncodedVideoChunk?: unknown;
    };
    const origVideoDecoder = g.VideoDecoder;
    const origEncodedChunk = g.EncodedVideoChunk;
    const fedChunks: Array<{ type: string }> = [];

    class MockEncodedVideoChunk {
      public readonly type: string;
      public readonly timestamp: number;
      public readonly data: Uint8Array;
      constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
        this.type = init.type;
        this.timestamp = init.timestamp;
        this.data = new Uint8Array(init.data);
      }
    }
    class MockVideoDecoder {
      public state: "unconfigured" | "configured" | "closed" = "unconfigured";
      public decodeQueueSize = 0;
      public configure(): void {
        this.state = "configured";
      }
      public decode(chunk: MockEncodedVideoChunk): void {
        fedChunks.push({ type: chunk.type });
      }
      public close(): void {
        this.state = "closed";
      }
    }

    g.VideoDecoder = MockVideoDecoder;
    g.EncodedVideoChunk = MockEncodedVideoChunk;

    try {
      const sps = buildTestSps({ profileIdc: 100, levelIdc: 0x2a, vuiPresent: 0 });
      const pps = new Uint8Array([0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0]);
      const idr = new Uint8Array([0x65, 0x88, 0x84, 0x21]);
      const nonIdrSlice = new Uint8Array([0x41, 0x9a, 0x22, 0x11]);
      const makePkt = (seq: number, headerKey: boolean, nals: Uint8Array[]): ArrayBuffer => {
        let bodyLen = 0;
        for (const n of nals) bodyLen += 4 + n.byteLength;
        const pkt = new ArrayBuffer(20 + bodyLen);
        const dv = new DataView(pkt);
        const bytes = new Uint8Array(pkt);
        dv.setUint32(0, LIVE_H264_PACKET_MAGIC, true);
        dv.setUint32(4, 1920, true);
        dv.setUint32(8, 1080, true);
        dv.setUint32(12, seq, true);
        dv.setUint32(16, headerKey ? 1 : 0, true);
        let off = 20;
        for (const n of nals) {
          bytes.set([0, 0, 0, 1], off);
          off += 4;
          bytes.set(n, off);
          off += n.byteLength;
        }
        return pkt;
      };

      let keyframeRequests = 0;
      const dec = new HardwareH264StreamDecoder(
        "avc1.64002a",
        () => {},
        () => {
          keyframeRequests += 1;
        },
        () => {}
      );

      // Mislabeled headerKey=1 packet with SPS+PPS+NAL 1 (no NAL 5) while waitingForKey:
      // MUST NOT decode as type="key", MUST request a genuine IDR!
      assert.equal(dec.decodePacket(makePkt(1, true, [sps, pps, nonIdrSlice])), true);
      assert.equal(fedChunks.length, 0);
      assert.equal(keyframeRequests, 1);

      // Genuine IDR (NAL 5) primes the decoder with type="key"
      assert.equal(dec.decodePacket(makePkt(2, true, [sps, pps, idr])), true);
      assert.equal(fedChunks.length, 1);
      assert.equal(fedChunks[0].type, "key");

      // Continuous seq=3 with headerKey=1 but only NAL 1 MUST be downgraded to type="delta"
      assert.equal(dec.decodePacket(makePkt(3, true, [nonIdrSlice])), true);
      assert.equal(fedChunks.length, 2);
      assert.equal(fedChunks[1].type, "delta");
      dec.dispose();
    } finally {
      g.VideoDecoder = origVideoDecoder;
      g.EncodedVideoChunk = origEncodedChunk;
    }
  });

  it("escapes wedged foreground and background rAF draws once stall thresholds elapse (fb_7b04c0e6)", () => {
    assert.equal(
      shouldEscapeWedgedRafDraw({
        drawScheduled: false,
        drawScheduledAt: 1000,
        nowMs: 2000,
        isBackground: false,
      }),
      "none"
    );
    assert.equal(
      shouldEscapeWedgedRafDraw({
        drawScheduled: true,
        drawScheduledAt: 0,
        nowMs: 2000,
        isBackground: false,
      }),
      "none"
    );
    // Foreground: wait until >= 50ms before forcing synchronous drawLatest
    assert.equal(
      shouldEscapeWedgedRafDraw({
        drawScheduled: true,
        drawScheduledAt: 1000,
        nowMs: 1000 + FOREGROUND_RAF_STALL_ESCAPE_MS - 1,
        isBackground: false,
      }),
      "none"
    );
    assert.equal(
      shouldEscapeWedgedRafDraw({
        drawScheduled: true,
        drawScheduledAt: 1000,
        nowMs: 1000 + FOREGROUND_RAF_STALL_ESCAPE_MS,
        isBackground: false,
      }),
      "foreground"
    );
    // Background: wait until >= 90ms before forcing synchronous drawLatest
    assert.equal(
      shouldEscapeWedgedRafDraw({
        drawScheduled: true,
        drawScheduledAt: 1000,
        nowMs: 1000 + BACKGROUND_RAF_STALL_ESCAPE_MS - 1,
        isBackground: true,
      }),
      "none"
    );
    assert.equal(
      shouldEscapeWedgedRafDraw({
        drawScheduled: true,
        drawScheduledAt: 1000,
        nowMs: 1000 + BACKGROUND_RAF_STALL_ESCAPE_MS,
        isBackground: true,
      }),
      "background"
    );
  });

  it("latches iosLegacyDirectTimerMode only on iOS < 17 while within the latch window (fb_7b04c0e6)", () => {
    const start = 5000;
    const until = start + LEGACY_IOS_DIRECT_TIMER_LATCH_MS;
    assert.equal(shouldUseIosLegacyDirectTimer(true, 0, start), false);
    assert.equal(shouldUseIosLegacyDirectTimer(true, until, start + 100), true);
    assert.equal(shouldUseIosLegacyDirectTimer(true, until, until - 1), true);
    assert.equal(shouldUseIosLegacyDirectTimer(true, until, until), false);
    // Non-legacy platforms NEVER enter direct timer mode even if until > now
    assert.equal(shouldUseIosLegacyDirectTimer(false, until, start + 100), false);
  });

  it("defers VideoFrame.close() by 1 frame and removes transform churn only on iOS < 17 (fb_7b04c0e6)", () => {
    const g = globalThis as unknown as {
      navigator?: { userAgent: string; maxTouchPoints?: number; platform?: string };
      window?: unknown;
    };
    const origNavDesc = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    const origWinDesc = Object.getOwnPropertyDescriptor(globalThis, "window");

    const createMockCanvas = () => {
      const styleState = { transform: "" };
      let transformWrites = 0;
      const style = new Proxy(styleState, {
        set(target, prop, value) {
          if (prop === "transform") transformWrites++;
          (target as Record<PropertyKey, unknown>)[prop] = value;
          return true;
        },
      });
      const mockCtx2d = {
        imageSmoothingEnabled: true,
        imageSmoothingQuality: "high",
        drawImage: () => {},
        clearRect: () => {},
      };
      const canvas = {
        width: 0,
        height: 0,
        dataset: {} as Record<string, string>,
        style,
        getBoundingClientRect: () => ({ width: 390, height: 844 }),
        getContext: (kind: string) => (kind === "2d" ? mockCtx2d : null),
        addEventListener: () => {},
        removeEventListener: () => {},
      };
      return {
        canvas: canvas as unknown as HTMLCanvasElement,
        getTransformWrites: () => transformWrites,
        getTransform: () => styleState.transform,
      };
    };

    const makeMockFrame = (w: number, h: number) => {
      let closed = 0;
      return {
        frame: {
          displayWidth: w,
          displayHeight: h,
          codedWidth: w,
          codedHeight: h,
          close: () => {
            closed++;
          },
        } as unknown as VideoFrame,
        closedCount: () => closed,
      };
    };

    try {
      Object.defineProperty(globalThis, "window", {
        value: {
          devicePixelRatio: 3,
          cancelAnimationFrame: () => {},
          clearTimeout: () => {},
        },
        configurable: true,
      });

      // 1. iOS 16.4 (legacy): defers close by 1 frame, keeps one-time GPU layer transform with zero per-frame churn,
      // and caps backing buffer to 1920x1080 (and 1280x720 for <=720p).
      Object.defineProperty(globalThis, "navigator", {
        value: {
          userAgent:
            "Mozilla/5.0 (iPhone; CPU iPhone OS 16_4_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148",
          maxTouchPoints: 5,
          platform: "iPhone",
        },
        configurable: true,
      });
      const legacyMock = createMockCanvas();
      const legacyRenderer = new CrispFrameRenderer(legacyMock.canvas, true);
      assert.equal(legacyMock.getTransform(), "translate3d(0,0,0)");
      assert.equal(legacyMock.getTransformWrites(), 1);

      const f1 = makeMockFrame(1920, 1080);
      const f2 = makeMockFrame(1280, 720);
      legacyRenderer.presentAndRetainVideoFrame(f1.frame, true, 1920, 1080, 1);
      assert.equal(f1.closedCount(), 0);
      assert.equal(legacyMock.getTransformWrites(), 1); // no per-frame transform churn!

      legacyRenderer.presentAndRetainVideoFrame(f2.frame, true, 1280, 720, 2);
      assert.equal(f1.closedCount(), 1);
      assert.equal(f2.closedCount(), 0);
      assert.equal(legacyMock.getTransformWrites(), 1);

      legacyRenderer.clear();
      assert.equal(f2.closedCount(), 1);
      legacyRenderer.dispose();

      // 2. iOS 17+ (non-legacy): closes VideoFrame synchronously in finally.
      Object.defineProperty(globalThis, "navigator", {
        value: {
          userAgent:
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148",
          maxTouchPoints: 5,
          platform: "iPhone",
        },
        configurable: true,
      });
      const modernMock = createMockCanvas();
      const modernRenderer = new CrispFrameRenderer(modernMock.canvas, true);
      const f3 = makeMockFrame(1920, 1080);
      modernRenderer.presentAndRetainVideoFrame(f3.frame, true, 1920, 1080, 1);
      assert.equal(f3.closedCount(), 1);
      modernRenderer.dispose();
    } finally {
      if (origNavDesc) {
        Object.defineProperty(globalThis, "navigator", origNavDesc);
      } else {
        delete g.navigator;
      }
      if (origWinDesc) {
        Object.defineProperty(globalThis, "window", origWinDesc);
      } else {
        delete g.window;
      }
    }
  });
});
