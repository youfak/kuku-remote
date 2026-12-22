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
 * Decides the next recovery escalation step when WebCodecs accepts chunks without
 * emitting decoded `VideoFrame` outputs.
 */
export function decideSilentStallAction(input: {
  activeCodec: SilentStallCodec;
  hwAccel: SilentStallHwAccel;
  consecutiveStalls: number;
  hadAltCodecHangInSession: boolean;
}): SilentStallAction {
  if (input.activeCodec !== "h264") {
    return "drop_alt_codec_to_h264";
  }
  if (input.hwAccel !== "prefer-software") {
    return input.hadAltCodecHangInSession || input.consecutiveStalls >= 2
      ? "switch_to_software_h264"
      : "reopen_same";
  }
  return input.consecutiveStalls >= 3 ? "fatal_fallback" : "reopen_same";
}
