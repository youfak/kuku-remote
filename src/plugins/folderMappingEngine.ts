import type { RemoteFileEntry } from "../types/remote.ts";

export type FolderMappingDirection =
  | "bidirectional"
  | "local_to_remote"
  | "remote_to_local"
  | "readonly_mirror";

export interface FolderMappingRule {
  id: string;
  name: string;
  deviceId: string;
  deviceName: string;
  targetId: string;
  localPath: string;
  remotePath: string;
  direction: FolderMappingDirection;
  excludePatterns: string;
  enabled: boolean;
  lastSyncAtMs?: number;
  lastSyncSummary?: string;
}

export interface FolderMappingDiffItem {
  name: string;
  localPath: string;
  remotePath: string;
  action: "upload" | "download";
  reason: "missing_remote" | "local_newer" | "missing_local" | "remote_newer" | "size_diff";
  sizeBytes: number;
}

export interface FolderMappingPlan {
  toUpload: FolderMappingDiffItem[];
  toDownload: FolderMappingDiffItem[];
  skippedCount: number;
  excludedCount: number;
}

export interface FolderMappingSyncResult {
  uploaded: number;
  downloaded: number;
  skipped: number;
  errors: string[];
  completedAtMs: number;
}

export interface FolderMappingSyncOps {
  listLocal: (path: string) => Promise<{ entries: RemoteFileEntry[] }>;
  listRemote: (
    hostId: string,
    targetId: string,
    path: string
  ) => Promise<{ entries: RemoteFileEntry[] }>;
  pushFile: (
    hostId: string,
    targetId: string,
    localPath: string,
    remoteDir: string
  ) => Promise<{ ok: boolean; detail?: string }>;
  pullFile: (
    hostId: string,
    targetId: string,
    remotePath: string,
    localDir: string
  ) => Promise<{ ok: boolean; detail?: string }>;
}

export const FOLDER_MAPPING_STORAGE_KEY = "kuku_folder_mapping_rules_v1";
export const DEFAULT_FOLDER_EXCLUDES = ".git,node_modules,.DS_Store,*.tmp";
const MTIME_TOLERANCE_MS = 1000;

export function loadFolderMappingRules(): FolderMappingRule[] {
  try {
    if (typeof window === "undefined" || !window.localStorage) return [];
    const raw = window.localStorage.getItem(FOLDER_MAPPING_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is FolderMappingRule =>
        Boolean(item) &&
        typeof item === "object" &&
        typeof (item as FolderMappingRule).id === "string" &&
        typeof (item as FolderMappingRule).localPath === "string" &&
        typeof (item as FolderMappingRule).remotePath === "string"
    );
  } catch {
    return [];
  }
}

export function saveFolderMappingRules(rules: FolderMappingRule[]): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    window.localStorage.setItem(FOLDER_MAPPING_STORAGE_KEY, JSON.stringify(rules));
  } catch {
    // Ignore storage quota errors in restricted webviews.
  }
}

function wildcardToRegex(pattern: string): RegExp {
  const escaped = pattern.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*");
  return new RegExp(`^${escaped}$`, "i");
}

export function matchesExcludePatterns(name: string, patternsCsv: string): boolean {
  const trimmed = name.trim();
  if (!trimmed) return true;
  const patterns = patternsCsv
    .split(/[,;\n]/)
    .map((p) => p.trim())
    .filter(Boolean);
  for (const pat of patterns) {
    if (pat.includes("*")) {
      if (wildcardToRegex(pat).test(trimmed)) return true;
    } else if (pat.toLowerCase() === trimmed.toLowerCase()) {
      return true;
    }
  }
  return false;
}

function joinFolderChild(dirPath: string, name: string): string {
  const cleanDir = dirPath.trim();
  if (!cleanDir) return name;
  const sep = cleanDir.includes("\\") && !cleanDir.includes("/") ? "\\" : "/";
  return cleanDir.endsWith(sep) ? `${cleanDir}${name}` : `${cleanDir}${sep}${name}`;
}

export function computeFolderMappingPlan(
  localEntries: readonly RemoteFileEntry[],
  remoteEntries: readonly RemoteFileEntry[],
  direction: FolderMappingDirection,
  excludePatterns: string,
  localDir = "",
  remoteDir = ""
): FolderMappingPlan {
  const localFiles = new Map<string, RemoteFileEntry>();
  const remoteFiles = new Map<string, RemoteFileEntry>();
  let excludedCount = 0;

  for (const e of localEntries) {
    if (e.is_dir) continue;
    if (matchesExcludePatterns(e.name, excludePatterns)) {
      excludedCount += 1;
      continue;
    }
    localFiles.set(e.name, e);
  }
  for (const e of remoteEntries) {
    if (e.is_dir) continue;
    if (matchesExcludePatterns(e.name, excludePatterns)) {
      excludedCount += 1;
      continue;
    }
    remoteFiles.set(e.name, e);
  }

  const toUpload: FolderMappingDiffItem[] = [];
  const toDownload: FolderMappingDiffItem[] = [];
  let skippedCount = 0;

  const canUpload = direction === "bidirectional" || direction === "local_to_remote";
  const canDownload =
    direction === "bidirectional" ||
    direction === "remote_to_local" ||
    direction === "readonly_mirror";

  const allNames = new Set<string>([...localFiles.keys(), ...remoteFiles.keys()]);
  const sortedNames = [...allNames].sort((a, b) => a.localeCompare(b));

  for (const name of sortedNames) {
    const loc = localFiles.get(name);
    const rem = remoteFiles.get(name);
    const localPath = loc?.path || joinFolderChild(localDir, name);
    const remotePath = rem?.path || joinFolderChild(remoteDir, name);

    if (loc && !rem) {
      if (canUpload) {
        toUpload.push({
          name,
          localPath,
          remotePath,
          action: "upload",
          reason: "missing_remote",
          sizeBytes: loc.size_bytes,
        });
      } else {
        skippedCount += 1;
      }
      continue;
    }

    if (!loc && rem) {
      if (canDownload) {
        toDownload.push({
          name,
          localPath,
          remotePath,
          action: "download",
          reason: "missing_local",
          sizeBytes: rem.size_bytes,
        });
      } else {
        skippedCount += 1;
      }
      continue;
    }

    if (!loc || !rem) continue;

    const delta = loc.modified_ms - rem.modified_ms;
    if (delta > MTIME_TOLERANCE_MS) {
      if (canUpload) {
        toUpload.push({
          name,
          localPath,
          remotePath,
          action: "upload",
          reason: "local_newer",
          sizeBytes: loc.size_bytes,
        });
      } else {
        skippedCount += 1;
      }
    } else if (delta < -MTIME_TOLERANCE_MS) {
      if (canDownload) {
        toDownload.push({
          name,
          localPath,
          remotePath,
          action: "download",
          reason: "remote_newer",
          sizeBytes: rem.size_bytes,
        });
      } else {
        skippedCount += 1;
      }
    } else if (loc.size_bytes !== rem.size_bytes) {
      if (canUpload) {
        toUpload.push({
          name,
          localPath,
          remotePath,
          action: "upload",
          reason: "size_diff",
          sizeBytes: loc.size_bytes,
        });
      } else if (canDownload) {
        toDownload.push({
          name,
          localPath,
          remotePath,
          action: "download",
          reason: "size_diff",
          sizeBytes: rem.size_bytes,
        });
      } else {
        skippedCount += 1;
      }
    } else {
      skippedCount += 1;
    }
  }

  return { toUpload, toDownload, skippedCount, excludedCount };
}

export async function executeFolderMappingSync(
  rule: FolderMappingRule,
  ops: FolderMappingSyncOps
): Promise<FolderMappingSyncResult> {
  const [localRes, remoteRes] = await Promise.all([
    ops.listLocal(rule.localPath),
    ops.listRemote(rule.deviceId, rule.targetId, rule.remotePath),
  ]);
  const plan = computeFolderMappingPlan(
    localRes.entries,
    remoteRes.entries,
    rule.direction,
    rule.excludePatterns,
    rule.localPath,
    rule.remotePath
  );

  let uploaded = 0;
  let downloaded = 0;
  const errors: string[] = [];

  for (const item of plan.toUpload) {
    try {
      const res = await ops.pushFile(rule.deviceId, rule.targetId, item.localPath, rule.remotePath);
      if (res.ok) {
        uploaded += 1;
      } else {
        errors.push(`${item.name}: ${res.detail || "upload failed"}`);
      }
    } catch (err) {
      errors.push(`${item.name}: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  for (const item of plan.toDownload) {
    try {
      const res = await ops.pullFile(rule.deviceId, rule.targetId, item.remotePath, rule.localPath);
      if (res.ok) {
        downloaded += 1;
      } else {
        errors.push(`${item.name}: ${res.detail || "download failed"}`);
      }
    } catch (err) {
      errors.push(`${item.name}: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  return {
    uploaded,
    downloaded,
    skipped: plan.skippedCount,
    errors,
    completedAtMs: Date.now(),
  };
}
