import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ArrowUpCircle, CheckCircle2, Loader2, RefreshCw, ShieldAlert, XCircle } from "lucide-react";

import { remoteApi } from "../api/remote";
import type {
  ConnectedHostView,
  MeshNodeSummary,
  SavedHostBookmark,
} from "../types/remote";
import {
  hasRemoteHostOtaUpdate,
  isExpectedHandoffDisconnectError,
  isRemoteHostOtaActive,
  isRemoteHostOtaDone,
  normalizeHostVersionTag,
} from "../utils/remoteHostOta";
import { localizeRemoteError } from "../utils/errorLocalizer";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

type TranslateFn = (key: string, params?: Record<string, string | number>) => string;

type BatchOtaRowStatus =
  | "pending"
  | "checking"
  | "upgradable"
  | "up_to_date"
  | "skipped_auth"
  | "upgrading"
  | "restarting"
  | "error";

interface BatchOtaRow {
  deviceId: string;
  displayName: string;
  platform: string;
  connectedHostId: string | null;
  node: MeshNodeSummary | null;
  savedPin: string | null;
  preConnected: boolean;
  status: BatchOtaRowStatus;
  currentVersion: string;
  latestVersion: string;
  error: string;
}

const DESKTOP_NODE_KINDS = new Set<string>([
  "windows_desktop",
  "mac_os_desktop",
  "linux_desktop",
  "linux_server",
  "harmony_os_desktop",
]);

function isDesktopConnectedHost(host: ConnectedHostView): boolean {
  const plat = (host.host_platform ?? "").toLowerCase();
  if (
    plat.includes("android") ||
    plat.includes("ios") ||
    plat.includes("iphone") ||
    plat.includes("ipad")
  ) {
    return false;
  }
  if (
    (plat.includes("harmony") || plat.includes("ohos")) &&
    !host.targets.some((tg) => tg.capabilities?.node_kind === "harmony_os_desktop")
  ) {
    return false;
  }
  return !host.targets.some((tg) => tg.capabilities?.node_kind === "kuku_vm_instance");
}

function isAuthOrApprovalError(err: unknown): boolean {
  const msg = String(err ?? "");
  return /\b(pin|auth|totp|password|approval|pending_auth|unauthorized|forbidden|permission|401|403)\b/i.test(
    msg
  );
}

function findSavedPin(bookmarks: SavedHostBookmark[], deviceId: string): string | null {
  const cleanId = deviceId.trim();
  if (!cleanId) return null;
  const hit = bookmarks.find(
    (b) => b.host_id?.trim() === cleanId || b.peer_code?.trim() === cleanId
  );
  const pin = hit?.security_pin?.trim();
  return pin ? pin : null;
}

async function runWithConcurrency<T>(
  items: T[],
  concurrency: number,
  worker: (item: T) => Promise<void>,
  isCancelled: () => boolean
): Promise<void> {
  let cursor = 0;
  const workers = Array.from({ length: Math.min(concurrency, items.length) }, async () => {
    while (cursor < items.length && !isCancelled()) {
      const idx = cursor;
      cursor += 1;
      await worker(items[idx]);
    }
  });
  await Promise.all(workers);
}

export function BatchHostOtaModal({
  open,
  onClose,
  t,
  connectedHosts,
  cloudNodes,
  bookmarks,
  localDeviceId,
  onShowToast,
}: {
  open: boolean;
  onClose: () => void;
  t: TranslateFn;
  connectedHosts: ConnectedHostView[];
  cloudNodes: MeshNodeSummary[];
  bookmarks: SavedHostBookmark[];
  localDeviceId: string;
  onShowToast?: (msg: string) => void;
}) {
  const [rows, setRows] = useState<BatchOtaRow[]>([]);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set());
  const [scanning, setScanning] = useState(false);
  const [upgrading, setUpgrading] = useState(false);

  const runIdRef = useRef(0);
  const ephemeralHostIdsRef = useRef<Set<string>>(new Set());
  const handedOffHostIdsRef = useRef<Set<string>>(new Set());
  const connectedHostsRef = useRef(connectedHosts);
  const cloudNodesRef = useRef(cloudNodes);
  const bookmarksRef = useRef(bookmarks);
  const localDeviceIdRef = useRef(localDeviceId);
  const tRef = useRef(t);
  connectedHostsRef.current = connectedHosts;
  cloudNodesRef.current = cloudNodes;
  bookmarksRef.current = bookmarks;
  localDeviceIdRef.current = localDeviceId;
  tRef.current = t;

  const isCurrentlyUserConnected = useCallback(
    (hid: string) =>
      connectedHostsRef.current.some((h) => h.host_id === hid && h.connected),
    []
  );

  const safeDisconnectEphemeral = useCallback(
    (hid: string) => {
      if (handedOffHostIdsRef.current.has(hid)) return;
      if (isCurrentlyUserConnected(hid)) return;
      void remoteApi.disconnectRemoteHost(hid).catch(() => {});
    },
    [isCurrentlyUserConnected]
  );

  const cleanupEphemerals = useCallback(
    (exceptIds?: Set<string>) => {
      const toDisconnect = Array.from(ephemeralHostIdsRef.current);
      for (const hid of toDisconnect) {
        if (exceptIds?.has(hid) || handedOffHostIdsRef.current.has(hid)) continue;
        ephemeralHostIdsRef.current.delete(hid);
        safeDisconnectEphemeral(hid);
      }
    },
    [safeDisconnectEphemeral]
  );

  const updateRow = useCallback((deviceId: string, patch: Partial<BatchOtaRow>) => {
    setRows((prev) =>
      prev.map((row) => (row.deviceId === deviceId ? { ...row, ...patch } : row))
    );
  }, []);

  const runScan = useCallback(async () => {
    runIdRef.current += 1;
    const runId = runIdRef.current;
    const isCancelled = () => runIdRef.current !== runId;

    cleanupEphemerals();
    handedOffHostIdsRef.current.clear();

    const selfId = localDeviceIdRef.current.trim();
    const curConnected = connectedHostsRef.current;
    const curNodes = cloudNodesRef.current;
    const curBookmarks = bookmarksRef.current;

    const connectedById = new Map<string, ConnectedHostView>();
    for (const h of curConnected) {
      if (h.connected && h.host_id && h.host_id !== selfId) {
        connectedById.set(h.host_id, h);
      }
    }

    const candidates: BatchOtaRow[] = [];
    const seenIds = new Set<string>();

    for (const node of curNodes) {
      const id = node.device_id?.trim();
      if (!id || id === selfId || seenIds.has(id)) continue;
      if (!node.online || !DESKTOP_NODE_KINDS.has(node.node_kind)) continue;
      seenIds.add(id);
      const existing = connectedById.get(id) ?? null;
      candidates.push({
        deviceId: id,
        displayName: node.display_name || id,
        platform: existing?.host_platform || node.os_platform || "",
        connectedHostId: existing?.host_id ?? null,
        node,
        savedPin: findSavedPin(curBookmarks, id),
        preConnected: Boolean(existing),
        status: "pending",
        currentVersion: existing?.host_app_version?.trim() ?? "",
        latestVersion: "",
        error: "",
      });
    }

    for (const h of curConnected) {
      const id = h.host_id?.trim();
      if (!h.connected || !id || id === selfId || seenIds.has(id)) continue;
      if (!isDesktopConnectedHost(h)) continue;
      seenIds.add(id);
      candidates.push({
        deviceId: id,
        displayName: h.host_name || id,
        platform: h.host_platform || "",
        connectedHostId: h.host_id,
        node: null,
        savedPin: findSavedPin(curBookmarks, id),
        preConnected: true,
        status: "pending",
        currentVersion: h.host_app_version?.trim() ?? "",
        latestVersion: "",
        error: "",
      });
    }

    setRows(candidates);
    setSelectedIds(new Set());
    if (candidates.length === 0) {
      setScanning(false);
      return;
    }

    setScanning(true);
    const upgradableIds = new Set<string>();

    await runWithConcurrency(
      candidates,
      3,
      async (row) => {
        if (isCancelled()) return;
        if (!row.preConnected && row.node?.requires_pin && !row.savedPin) {
          updateRow(row.deviceId, { status: "skipped_auth" });
          return;
        }
        updateRow(row.deviceId, { status: "checking", error: "" });
        let hostId = row.connectedHostId;
        let openedEphemeral = false;
        try {
          if (!hostId && row.node) {
            const view = await remoteApi.smartConnectMeshNode(row.node, row.savedPin);
            const alreadyLive = isCurrentlyUserConnected(view.host_id);
            if (isCancelled()) {
              if (!alreadyLive) {
                safeDisconnectEphemeral(view.host_id);
              }
              return;
            }
            hostId = view.host_id;
            if (!alreadyLive) {
              openedEphemeral = true;
              ephemeralHostIdsRef.current.add(hostId);
            }
          }
          if (!hostId) {
            updateRow(row.deviceId, { status: "skipped_auth" });
            return;
          }
          const st = await remoteApi.checkRemoteHostUpdate(hostId);
          if (isCancelled()) {
            if (openedEphemeral && ephemeralHostIdsRef.current.delete(hostId)) {
              safeDisconnectEphemeral(hostId);
            }
            return;
          }
          const curVer = normalizeHostVersionTag(st.current_version);
          const nextVer = normalizeHostVersionTag(st.latest_version);
          if (hasRemoteHostOtaUpdate(st) && nextVer) {
            upgradableIds.add(row.deviceId);
            updateRow(row.deviceId, {
              status: "upgradable",
              connectedHostId: hostId,
              currentVersion: curVer,
              latestVersion: nextVer,
              error: "",
            });
          } else {
            if (openedEphemeral && ephemeralHostIdsRef.current.delete(hostId)) {
              safeDisconnectEphemeral(hostId);
            }
            updateRow(row.deviceId, {
              status: "up_to_date",
              connectedHostId: row.preConnected ? hostId : null,
              currentVersion: curVer,
              latestVersion: nextVer,
              error: "",
            });
          }
        } catch (err) {
          if (openedEphemeral && hostId && ephemeralHostIdsRef.current.delete(hostId)) {
            safeDisconnectEphemeral(hostId);
          }
          if (isCancelled()) return;
          if (isAuthOrApprovalError(err)) {
            if (!row.preConnected) {
              void remoteApi.cancelPendingConnectAuth({ hostId: hostId ?? row.deviceId });
            }
            updateRow(row.deviceId, {
              status: "skipped_auth",
              connectedHostId: row.preConnected ? row.connectedHostId : null,
            });
          } else {
            updateRow(row.deviceId, {
              status: "error",
              connectedHostId: row.preConnected ? row.connectedHostId : null,
              error: localizeRemoteError(err, tRef.current),
            });
          }
        }
      },
      isCancelled
    );

    if (!isCancelled()) {
      setSelectedIds(upgradableIds);
      setScanning(false);
    }
  }, [cleanupEphemerals, isCurrentlyUserConnected, safeDisconnectEphemeral, updateRow]);

  useEffect(() => {
    if (!open) {
      runIdRef.current += 1;
      setScanning(false);
      setUpgrading(false);
      cleanupEphemerals();
      return;
    }
    void runScan();
    return () => {
      runIdRef.current += 1;
      cleanupEphemerals();
    };
  }, [open, runScan, cleanupEphemerals]);

  const upgradableRows = useMemo(
    () => rows.filter((r) => r.status === "upgradable"),
    [rows]
  );

  const selectedUpgradable = useMemo(
    () => upgradableRows.filter((r) => selectedIds.has(r.deviceId)),
    [upgradableRows, selectedIds]
  );

  const allSelected =
    upgradableRows.length > 0 && selectedUpgradable.length === upgradableRows.length;

  const toggleSelectAll = () => {
    if (allSelected) {
      setSelectedIds(new Set());
    } else {
      setSelectedIds(new Set(upgradableRows.map((r) => r.deviceId)));
    }
  };

  const toggleRow = (deviceId: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(deviceId)) next.delete(deviceId);
      else next.add(deviceId);
      return next;
    });
  };

  const handleStartUpgrade = async () => {
    if (selectedUpgradable.length === 0 || upgrading) return;
    const runId = runIdRef.current;
    const isCancelled = () => runIdRef.current !== runId;
    setUpgrading(true);
    let startedCount = 0;
    let failedCount = 0;

    await runWithConcurrency(
      selectedUpgradable,
      2,
      async (row) => {
        if (isCancelled()) return;
        updateRow(row.deviceId, { status: "upgrading", error: "" });
        let hostId = row.connectedHostId;
        let openedEphemeral = false;
        if (!hostId && row.node) {
          try {
            const view = await remoteApi.smartConnectMeshNode(row.node, row.savedPin);
            const alreadyLive = isCurrentlyUserConnected(view.host_id);
            if (isCancelled()) {
              if (!alreadyLive) {
                safeDisconnectEphemeral(view.host_id);
              }
              return;
            }
            hostId = view.host_id;
            if (!alreadyLive) {
              openedEphemeral = true;
              ephemeralHostIdsRef.current.add(hostId);
            }
          } catch (err) {
            if (isCancelled()) return;
            failedCount += 1;
            updateRow(row.deviceId, {
              status: isAuthOrApprovalError(err) ? "skipped_auth" : "error",
              error: localizeRemoteError(err, tRef.current),
            });
            return;
          }
        }
        if (isCancelled()) {
          if (openedEphemeral && hostId && ephemeralHostIdsRef.current.delete(hostId)) {
            safeDisconnectEphemeral(hostId);
          }
          return;
        }
        if (!hostId) {
          failedCount += 1;
          updateRow(row.deviceId, { status: "skipped_auth" });
          return;
        }
        try {
          const st = await remoteApi.triggerRemoteHostUpdate(
            hostId,
            row.latestVersion || null,
            true
          );
          if (isCancelled()) {
            if (openedEphemeral && ephemeralHostIdsRef.current.delete(hostId)) {
              safeDisconnectEphemeral(hostId);
            }
            return;
          }
          if (isRemoteHostOtaActive(st) || isRemoteHostOtaDone(st)) {
            startedCount += 1;
            handedOffHostIdsRef.current.add(hostId);
            ephemeralHostIdsRef.current.delete(hostId);
            updateRow(row.deviceId, { status: "restarting", error: "" });
          } else {
            // e.g. macOS Tier-3 full installer returning `stage: "available"` awaiting local confirmation
            if (openedEphemeral && ephemeralHostIdsRef.current.delete(hostId)) {
              safeDisconnectEphemeral(hostId);
            }
            updateRow(row.deviceId, {
              status: "upgradable",
              connectedHostId: row.preConnected ? hostId : null,
              error: st.detail?.trim() || "",
            });
          }
        } catch (err) {
          if (isCancelled()) {
            if (openedEphemeral && ephemeralHostIdsRef.current.delete(hostId)) {
              safeDisconnectEphemeral(hostId);
            }
            return;
          }
          if (isExpectedHandoffDisconnectError(err)) {
            startedCount += 1;
            handedOffHostIdsRef.current.add(hostId);
            ephemeralHostIdsRef.current.delete(hostId);
            updateRow(row.deviceId, { status: "restarting", error: "" });
          } else {
            failedCount += 1;
            if (openedEphemeral && ephemeralHostIdsRef.current.delete(hostId)) {
              safeDisconnectEphemeral(hostId);
            }
            updateRow(row.deviceId, {
              status: isAuthOrApprovalError(err) ? "skipped_auth" : "error",
              error: localizeRemoteError(err, tRef.current),
            });
          }
        }
      },
      isCancelled
    );

    if (!isCancelled()) {
      setUpgrading(false);
      onShowToast?.(
        tRef.current("batchOta.summaryToast", { started: startedCount, failed: failedCount })
      );
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose();
      }}
    >
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <ArrowUpCircle className="size-5 text-primary" />
            <span>{t("batchOta.title")}</span>
          </DialogTitle>
          <DialogDescription>{t("batchOta.desc")}</DialogDescription>
        </DialogHeader>

        <div className="flex flex-col gap-3">
          {rows.length > 0 && upgradableRows.length > 0 && (
            <div className="flex items-center justify-between text-xs text-muted-foreground">
              <label className="flex cursor-pointer items-center gap-2 select-none">
                <input
                  type="checkbox"
                  className="size-4 rounded border-input accent-primary"
                  checked={allSelected}
                  disabled={scanning || upgrading}
                  onChange={toggleSelectAll}
                />
                <span>
                  {t("batchOta.selectAll", { count: upgradableRows.length })}
                </span>
              </label>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={scanning || upgrading}
                onClick={() => void runScan()}
              >
                <RefreshCw className={scanning ? "size-3.5 animate-spin" : "size-3.5"} />
                <span>{t("batchOta.rescanBtn")}</span>
              </Button>
            </div>
          )}

          <div className="max-h-72 overflow-y-auto rounded-lg border border-border">
            {rows.length === 0 ? (
              <div className="flex flex-col items-center justify-center gap-2 p-8 text-center text-sm text-muted-foreground">
                {scanning ? (
                  <>
                    <Loader2 className="size-5 animate-spin" />
                    <span>{t("batchOta.scanning")}</span>
                  </>
                ) : (
                  <span>{t("batchOta.empty")}</span>
                )}
              </div>
            ) : (
              <ul className="divide-y divide-border">
                {rows.map((row) => {
                  const canSelect = row.status === "upgradable" && !scanning && !upgrading;
                  const verText =
                    row.currentVersion && row.latestVersion && row.currentVersion !== row.latestVersion
                      ? `v${row.currentVersion} → v${row.latestVersion}`
                      : row.currentVersion
                      ? `v${row.currentVersion}`
                      : "—";
                  return (
                    <li
                      key={row.deviceId}
                      className="flex items-center gap-3 px-3 py-2.5 text-sm"
                    >
                      <input
                        type="checkbox"
                        className="size-4 shrink-0 rounded border-input accent-primary"
                        checked={row.status === "upgradable" && selectedIds.has(row.deviceId)}
                        disabled={!canSelect}
                        onChange={() => toggleRow(row.deviceId)}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-2">
                          <span className="truncate font-medium">{row.displayName}</span>
                          {row.platform && (
                            <span className="shrink-0 text-xs text-muted-foreground">
                              {row.platform}
                            </span>
                          )}
                        </div>
                        <div className="mt-0.5 flex flex-wrap items-center gap-2 text-xs text-muted-foreground tabular-nums">
                          <span>{verText}</span>
                          {row.error && (
                            <span className="truncate text-destructive" title={row.error}>
                              {row.error}
                            </span>
                          )}
                        </div>
                      </div>
                      <div className="shrink-0">
                        {row.status === "checking" && (
                          <Badge variant="outline" className="gap-1">
                            <Loader2 className="size-3 animate-spin" />
                            {t("batchOta.statusChecking")}
                          </Badge>
                        )}
                        {row.status === "pending" && (
                          <Badge variant="outline">{t("batchOta.statusPending")}</Badge>
                        )}
                        {row.status === "upgradable" && (
                          <Badge>{t("batchOta.statusUpgradable")}</Badge>
                        )}
                        {row.status === "up_to_date" && (
                          <Badge variant="secondary" className="gap-1">
                            <CheckCircle2 className="size-3" />
                            {t("batchOta.statusUpToDate")}
                          </Badge>
                        )}
                        {row.status === "skipped_auth" && (
                          <Badge variant="outline" className="gap-1 text-amber-600 dark:text-amber-400">
                            <ShieldAlert className="size-3" />
                            {t("batchOta.statusSkippedAuth")}
                          </Badge>
                        )}
                        {row.status === "upgrading" && (
                          <Badge className="gap-1">
                            <Loader2 className="size-3 animate-spin" />
                            {t("batchOta.statusUpgrading")}
                          </Badge>
                        )}
                        {row.status === "restarting" && (
                          <Badge variant="secondary" className="gap-1">
                            <CheckCircle2 className="size-3" />
                            {t("batchOta.statusRestarting")}
                          </Badge>
                        )}
                        {row.status === "error" && (
                          <Badge variant="destructive" className="gap-1">
                            <XCircle className="size-3" />
                            {t("batchOta.statusError")}
                          </Badge>
                        )}
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        </div>

        <DialogFooter>
          {upgradableRows.length === 0 && !scanning && (
            <Button
              type="button"
              variant="outline"
              disabled={upgrading}
              onClick={() => void runScan()}
            >
              <RefreshCw className="size-4" />
              <span>{t("batchOta.rescanBtn")}</span>
            </Button>
          )}
          <Button type="button" variant="outline" onClick={onClose}>
            {t("common.cancel")}
          </Button>
          <Button
            type="button"
            disabled={scanning || upgrading || selectedUpgradable.length === 0}
            onClick={() => void handleStartUpgrade()}
          >
            {upgrading ? (
              <Loader2 className="size-4 animate-spin" />
            ) : (
              <ArrowUpCircle className="size-4" />
            )}
            <span>
              {t("batchOta.startBtn", { count: selectedUpgradable.length })}
            </span>
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
