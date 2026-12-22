export type SilentStallCodec = "h264" | "hevc" | "av1" | "vp9";
export type SilentStallHwAccel =
  | "prefer-hardware"
  | "prefer-software"
  | "no-preference";
export type SilentStallAction =
  | "drop_alt_codec_to_h264"
  | "switch_to_software_h264"
  | "reopen_same"
  | "fatal_fallback";

/**
 * Returns `true` when the decoder queue is genuinely wedged relative to the platform's
 * actual `maxInFlight` depth (fixing the dead `qSize > 10` check when `maxInFlight === 2`).
 */
export function isDecoderQueueWedged(
  queueSize: number,
  maxInFlight: number,
  unansweredElapsedMs: number,
  hasEverDecoded: boolean
): boolean {
  const safeQueue = Number.isFinite(queueSize) ? Math.max(0, queueSize) : 0;
  const safeMax = Number.isFinite(maxInFlight) ? Math.max(1, maxInFlight) : 1;
  const safeElapsed = Number.isFinite(unansweredElapsedMs)
    ? Math.max(0, unansweredElapsedMs)
    : 0;
  return (
    (safeQueue >= safeMax && safeElapsed >= 900) ||
    (!hasEverDecoded && safeQueue > 0 && safeElapsed >= 1200)
  );
}

/**
 * Returns the effective in-flight `VideoDecoder` queue depth:
 * - Freshly opened decoders (`decodedFramesInCurrentDecoder <= 0`) and multi-threaded software
 *   decoders (`prefer-software`) need priming headroom (`>= 6`) so frame-threaded FFmpeg/D3D11
 *   pipelines never deadlock at `qSize=2` while JS holds chunk #3 in `pendingChunks`.
 * - Once a hardware decoder has emitted at least one frame, enforce `baseHwMax` (`2` on Desktop,
 *   `4` on Android) to preserve steady-state low latency.
 */
export function getEffectiveMaxInFlightDecodes(
  baseHwMax: number,
  hwAccel: SilentStallHwAccel,
  decodedFramesInCurrentDecoder: number
): number {
  const safeBase = Number.isFinite(baseHwMax) ? Math.max(1, Math.floor(baseHwMax)) : 1;
  if (hwAccel === "prefer-software" || decodedFramesInCurrentDecoder <= 0) {
    return Math.max(safeBase, 6);
  }
  return safeBase;
}

/**
 * Decides the next recovery escalation step when WebCodecs accepts chunks without
 * emitting decoded `VideoFrame` outputs.
 */
export function decideSilentStallAction(input: {
  activeCodec: SilentStallCodec;
  hwAccel: SilentStallHwAccel;
  consecutiveStalls: number;
  hadAltCodecHangInSession: boolean;
  allowSoftwareFallback?: boolean;
  hasDecodedAnyFrame?: boolean;
}): SilentStallAction {
  if (input.activeCodec !== "h264") {
    return "drop_alt_codec_to_h264";
  }
  const hasDecodedAnyFrame = input.hasDecodedAnyFrame === true;
  if (input.hwAccel !== "prefer-software") {
    if (input.consecutiveStalls >= 2) {
      if (input.allowSoftwareFallback === false) {
        if (!hasDecodedAnyFrame && input.consecutiveStalls >= 4) {
          return "fatal_fallback";
        }
        return "reopen_same";
      }
      return "switch_to_software_h264";
    }
    return "reopen_same";
  }
  if (!hasDecodedAnyFrame && input.consecutiveStalls >= 3) {
    return "fatal_fallback";
  }
  return "reopen_same";
}
