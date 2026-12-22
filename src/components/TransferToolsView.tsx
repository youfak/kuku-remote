import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DragEvent as ReactDragEvent, RefObject } from "react";
import { listenHostEvent, remoteApi } from "../api/remote";
import { isPermissionDeniedError, localizeRemoteError } from "../utils/errorLocalizer";
import {
  clearFinishedFileTransferJobs,
  enqueueFileTransferTasks,
  ensureFileTransferProgressListener,
  getRememberedLocalDir,
  getRememberedLocalHistory,
  getRememberedRemoteDir,
  getRememberedRemoteHistory,
  setRememberedLocalDir,
  setRememberedRemoteDir,
  updateFileTransferRunnerHooks,
  useFileTransferJobs,
  type FileTransferTaskSpec,
} from "../utils/fileTransferStore";
import { resolveHostTransportSummary } from "../utils/lanTransport";
import {
  buildTransferDevicePickerGroups,
  formatTransferTargetDisplayName,
} from "../utils/transferDevicePicker";
import type { ReactNode } from "react";
import { AlertCircle, ArrowLeft, ArrowUp, ArrowUpDown, Check, ChevronDown, ChevronRight, Ellipsis,
  File as FileIcon, Folder, FolderOpen, FolderPlus, House, Laptop, Monitor, Pencil, RefreshCw, Search, Trash2, Upload, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import type {
  BuiltinKeymapSummary,
  ConnectedHostView,
  KeymapProfile,
  LocalPackagePreview,
  MeshNodeSummary,
  RemoteAppEntry,
  RemoteFileEntry,
  RemoteFilesListing,
  RemoteTargetSummary,
} from "../types/remote";

interface TransferToolsViewProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  mode?: "all" | "files-only" | "apps-only";
  hosts: ConnectedHostView[];
  cloudNodes: MeshNodeSummary[];
  activeHost: ConnectedHostView | null;
  activeTarget: RemoteTargetSummary | null;
  onSelectTransferTarget: (hostId: string, targetId: string) => void;
  onConnectCloudHostForTransfer: (node: MeshNodeSummary, targetId?: string) => void;
  onReconnectHost?: (hostId: string) => Promise<boolean>;
  apps: RemoteAppEntry[];
  loadingApps: boolean;
  apkPathInput: string;
  setApkPathInput: (v: string) => void;
  apkPreview: LocalPackagePreview | null;
  installingApk: boolean;
  apkFileInputRef: RefObject<HTMLInputElement | null>;
  genericFileInputRef: RefObject<HTMLInputElement | null>;
  genericFilePath: string;
  setGenericFilePath: (v: string) => void;
  sendingFile: boolean;
  presets: BuiltinKeymapSummary[];
  activeKeymap: KeymapProfile | null;
  onGoDevices: () => void;
  onLoadApps: () => void;
  onLaunchApp: (app: RemoteAppEntry) => void;
  onPinShortcut: (app: RemoteAppEntry) => void;
  onDownloadWebClip: (app: RemoteAppEntry) => void;
  onPickApkFile: (file: File) => void;
  onPickGenericFile: (file: File) => void;
  onInspectApk: () => void;
  onInstallApk: () => void;
  onSendGenericFile: () => void;
  onTogglePreset: (preset: BuiltinKeymapSummary) => void;
  onDisableKeymap: () => void;
  onShowToast: (msg: string) => void;
  allFilesAccessGranted?: boolean;
  isAndroidControllerOnly?: boolean;
  onOpenAllFilesPermission?: () => void;
  onRefreshAgentStatus?: () => void;
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function formatSpeed(bps?: number): string | null {
  if (!bps || !Number.isFinite(bps) || bps <= 0) return null;
  return `${formatBytes(bps)}/s`;
}

interface PathBreadcrumbItem {
  label: string;
  targetPath: string;
}

function isVirtualDrivesRoot(path: string | undefined | null): boolean {
  return path === "@drives" || path === "/@drives";
}

function buildPathBreadcrumbs(currentPath: string, drivesLabel: string): PathBreadcrumbItem[] {
  const raw = currentPath.trim();
  if (!raw) return [{ label: "/", targetPath: "/" }];

  // Remote Windows virtual drive root (`/@drives` -> `/C:` -> `/C:/Users`)
  if (raw === "/@drives" || /^\/[A-Za-z]:(?:\/|$)/.test(raw)) {
    const items: PathBreadcrumbItem[] = [{ label: drivesLabel, targetPath: "/@drives" }];
    if (raw !== "/@drives") {
      const parts = raw.slice(1).split("/").filter(Boolean);
      for (let i = 0; i < parts.length; i++) {
        items.push({
          label: parts[i],
          targetPath: `/${parts.slice(0, i + 1).join("/")}`,
        });
      }
    }
    return items;
  }

  // Local Windows drive root (`@drives` -> `C:\` -> `C:\Users`)
  if (raw === "@drives" || /^[A-Za-z]:(?:[\\/]|$)/.test(raw)) {
    const items: PathBreadcrumbItem[] = [{ label: drivesLabel, targetPath: "@drives" }];
    if (raw !== "@drives") {
      const drive = raw.slice(0, 2);
      items.push({ label: drive, targetPath: `${drive}\\` });
      const rest = raw.slice(2).split(/[\\/]+/).filter(Boolean);
      for (let i = 0; i < rest.length; i++) {
        items.push({
          label: rest[i],
          targetPath: `${drive}\\${rest.slice(0, i + 1).join("\\")}`,
        });
      }
    }
    return items;
  }

  // POSIX path (`/` -> `/sdcard` -> `/sdcard/Download`)
  const items: PathBreadcrumbItem[] = [{ label: "/", targetPath: "/" }];
  const segs = raw.split("/").filter(Boolean);
  for (let i = 0; i < segs.length; i++) {
    items.push({
      label: segs[i],
      targetPath: `/${segs.slice(0, i + 1).join("/")}`,
    });
  }
  return items;
}

function formatModifiedTime(ms: number): string {
  if (!ms) return "—";
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function joinChildPath(dir: string, name: string): string {
  if (dir === "/" || dir === "") return `/${name}`;
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  const trimmed = dir.endsWith(sep) ? dir.slice(0, -1) : dir;
  return `${trimmed}${sep}${name}`;
}

interface FileBrowserPaneProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  side: "local" | "remote";
  title: string;
  subtitle?: string;
  listing: RemoteFilesListing | null;
  loading: boolean;
  error: string | null;
  errorPermissionDenied?: boolean;
  disabled?: boolean;
  disabledHint?: string;
  devicePicker?: ReactNode;
  canBack: boolean;
  selectedPaths: Set<string>;
  transferDisabled: boolean;
  transferLabel: string;
  quickLabel: string;
  dropDestFallback?: string;
  onBack: () => void;
  onUp: () => void;
  onHome: () => void;
  onQuickDir: () => void;
  onRefresh: () => void;
  onNavigate: (path: string) => void;
  onToggleSelect: (entry: RemoteFileEntry, multi: boolean) => void;
  onToggleSelectAll: (paths: string[], selectAll: boolean) => void;
  onCreateDir: (folderName: string) => Promise<void>;
  onDeleteSelected: () => Promise<void>;
  onTransferSelected: () => void;
  onQuickUploadClick?: () => void;
  onDropUploadFiles?: (files: File[]) => void;
  onDropPeerPaths?: (paths: string[]) => void;
  nativeExternalDragOver?: boolean;
  paneDomRef?: RefObject<HTMLDivElement | null>;
  banner?: ReactNode;
  singleTapOpenFolders?: boolean;
}

/** Dual-pane symmetric local/remote file browser with breadcrumbs and drag-drop upload. */
function FileBrowserPane(props: FileBrowserPaneProps) {
  const {
    t,
    side,
    title,
    subtitle,
    listing,
    loading,
    error,
    errorPermissionDenied = false,
    disabled,
    disabledHint,
    devicePicker,
    canBack,
    selectedPaths,
    transferDisabled,
    transferLabel,
    quickLabel,
    dropDestFallback,
    onBack,
    onUp,
    onHome,
    onQuickDir,
    onRefresh,
    onNavigate,
    onToggleSelect,
    onToggleSelectAll,
    onCreateDir,
    onDeleteSelected,
    onTransferSelected,
    onQuickUploadClick,
    onDropUploadFiles,
    onDropPeerPaths,
    nativeExternalDragOver = false,
    paneDomRef,
    banner,
    singleTapOpenFolders = false,
  } = props;

  const [pathDraft, setPathDraft] = useState("");
  const [editingPath, setEditingPath] = useState(false);
  const [filterText, setFilterText] = useState("");
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [newFolderName, setNewFolderName] = useState("");
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [dragOver, setDragOver] = useState(false);
  const dragDepthRef = useRef(0);

  useEffect(() => {
    setPathDraft(listing?.current_path ?? "");
    setEditingPath(false);
    setCreatingFolder(false);
    setConfirmingDelete(false);
  }, [listing?.current_path]);

  const atDrivesRoot = isVirtualDrivesRoot(listing?.current_path);
  const breadcrumbs = useMemo(
    () => buildPathBreadcrumbs(listing?.current_path ?? "", t("drawer.fmDrivesRoot")),
    [listing?.current_path, t]
  );

  const filteredEntries = useMemo(() => {
    const all = listing?.entries ?? [];
    const q = filterText.trim().toLowerCase();
    if (!q) return all;
    return all.filter((e) => e.name.toLowerCase().includes(q));
  }, [listing?.entries, filterText]);

  const selectedCount = selectedPaths.size;
  const selectableEntryPaths = useMemo(
    () => (atDrivesRoot ? [] : filteredEntries.map((e) => e.path)),
    [atDrivesRoot, filteredEntries]
  );
  const selectedInViewCount = useMemo(
    () => selectableEntryPaths.filter((p) => selectedPaths.has(p)).length,
    [selectableEntryPaths, selectedPaths]
  );
  const allFilteredSelected =
    selectableEntryPaths.length > 0 && selectedInViewCount === selectableEntryPaths.length;
  const someFilteredSelected =
    selectedInViewCount > 0 && selectedInViewCount < selectableEntryPaths.length;
  const expectedPeerSide = side === "local" ? "remote" : "local";
  const canAcceptDrop = Boolean(
    (onDropUploadFiles || onDropPeerPaths) && !disabled && !atDrivesRoot
  );

  const hasDraggedFiles = (e: ReactDragEvent<HTMLElement>): boolean =>
    Boolean(onDropUploadFiles) && Array.from(e.dataTransfer?.types ?? []).includes("Files");

  const hasPeerPaneDrag = (e: ReactDragEvent<HTMLElement>): boolean =>
    Boolean(onDropPeerPaths) &&
    Array.from(e.dataTransfer?.types ?? []).includes(`application/x-kuku-fm-${expectedPeerSide}`);

  const handleDragEnter = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!canAcceptDrop || (!hasDraggedFiles(e) && !hasPeerPaneDrag(e))) return;
    e.preventDefault();
    e.stopPropagation();
    dragDepthRef.current += 1;
    setDragOver(true);
  };

  const handleDragOver = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!canAcceptDrop || (!hasDraggedFiles(e) && !hasPeerPaneDrag(e))) return;
    e.preventDefault();
    e.stopPropagation();
    e.dataTransfer.dropEffect = "copy";
    if (!dragOver) setDragOver(true);
  };

  const handleDragLeave = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!canAcceptDrop) return;
    e.preventDefault();
    e.stopPropagation();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) {
      setDragOver(false);
    }
  };

  const handleDrop = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!canAcceptDrop) return;
    e.preventDefault();
    e.stopPropagation();
    dragDepthRef.current = 0;
    setDragOver(false);
    if (onDropPeerPaths && hasPeerPaneDrag(e)) {
      const raw = e.dataTransfer?.getData(`application/x-kuku-fm-${expectedPeerSide}`);
      if (raw) {
        try {
          const parsed = JSON.parse(raw) as { paths?: string[] };
          if (Array.isArray(parsed?.paths) && parsed.paths.length > 0) {
            onDropPeerPaths(parsed.paths);
            return;
          }
        } catch {
          // ignore malformed drag payload
        }
      }
    }
    if (onDropUploadFiles) {
      const files = Array.from(e.dataTransfer?.files ?? []);
      if (files.length > 0) {
        onDropUploadFiles(files);
      }
    }
  };

  const showDropBanner = (dragOver || nativeExternalDragOver) && canAcceptDrop;

  return (
    <div
      ref={paneDomRef}
      className="kr-fm-pane"
      data-side={side}
      style={{ position: "relative" }}
      onDragEnter={handleDragEnter}
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
    >
      {showDropBanner && (
        <div
          style={{
            position: "absolute",
            inset: 6,
            zIndex: 25,
            borderRadius: 10,
            border: "2px dashed var(--accent)",
            background: "rgba(15, 23, 42, 0.84)",
            backdropFilter: "blur(6px)",
            WebkitBackdropFilter: "blur(6px)",
            color: "#f8fafc",
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            justifyContent: "center",
            gap: 6,
            padding: 16,
            textAlign: "center",
            pointerEvents: "none",
          }}
        >
          <div style={{ fontSize: 22 }}>📥</div>
          <div style={{ fontSize: 13.5, fontWeight: 700 }}>
            {side === "local" ? t("drawer.fmDropReceiveTitle") : t("drawer.fmDropOverlayTitle")}
          </div>
          <div
            style={{
              fontSize: 11.5,
              color: "rgba(226, 232, 240, 0.85)",
              maxWidth: "90%",
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
            }}
          >
            {t("drawer.fmDropOverlaySub", {
              dir: listing?.current_path || dropDestFallback || "/",
            })}
          </div>
        </div>
      )}
      {disabled && devicePicker ? devicePicker : <>
      <div className="kr-fm-pane-head">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            {side === "local" ? <Laptop className="size-[18px] shrink-0" /> : <Monitor className="size-[18px] shrink-0" />}
            <h3 title={subtitle || title} className="truncate text-sm font-semibold">{title}</h3>
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <Button type="button" size="sm" disabled={transferDisabled}
              variant={transferDisabled ? "secondary" : "default"} onClick={onTransferSelected}>
              {transferLabel}
            </Button>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button type="button" size="icon-sm" variant="ghost" aria-label={t("desk.folderMenu")}><Ellipsis /></Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                {side === "local" && onQuickUploadClick && <DropdownMenuItem onSelect={onQuickUploadClick}>
                  <Upload />{t("drawer.fmUploadPickerBtn")}
                </DropdownMenuItem>}
                <DropdownMenuItem disabled={disabled} onSelect={onHome}><House />{t("drawer.fmHomeBtn")}</DropdownMenuItem>
                <DropdownMenuItem disabled={disabled} onSelect={onQuickDir}><FolderOpen />{quickLabel}</DropdownMenuItem>
                <DropdownMenuItem disabled={disabled || atDrivesRoot} onSelect={() => {
                  setConfirmingDelete(false); setCreatingFolder(v => !v);
                }}><FolderPlus />{t("drawer.fmNewFolderBtn")}</DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem variant="destructive" disabled={disabled || selectedCount === 0} onSelect={() => {
                  setCreatingFolder(false); setConfirmingDelete(v => !v);
                }}><Trash2 />{t("drawer.fmDeleteBtn")}</DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </div>
        <div className="flex items-center gap-0.5">
          <Button type="button" size="icon-sm" variant="ghost" disabled={disabled || !canBack}
            onClick={onBack} title={t("drawer.fmBackBtn")} aria-label={t("drawer.fmBackBtn")}><ArrowLeft /></Button>
          <Button type="button" size="icon-sm" variant="ghost" disabled={disabled || !listing?.parent_path}
            onClick={onUp} title={t("drawer.fmUpBtn")} aria-label={t("drawer.fmUpBtn")}><ArrowUp /></Button>
          {editingPath ? (
            <form className="min-w-0 flex-1" onSubmit={event => {
              event.preventDefault();
              setEditingPath(false);
              if (!disabled && pathDraft.trim()) onNavigate(pathDraft.trim());
            }}>
              <Input className="h-8" aria-label={t("desk.navPath")} value={pathDraft} disabled={disabled} autoFocus
                onChange={e => setPathDraft(e.target.value)}
                onKeyDown={e => {
                  if (e.key === "Escape") { setPathDraft(listing?.current_path ?? ""); setEditingPath(false); }
                }} onBlur={() => setEditingPath(false)} />
            </form>
          ) : (
            <div className="flex min-w-0 flex-1 items-center rounded-md border pl-1"
              onDoubleClick={() => { if (!disabled) setEditingPath(true); }}>
              <div className="flex min-w-0 flex-1 items-center overflow-x-auto [scrollbar-width:none]">
                {breadcrumbs.map((crumb, idx) => <span key={crumb.targetPath + idx} className="inline-flex shrink-0 items-center">
                  {idx > 0 && <ChevronRight className="size-3 text-muted-foreground" />}
                  <Button type="button" variant="ghost" size="xs" disabled={disabled} title={crumb.targetPath}
                    onClick={() => onNavigate(crumb.targetPath)} className="max-w-36 px-1">
                    <span className="truncate">{crumb.label}</span>
                  </Button>
                </span>)}
              </div>
              <Button type="button" variant="ghost" size="icon-sm" className="size-7 text-muted-foreground"
                disabled={disabled} title={t("drawer.fmEditPathTitle")} aria-label={t("drawer.fmEditPathTitle")}
                onClick={() => setEditingPath(true)}><Pencil className="size-3.5" /></Button>
            </div>
          )}
          <Button type="button" variant="ghost" size="icon-sm" disabled={disabled || loading} onClick={onRefresh}
            title={t("drawer.fmRefreshBtn")} aria-label={t("drawer.fmRefreshBtn")}>
            <RefreshCw className={loading ? "animate-spin" : ""} />
          </Button>
        </div>
        <div className="flex items-center gap-2">
          <div className="relative min-w-0 flex-1">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
            <Input type="text" role="searchbox" className="h-8 pl-8 text-[13px] md:text-[13px]" value={filterText} disabled={disabled}
              onChange={e => setFilterText(e.target.value)} aria-label={t("drawer.fmFilterPlaceholder")}
              placeholder={t("drawer.fmFilterPlaceholder")} />
          </div>
          {selectedCount > 0 && <span className="shrink-0 text-xs text-muted-foreground" role="status">
            {t("drawer.fmSelectedCount", { count: selectedCount })}
          </span>}
        </div>
        {/* Inline New Folder Bar (WebView-safe replacement for window.prompt) */}
        {creatingFolder && (
          <form
            style={{ display: "flex", gap: 6, alignItems: "center" }}
            onSubmit={(e) => {
              e.preventDefault();
              const clean = newFolderName.trim();
              if (!clean) return;
              void onCreateDir(clean).then(() => {
                setNewFolderName("");
                setCreatingFolder(false);
              });
            }}
          >
            <Input className="h-8 min-w-0 flex-1" value={newFolderName} autoFocus
              onChange={e => setNewFolderName(e.target.value)} aria-label={t("drawer.fmNewFolderPrompt")}
              placeholder={t("drawer.fmNewFolderPrompt")} />
            <Button type="submit" size="icon-sm" aria-label={t("desk.newFolder")}><Check /></Button>
            <Button type="button" variant="outline" size="icon-sm" aria-label={t("bento.cancelBtn")}
              onClick={() => setCreatingFolder(false)}><X /></Button>
          </form>
        )}
        {confirmingDelete && selectedCount > 0 && (
          <div className="flex flex-wrap items-center gap-2 rounded-lg border p-2 text-xs" role="alert">
            <span className="min-w-0 flex-1">{t("drawer.fmDeleteConfirm", { count: selectedCount })}</span>
            <Button type="button" size="sm" variant="outline" onClick={() => setConfirmingDelete(false)}>{t("bento.cancelBtn")}</Button>
            <Button type="button" size="sm" variant="destructive"
              onClick={() => void onDeleteSelected().then(() => setConfirmingDelete(false))}>
              {t("drawer.fmDeleteBtn")}
            </Button>
          </div>
        )}
      </div>
      {/* Column Headers */}
      {banner}
      <div className="kr-fm-table-head">
        <div className="flex min-w-0 items-center gap-2">
          <Checkbox
            aria-label={t("drawer.fmSelectAll")}
            disabled={Boolean(disabled) || atDrivesRoot || selectableEntryPaths.length === 0}
            checked={allFilteredSelected ? true : someFilteredSelected ? "indeterminate" : false}
            onCheckedChange={(checked) => onToggleSelectAll(selectableEntryPaths, Boolean(checked))}
          />
          <span className="truncate">{t("drawer.fmColName")}</span>
        </div>
        <span>{t("drawer.fmColModified")}</span>
        <span style={{ textAlign: "right" }}>{t("drawer.fmColSize")}</span>
      </div>

      {/* Scrollable Entries */}
      <div className="kr-fm-list">
        {disabled ? (
          <div style={{ padding: 24, textAlign: "center", fontSize: 12.5, color: "var(--text-secondary)", lineHeight: 1.6 }}>
            {disabledHint}
          </div>
        ) : loading && !listing ? (
          <div style={{ padding: 24, textAlign: "center", fontSize: 12.5, color: "var(--text-muted)" }}>
            {t("drawer.loadingApps")}
          </div>
        ) : error ? (
          <div
            style={{
              padding: 18,
              fontSize: 12,
              color: "var(--danger-text)",
              lineHeight: 1.5,
              display: "flex",
              flexDirection: "column",
              alignItems: "flex-start",
              gap: 10,
            }}
          >
            {errorPermissionDenied && (
              <div style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                🔒 {t("drawer.fmPermDeniedTitle")}
              </div>
            )}
            <span>{error}</span>
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              {(listing?.parent_path || canBack) && (
                <Button
                  type="button"
                  size="sm" variant="outline"
                  style={{ height: 28, fontSize: 12, padding: "0 12px" }}
                  onClick={() => {
                    if (listing?.parent_path) {
                      onUp();
                    } else {
                      onBack();
                    }
                  }}
                >
                  ↑ {t("drawer.fmUpBtn")}
                </Button>
              )}
              <Button
                type="button"
                size="sm"
                style={{ height: 28, fontSize: 12, padding: "0 12px" }}
                onClick={onRefresh}
              >
                ↻ {t("drawer.fmRetryBtn")}
              </Button>
            </div>
          </div>
        ) : filteredEntries.length === 0 ? (
          <div
            style={{
              padding: 24,
              textAlign: "center",
              fontSize: 12.5,
              color: "var(--text-muted)",
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              gap: 8,
            }}
          >
            {filterText.trim() && (listing?.entries.length ?? 0) > 0 ? (
              <>
                <span>{t("drawer.fmFilterEmpty", { query: filterText.trim() })}</span>
                <Button
                  type="button"
                  size="sm" variant="outline"
                  style={{ height: 26, fontSize: 11.5, padding: "0 10px" }}
                  onClick={() => setFilterText("")}
                >
                  {t("drawer.fmClearFilterBtn")}
                </Button>
              </>
            ) : (
              <>
                <span>📂 {t("drawer.fmEmptyDir")}</span>
                {canAcceptDrop && (
                  <span style={{ fontSize: 11.5, opacity: 0.8 }}>{t("drawer.fmDropHintEmpty")}</span>
                )}
              </>
            )}
          </div>
        ) : (
          filteredEntries.map((entry) => {
            const isSel = selectedPaths.has(entry.path);
            return (
              <div
                key={entry.path}
                className={`kr-fm-row ${isSel ? "selected" : ""}`}
                draggable={!disabled && !atDrivesRoot}
                tabIndex={entry.is_dir ? 0 : undefined}
                onKeyDown={event => {
                  if (event.target === event.currentTarget && event.key === "Enter" && entry.is_dir) onNavigate(entry.path);
                }}
                onDragStart={(e) => {
                  if (disabled || atDrivesRoot) return;
                  const dragPaths = isSel
                    ? Array.from(selectedPaths)
                    : [entry.path];
                  e.dataTransfer.effectAllowed = "copy";
                  e.dataTransfer.setData(
                    `application/x-kuku-fm-${side}`,
                    JSON.stringify({ paths: dragPaths })
                  );
                  e.dataTransfer.setData("text/plain", entry.name);
                }}
                onClick={(e) => {
                  const hasMultiModifier = e.metaKey || e.ctrlKey || e.shiftKey;
                  if (singleTapOpenFolders && entry.is_dir && !hasMultiModifier) {
                    onNavigate(entry.path);
                    return;
                  }
                  onToggleSelect(entry, hasMultiModifier);
                }}
                onDoubleClick={() => {
                  if (entry.is_dir) {
                    onNavigate(entry.path);
                  }
                }}
              >
                <div className="kr-fm-name">
                  <Checkbox aria-label={t("desk.selectFile",{file:entry.name})} checked={isSel}
                    onClick={event => event.stopPropagation()} onCheckedChange={() => onToggleSelect(entry, true)} />
                  {entry.is_dir ? <Folder className="size-4 shrink-0 fill-muted text-muted-foreground" />
                    : <FileIcon className="size-4 shrink-0 text-muted-foreground" />}
                  <span style={{ overflow: "hidden", textOverflow: "ellipsis" }} title={entry.name}>
                    {entry.name}
                  </span>
                </div>
                <span className="kr-fm-meta">{formatModifiedTime(entry.modified_ms)}</span>
                <span className="kr-fm-meta" style={{ textAlign: "right" }}>
                  {entry.is_dir ? "—" : formatBytes(entry.size_bytes)}
                </span>
              </div>
            );
          })
        )}
      </div>
      </>}
    </div>
  );
}

export function TransferToolsView(props: TransferToolsViewProps) {
  const {
    t,
    mode = "all",
    hosts,
    cloudNodes,
    activeHost,
    activeTarget,
    onSelectTransferTarget,
    onConnectCloudHostForTransfer,
    onReconnectHost,
    apps,
    loadingApps,
    apkPathInput,
    setApkPathInput,
    apkPreview,
    installingApk,
    apkFileInputRef,
    genericFileInputRef,
    presets,
    activeKeymap,
    onGoDevices,
    onLoadApps,
    onLaunchApp,
    onPinShortcut,
    onDownloadWebClip,
    onPickApkFile,
    onInspectApk,
    onInstallApk,
    onTogglePreset,
    onDisableKeymap,
    onShowToast,
    allFilesAccessGranted,
    isAndroidControllerOnly = false,
    onOpenAllFilesPermission,
    onRefreshAgentStatus,
  } = props;

  const [singleTapOpenFolders, setSingleTapOpenFolders] = useState<boolean>(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return false;
    }
    return (
      window.matchMedia("(pointer: coarse)").matches ||
      window.matchMedia("(max-width: 900px)").matches
    );
  });

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const mqCoarse = window.matchMedia("(pointer: coarse)");
    const mqNarrow = window.matchMedia("(max-width: 900px)");
    const sync = () => {
      setSingleTapOpenFolders(mqCoarse.matches || mqNarrow.matches);
    };
    sync();
    mqCoarse.addEventListener?.("change", sync);
    mqNarrow.addEventListener?.("change", sync);
    return () => {
      mqCoarse.removeEventListener?.("change", sync);
      mqNarrow.removeEventListener?.("change", sync);
    };
  }, []);

  const [subTab, setSubTab] = useState<"files" | "tools">(
    mode === "apps-only" ? "tools" : "files"
  );
  const effectiveSubTab: "files" | "tools" =
    mode === "apps-only" ? "tools" : mode === "files-only" ? "files" : subTab;

  // Local pane state
  const [localListing, setLocalListing] = useState<RemoteFilesListing | null>(null);
  const [localLoading, setLocalLoading] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [localPermDenied, setLocalPermDenied] = useState(false);
  const [localHistory, setLocalHistory] = useState<string[]>(() => getRememberedLocalHistory());
  const [localSelected, setLocalSelected] = useState<Set<string>>(new Set());

  // Remote pane state
  const [remoteListing, setRemoteListing] = useState<RemoteFilesListing | null>(null);
  const [remoteLoading, setRemoteLoading] = useState(false);
  const [remoteError, setRemoteError] = useState<string | null>(null);
  const [remotePermDenied, setRemotePermDenied] = useState(false);
  const [remoteHistory, setRemoteHistory] = useState<string[]>(() =>
    getRememberedRemoteHistory(
      activeHost && activeTarget ? `${activeHost.host_id}:${activeTarget.id}` : null
    )
  );
  const [remoteSelected, setRemoteSelected] = useState<Set<string>>(new Set());
  const [apkDragOver, setApkDragOver] = useState(false);

  // Persistent Transfer queue (survives tab switches)
  const jobs = useFileTransferJobs();
  const [queueOpen, setQueueOpen] = useState(() => jobs.length > 0);
  const prevJobsCountRef = useRef(jobs.length);
  const quickUploadInputRef = useRef<HTMLInputElement | null>(null);
  const [offlineNoticeNode, setOfflineNoticeNode] = useState<MeshNodeSummary | null>(null);
  const hostsRef = useRef(hosts);
  hostsRef.current = hosts;
  const localListingPathRef = useRef<string | null>(localListing?.current_path ?? null);
  localListingPathRef.current = localListing?.current_path ?? null;
  const remoteListingPathRef = useRef<string | null>(remoteListing?.current_path ?? null);
  remoteListingPathRef.current = remoteListing?.current_path ?? null;
  const lastRemoteTargetKeyRef = useRef<string | null>(null);
  const prevIsTargetLiveRef = useRef<boolean>(false);

  const pickerGroups = useMemo(
    () => buildTransferDevicePickerGroups(hosts, cloudNodes, activeHost, activeTarget),
    [hosts, cloudNodes, activeHost, activeTarget]
  );

  const isTargetLive =
    !!activeHost &&
    !!activeTarget &&
    (activeTarget.status === "running" || activeTarget.status === "online");

  useEffect(() => {
    if (!offlineNoticeNode) return;
    const latest = cloudNodes.find((n) => n.device_id === offlineNoticeNode.device_id);
    if (hosts.some((h) => h.host_id === offlineNoticeNode.device_id) || latest?.online) {
      setOfflineNoticeNode(null);
    }
  }, [offlineNoticeNode, hosts, cloudNodes]);

  const handleSelectOfflineNode = useCallback(
    (node: MeshNodeSummary) => {
      setOfflineNoticeNode(node);
      onShowToast(t("desk.offlineDeviceSelectedToast", { name: node.display_name }));
    },
    [onShowToast, t]
  );

  const activeHostTransportSummary = useMemo(
    () =>
      activeHost
        ? resolveHostTransportSummary(t, activeHost, { compact: false, includeRtt: true })
        : null,
    [t, activeHost]
  );

  const activeTransportDotClass =
    activeHostTransportSummary?.tone === "lan"
      ? "bg-emerald-600"
      : activeHostTransportSummary?.tone === "p2p"
        ? "bg-sky-600"
        : "bg-amber-500";

  const remoteTargetKey =
    activeHost && activeTarget ? `${activeHost.host_id}:${activeTarget.id}` : null;

  const loadLocalDir = useCallback(
    async (path?: string | null, pushHistory = true) => {
      setLocalLoading(true);
      setLocalError(null);
      setLocalPermDenied(false);
      try {
        const res = await remoteApi.listLocalFiles(path ?? null);
        let nextHistory = localHistory;
        if (pushHistory && localListing?.current_path && localListing.current_path !== res.current_path) {
          nextHistory = [...localHistory.slice(-24), localListing.current_path];
          setLocalHistory(nextHistory);
        }
        setRememberedLocalDir(res.current_path, nextHistory);
        setLocalListing(res);
        setLocalSelected(new Set());
      } catch (err) {
        setLocalPermDenied(isPermissionDeniedError(err));
        setLocalError(localizeRemoteError(err, t));
      } finally {
        setLocalLoading(false);
      }
    },
    [localHistory, localListing?.current_path, t]
  );

  const loadRemoteDir = useCallback(
    async (path?: string | null, pushHistory = true) => {
      if (!activeHost || !activeTarget) return;
      const targetKey = `${activeHost.host_id}:${activeTarget.id}`;
      setRemoteLoading(true);
      setRemoteError(null);
      setRemotePermDenied(false);
      try {
        if (!activeHost.connected && onReconnectHost) {
          await onReconnectHost(activeHost.host_id);
        }
        let res: RemoteFilesListing;
        try {
          res = await remoteApi.listRemoteFiles(activeHost.host_id, activeTarget.id, path ?? null);
        } catch (firstErr) {
          const msg = String(firstErr).toLowerCase();
          const shouldReconnect =
            Boolean(onReconnectHost) &&
            (msg.includes("closed") ||
              msg.includes("disconnected") ||
              msg.includes("not connected") ||
              msg.includes("timed out"));
          if (shouldReconnect && onReconnectHost && (await onReconnectHost(activeHost.host_id))) {
            res = await remoteApi.listRemoteFiles(activeHost.host_id, activeTarget.id, path ?? null);
          } else {
            throw firstErr;
          }
        }
        let nextHistory = remoteHistory;
        if (pushHistory && remoteListing?.current_path && remoteListing.current_path !== res.current_path) {
          nextHistory = [...remoteHistory.slice(-24), remoteListing.current_path];
          setRemoteHistory(nextHistory);
        }
        setRememberedRemoteDir(targetKey, res.current_path, nextHistory);
        setRemoteListing(res);
        setRemoteSelected(new Set());
      } catch (err) {
        setRemotePermDenied(isPermissionDeniedError(err));
        setRemoteError(localizeRemoteError(err, t));
      } finally {
        setRemoteLoading(false);
      }
    },
    [activeHost, activeTarget, onReconnectHost, remoteHistory, remoteListing?.current_path, t]
  );

  useEffect(() => {
    ensureFileTransferProgressListener(listenHostEvent);
  }, []);

  useEffect(() => {
    if (jobs.length > prevJobsCountRef.current) {
      setQueueOpen(true);
    }
    prevJobsCountRef.current = jobs.length;
  }, [jobs.length]);

  useEffect(() => {
    if (mode !== "apps-only") {
      void loadLocalDir(getRememberedLocalDir(), false);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode]);

  useEffect(() => {
    if (
      mode === "apps-only" ||
      typeof document === "undefined" ||
      (allFilesAccessGranted !== false && !isAndroidControllerOnly)
    ) {
      return;
    }
    const onVisibilityChange = () => {
      if (document.visibilityState === "visible") {
        onRefreshAgentStatus?.();
        void loadLocalDir(localListingPathRef.current, false);
      }
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [mode, allFilesAccessGranted, isAndroidControllerOnly, onRefreshAgentStatus, loadLocalDir]);

  useEffect(() => {
    if (
      effectiveSubTab === "tools" &&
      isTargetLive &&
      activeTarget &&
      !activeTarget.capabilities.desktop &&
      apps.length === 0 &&
      !loadingApps
    ) {
      onLoadApps();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [effectiveSubTab, isTargetLive, activeTarget?.id]);

  useEffect(() => {
    const prevTargetKey = lastRemoteTargetKeyRef.current;
    const prevLive = prevIsTargetLiveRef.current;
    prevIsTargetLiveRef.current = isTargetLive;

    if (remoteTargetKey !== prevTargetKey) {
      lastRemoteTargetKeyRef.current = remoteTargetKey;
      const restoredHistory = getRememberedRemoteHistory(remoteTargetKey);
      const restoredPath = getRememberedRemoteDir(remoteTargetKey);
      setRemoteListing(null);
      setRemoteHistory(restoredHistory);
      setRemoteSelected(new Set());
      setRemoteError(null);
      if (isTargetLive && activeHost && activeTarget) {
        void loadRemoteDir(restoredPath, false);
      }
      return;
    }

    // Same target reconnected or initialized: preserve current directory instead of resetting to root.
    if (isTargetLive && activeHost && activeTarget && (!prevLive || !remoteListingPathRef.current)) {
      const preservedPath =
        remoteListingPathRef.current ?? getRememberedRemoteDir(remoteTargetKey);
      void loadRemoteDir(preservedPath, false);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [remoteTargetKey, activeHost?.connected, isTargetLive]);

  const toggleSelection = (
    setter: React.Dispatch<React.SetStateAction<Set<string>>>,
    entry: RemoteFileEntry,
    multi: boolean
  ) => {
    setter((prev) => {
      const next = new Set(multi ? prev : []);
      if (prev.has(entry.path) && multi) {
        next.delete(entry.path);
      } else {
        next.add(entry.path);
      }
      return next;
    });
  };

  const toggleSelectAll = (
    setter: React.Dispatch<React.SetStateAction<Set<string>>>,
    paths: string[],
    selectAll: boolean
  ) => {
    setter((prev) => {
      const next = new Set(prev);
      if (selectAll) {
        for (const p of paths) next.add(p);
      } else {
        for (const p of paths) next.delete(p);
      }
      return next;
    });
  };

  const waitForHostReconnect = useCallback(
    async (hostId: string): Promise<boolean> => {
      if (hostsRef.current.some((h) => h.host_id === hostId && h.connected)) {
        return true;
      }
      if (onReconnectHost) {
        try {
          if (await onReconnectHost(hostId)) {
            return true;
          }
        } catch {
          // Fall through to poll existing auto-reconnect loop
        }
      }
      const deadline = Date.now() + 20_000;
      while (Date.now() < deadline) {
        await new Promise((resolve) => setTimeout(resolve, 400));
        if (hostsRef.current.some((h) => h.host_id === hostId && h.connected)) {
          return true;
        }
      }
      return false;
    },
    [onReconnectHost]
  );

  const buildRunnerHooks = useCallback(
    () => ({
      createRemoteDir: (hostId: string, targetId: string, remoteDir: string) =>
        remoteApi.createRemoteDir(hostId, targetId, remoteDir),
      pushLocalFile: (
        hostId: string,
        targetId: string,
        localPath: string,
        destDir: string | null,
        transferId: string
      ) => remoteApi.pushLocalFileToRemote(hostId, targetId, localPath, destDir, transferId),
      pullRemoteFile: (
        hostId: string,
        targetId: string,
        remotePath: string,
        localDest: string,
        transferId: string
      ) => remoteApi.pullRemoteFileToLocal(hostId, targetId, remotePath, localDest, transferId),
      pullRemoteDir: (
        targetId: string,
        remotePaths: string[],
        localDest: string,
        hostId: string,
        transferId: string
      ) =>
        remoteApi.pullRemoteDragFilesToLocal(targetId, remotePaths, localDest, hostId, transferId),
      stageLocalFile: (file: File) => remoteApi.stageLocalPackageFile(file),
      waitForHostReconnect,
      onBatchFinished: ({
        side,
        hostId,
        targetId,
        destDir,
      }: {
        side: "local" | "remote";
        hostId: string;
        targetId: string;
        destDir: string | null;
      }) => {
        if (side === "local") {
          void loadLocalDir(localListingPathRef.current ?? destDir, false);
        } else if (activeHost?.host_id === hostId && activeTarget?.id === targetId) {
          void loadRemoteDir(remoteListingPathRef.current ?? destDir, false);
        }
      },
      onToast: onShowToast,
      formatUploadDoneToast: (detail: string) => t("drawer.fileSentToast", { detail }),
      formatDownloadDoneToast: (detail: string) => t("drawer.filePulledToast", { detail }),
      localizeError: (err: unknown) => localizeRemoteError(err, t),
    }),
    [activeHost?.host_id, activeTarget?.id, loadLocalDir, loadRemoteDir, onShowToast, t, waitForHostReconnect]
  );

  useEffect(() => {
    updateFileTransferRunnerHooks(buildRunnerHooks());
  }, [buildRunnerHooks]);

  const uploadLocalPathsToRemoteCurrentDir = useCallback(
    async (rawPaths: string[]) => {
      if (!activeHost || !activeTarget || !remoteListing || rawPaths.length === 0) return;
      const baseDest = remoteListing.current_path;
      if (isVirtualDrivesRoot(baseDest)) return;
      const hostIdSnapshot = activeHost.host_id;
      const targetIdSnapshot = activeTarget.id;
      try {
        const expanded = await remoteApi.expandLocalDropPaths(rawPaths);
        if (expanded.length === 0) return;
        const tasks: FileTransferTaskSpec[] = [];
        for (const item of expanded) {
          const normRel = item.relativePath.replace(/\\/g, "/");
          const slashIdx = normRel.lastIndexOf("/");
          const subDir = slashIdx > 0 ? normRel.slice(0, slashIdx) : "";
          const targetDir = subDir ? joinChildPath(baseDest, subDir) : baseDest;
          if (item.isDir) {
            tasks.push({
              kind: "create_remote_dir",
              hostId: hostIdSnapshot,
              targetId: targetIdSnapshot,
              remoteDir: joinChildPath(baseDest, normRel),
              batchDestDir: baseDest,
            });
          } else {
            tasks.push({
              kind: "upload_local",
              hostId: hostIdSnapshot,
              targetId: targetIdSnapshot,
              localPath: item.localPath,
              fileName: item.fileName,
              sizeBytes: item.sizeBytes,
              destDir: targetDir,
              batchDestDir: baseDest,
            });
          }
        }
        const { hadActiveJobs } = enqueueFileTransferTasks(tasks, buildRunnerHooks());
        setQueueOpen(true);
        if (hadActiveJobs && tasks.some((it) => it.kind !== "create_remote_dir")) {
          const fileCount = tasks.filter((it) => it.kind !== "create_remote_dir").length;
          onShowToast(t("stage.transferAddedToQueueToast", { count: fileCount }));
        }
      } catch (err) {
        onShowToast(localizeRemoteError(err, t));
      }
    },
    [activeHost, activeTarget, buildRunnerHooks, onShowToast, remoteListing, t]
  );

  const downloadRemotePathsToLocalCurrentDir = useCallback(
    async (remotePaths: string[]) => {
      if (!activeHost || !activeTarget || !localListing || remotePaths.length === 0) return;
      const localDest = localListing.current_path;
      if (isVirtualDrivesRoot(localDest)) return;
      const entryByPath = new Map((remoteListing?.entries ?? []).map((e) => [e.path, e]));
      const tasks: FileTransferTaskSpec[] = remotePaths.map((rp) => {
        const meta = entryByPath.get(rp);
        const leafName = meta?.name ?? (rp.split(/[/\\]/).pop() || "file");
        const isDir = Boolean(meta?.is_dir);
        const sizeHint = meta?.size_bytes ?? 0;
        if (isDir) {
          return {
            kind: "download_dir",
            hostId: activeHost.host_id,
            targetId: activeTarget.id,
            remotePath: rp,
            fileName: leafName,
            sizeBytes: sizeHint,
            localDest,
          };
        }
        return {
          kind: "download_file",
          hostId: activeHost.host_id,
          targetId: activeTarget.id,
          remotePath: rp,
          fileName: leafName,
          sizeBytes: sizeHint,
          localDest,
        };
      });
      const { hadActiveJobs } = enqueueFileTransferTasks(tasks, buildRunnerHooks());
      setQueueOpen(true);
      if (hadActiveJobs && tasks.length > 0) {
        onShowToast(t("stage.transferAddedToQueueToast", { count: tasks.length }));
      }
    },
    [activeHost, activeTarget, buildRunnerHooks, localListing, onShowToast, remoteListing?.entries, t]
  );

  const handleSendSelectedToRemote = async () => {
    if (!localListing) return;
    const selected = localListing.entries
      .filter((e) => localSelected.has(e.path))
      .map((e) => e.path);
    await uploadLocalPathsToRemoteCurrentDir(selected);
  };

  const handleReceiveSelectedFromRemote = async () => {
    if (!remoteListing) return;
    const selected = remoteListing.entries
      .filter((e) => remoteSelected.has(e.path))
      .map((e) => e.path);
    await downloadRemotePathsToLocalCurrentDir(selected);
  };

  const handleDropUploadBatch = async (files: File[]) => {
    if (!activeHost || !activeTarget || files.length === 0) return;
    const rawDest = remoteListing?.current_path ?? null;
    const destDir = rawDest && !isVirtualDrivesRoot(rawDest) ? rawDest : null;
    const tasks: FileTransferTaskSpec[] = files.map((file) => ({
      kind: "upload_web_file",
      hostId: activeHost.host_id,
      targetId: activeTarget.id,
      file,
      fileName: file.name,
      sizeBytes: file.size,
      destDir,
      batchDestDir: destDir,
    }));
    const { hadActiveJobs } = enqueueFileTransferTasks(tasks, buildRunnerHooks());
    setQueueOpen(true);
    if (hadActiveJobs && tasks.length > 0) {
      onShowToast(t("stage.transferAddedToQueueToast", { count: tasks.length }));
    }
  };

  const remotePaneDomRef = useRef<HTMLDivElement | null>(null);
  const [nativeExternalDragOverRemote, setNativeExternalDragOverRemote] = useState(false);

  useEffect(() => {
    if (!isTargetLive) {
      setNativeExternalDragOverRemote(false);
      return;
    }
    const onNativeTransferDrop = (ev: Event) => {
      const detail = (
        ev as CustomEvent<{
          kind?: string;
          paths?: string[];
          clientX?: number;
          clientY?: number;
        }>
      ).detail;
      if (!detail) return;
      const paneEl = remotePaneDomRef.current;
      const rect = paneEl?.getBoundingClientRect();
      const overRemotePane =
        !rect ||
        rect.width <= 0 ||
        ((detail.clientX ?? 0) >= rect.left - 24 &&
          (detail.clientX ?? 0) <= rect.right + 24 &&
          (detail.clientY ?? 0) >= rect.top - 24 &&
          (detail.clientY ?? 0) <= rect.bottom + 24);
      if (detail.kind === "enter" || detail.kind === "over") {
        setNativeExternalDragOverRemote(overRemotePane);
      } else if (detail.kind === "leave" || detail.kind === "cancel") {
        setNativeExternalDragOverRemote(false);
      } else if (detail.kind === "drop" && Array.isArray(detail.paths) && detail.paths.length > 0) {
        setNativeExternalDragOverRemote(false);
        if (overRemotePane) {
          void uploadLocalPathsToRemoteCurrentDir(detail.paths);
        }
      }
    };
    window.addEventListener("kuku:transfer-native-drop", onNativeTransferDrop);
    return () => window.removeEventListener("kuku:transfer-native-drop", onNativeTransferDrop);
  }, [isTargetLive, uploadLocalPathsToRemoteCurrentDir]);

  const selectedLocalFileCount = useMemo(
    () =>
      localListing?.entries.filter((e) => localSelected.has(e.path)).length ?? 0,
    [localListing, localSelected]
  );

  const selectedRemoteFileCount = useMemo(
    () =>
      remoteListing?.entries.filter((e) => remoteSelected.has(e.path)).length ?? 0,
    [remoteListing, remoteSelected]
  );

  const remoteNodeKind = activeTarget?.capabilities.node_kind;
  const remoteQuickPath =
    remoteNodeKind === "kuku_vm_instance"
      ? "/sdcard/Download/KukuShare"
      : remoteNodeKind === "windows_desktop"
        ? "/@drives"
        : "/";
  const remoteQuickLabel =
    remoteNodeKind === "windows_desktop"
      ? t("drawer.fmDrivesRoot")
      : remoteNodeKind === "mac_os_desktop" ||
          remoteNodeKind === "linux_desktop" ||
          remoteNodeKind === "linux_server" ||
          remoteNodeKind === "harmony_os_desktop"
        ? t("drawer.fmRootDirBtn")
        : t("drawer.fmShareDirBtn");
  const remoteDropDestFallback =
    remoteNodeKind === "kuku_vm_instance" ? "/sdcard/Download/KukuShare" : "@downloads";

  const runningCount = jobs.filter(
    (job) => job.status === "running" || job.status === "queued" || job.status === "reconnecting"
  ).length;
  const hasSelectablePickerDevices = pickerGroups.online.length > 0 || pickerGroups.offline.length > 0;
  const devicePicker = (
    <div className="ku-transfer-dest">
      <header className="flex items-center gap-2 text-sm font-semibold">
        <Monitor className="size-[18px]" />{t("desk.remoteDevice")}
      </header>
      <div className="ku-transfer-choices">
        <h3 className="text-base font-semibold">
          {hasSelectablePickerDevices
            ? t("desk.targetButton")
            : pickerGroups.connected.length
              ? t("desk.targetFiles")
              : t("desk.noReceive")}
        </h3>
        {!isTargetLive && <p className="mt-1.5 mb-5 text-[13px] text-muted-foreground">
          {activeTarget ? t("drawer.fmSelectTargetHint") : t("desk.connectToTransfer")}
        </p>}
        {pickerGroups.online.map(({ key, node, targetId, targetName }) => (
          <Button type="button" key={key} variant="outline"
            className="mb-2 h-auto w-full justify-start gap-3 p-3 text-left"
            onClick={() => {
              setOfflineNoticeNode(null);
              onConnectCloudHostForTransfer(node, targetId);
            }}>
            <span className="size-2 shrink-0 rounded-full bg-emerald-600" aria-hidden="true" />
            <span className="min-w-0 flex-1">
              <span className="block truncate">{node.display_name}</span>
              <span className="block truncate text-xs font-normal text-muted-foreground">{targetName || node.os_platform}</span>
            </span>
            <ChevronRight className="shrink-0 text-muted-foreground" />
          </Button>
        ))}
        {pickerGroups.offline.map(({ key, node, subtitle }) => (
          <Button type="button" key={key} variant="outline"
            className="mb-2 h-auto w-full justify-start gap-3 p-3 text-left text-muted-foreground"
            onClick={() => handleSelectOfflineNode(node)}>
            <span className="size-2 shrink-0 rounded-full bg-muted-foreground/50" aria-hidden="true" />
            <span className="min-w-0 flex-1">
              <span className="block truncate text-foreground">{node.display_name}</span>
              <span className="block truncate text-xs font-normal text-muted-foreground">{subtitle}</span>
            </span>
            <span className="shrink-0 text-xs font-normal text-muted-foreground">{t("desk.offline")}</span>
          </Button>
        ))}
        {pickerGroups.connected.length === 0 && <Button type="button"
          variant={hasSelectablePickerDevices ? "link" : "default"} onClick={onGoDevices}>
          {t("desk.goToDevices")}
        </Button>}
      </div>
    </div>
  );

  // On a phone, put destination selection before local browsing until a peer
  // is connected. Key both panes so their state follows them when they move.
  const renderFilePanes = () => {
    const localAndroidBanner =
      allFilesAccessGranted === false ? (
        <div
          role="status"
          data-android-all-files-banner
          className="mx-2 mt-2 flex flex-wrap items-center gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs"
        >
          <AlertCircle
            className="size-4 shrink-0 text-amber-600 dark:text-amber-400"
            aria-hidden="true"
          />
          <div className="min-w-0 flex-1 leading-relaxed">
            <div className="font-semibold text-foreground">
              {t("drawer.fmAndroidAllFilesBannerTitle")}
            </div>
            <div className="text-muted-foreground">
              {t("drawer.fmAndroidAllFilesBannerDesc")}
            </div>
          </div>
          {onOpenAllFilesPermission && (
            <Button
              type="button"
              size="sm"
              className="shrink-0"
              onClick={onOpenAllFilesPermission}
            >
              {t("drawer.fmAndroidAllFilesBannerBtn")}
            </Button>
          )}
        </div>
      ) : isAndroidControllerOnly ? (
        <div
          role="status"
          data-android-controller-scoped-banner
          className="mx-2 mt-2 flex flex-wrap items-center gap-2 rounded-lg border border-sky-500/35 bg-sky-500/10 px-3 py-2 text-xs"
        >
          <AlertCircle
            className="size-4 shrink-0 text-sky-600 dark:text-sky-400"
            aria-hidden="true"
          />
          <div className="min-w-0 flex-1 leading-relaxed">
            <div className="font-semibold text-foreground">
              {t("drawer.fmAndroidControllerScopedTitle")}
            </div>
            <div className="text-muted-foreground">
              {t("drawer.fmAndroidControllerScopedDesc")}
            </div>
          </div>
          <Button
            type="button"
            size="sm"
            variant="outline"
            className="shrink-0"
            disabled={!isTargetLive}
            onClick={() => genericFileInputRef.current?.click()}
          >
            {t("drawer.fmAndroidControllerScopedBtn")}
          </Button>
        </div>
      ) : undefined;

    const isRemoteAndroidHost = Boolean(
      activeHost?.host_platform?.toLowerCase().includes("android") ||
        activeTarget?.capabilities.node_kind === "android_device"
    );
    const remoteAndroidDirsOnlyHint =
      isTargetLive &&
      isRemoteAndroidHost &&
      !remoteLoading &&
      !remoteError &&
      remoteListing &&
      remoteListing.entries.length > 0 &&
      remoteListing.entries.every((e) => e.is_dir) ? (
        <div
          role="status"
          data-remote-android-dirs-only-hint
          className="mx-2 mt-2 flex items-start gap-2 rounded-lg border border-amber-500/25 bg-amber-500/5 px-3 py-1.5 text-[11.5px] leading-relaxed text-muted-foreground"
        >
          <AlertCircle
            className="mt-0.5 size-3.5 shrink-0 text-amber-600 dark:text-amber-400"
            aria-hidden="true"
          />
          <span className="min-w-0 flex-1">{t("drawer.fmRemoteAndroidDirsOnlyHint")}</span>
        </div>
      ) : undefined;

    const local = (
      <FileBrowserPane
        key="local"
        t={t}
        side="local"
        title={t("drawer.fmLocalTitle")}
        subtitle={localListing?.current_path}
        listing={localListing}
        loading={localLoading}
        error={localError}
        errorPermissionDenied={localPermDenied}
        banner={localAndroidBanner}
        singleTapOpenFolders={singleTapOpenFolders}
        canBack={localHistory.length > 0}
        selectedPaths={localSelected}
        transferDisabled={
          !isTargetLive ||
          !remoteListing ||
          isVirtualDrivesRoot(remoteListing.current_path) ||
          selectedLocalFileCount === 0
        }
        transferLabel={t("drawer.fmSendToRemoteBtn")}
        quickLabel={t("drawer.fmDownloadsBtn")}
        onBack={() => {
          const prev = localHistory[localHistory.length - 1];
          if (!prev) return;
          const nextHistory = localHistory.slice(0, -1);
          setLocalHistory(nextHistory);
          setRememberedLocalDir(prev, nextHistory);
          void loadLocalDir(prev, false);
        }}
        onUp={() => {
          if (localListing?.parent_path) void loadLocalDir(localListing.parent_path, true);
        }}
        onHome={() => void loadLocalDir("@home", true)}
        onQuickDir={() => void loadLocalDir("@downloads", true)}
        onRefresh={() => void loadLocalDir(localListing?.current_path ?? null, false)}
        onNavigate={(p) => void loadLocalDir(p, true)}
        onToggleSelect={(entry, multi) => toggleSelection(setLocalSelected, entry, multi)}
        onToggleSelectAll={(paths, selectAll) => toggleSelectAll(setLocalSelected, paths, selectAll)}
        onCreateDir={async (name) => {
          if (!localListing) return;
          try {
            await remoteApi.createLocalDir(joinChildPath(localListing.current_path, name));
            await loadLocalDir(localListing.current_path, false);
          } catch (err) {
            onShowToast(localizeRemoteError(err, t));
          }
        }}
        onDeleteSelected={async () => {
          if (!localListing) return;
          for (const p of Array.from(localSelected)) {
            try {
              await remoteApi.deleteLocalFile(p);
            } catch (err) {
              onShowToast(localizeRemoteError(err, t));
            }
          }
          await loadLocalDir(localListing.current_path, false);
        }}
        onTransferSelected={() => void handleSendSelectedToRemote()}
        onQuickUploadClick={
          isTargetLive ? () => quickUploadInputRef.current?.click() : undefined
        }
        onDropPeerPaths={
          isTargetLive
            ? (remotePaths) => void downloadRemotePathsToLocalCurrentDir(remotePaths)
            : undefined
        }
      />
    );
    const remote = (
      <FileBrowserPane
        key="remote"
        t={t}
        side="remote"
        paneDomRef={remotePaneDomRef}
        nativeExternalDragOver={nativeExternalDragOverRemote}
        title={
          activeTarget
            ? `${t("drawer.fmRemoteTitle")} · ${activeTarget.name}`
            : t("drawer.fmRemoteTitle")
        }
        subtitle={activeHost ? activeHost.host_name : undefined}
        listing={remoteListing}
        loading={remoteLoading}
        error={remoteError}
        errorPermissionDenied={remotePermDenied}
        banner={remoteAndroidDirsOnlyHint}
        singleTapOpenFolders={singleTapOpenFolders}
        disabled={!isTargetLive}
        disabledHint={t("drawer.fmSelectTargetHint")}
        devicePicker={devicePicker}
        canBack={remoteHistory.length > 0}
        selectedPaths={remoteSelected}
        transferDisabled={
          !isTargetLive ||
          !localListing ||
          isVirtualDrivesRoot(localListing.current_path) ||
          selectedRemoteFileCount === 0
        }
        transferLabel={t("drawer.fmReceiveFromRemoteBtn")}
        quickLabel={remoteQuickLabel}
        dropDestFallback={remoteDropDestFallback}
        onBack={() => {
          const prev = remoteHistory[remoteHistory.length - 1];
          if (!prev) return;
          const nextHistory = remoteHistory.slice(0, -1);
          setRemoteHistory(nextHistory);
          if (remoteTargetKey) {
            setRememberedRemoteDir(remoteTargetKey, prev, nextHistory);
          }
          void loadRemoteDir(prev, false);
        }}
        onUp={() => {
          if (remoteListing?.parent_path) void loadRemoteDir(remoteListing.parent_path, true);
        }}
        onHome={() => void loadRemoteDir(null, true)}
        onQuickDir={() => void loadRemoteDir(remoteQuickPath, true)}
        onRefresh={() => void loadRemoteDir(remoteListing?.current_path ?? null, false)}
        onNavigate={(p) => void loadRemoteDir(p, true)}
        onToggleSelect={(entry, multi) => toggleSelection(setRemoteSelected, entry, multi)}
        onToggleSelectAll={(paths, selectAll) => toggleSelectAll(setRemoteSelected, paths, selectAll)}
        onCreateDir={async (name) => {
          if (!activeHost || !activeTarget || !remoteListing) return;
          try {
            await remoteApi.createRemoteDir(
              activeHost.host_id,
              activeTarget.id,
              joinChildPath(remoteListing.current_path, name)
            );
            await loadRemoteDir(remoteListing.current_path, false);
          } catch (err) {
            onShowToast(localizeRemoteError(err, t));
          }
        }}
        onDeleteSelected={async () => {
          if (!activeHost || !activeTarget || !remoteListing) return;
          for (const p of Array.from(remoteSelected)) {
            try {
              await remoteApi.deleteRemoteFile(activeHost.host_id, activeTarget.id, p);
            } catch (err) {
              onShowToast(localizeRemoteError(err, t));
            }
          }
          await loadRemoteDir(remoteListing.current_path, false);
        }}
        onTransferSelected={() => void handleReceiveSelectedFromRemote()}
        onDropUploadFiles={
          isTargetLive ? (files) => void handleDropUploadBatch(files) : undefined
        }
        onDropPeerPaths={
          isTargetLive
            ? (localPaths) => void uploadLocalPathsToRemoteCurrentDir(localPaths)
            : undefined
        }
      />
    );
    return mode === "files-only" && !isTargetLive ? [remote, local] : [local, remote];
  };

  return (
    <div className="kr-transfer-scroll kr-scroll ku-transfer">
      {/* Hidden pickers (keep 1x1 in-viewport rect for iPad WKFileUploadPanel popover anchor) */}
      <input
        ref={quickUploadInputRef}
        type="file"
        multiple
        tabIndex={-1}
        aria-hidden="true"
        style={{
          position: "fixed",
          left: "50%",
          top: "50%",
          width: 1,
          height: 1,
          opacity: 0,
          pointerEvents: "none",
        }}
        onChange={(e) => {
          const files = Array.from(e.target.files ?? []);
          e.target.value = "";
          if (files.length > 0) void handleDropUploadBatch(files);
        }}
      />
      <input
        ref={genericFileInputRef}
        type="file"
        multiple
        tabIndex={-1}
        aria-hidden="true"
        style={{
          position: "fixed",
          left: "50%",
          top: "50%",
          width: 1,
          height: 1,
          opacity: 0,
          pointerEvents: "none",
        }}
        onChange={(e) => {
          const files = Array.from(e.target.files ?? []);
          e.target.value = "";
          if (files.length > 0) void handleDropUploadBatch(files);
        }}
      />

      <Tabs value={effectiveSubTab} onValueChange={value => {
        if (value === "files" || value === "tools") setSubTab(value);
      }} className="min-w-0 gap-4">
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-2.5 empty:hidden">
          {mode === "all" && <TabsList className="mr-auto" aria-label={t("proHome.toolbarTransfer")}>
            <TabsTrigger value="files">{t("desk.transferFiles")}</TabsTrigger>
            <TabsTrigger value="tools">{t("desk.transferTools")}</TabsTrigger>
          </TabsList>}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                type="button"
                variant={activeHost && activeTarget ? "outline" : "default"}
                data-unified-device-picker
                aria-label={t("drawer.targetDeviceLabel")}
                className={
                  mode === "all"
                    ? "h-10 max-w-full min-w-0 flex-nowrap items-center justify-between gap-2 px-3 sm:max-w-[34rem]"
                    : "h-10 w-full min-w-0 flex-nowrap items-center justify-between gap-2 px-3"
                }
              >
                {activeHost && activeTarget ? (
                  <>
                    <span className={"size-2 shrink-0 rounded-full " + activeTransportDotClass} aria-hidden="true" />
                    <span className="min-w-0 flex-1 truncate text-left text-[13px] font-medium">
                      {formatTransferTargetDisplayName(activeHost.host_name, activeTarget.name)}
                    </span>
                    {activeHostTransportSummary && (
                      <span className="max-w-[44%] shrink-0 truncate whitespace-nowrap text-xs font-normal text-muted-foreground tabular-nums">
                        {activeHostTransportSummary.label}
                      </span>
                    )}
                    <ChevronDown className="size-4 shrink-0 opacity-70" aria-hidden="true" />
                  </>
                ) : (
                  <>
                    <Monitor className="size-4 shrink-0" aria-hidden="true" />
                    <span className="min-w-0 flex-1 truncate text-left">{t("desk.targetButton")}</span>
                    <ChevronDown className="size-4 shrink-0 opacity-70" aria-hidden="true" />
                  </>
                )}
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent
              align={mode === "all" ? "end" : "start"}
              className="ku-mobile-popover max-h-[60dvh] w-[min(22rem,calc(100dvw-24px))] overflow-y-auto"
            >
              {pickerGroups.connected.length > 0 && (
                <>
                  <DropdownMenuLabel>{t("desk.deviceGroupConnected")}</DropdownMenuLabel>
                  {pickerGroups.connected.map(({ key, host, target, isSelected }) => {
                    const chip = resolveHostTransportSummary(t, host, { compact: true });
                    return (
                      <DropdownMenuItem
                        key={key}
                        className="min-h-10 gap-2"
                        onSelect={() => {
                          setOfflineNoticeNode(null);
                          onSelectTransferTarget(host.host_id, target.id);
                        }}
                      >
                        <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground">
                          {chip.shortLabel}
                        </span>
                        <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
                          {formatTransferTargetDisplayName(host.host_name, target.name)}
                        </span>
                        {isSelected && <Check className="size-4 shrink-0 text-primary" aria-hidden="true" />}
                      </DropdownMenuItem>
                    );
                  })}
                </>
              )}
              {pickerGroups.online.length > 0 && (
                <>
                  {pickerGroups.connected.length > 0 && <DropdownMenuSeparator />}
                  <DropdownMenuLabel>{t("desk.deviceGroupOnline")}</DropdownMenuLabel>
                  {pickerGroups.online.map(({ key, node, targetId, targetName }) => (
                    <DropdownMenuItem
                      key={key}
                      className="min-h-10 gap-2"
                      onSelect={() => {
                        setOfflineNoticeNode(null);
                        onConnectCloudHostForTransfer(node, targetId);
                      }}
                    >
                      <span className="size-2 shrink-0 rounded-full bg-emerald-600" aria-hidden="true" />
                      <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
                        {formatTransferTargetDisplayName(node.display_name, targetName)}
                      </span>
                      <span className="shrink-0 text-xs font-medium text-primary">{t("desk.connectNow")}</span>
                    </DropdownMenuItem>
                  ))}
                </>
              )}
              {pickerGroups.offline.length > 0 && (
                <>
                  {(pickerGroups.connected.length > 0 || pickerGroups.online.length > 0) && (
                    <DropdownMenuSeparator />
                  )}
                  <DropdownMenuLabel>{t("desk.deviceGroupOffline")}</DropdownMenuLabel>
                  {pickerGroups.offline.map(({ key, node, subtitle }) => (
                    <DropdownMenuItem
                      key={key}
                      className="min-h-10 gap-2 text-muted-foreground"
                      onSelect={() => handleSelectOfflineNode(node)}
                    >
                      <span className="size-2 shrink-0 rounded-full bg-muted-foreground/50" aria-hidden="true" />
                      <span className="min-w-0 flex-1 [overflow-wrap:anywhere] text-foreground">
                        {formatTransferTargetDisplayName(node.display_name, subtitle)}
                      </span>
                      <span className="shrink-0 text-xs text-muted-foreground">{t("desk.offline")}</span>
                    </DropdownMenuItem>
                  ))}
                </>
              )}
              {pickerGroups.totalCount === 0 && (
                <div className="px-2 py-2 text-xs text-muted-foreground">{t("desk.noReceive")}</div>
              )}
              <DropdownMenuSeparator />
              <DropdownMenuItem className="min-h-10" onSelect={onGoDevices}>
                <Monitor />{t("desk.goToDevices")}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
        {offlineNoticeNode && (
          <div
            role="status"
            data-offline-device-banner
            className="flex flex-col gap-2.5 rounded-xl border border-amber-500/35 bg-amber-500/10 px-3.5 py-3 text-sm sm:flex-row sm:items-center sm:justify-between"
          >
            <div className="flex min-w-0 flex-1 items-start gap-2.5">
              <AlertCircle className="mt-0.5 size-4 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />
              <div className="min-w-0 flex-1">
                <div className="font-medium text-foreground [overflow-wrap:anywhere]">
                  {t("desk.offlineDeviceBannerTitle", { name: offlineNoticeNode.display_name })}
                </div>
                <p className="mt-0.5 text-xs text-muted-foreground [overflow-wrap:anywhere]">
                  {t("desk.offlineDeviceBannerDesc")}
                </p>
              </div>
              <Button
                type="button"
                size="icon-sm"
                variant="ghost"
                className="-mt-1 -mr-1 shrink-0 sm:hidden"
                aria-label={t("common.close")}
                onClick={() => setOfflineNoticeNode(null)}
              >
                <X className="size-4" />
              </Button>
            </div>
            <div className="flex flex-wrap items-center gap-2 pl-6 sm:shrink-0 sm:pl-0">
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => onConnectCloudHostForTransfer(offlineNoticeNode, offlineNoticeNode.targets[0]?.id)}
              >
                {t("desk.retryConnectBtn")}
              </Button>
              <Button type="button" size="sm" variant="ghost" onClick={onGoDevices}>
                {t("desk.goToDevices")}
              </Button>
              <Button
                type="button"
                size="icon-sm"
                variant="ghost"
                className="hidden shrink-0 sm:inline-flex"
                aria-label={t("common.close")}
                onClick={() => setOfflineNoticeNode(null)}
              >
                <X className="size-4" />
              </Button>
            </div>
          </div>
        )}
        <TabsContent key={effectiveSubTab} value={effectiveSubTab} className="min-w-0">
      {/* Dual-Pane Bidirectional File Browser + Queue */}
      {effectiveSubTab === "files" && (
        <div className="kr-fm-shell">
          {renderFilePanes()}

          <Collapsible className="ku-queue" open={queueOpen} onOpenChange={setQueueOpen}>
            <CollapsibleTrigger asChild>
              <Button type="button" variant="ghost" className="group h-11 w-full justify-start gap-2.5 px-3.5">
                <ArrowUpDown />{t("drawer.fmQueueTitle")}
                <span className="text-muted-foreground tabular-nums" aria-live="polite">
                  {runningCount ? t("desk.jobsActive", { count: runningCount }) : jobs.length}
                </span>
                <ChevronDown className="ml-auto group-data-[state=open]:rotate-180" />
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent className="max-h-56 overflow-y-auto border-t p-3">
              {jobs.length > 0 && (
                <Button type="button" variant="outline" size="sm" className="mb-2"
                  onClick={() => clearFinishedFileTransferJobs()}>
                  {t("drawer.fmQueueClearBtn")}
                </Button>
              )}
              {jobs.length === 0 ? (
                <p className="p-2 text-center text-sm text-muted-foreground">{t("drawer.fmQueueEmpty")}</p>
              ) : (
                <div className="flex flex-col gap-2">
                  {jobs.map((job) => {
                    const effectiveTotal = Math.max(job.sizeBytes || 0, job.totalBytes ?? 0);
                    const doneBytes = Math.max(0, job.transferredBytes ?? 0);
                    const pct =
                      job.status === "done"
                        ? 100
                        : typeof job.percent === "number"
                          ? job.percent
                          : effectiveTotal > 0
                            ? Math.min(100, Math.round((doneBytes / effectiveTotal) * 100))
                            : 0;
                    const isActiveJob =
                      job.status === "running" ||
                      job.status === "reconnecting" ||
                      job.status === "queued";
                    const isIndeterminate =
                      job.status === "reconnecting" ||
                      (job.status === "running" &&
                        (job.phase === "preparing" || (doneBytes === 0 && effectiveTotal > 0)));
                    const statusLabel =
                      job.status === "done"
                        ? job.dedupHit
                          ? `${t("drawer.fmStatusDone")} · ${t("drawer.fmDedupBadge")}`
                          : t("drawer.fmStatusDone")
                        : job.status === "error"
                          ? t("drawer.fmStatusError")
                          : job.status === "queued"
                            ? t("drawer.fmStatusQueued")
                            : job.status === "reconnecting"
                              ? t("drawer.fmStatusReconnecting")
                              : job.phase === "preparing" && doneBytes === 0
                                ? t("drawer.fmStatusPreparing")
                                : effectiveTotal > 0
                                  ? `${t("drawer.fmStatusRunning").replace(/\.+$/, "")} ${pct}%`
                                  : t("drawer.fmStatusRunning");
                    return (
                      <div
                        key={job.id}
                        style={{
                          padding: 9,
                          borderRadius: 9,
                          border: "1px solid var(--border-subtle)",
                          background: "var(--bg-subbox)",
                          display: "flex",
                          flexDirection: "column",
                          gap: 5,
                          fontSize: 12,
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                          <span style={{ fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                            {job.direction === "upload" ? "→" : "←"} {job.fileName}
                          </span>
                          <span
                            style={{
                              fontSize: 10.5,
                              fontWeight: 600,
                              fontVariantNumeric: "tabular-nums",
                              color:
                                job.status === "done"
                                  ? "var(--online-text)"
                                  : job.status === "error"
                                    ? "var(--danger-text)"
                                    : "var(--accent-text)",
                              flexShrink: 0,
                            }}
                          >
                            {statusLabel}
                          </span>
                        </div>
                        {(job.status === "running" || job.status === "reconnecting") && (
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                            <div
                              className={
                                isIndeterminate
                                  ? "h-full w-2/5 animate-pulse rounded-full bg-primary transition-all duration-150"
                                  : "h-full rounded-full bg-primary transition-all duration-150"
                              }
                              style={isIndeterminate ? undefined : { width: `${pct}%` }}
                            />
                          </div>
                        )}
                        <div
                          style={{
                            fontSize: 11,
                            color: "var(--text-muted)",
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                            fontVariantNumeric: "tabular-nums",
                          }}
                          title={job.detail ?? job.toPath}
                        >
                          {isActiveJob && effectiveTotal > 0
                            ? `${formatBytes(doneBytes)} / ${formatBytes(effectiveTotal)}`
                            : formatBytes(effectiveTotal)}
                          {formatSpeed(job.speedBps) ? ` · ${formatSpeed(job.speedBps)}` : ""} ·{" "}
                          {job.detail ?? job.toPath}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </CollapsibleContent>
          </Collapsible>
        </div>
      )}

      {/* Secondary Tools Tab: Remote Apps first (for instant mobile Apps tab), APK Installer, Keymap Presets */}
      {effectiveSubTab === "tools" && (
        <div className="ku-transfer-apps">
          {/* Remote Applications & Shortcuts (Primary card in mobile 应用 tab) */}
          <Card className="ku-app-list gap-4 p-5">
            <div className="flex items-center justify-between gap-2">
              <h3 className="font-semibold">{t("drawer.tabApps")}</h3>
              <Button variant="outline" size="sm" disabled={!activeHost || !activeTarget || loadingApps} onClick={onLoadApps}>
                <RefreshCw className={loadingApps ? "animate-spin" : ""} />
                {loadingApps ? t("drawer.loadingApps") : t("drawer.loadAppsBtn")}
              </Button>
            </div>
            {apps.length === 0 && !loadingApps && (
              <p className="text-[13px] text-muted-foreground">
                {activeTarget?.capabilities.desktop ? t("mobile.appsDesktopTargetHint") : t("desk.appsHint")}
              </p>
            )}
            {apps.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                {apps.map((app) => (
                  <div
                    key={app.package_name}
                    style={{
                      padding: 10,
                      borderRadius: 10,
                      border: "1px solid var(--border-subtle)",
                      background: "var(--bg-subbox)",
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                      {app.icon_data_url ? (
                        <img src={app.icon_data_url} alt={app.label} style={{ width: 32, height: 32, borderRadius: 8 }} />
                      ) : (
                        <div style={{ width: 32, height: 32, borderRadius: 8, background: "var(--bg-elevated)" }} />
                      )}
                      <div style={{ minWidth: 0, flex: 1 }}>
                        <div style={{ fontSize: 13, fontWeight: 600 }}>{app.label}</div>
                      </div>
                    </div>
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      <Button size="sm" onClick={() => onLaunchApp(app)}>
                        {t("drawer.launchAppBtn")}
                      </Button>
                      <Button size="sm" variant="outline" className="kr-hide-mobile" onClick={() => onPinShortcut(app)}>
                        {t("drawer.pinDesktopBtn")}
                      </Button>
                      <Button size="sm" variant="outline" onClick={() => onDownloadWebClip(app)}>
                        {t("drawer.downloadWebClip")}
                      </Button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </Card>

          {/* APK / APKS Installer */}
          <Card
            className="ku-app-install p-5"
            style={{
              display: "flex",
              flexDirection: "column",
              gap: 10,
              border: apkDragOver ? "1.5px dashed var(--accent)" : undefined,
              background: apkDragOver ? "var(--accent-soft)" : undefined,
              transition: "border-color 0.14s ease, background 0.14s ease",
            }}
            onDragOver={(e) => {
              if (Array.from(e.dataTransfer?.types ?? []).includes("Files")) {
                e.preventDefault();
                e.dataTransfer.dropEffect = "copy";
                if (!apkDragOver) setApkDragOver(true);
              }
            }}
            onDragLeave={() => setApkDragOver(false)}
            onDrop={(e) => {
              e.preventDefault();
              setApkDragOver(false);
              const f = e.dataTransfer?.files?.[0];
              if (f) onPickApkFile(f);
            }}
          >
            <h3 className="font-semibold">{t("drawer.tabApk")}</h3>
            <Button type="button" variant="outline" className="my-1 flex h-auto w-full flex-col gap-2 border-dashed bg-muted/30 px-4 py-7 text-center whitespace-normal shadow-none"
              onClick={() => apkFileInputRef.current?.click()}>
              <Upload className="mb-1 size-6 text-muted-foreground" />
              {apkDragOver ? t("drawer.apkDropActiveHint") : t("desk.appsDrop")}
              <span className="text-[13px] font-normal text-muted-foreground">{t("desk.appsExplain")}</span>
              <span className="mt-2 rounded-md border bg-background px-3 py-1.5 text-[13px]">{t("drawer.chooseApkBtn")}</span>
            </Button>
            <input
              ref={apkFileInputRef}
              type="file"
              accept=".apk,.apks"
              tabIndex={-1}
              aria-hidden="true"
              style={{
                position: "fixed",
                left: "50%",
                top: "50%",
                width: 1,
                height: 1,
                opacity: 0,
                pointerEvents: "none",
              }}
              onChange={(e) => {
                const f = e.target.files?.[0];
                e.target.value = "";
                if (f) onPickApkFile(f);
              }}
            />
            <div style={{ display: "flex", gap: 6 }}>
              <Input
                aria-label={t("drawer.apkPathPlaceholder")}
                style={{ flex: 1, minWidth: 0 }}
                value={apkPathInput}
                onChange={(e) => setApkPathInput(e.target.value)}
                placeholder={t("drawer.apkPathPlaceholder")}
              />
            </div>
            <div className="mt-1 flex items-center justify-end gap-2">
              <Button variant="outline" onClick={onInspectApk}>
                {t("drawer.inspectApkBtn")}
              </Button>
              <Button
                disabled={!activeHost || !activeTarget || !apkPathInput.trim() || installingApk}
                onClick={onInstallApk}
              >
                {installingApk ? t("drawer.installingApk") : t("drawer.installApkBtn")}
              </Button>
            </div>
            {apkPreview && (
              <div
                style={{
                  padding: 10,
                  borderRadius: 9,
                  background: "var(--bg-subbox)",
                  border: "1px solid var(--border-subtle)",
                  fontSize: 12,
                  display: "flex",
                  flexDirection: "column",
                  gap: 4,
                }}
              >
                <div style={{ fontWeight: 600 }}>
                  {t("drawer.pkgSummary", {
                    label: apkPreview.app_label,
                    pkg: apkPreview.package_name,
                    ver: apkPreview.version_name,
                    sizeMb: (apkPreview.size_bytes / (1024 * 1024)).toFixed(1),
                    splits: apkPreview.split_count,
                  })}
                </div>
                <div style={{ color: apkPreview.arm64_compatible ? "var(--online-text)" : "var(--danger-text)" }}>
                  {apkPreview.arm64_compatible
                    ? t("drawer.abiCompatible")
                    : t("drawer.abiIncompatible", { abis: apkPreview.native_abis.join(", ") })}
                </div>
              </div>
            )}
          </Card>

          {/* Keymap Presets */}
          <Card className="p-5" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
              <span style={{ fontSize: 14, fontWeight: 700 }}>{t("drawer.presetsTitle")}</span>
              {activeKeymap && (
                <Button size="sm" variant="outline" onClick={onDisableKeymap}>
                  {t("drawer.disableKeymapBtn")}
                </Button>
              )}
            </div>
            {!presets.length && <p className="text-sm text-muted-foreground">{t("desk.emptyKeymap")}</p>}
            {presets.map((p) => {
              const isOn = activeKeymap?.package_name === `com.kukuvm.preset.${p.id}`;
              return (
                <div
                  key={p.id}
                  style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}
                >
                  <span style={{ fontSize: 12.5, color: "var(--text-secondary)" }}>
                    {t("drawer.presetRow", { name: p.name, count: p.binding_count })}
                  </span>
                  <Button size="sm" variant={isOn ? "secondary" : "outline"} aria-pressed={isOn} onClick={() => onTogglePreset(p)}>
                    {isOn ? t("drawer.activeKeymapBtn") : t("drawer.activateKeymapBtn")}
                  </Button>
                </div>
              );
            })}
          </Card>
        </div>
      )}
        </TabsContent>
      </Tabs>
    </div>
  );
}
