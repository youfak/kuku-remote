import type { RemoteHostUpdateMode, RemoteHostUpdateStatus } from "../types/remote";

export type TranslateFn = (key: string, params?: Record<string, string | number>) => string;

export function normalizeHostVersionTag(v: string | null | undefined): string {
  return (v ?? "").trim().replace(/^v/i, "");
}

export function isRemoteHostOtaActive(status: RemoteHostUpdateStatus | null | undefined): boolean {
  if (!status) return false;
  const st = status.stage.trim().toLowerCase();
  return (
    st === "checking" ||
    st === "downloading" ||
    st === "verifying" ||
    st === "staging" ||
    st === "preparing" ||
    st === "applying" ||
    st === "installing" ||
    st === "handoff" ||
    st === "handoff_ready" ||
    st === "restarting" ||
    st === "in_progress"
  );
}

export function isRemoteHostOtaDone(status: RemoteHostUpdateStatus | null | undefined): boolean {
  if (!status) return false;
  const st = status.stage.trim().toLowerCase();
  return st === "done" || st === "applied" || st === "completed" || st === "restarted" || st === "success";
}

export function isRemoteHostOtaError(status: RemoteHostUpdateStatus | null | undefined): boolean {
  if (!status) return false;
  const st = status.stage.trim().toLowerCase();
  return st === "error" || st === "failed";
}

export function isRemoteHostOtaIndeterminate(
  status: RemoteHostUpdateStatus | null | undefined,
  triggering = false
): boolean {
  if (!isRemoteHostOtaActive(status) && !triggering) return false;
  if (!status) return true;
  const pct = Number(status.percent ?? 0);
  return !Number.isFinite(pct) || pct <= 0;
}

export function isExpectedHandoffDisconnectError(err: unknown): boolean {
  const raw = String(err ?? "").trim().toLowerCase();
  if (!raw) return false;
  return (
    raw.includes("remote connection closed") ||
    raw.includes("awaiting rpc") ||
    raw.includes("connection closed") ||
    raw.includes("broken pipe") ||
    raw.includes("reset by peer") ||
    raw.includes("peer disconnected") ||
    raw.includes("\u7b49\u5f85\u88ab\u63a7\u7aef\u54cd\u5e94\u65f6\u8fde\u63a5\u5df2\u65ad\u5f00")
  );
}

export function buildCompletedRemoteHostOtaStatus(
  prev: RemoteHostUpdateStatus | null | undefined,
  hostId: string,
  freshVersion: string
): RemoteHostUpdateStatus {
  return {
    host_id: hostId,
    current_version: freshVersion.trim() || prev?.current_version || "",
    latest_version: null,
    update_mode: "none",
    stage: "done",
    percent: 100,
    file_size_bytes: 0,
    changelog: prev?.changelog ?? null,
    detail: "",
  };
}

export function mergeRemoteHostUpdateStatus(
  prev: RemoteHostUpdateStatus | null | undefined,
  incoming: RemoteHostUpdateStatus
): RemoteHostUpdateStatus {
  if (!prev || prev.host_id !== incoming.host_id) {
    return incoming;
  }
  const prevStage = prev.stage.trim().toLowerCase();
  const nextStage = incoming.stage.trim().toLowerCase();
  const isStrictHandoff =
    prevStage === "handoff_ready" || prevStage === "restarting" || prevStage === "handoff";
  const isApplyStage = prevStage === "applying" || prevStage === "installing";
  if (
    (nextStage === "error" || nextStage === "failed") &&
    (isStrictHandoff || (isApplyStage && isExpectedHandoffDisconnectError(incoming.detail)))
  ) {
    return prev;
  }
  return {
    ...incoming,
    current_version: incoming.current_version.trim() || prev.current_version,
    latest_version: incoming.latest_version ?? prev.latest_version,
    file_size_bytes: incoming.file_size_bytes > 0 ? incoming.file_size_bytes : prev.file_size_bytes,
    changelog: incoming.changelog ?? prev.changelog,
  };
}

export function hasRemoteHostOtaUpdate(status: RemoteHostUpdateStatus | null | undefined): boolean {
  if (!status) return false;
  if (status.update_mode === "none") return false;
  if (!status.latest_version) return false;
  if (isRemoteHostOtaDone(status)) return false;
  return (
    normalizeHostVersionTag(status.latest_version) !==
    normalizeHostVersionTag(status.current_version)
  );
}

export function getRemoteHostOtaTierLabel(mode: RemoteHostUpdateMode, t: TranslateFn): string {
  switch (mode) {
    case "ui_hot":
      return t("stage.hostOtaTierUiHot");
    case "core_silent":
      return t("stage.hostOtaTierCoreSilent");
    case "full_installer":
      return t("stage.hostOtaTierFull");
    case "none":
    default:
      return t("stage.hostOtaTierNone");
  }
}

export function getRemoteHostOtaStageLabel(
  status: RemoteHostUpdateStatus,
  t: TranslateFn
): string {
  const st = status.stage.trim().toLowerCase();
  const cleanDetail = (status.detail ?? "").trim();
  switch (st) {
    case "checking":
      return cleanDetail || t("stage.hostOtaChecking");
    case "downloading":
      return cleanDetail || t("proHome.updStageDownloading");
    case "verifying":
      return cleanDetail || t("proHome.updStageVerifying");
    case "staging":
    case "preparing":
    case "applying":
    case "installing":
    case "in_progress":
      return cleanDetail || t("proHome.updStageApplying");
    case "handoff":
    case "handoff_ready":
    case "restarting":
      return cleanDetail || t("stage.hostOtaStageHandoff");
    case "available":
      return cleanDetail || t("stage.hostOtaUpdatingBtn");
    case "done":
    case "applied":
    case "completed":
    case "restarted":
    case "success":
      return t("proHome.updStageDone");
    case "error":
    case "failed":
      return cleanDetail || t("proHome.updStageError");
    default:
      return cleanDetail || t("stage.hostOtaUpToDate");
  }
}

export function formatRemoteHostOtaBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "";
  if (bytes < 1024 * 1024) {
    return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
