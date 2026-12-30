import { useSyncExternalStore } from "react";
import type {
  FileTransferConflictPolicy,
  FileTransferJob,
  FileTransferSkippedReason,
  RemoteInstallOutcome,
} from "../types/remote.ts";

export interface RemoteFileTransferProgressPayload {
  transfer_id?: string;
  transferId?: string;
  host_id?: string;
  hostId?: string;
  direction?: string;
  phase?: string;
  transferred_bytes?: number;
  transferredBytes?: number;
  total_bytes?: number;
  totalBytes?: number;
  active?: boolean;
}

export interface FileTransferTaskMeta {
  batchId?: string;
  batchLabel?: string;
  hostName?: string;
  conflictPolicy?: FileTransferConflictPolicy;
  skippedReason?: FileTransferSkippedReason;
}

export type FileTransferTaskSpec = (
  | {
      kind: "create_remote_dir";
      hostId: string;
      targetId: string;
      remoteDir: string;
      batchDestDir: string;
    }
  | {
      kind: "upload_local";
      hostId: string;
      targetId: string;
      localPath: string;
      fileName: string;
      sizeBytes: number;
      destDir: string;
      batchDestDir: string;
    }
  | {
      kind: "upload_web_file";
      hostId: string;
      targetId: string;
      file: File;
      fileName: string;
      sizeBytes: number;
      destDir: string | null;
      batchDestDir: string | null;
    }
  | {
      kind: "download_file";
      hostId: string;
      targetId: string;
      remotePath: string;
      fileName: string;
      sizeBytes: number;
      localDest: string;
    }
  | {
      kind: "download_dir";
      hostId: string;
      targetId: string;
      remotePath: string;
      fileName: string;
      sizeBytes: number;
      localDest: string;
    }
) &
  FileTransferTaskMeta;

export type EnqueueTransferInput = FileTransferTaskSpec;

export interface EnqueueTransferBatchOptions {
  batchId?: string;
  batchLabel?: string;
  hostName?: string;
  conflictPolicy?: FileTransferConflictPolicy;
}

export interface BatchTransferSummary {
  batchId: string;
  batchLabel: string;
  totalJobs: number;
  doneJobs: number;
  skippedJobs: number;
  failedJobs: number;
  cancelledJobs: number;
  activeJobs: number;
  hostCount: number;
  totalBytes: number;
  transferredBytes: number;
  percent: number;
  allFinished: boolean;
}

export interface FileTransferRunnerHooks {
  createRemoteDir: (hostId: string, targetId: string, remoteDir: string) => Promise<void>;
  listRemoteFiles?: (
    hostId: string,
    targetId: string,
    path: string | null
  ) => Promise<{ entries: Array<{ name: string; is_dir?: boolean }> }>;
  pushLocalFile: (
    hostId: string,
    targetId: string,
    localPath: string,
    destDir: string | null,
    transferId: string
  ) => Promise<RemoteInstallOutcome>;
  pullRemoteFile: (
    hostId: string,
    targetId: string,
    remotePath: string,
    localDest: string,
    transferId: string
  ) => Promise<RemoteInstallOutcome>;
  pullRemoteDir: (
    targetId: string,
    remotePaths: string[],
    localDest: string,
    hostId: string,
    transferId: string
  ) => Promise<{ stagedPaths: string[]; totalBytes: number; seq: number }>;
  stageLocalFile?: (file: File) => Promise<string>;
  waitForHostReconnect?: (hostId: string) => Promise<boolean>;
  onBatchFinished?: (info: {
    side: "local" | "remote";
    hostId: string;
    targetId: string;
    destDir: string | null;
    batchId?: string;
  }) => void;
  onToast?: (message: string) => void;
  formatUploadDoneToast?: (detail: string) => string;
  formatDownloadDoneToast?: (detail: string) => string;
  localizeError?: (err: unknown) => string;
}

interface InternalQueuedTask {
  spec: FileTransferTaskSpec;
  jobId: string | null;
  transferId: string | null;
  trackerId: number;
}

interface BatchCompletionTracker {
  side: "local" | "remote";
  hostId: string;
  targetId: string;
  destDir: string | null;
  batchId?: string;
  remaining: number;
}

export const MAX_CONCURRENT_HOSTS = 3;
const MAX_RETAINED_FINISHED_JOBS = 200;
const MAX_TRANSIENT_RETRIES = 2;

let jobsSnapshot: FileTransferJob[] = [];
const jobListeners = new Set<() => void>();

let rememberedLocalPath: string | null = null;
let rememberedLocalHistory: string[] = [];
const rememberedRemotePathByTarget = new Map<string, string>();
const rememberedRemoteHistoryByTarget = new Map<string, string[]>();

const pendingByHost = new Map<string, InternalQueuedTask[]>();
const runningHosts = new Set<string>();
const activeTrackers = new Map<number, BatchCompletionTracker>();
const taskSpecByJobId = new Map<string, FileTransferTaskSpec>();
const cancelledJobIds = new Set<string>();
const cancelledBatchIds = new Set<string>();
const batchHostCleanups = new Map<string, () => void>();
let nextTrackerSeq = 1;
let latestHooks: FileTransferRunnerHooks | null = null;

type UnlistenFn = () => void;
type ProgressListenFn = (
  event: string,
  handler: (ev: { payload: RemoteFileTransferProgressPayload }) => void
) => Promise<UnlistenFn>;

let progressListenerSetupStarted = false;
let progressUnlistenFn: UnlistenFn | null = null;

function isTerminalStatus(status: FileTransferJob["status"]): boolean {
  return status === "done" || status === "error" || status === "cancelled";
}

function isActiveStatus(status: FileTransferJob["status"]): boolean {
  return status === "queued" || status === "running" || status === "reconnecting";
}

/** Hosts that still need their connection when the last desktop view closes. */
export function activeFileTransferHostIds(
  jobs: readonly Pick<FileTransferJob, "hostId" | "status">[],
  browsingHostId?: string | null
): string[] {
  const hostIds = new Set<string>();
  if (browsingHostId) hostIds.add(browsingHostId);
  for (const job of jobs) {
    if (job.hostId && isActiveStatus(job.status)) hostIds.add(job.hostId);
  }
  return [...hostIds].sort();
}

function batchHostCleanupKey(batchId: string, hostId: string): string {
  return `${batchId}::${hostId}`;
}

function notifyJobListeners(): void {
  for (const fn of jobListeners) {
    fn();
  }
}

function pruneOrphanedSpecs(retained: FileTransferJob[]): void {
  if (taskSpecByJobId.size === 0) return;
  const liveIds = new Set(retained.map((j) => j.id));
  for (const id of Array.from(taskSpecByJobId.keys())) {
    if (!liveIds.has(id)) {
      taskSpecByJobId.delete(id);
      cancelledJobIds.delete(id);
    }
  }
}

function updateJobs(updater: (prev: FileTransferJob[]) => FileTransferJob[]): void {
  const next = updater(jobsSnapshot);
  if (next === jobsSnapshot) return;
  jobsSnapshot = trimFinishedJobs(next);
  pruneOrphanedSpecs(jobsSnapshot);
  notifyJobListeners();
}

function trimFinishedJobs(list: FileTransferJob[]): FileTransferJob[] {
  let finishedCount = 0;
  for (const j of list) {
    if (isTerminalStatus(j.status)) {
      finishedCount += 1;
    }
  }
  if (finishedCount <= MAX_RETAINED_FINISHED_JOBS) {
    return list;
  }
  let keepFinished = MAX_RETAINED_FINISHED_JOBS;
  return list.filter((j) => {
    if (!isTerminalStatus(j.status)) return true;
    if (keepFinished > 0) {
      keepFinished -= 1;
      return true;
    }
    return false;
  });
}

function makeTransferId(prefix: string): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `${prefix}-${crypto.randomUUID()}`;
  }
  return `${prefix}-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
}

function hasActiveWorkForBatchHost(batchId: string, hostId: string): boolean {
  const hostQueue = pendingByHost.get(hostId);
  if (hostQueue?.some((t) => t.spec.batchId === batchId)) {
    return true;
  }
  return jobsSnapshot.some(
    (j) => j.batchId === batchId && j.hostId === hostId && isActiveStatus(j.status)
  );
}

function maybeRunBatchHostCleanup(batchId: string | undefined, hostId: string): void {
  if (!batchId || !hostId) return;
  const key = batchHostCleanupKey(batchId, hostId);
  const cleanup = batchHostCleanups.get(key);
  if (!cleanup) return;
  if (hasActiveWorkForBatchHost(batchId, hostId)) return;
  batchHostCleanups.delete(key);
  try {
    cleanup();
  } catch {
    // ignore cleanup errors
  }
}

/**
 * Registers a one-shot cleanup callback (such as disconnecting an ephemeral auto-connected host)
 * that fires as soon as all jobs for `(batchId, hostId)` reach a terminal state — even if the
 * originating modal has already been closed.
 */
export function registerBatchHostCleanup(
  batchId: string,
  hostId: string,
  cleanup: () => void
): void {
  const key = batchHostCleanupKey(batchId, hostId);
  if (!hasActiveWorkForBatchHost(batchId, hostId)) {
    try {
      cleanup();
    } catch {
      // ignore cleanup errors
    }
    return;
  }
  batchHostCleanups.set(key, cleanup);
}

/**
 * Resolves a non-conflicting `"name (1).ext"` file name and matching `"name (1)"` folder name
 * against an existing directory listing (case-insensitive).
 */
export function resolveUniqueConflictName(
  fileName: string,
  existingNames: Iterable<string>
): { uniqueFileName: string; uniqueSubDirName: string } {
  const taken = new Set<string>();
  for (const name of existingNames) {
    taken.add(name.toLowerCase());
  }
  const dotIdx = fileName.lastIndexOf(".");
  const stem = dotIdx > 0 ? fileName.slice(0, dotIdx) : fileName;
  const ext = dotIdx > 0 ? fileName.slice(dotIdx) : "";
  let n = 1;
  for (;;) {
    const candFile = `${stem} (${n})${ext}`;
    const candDir = `${stem} (${n})`;
    if (!taken.has(candFile.toLowerCase()) && !taken.has(candDir.toLowerCase())) {
      return { uniqueFileName: candFile, uniqueSubDirName: candDir };
    }
    n += 1;
  }
}

/**
 * Returns `true` when an error indicates a dropped/stale transport connection that may recover
 * after KRP reconnects.
 */
export function isTransientTransferConnectionError(err: unknown): boolean {
  const msg = String(err ?? "").toLowerCase();
  return (
    msg.includes("closed") ||
    msg.includes("disconnected") ||
    msg.includes("not connected") ||
    msg.includes("timed out") ||
    msg.includes("timeout") ||
    msg.includes("broken pipe") ||
    msg.includes("connection reset") ||
    msg.includes("connection aborted") ||
    msg.includes("unknown_upload") ||
    msg.includes("upload session not found") ||
    msg.includes("early eof") ||
    msg.includes("remote peer disconnected")
  );
}

/**
 * Applies an incoming `"remote-file-transfer-progress"` payload to the matching queued/running
 * file transfer job, updating transferred bytes, percentage, phase, and live speed.
 */
export function applyFileTransferProgressPayload(
  payload: RemoteFileTransferProgressPayload | null | undefined
): void {
  if (!payload) return;
  const tid = (payload.transfer_id ?? payload.transferId ?? "").trim();
  if (!tid) return;

  const doneRaw = Math.max(
    0,
    Number(payload.transferred_bytes ?? payload.transferredBytes ?? 0) || 0
  );
  const totalRaw = Math.max(
    0,
    Number(payload.total_bytes ?? payload.totalBytes ?? 0) || 0
  );
  const nextPhase =
    payload.phase === "preparing"
      ? "preparing"
      : payload.phase === "transferring"
        ? "transferring"
        : undefined;

  let changed = false;
  const next = jobsSnapshot.map((job) => {
    if (job.transferId !== tid) return job;
    if (isTerminalStatus(job.status)) return job;
    const effectiveTotal = Math.max(job.sizeBytes || 0, totalRaw);
    const effectiveDone =
      effectiveTotal > 0 ? Math.min(effectiveTotal, doneRaw) : doneRaw;
    const nextPercent =
      effectiveTotal > 0
        ? Math.min(100, Math.max(0, Math.round((effectiveDone / effectiveTotal) * 100)))
        : 0;
    const elapsedMs =
      job.startedAtMs && job.startedAtMs > 0
        ? Math.max(1, performance.now() - job.startedAtMs)
        : 0;
    const nextSpeed =
      effectiveDone > 0 && elapsedMs >= 150
        ? Math.round((effectiveDone * 1000) / elapsedMs)
        : job.speedBps;
    const resolvedPhase = nextPhase ?? job.phase ?? "transferring";
    if (
      (job.transferredBytes ?? 0) === effectiveDone &&
      (job.totalBytes ?? 0) === effectiveTotal &&
      (job.percent ?? 0) === nextPercent &&
      job.phase === resolvedPhase &&
      job.speedBps === nextSpeed
    ) {
      return job;
    }
    changed = true;
    return {
      ...job,
      transferredBytes: effectiveDone,
      totalBytes: effectiveTotal,
      percent: nextPercent,
      phase: resolvedPhase,
      speedBps: nextSpeed,
    };
  });
  if (changed) {
    jobsSnapshot = next;
    notifyJobListeners();
  }
}

/**
 * Registers the global `"remote-file-transfer-progress"` listener once per process so background
 * transfers continue updating percentages and speeds even when `TransferToolsView` unmounts.
 */
export function ensureFileTransferProgressListener(listenFn: ProgressListenFn): void {
  if (progressListenerSetupStarted) return;
  progressListenerSetupStarted = true;
  void listenFn("remote-file-transfer-progress", (ev) => {
    applyFileTransferProgressPayload(ev?.payload);
  })
    .then((unlisten) => {
      progressUnlistenFn = unlisten;
    })
    .catch(() => {
      progressListenerSetupStarted = false;
    });
}

export function setRememberedLocalDir(path: string | null, history?: string[]): void {
  rememberedLocalPath = path;
  if (history) {
    rememberedLocalHistory = [...history];
  }
}

export function getRememberedLocalDir(): string | null {
  return rememberedLocalPath;
}

export function getRememberedLocalHistory(): string[] {
  return [...rememberedLocalHistory];
}

export function setRememberedRemoteDir(
  targetKey: string,
  path: string | null,
  history?: string[]
): void {
  if (!targetKey) return;
  if (path) {
    rememberedRemotePathByTarget.set(targetKey, path);
  } else {
    rememberedRemotePathByTarget.delete(targetKey);
  }
  if (history) {
    rememberedRemoteHistoryByTarget.set(targetKey, [...history]);
  }
}

export function getRememberedRemoteDir(targetKey: string | null | undefined): string | null {
  if (!targetKey) return null;
  return rememberedRemotePathByTarget.get(targetKey) ?? null;
}

export function getRememberedRemoteHistory(targetKey: string | null | undefined): string[] {
  if (!targetKey) return [];
  return [...(rememberedRemoteHistoryByTarget.get(targetKey) ?? [])];
}

export function clearFinishedFileTransferJobs(): void {
  updateJobs((prev) => prev.filter((j) => isActiveStatus(j.status)));
}

export function getFileTransferJobsSnapshot(): FileTransferJob[] {
  return jobsSnapshot;
}

function subscribeFileTransferJobs(listener: () => void): () => void {
  jobListeners.add(listener);
  return () => {
    jobListeners.delete(listener);
  };
}

export function useFileTransferJobs(): FileTransferJob[] {
  return useSyncExternalStore(
    subscribeFileTransferJobs,
    getFileTransferJobsSnapshot,
    getFileTransferJobsSnapshot
  );
}

/**
 * Aggregates progress across all jobs sharing `batchId` (spanning one or multiple hosts).
 */
export function getBatchTransferSummary(
  batchId: string,
  jobs: readonly FileTransferJob[] = jobsSnapshot
): BatchTransferSummary | null {
  const matched = jobs.filter((j) => j.batchId === batchId);
  if (matched.length === 0) return null;
  let doneJobs = 0;
  let skippedJobs = 0;
  let failedJobs = 0;
  let cancelledJobs = 0;
  let activeJobs = 0;
  let totalBytes = 0;
  let transferredBytes = 0;
  const hostSet = new Set<string>();
  let batchLabel = "";

  for (const job of matched) {
    if (!batchLabel && job.batchLabel) batchLabel = job.batchLabel;
    if (job.hostId) hostSet.add(job.hostId);
    const jobTotal = Math.max(0, job.totalBytes ?? job.sizeBytes ?? 0);
    totalBytes += jobTotal;

    if (job.status === "done") {
      doneJobs += 1;
      if (job.skippedReason) skippedJobs += 1;
      transferredBytes += jobTotal;
    } else if (job.status === "error") {
      failedJobs += 1;
    } else if (job.status === "cancelled") {
      cancelledJobs += 1;
    } else {
      activeJobs += 1;
      transferredBytes += Math.min(jobTotal, Math.max(0, job.transferredBytes ?? 0));
    }
  }

  const percent =
    totalBytes > 0
      ? Math.min(100, Math.max(0, Math.round((transferredBytes / totalBytes) * 100)))
      : matched.length > 0
        ? Math.round(((doneJobs + failedJobs + cancelledJobs) / matched.length) * 100)
        : 0;

  return {
    batchId,
    batchLabel,
    totalJobs: matched.length,
    doneJobs,
    skippedJobs,
    failedJobs,
    cancelledJobs,
    activeJobs,
    hostCount: hostSet.size,
    totalBytes,
    transferredBytes,
    percent,
    allFinished: activeJobs === 0,
  };
}

function isTaskCancelled(jobId: string | null, batchId: string | undefined): boolean {
  if (jobId && cancelledJobIds.has(jobId)) return true;
  if (batchId && cancelledBatchIds.has(batchId)) return true;
  return false;
}

async function runWithTransientReconnectRetry<T>(
  hostId: string,
  jobId: string | null,
  batchId: string | undefined,
  hooks: FileTransferRunnerHooks,
  op: () => Promise<T>
): Promise<T> {
  let attempt = 0;
  for (;;) {
    try {
      return await op();
    } catch (err) {
      if (isTaskCancelled(jobId, batchId)) {
        throw err;
      }
      const canRetry =
        attempt < MAX_TRANSIENT_RETRIES &&
        isTransientTransferConnectionError(err) &&
        Boolean(hooks.waitForHostReconnect);
      if (!canRetry) {
        throw err;
      }
      attempt += 1;
      if (jobId) {
        updateJobs((prev) =>
          prev.map((j) =>
            j.id === jobId
              ? { ...j, status: "reconnecting", phase: "reconnecting" }
              : j
          )
        );
      }
      const reconnected = await hooks.waitForHostReconnect!(hostId);
      if (!reconnected || isTaskCancelled(jobId, batchId)) {
        throw err;
      }
      if (jobId) {
        const retryStart = performance.now();
        updateJobs((prev) =>
          prev.map((j) =>
            j.id === jobId
              ? {
                  ...j,
                  status: "running",
                  phase: "preparing",
                  transferredBytes: 0,
                  percent: 0,
                  startedAtMs: retryStart,
                }
              : j
          )
        );
      }
    }
  }
}

function markTrackerStepDone(trackerId: number): void {
  const tracker = activeTrackers.get(trackerId);
  if (!tracker) return;
  tracker.remaining -= 1;
  if (tracker.remaining <= 0) {
    activeTrackers.delete(trackerId);
    latestHooks?.onBatchFinished?.({
      side: tracker.side,
      hostId: tracker.hostId,
      targetId: tracker.targetId,
      destDir: tracker.destDir,
      batchId: tracker.batchId,
    });
  }
}

async function resolveUploadConflict(
  spec: Extract<FileTransferTaskSpec, { kind: "upload_local" | "upload_web_file" }>,
  jobId: string | null,
  hooks: FileTransferRunnerHooks
): Promise<
  | { action: "skip"; existingPath: string }
  | { action: "upload"; destDir: string | null; renamedFileName?: string }
> {
  const policy: FileTransferConflictPolicy = spec.conflictPolicy ?? "overwrite";
  const destDir = spec.destDir;
  if (policy === "overwrite" || !destDir || !hooks.listRemoteFiles) {
    return { action: "upload", destDir };
  }

  let existingNames: string[] = [];
  try {
    const listing = await runWithTransientReconnectRetry(
      spec.hostId,
      jobId,
      spec.batchId,
      hooks,
      () => hooks.listRemoteFiles!(spec.hostId, spec.targetId, destDir)
    );
    existingNames = (listing?.entries ?? []).map((e) => e.name);
  } catch {
    // Target directory may not exist yet; proceed without conflict.
    return { action: "upload", destDir };
  }

  const lowerTarget = spec.fileName.toLowerCase();
  const hasConflict = existingNames.some((n) => n.toLowerCase() === lowerTarget);
  if (!hasConflict) {
    return { action: "upload", destDir };
  }

  const trimmedDir = destDir.replace(/\/+$/, "");
  if (policy === "skip") {
    return {
      action: "skip",
      existingPath: `${trimmedDir}/${spec.fileName}`,
    };
  }

  const { uniqueFileName, uniqueSubDirName } = resolveUniqueConflictName(
    spec.fileName,
    existingNames
  );
  if (spec.kind === "upload_web_file") {
    return {
      action: "upload",
      destDir,
      renamedFileName: uniqueFileName,
    };
  }

  const renamedSubDir = `${trimmedDir}/${uniqueSubDirName}`;
  await hooks.createRemoteDir(spec.hostId, spec.targetId, renamedSubDir).catch(() => {});
  return {
    action: "upload",
    destDir: renamedSubDir,
  };
}

async function executeQueuedTask(item: InternalQueuedTask): Promise<void> {
  const hooks = latestHooks;
  if (!hooks) return;
  const { spec, jobId, transferId } = item;

  if (isTaskCancelled(jobId, spec.batchId)) {
    if (jobId) {
      updateJobs((prev) =>
        prev.map((j) =>
          j.id === jobId && !isTerminalStatus(j.status) ? { ...j, status: "cancelled" } : j
        )
      );
    }
    return;
  }

  if (spec.kind === "create_remote_dir") {
    try {
      await runWithTransientReconnectRetry(spec.hostId, null, spec.batchId, hooks, () =>
        hooks.createRemoteDir(spec.hostId, spec.targetId, spec.remoteDir)
      );
    } catch (err) {
      const msg = hooks.localizeError ? hooks.localizeError(err) : String(err);
      hooks.onToast?.(msg);
    }
    return;
  }

  const startedAt = performance.now();
  if (jobId) {
    updateJobs((prev) =>
      prev.map((j) =>
        j.id === jobId
          ? {
              ...j,
              status: "running",
              phase: "preparing",
              transferredBytes: 0,
              percent: 0,
              startedAtMs: startedAt,
            }
          : j
      )
    );
  }

  try {
    if (spec.kind === "upload_local") {
      const conflict = await resolveUploadConflict(spec, jobId, hooks);
      if (isTaskCancelled(jobId, spec.batchId)) {
        if (jobId) {
          updateJobs((prev) =>
            prev.map((j) => (j.id === jobId ? { ...j, status: "cancelled" } : j))
          );
        }
        return;
      }
      if (conflict.action === "skip") {
        if (jobId) {
          updateJobs((prev) =>
            prev.map((j) =>
              j.id === jobId
                ? {
                    ...j,
                    status: "done",
                    phase: "transferring",
                    transferredBytes: spec.sizeBytes,
                    totalBytes: Math.max(spec.sizeBytes, j.totalBytes ?? 0),
                    percent: 100,
                    skippedReason: "existing_skipped",
                    detail: conflict.existingPath,
                    elapsedMs: 0,
                  }
                : j
            )
          );
        }
        return;
      }

      const effectiveDestDir = conflict.destDir ?? spec.destDir;
      if (jobId && effectiveDestDir !== spec.destDir) {
        updateJobs((prev) =>
          prev.map((j) => (j.id === jobId ? { ...j, toPath: effectiveDestDir } : j))
        );
      }

      const tid = transferId ?? makeTransferId("up");
      const out = await runWithTransientReconnectRetry(spec.hostId, jobId, spec.batchId, hooks, () =>
        hooks.pushLocalFile(spec.hostId, spec.targetId, spec.localPath, effectiveDestDir, tid)
      );
      const elapsedMs = Math.max(1, Math.round(performance.now() - startedAt));
      const speedBps =
        !out.instant_dedup_hit && spec.sizeBytes > 0
          ? Math.round((spec.sizeBytes * 1000) / elapsedMs)
          : undefined;
      if (jobId) {
        updateJobs((prev) =>
          prev.map((j) =>
            j.id === jobId
              ? {
                  ...j,
                  status: "done",
                  phase: "transferring",
                  transferredBytes: spec.sizeBytes,
                  totalBytes: Math.max(spec.sizeBytes, j.totalBytes ?? 0),
                  percent: 100,
                  detail: out.detail,
                  dedupHit: out.instant_dedup_hit,
                  elapsedMs,
                  speedBps,
                }
              : j
          )
        );
      }
      if (!spec.batchId) {
        hooks.onToast?.(
          hooks.formatUploadDoneToast ? hooks.formatUploadDoneToast(out.detail) : out.detail
        );
      }
    } else if (spec.kind === "upload_web_file") {
      const conflict = await resolveUploadConflict(spec, jobId, hooks);
      if (isTaskCancelled(jobId, spec.batchId)) {
        if (jobId) {
          updateJobs((prev) =>
            prev.map((j) => (j.id === jobId ? { ...j, status: "cancelled" } : j))
          );
        }
        return;
      }
      if (conflict.action === "skip") {
        if (jobId) {
          updateJobs((prev) =>
            prev.map((j) =>
              j.id === jobId
                ? {
                    ...j,
                    status: "done",
                    phase: "transferring",
                    transferredBytes: spec.sizeBytes,
                    totalBytes: Math.max(spec.sizeBytes, j.totalBytes ?? 0),
                    percent: 100,
                    skippedReason: "existing_skipped",
                    detail: conflict.existingPath,
                    elapsedMs: 0,
                  }
                : j
            )
          );
        }
        return;
      }

      const tid = transferId ?? makeTransferId("up");
      if (!hooks.stageLocalFile) {
        throw new Error("stageLocalFile handler unavailable");
      }
      const fileToStage =
        conflict.renamedFileName && typeof File !== "undefined"
          ? new File([spec.file], conflict.renamedFileName, {
              type: spec.file.type,
              lastModified: spec.file.lastModified,
            })
          : spec.file;
      if (jobId && conflict.renamedFileName) {
        updateJobs((prev) =>
          prev.map((j) =>
            j.id === jobId ? { ...j, fileName: conflict.renamedFileName! } : j
          )
        );
      }
      const stagedPath = await hooks.stageLocalFile(fileToStage);
      const pushStartedAt = performance.now();
      const out = await runWithTransientReconnectRetry(spec.hostId, jobId, spec.batchId, hooks, () =>
        hooks.pushLocalFile(spec.hostId, spec.targetId, stagedPath, conflict.destDir, tid)
      );
      const elapsedMs = Math.max(1, Math.round(performance.now() - startedAt));
      const netElapsedMs = Math.max(1, Math.round(performance.now() - pushStartedAt));
      const speedBps =
        !out.instant_dedup_hit && spec.sizeBytes > 0
          ? Math.round((spec.sizeBytes * 1000) / netElapsedMs)
          : undefined;
      if (jobId) {
        updateJobs((prev) =>
          prev.map((j) =>
            j.id === jobId
              ? {
                  ...j,
                  status: "done",
                  phase: "transferring",
                  transferredBytes: spec.sizeBytes,
                  totalBytes: Math.max(spec.sizeBytes, j.totalBytes ?? 0),
                  percent: 100,
                  detail: out.detail,
                  dedupHit: out.instant_dedup_hit,
                  elapsedMs,
                  speedBps,
                }
              : j
          )
        );
      }
      if (!spec.batchId) {
        hooks.onToast?.(
          hooks.formatUploadDoneToast ? hooks.formatUploadDoneToast(out.detail) : out.detail
        );
      }
    } else if (spec.kind === "download_dir") {
      const tid = transferId ?? makeTransferId("dl");
      const res = await runWithTransientReconnectRetry(spec.hostId, jobId, spec.batchId, hooks, () =>
        hooks.pullRemoteDir(spec.targetId, [spec.remotePath], spec.localDest, spec.hostId, tid)
      );
      const elapsedMs = Math.max(1, Math.round(performance.now() - startedAt));
      const detailPath = res.stagedPaths[0] ?? spec.localDest;
      const effectiveSize = res.totalBytes || spec.sizeBytes;
      const speedBps =
        res.totalBytes > 0 ? Math.round((res.totalBytes * 1000) / elapsedMs) : undefined;
      if (jobId) {
        updateJobs((prev) =>
          prev.map((j) =>
            j.id === jobId
              ? {
                  ...j,
                  sizeBytes: effectiveSize,
                  transferredBytes: effectiveSize,
                  totalBytes: effectiveSize,
                  percent: 100,
                  phase: "transferring",
                  status: "done",
                  detail: detailPath,
                  elapsedMs,
                  speedBps,
                }
              : j
          )
        );
      }
      hooks.onToast?.(
        hooks.formatDownloadDoneToast
          ? hooks.formatDownloadDoneToast(detailPath)
          : detailPath
      );
    } else if (spec.kind === "download_file") {
      const tid = transferId ?? makeTransferId("dl");
      const out = await runWithTransientReconnectRetry(spec.hostId, jobId, spec.batchId, hooks, () =>
        hooks.pullRemoteFile(
          spec.hostId,
          spec.targetId,
          spec.remotePath,
          spec.localDest,
          tid
        )
      );
      const elapsedMs = Math.max(1, Math.round(performance.now() - startedAt));
      const speedBps =
        !out.instant_dedup_hit && spec.sizeBytes > 0
          ? Math.round((spec.sizeBytes * 1000) / elapsedMs)
          : undefined;
      if (jobId) {
        updateJobs((prev) =>
          prev.map((j) =>
            j.id === jobId
              ? {
                  ...j,
                  status: "done",
                  phase: "transferring",
                  transferredBytes: spec.sizeBytes,
                  totalBytes: Math.max(spec.sizeBytes, j.totalBytes ?? 0),
                  percent: 100,
                  detail: out.detail,
                  dedupHit: out.instant_dedup_hit,
                  elapsedMs,
                  speedBps,
                }
              : j
          )
        );
      }
      hooks.onToast?.(
        hooks.formatDownloadDoneToast
          ? hooks.formatDownloadDoneToast(out.detail)
          : out.detail
      );
    }
  } catch (err) {
    if (isTaskCancelled(jobId, spec.batchId)) {
      if (jobId) {
        updateJobs((prev) =>
          prev.map((j) => (j.id === jobId ? { ...j, status: "cancelled" } : j))
        );
      }
      return;
    }
    const msg = hooks.localizeError ? hooks.localizeError(err) : String(err);
    if (jobId) {
      updateJobs((prev) =>
        prev.map((j) =>
          j.id === jobId ? { ...j, status: "error", detail: msg } : j
        )
      );
    }
    if (!spec.batchId) {
      hooks.onToast?.(msg);
    }
  }
}

async function runHostWorker(hostId: string): Promise<void> {
  if (runningHosts.has(hostId)) return;
  runningHosts.add(hostId);
  try {
    for (;;) {
      const queue = pendingByHost.get(hostId);
      if (!queue || queue.length === 0) {
        pendingByHost.delete(hostId);
        break;
      }
      const item = queue.shift()!;
      if (queue.length === 0) {
        pendingByHost.delete(hostId);
      }
      try {
        await executeQueuedTask(item);
      } finally {
        markTrackerStepDone(item.trackerId);
        maybeRunBatchHostCleanup(item.spec.batchId, hostId);
      }
    }
  } finally {
    runningHosts.delete(hostId);
    scheduleHostWorkers();
  }
}

function scheduleHostWorkers(): void {
  if (runningHosts.size >= MAX_CONCURRENT_HOSTS) return;
  for (const [hostId, queue] of pendingByHost) {
    if (runningHosts.size >= MAX_CONCURRENT_HOSTS) break;
    if (queue.length === 0 || runningHosts.has(hostId)) continue;
    void runHostWorker(hostId);
  }
}

/**
 * Enqueues a batch of file/folder transfer tasks into the persistent per-host serial /
 * cross-host bounded-parallel (`MAX_CONCURRENT_HOSTS = 3`) worker queue so transfers survive
 * component unmounts, slow relay hosts never head-of-line block LAN hosts, and transient
 * disconnects auto-resume cleanly.
 */
export function enqueueFileTransferTasks(
  tasks: EnqueueTransferInput[],
  hooks: FileTransferRunnerHooks,
  options?: EnqueueTransferBatchOptions
): { jobIds: string[]; hadActiveJobs: boolean } {
  latestHooks = hooks;
  if (tasks.length === 0) {
    return {
      jobIds: [],
      hadActiveJobs: jobsSnapshot.some((j) => isActiveStatus(j.status)),
    };
  }

  const hadActiveJobs = jobsSnapshot.some((j) => isActiveStatus(j.status));
  const trackerByGroupKey = new Map<string, number>();

  const getOrCreateTrackerId = (spec: FileTransferTaskSpec): number => {
    const side: "local" | "remote" =
      spec.kind === "download_file" || spec.kind === "download_dir" ? "local" : "remote";
    const destDir =
      spec.kind === "download_file" || spec.kind === "download_dir"
        ? spec.localDest
        : spec.batchDestDir;
    const key = `${side}::${spec.hostId}::${spec.targetId}::${destDir ?? ""}::${spec.batchId ?? ""}`;
    const existing = trackerByGroupKey.get(key);
    if (existing !== undefined) {
      const tr = activeTrackers.get(existing);
      if (tr) tr.remaining += 1;
      return existing;
    }
    const id = nextTrackerSeq++;
    activeTrackers.set(id, {
      side,
      hostId: spec.hostId,
      targetId: spec.targetId,
      destDir,
      batchId: spec.batchId,
      remaining: 1,
    });
    trackerByGroupKey.set(key, id);
    return id;
  };

  const newJobs: FileTransferJob[] = [];
  const jobIds: string[] = [];

  for (const rawSpec of tasks) {
    const spec: FileTransferTaskSpec = {
      ...rawSpec,
      batchId: rawSpec.batchId ?? options?.batchId,
      batchLabel: rawSpec.batchLabel ?? options?.batchLabel,
      hostName: rawSpec.hostName ?? options?.hostName,
      conflictPolicy: rawSpec.conflictPolicy ?? options?.conflictPolicy,
    };

    if (spec.batchId) {
      cancelledBatchIds.delete(spec.batchId);
    }

    const trackerId = getOrCreateTrackerId(spec);
    let hostQueue = pendingByHost.get(spec.hostId);
    if (!hostQueue) {
      hostQueue = [];
      pendingByHost.set(spec.hostId, hostQueue);
    }

    if (spec.kind === "create_remote_dir") {
      hostQueue.push({
        spec,
        jobId: null,
        transferId: null,
        trackerId,
      });
      continue;
    }

    const isDownload = spec.kind === "download_file" || spec.kind === "download_dir";
    const prefix = isDownload ? "dl" : "up";
    const jobId = makeTransferId(prefix);
    const transferId = makeTransferId(`xfer-${prefix}`);
    jobIds.push(jobId);
    taskSpecByJobId.set(jobId, spec);

    const job: FileTransferJob = {
      id: jobId,
      transferId,
      hostId: spec.hostId,
      hostName: spec.hostName,
      targetId: spec.targetId,
      batchId: spec.batchId,
      batchLabel: spec.batchLabel,
      conflictPolicy: spec.conflictPolicy,
      skippedReason: spec.skippedReason,
      direction: isDownload ? "download" : "upload",
      fileName: spec.fileName,
      sizeBytes: spec.sizeBytes,
      transferredBytes: 0,
      totalBytes: spec.sizeBytes,
      percent: 0,
      phase: "preparing",
      fromPath:
        spec.kind === "upload_local"
          ? spec.localPath
          : spec.kind === "upload_web_file"
            ? spec.fileName
            : spec.remotePath,
      toPath:
        spec.kind === "upload_local"
          ? spec.destDir
          : spec.kind === "upload_web_file"
            ? spec.destDir ?? "/sdcard/Download/KukuShare"
            : spec.localDest,
      status: "queued",
    };
    newJobs.push(job);
    hostQueue.push({
      spec,
      jobId,
      transferId,
      trackerId,
    });
  }

  if (newJobs.length > 0) {
    updateJobs((prev) => [...newJobs.slice().reverse(), ...prev]);
  }

  scheduleHostWorkers();
  return { jobIds, hadActiveJobs };
}

/**
 * Cancels all pending/active transfer jobs belonging to `batchId`. Queued tasks are removed
 * immediately; in-flight tasks will not retry and will settle cleanly.
 */
export function cancelBatchTransfers(batchId: string): number {
  if (!batchId) return 0;
  cancelledBatchIds.add(batchId);
  const affectedHosts = new Set<string>();

  for (const [hostId, queue] of Array.from(pendingByHost.entries())) {
    const kept: InternalQueuedTask[] = [];
    for (const item of queue) {
      if (item.spec.batchId === batchId) {
        affectedHosts.add(hostId);
        if (item.jobId) cancelledJobIds.add(item.jobId);
        markTrackerStepDone(item.trackerId);
      } else {
        kept.push(item);
      }
    }
    if (kept.length === 0) {
      pendingByHost.delete(hostId);
    } else {
      pendingByHost.set(hostId, kept);
    }
  }

  let cancelledCount = 0;
  updateJobs((prev) =>
    prev.map((j) => {
      if (j.batchId !== batchId) return j;
      if (j.hostId) affectedHosts.add(j.hostId);
      if (j.status === "queued") {
        cancelledCount += 1;
        cancelledJobIds.add(j.id);
        return { ...j, status: "cancelled" };
      }
      if (j.status === "running" || j.status === "reconnecting") {
        cancelledCount += 1;
        cancelledJobIds.add(j.id);
      }
      return j;
    })
  );

  for (const hostId of affectedHosts) {
    maybeRunBatchHostCleanup(batchId, hostId);
  }

  return cancelledCount;
}

/**
 * Re-enqueues all failed (or cancelled) jobs in `batchId` under the same batch identifier.
 */
export function retryFailedBatchTransfers(
  batchId: string,
  hooks?: FileTransferRunnerHooks,
  hostIds?: string[]
): { jobIds: string[] } {
  const effectiveHooks = hooks ?? latestHooks;
  if (!batchId || !effectiveHooks) {
    return { jobIds: [] };
  }
  const hostFilter = hostIds && hostIds.length > 0 ? new Set(hostIds) : null;
  const toRetryIds = new Set<string>();
  const specsToEnqueue: FileTransferTaskSpec[] = [];

  for (const job of jobsSnapshot) {
    if (job.batchId !== batchId) continue;
    if (job.status !== "error" && job.status !== "cancelled") continue;
    if (hostFilter && (!job.hostId || !hostFilter.has(job.hostId))) continue;
    const spec = taskSpecByJobId.get(job.id);
    if (!spec) continue;
    toRetryIds.add(job.id);
    specsToEnqueue.push(spec);
  }

  if (specsToEnqueue.length === 0) {
    return { jobIds: [] };
  }

  cancelledBatchIds.delete(batchId);
  for (const oldId of toRetryIds) {
    taskSpecByJobId.delete(oldId);
    cancelledJobIds.delete(oldId);
  }

  updateJobs((prev) => prev.filter((j) => !toRetryIds.has(j.id)));
  const { jobIds } = enqueueFileTransferTasks(specsToEnqueue, effectiveHooks);
  return { jobIds };
}

/** Updates runner hooks when `TransferToolsView` re-mounts after switching tabs. */
export function updateFileTransferRunnerHooks(hooks: FileTransferRunnerHooks): void {
  latestHooks = hooks;
}

/** Test-only reset helper for deterministic unit tests. */
export function resetFileTransferStoreForTests(): void {
  jobsSnapshot = [];
  jobListeners.clear();
  rememberedLocalPath = null;
  rememberedLocalHistory = [];
  rememberedRemotePathByTarget.clear();
  rememberedRemoteHistoryByTarget.clear();
  pendingByHost.clear();
  runningHosts.clear();
  activeTrackers.clear();
  taskSpecByJobId.clear();
  cancelledJobIds.clear();
  cancelledBatchIds.clear();
  batchHostCleanups.clear();
  nextTrackerSeq = 1;
  latestHooks = null;
  progressUnlistenFn?.();
  progressUnlistenFn = null;
  progressListenerSetupStarted = false;
}
