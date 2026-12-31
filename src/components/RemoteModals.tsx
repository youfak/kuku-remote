import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { KeyRound, MonitorCog, Route, ShieldAlert, X } from "lucide-react";
import { Checkbox } from "@/components/ui/checkbox";
import { DecisionDialog } from "./DecisionDialog";
import { Label } from "@/components/ui/label";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { isWebControllerRuntime, remoteApi } from "../api/remote";
import { normalizeLocaleCode } from "../i18n/localeUtils";
import { CLOUD_COMPILED_IN } from "../config/cloudFeature";
import { SelfHostedRelayQuickDeployCard } from "./SelfHostedRelayDeployModal";
import { KrSelect } from "./KrSelect";
import { PrivateRelayPrioritySelect } from "./PrivateRelayPrioritySelect";
import { relayPoolShortTag, sortRelayNodesByPool } from "../utils/relayPoolTier";
import { localizeSelfHostedFallbackDetail } from "../utils/errorLocalizer";
import {
  decodeRelayQuickCodeSync,
  isEncryptedRelayBundleCode,
} from "../utils/relayNodeCode";
import {
  isPrivateRelayPool,
  type AccountSessionView,
  type ConnectedHostView,
  type DeviceEnrollTokenView,
  type DiscoveredPeer,
  type HostTotpMode,
  type MeshNodeSummary,
  type OfficialRelayNodeCert,
  type PrivateCloudStatusView,
  type RelayLinkMode,
  type RemoteTargetSummary,
  type SelfHostedRelayNode,
} from "../types/remote";

export type AddDeviceTab = "peer_id" | "linux" | "lan" | "account";

function shellQuoteDouble(raw: string): string {
  return `"${raw.replace(/(["\\$`])/g, "\\$1")}"`;
}

/**
 * Prevents accidental modal dismissal when a pointer press starts inside the dialog
 * or layout shifts mid-click: only closes when BOTH pointerDown and click land on the backdrop.
 */
export function useBackdropClose(onClose: () => void) {
  const pressedOnBackdropRef = useRef(false);
  return {
    onPointerDown: (e: ReactPointerEvent<HTMLElement>) => {
      pressedOnBackdropRef.current = e.target === e.currentTarget;
    },
    onPointerCancel: () => {
      pressedOnBackdropRef.current = false;
    },
    onClick: (e: ReactMouseEvent<HTMLElement>) => {
      const shouldClose =
        pressedOnBackdropRef.current && e.target === e.currentTarget;
      pressedOnBackdropRef.current = false;
      if (shouldClose) {
        onClose();
      }
    },
  };
}

const KCREMOTE_HOST_ID_RE = /^kcremote-[a-z0-9_-]+$/i;
const PEER_CODE_DIGITS_RE = /^\d{6,12}$/;

/**
 * Normalize a direct-entry Peer ID (6-12 digits, whitespace stripped) or `kcremote-*` Host ID.
 * Returns `null` for IP/host/port inputs containing `.` or `:` or non-host-ID hostnames.
 */
export function normalizePeerOrHostIdInput(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.includes(".") || trimmed.includes(":")) return null;
  if (KCREMOTE_HOST_ID_RE.test(trimmed)) return trimmed;
  const compact = trimmed.replace(/\s+/g, "");
  if (PEER_CODE_DIGITS_RE.test(compact)) return compact;
  return null;
}

/** Whether `raw` is a 6-12 digit Peer ID or `kcremote-*` Host ID that should use peer resolution. */
export function isPeerOrHostIdInput(raw: string): boolean {
  return normalizePeerOrHostIdInput(raw) !== null;
}

interface AddDeviceModalProps {
  open: boolean;
  initialTab?: AddDeviceTab;
  onClose: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
  language?: string;
  isMobile: boolean;
  account: AccountSessionView | null;
  cloudNodes?: MeshNodeSummary[];
  onPollCloudNodes?: () => Promise<MeshNodeSummary[]>;
  onConnectEnrolledNode?: (node: MeshNodeSummary, openTerminal: boolean) => void;
  onShowToast?: (msg: string) => void;
  privateCloud: PrivateCloudStatusView | null;
  privateNodeInput?: string;
  setPrivateNodeInput?: (v: string) => void;
  privateKeyInput?: string;
  setPrivateKeyInput?: (v: string) => void;
  privateBusy?: boolean;
  onSavePrivateCloud?: () => void;
  onOpenRelaySettings?: () => void;
  onCopyPeerId: (code: string) => void;
  onSyncAccountDevices: () => void;
  peerIdInput: string;
  setPeerIdInput: (v: string) => void;
  manualAddr: string;
  setManualAddr: (v: string) => void;
  pinInput: string;
  setPinInput: (v: string) => void;
  connecting: boolean;
  scanning: boolean;
  officialNodes: OfficialRelayNodeCert[];
  selectedOfficialNodeId: string;
  setSelectedOfficialNodeId: (v: string) => void;
  selfHostedNodes: SelfHostedRelayNode[];
  selectedSelfHostedId: string;
  setSelectedSelfHostedId: (v: string) => void;
  shNameInput: string;
  setShNameInput: (v: string) => void;
  shUrlInput: string;
  setShUrlInput: (v: string) => void;
  shPubkeyInput: string;
  setShPubkeyInput: (v: string) => void;
  shKeyInput: string;
  setShKeyInput: (v: string) => void;
  shRoomInput: string;
  setShRoomInput: (v: string) => void;
  shLinkModeInput?: RelayLinkMode;
  setShLinkModeInput?: (v: RelayLinkMode) => void;
  onOpenQrScanner: () => void;
  onOpenAuthModal: (mode: "qr" | "login" | "register") => void;
  cloudEnabled?: boolean;
  onScanLan?: () => void;
  discoveredPeers?: DiscoveredPeer[];
  onConnectAddr?: (addr: string, pin?: string | null, label?: string) => void;
  onConnectManual: () => void;
  onConnectPeerId: () => void;
  onAddSelfHosted: () => void;
  onConnectSelfHostedRoom: () => void;
}

export function AddDeviceModal(props: AddDeviceModalProps) {
  const {
    open,
    initialTab = "peer_id",
    onClose,
    t,
    language = "en",
    isMobile,
    account,
    cloudNodes = [],
    onPollCloudNodes,
    onConnectEnrolledNode,
    onShowToast,
    privateCloud,
    privateBusy = false,
    onOpenRelaySettings,
    onCopyPeerId,
    onSyncAccountDevices,
    peerIdInput,
    setPeerIdInput,
    manualAddr,
    setManualAddr,
    pinInput,
    setPinInput,
    connecting,
    scanning,
    officialNodes,
    selectedOfficialNodeId,
    setSelectedOfficialNodeId,
    selfHostedNodes,
    selectedSelfHostedId,
    setSelectedSelfHostedId,
    shNameInput,
    setShNameInput,
    shUrlInput,
    setShUrlInput,
    shPubkeyInput,
    setShPubkeyInput,
    shKeyInput,
    setShKeyInput,
    shRoomInput,
    setShRoomInput,
    shLinkModeInput = "auto",
    setShLinkModeInput,
    onOpenQrScanner,
    onOpenAuthModal,
    onScanLan,
    discoveredPeers,
    onConnectAddr,
    onConnectManual,
    onConnectPeerId,
    onAddSelfHosted,
    onConnectSelfHostedRoom,
  } = props;

  const effectiveCloudEnabled = CLOUD_COMPILED_IN && (props.cloudEnabled ?? true);
  const [tab, setTab] = useState<AddDeviceTab>(
    !effectiveCloudEnabled && initialTab === "account" ? "peer_id" : initialTab
  );
  const [localDiscovered, setLocalDiscovered] = useState<DiscoveredPeer[]>([]);
  const [localScanning, setLocalScanning] = useState(false);
  const [linuxPresetName, setLinuxPresetName] = useState("");
  const [linuxInstallMode, setLinuxInstallMode] = useState<"server" | "desktop">("server");
  const [linuxMirror, setLinuxMirror] = useState<"cn" | "intl">(() =>
    normalizeLocaleCode(language) === "zh-CN" ? "cn" : "intl"
  );
  const [linuxAllowMcp, setLinuxAllowMcp] = useState(false);
  const [enrollTokenView, setEnrollTokenView] = useState<DeviceEnrollTokenView | null>(null);
  const [mintingToken, setMintingToken] = useState(false);
  const [legacyTokenUnsupported, setLegacyTokenUnsupported] = useState(false);
  const [tokenError, setTokenError] = useState<string | null>(null);
  const [nowTickMs, setNowTickMs] = useState(() => Date.now());
  const [newlyOnlineNode, setNewlyOnlineNode] = useState<MeshNodeSummary | null>(null);
  const baselineOnlineIdsRef = useRef<Set<string> | null>(null);
  const backdropProps = useBackdropClose(onClose);

  const mintEnrollToken = useCallback(
    async (customName?: string, allowMcpOverride?: boolean) => {
      if (!account?.signed_in) return;
      setMintingToken(true);
      setTokenError(null);
      try {
        const res = await remoteApi.createDeviceEnrollToken(
          customName !== undefined ? customName : linuxPresetName,
          allowMcpOverride !== undefined ? allowMcpOverride : linuxAllowMcp
        );
        setEnrollTokenView(res);
        setLegacyTokenUnsupported(false);
        setNewlyOnlineNode(null);
        baselineOnlineIdsRef.current = new Set(
          cloudNodes.filter((n) => n.online).map((n) => n.device_id)
        );
      } catch (err) {
        const msg = String(err);
        if (msg.includes("create_device_enroll_token") && msg.toLowerCase().includes("not found")) {
          setLegacyTokenUnsupported(true);
          setEnrollTokenView(null);
        } else {
          setTokenError(msg);
        }
      } finally {
        setMintingToken(false);
      }
    },
    [account?.signed_in, cloudNodes, linuxAllowMcp, linuxPresetName]
  );

  useEffect(() => {
    if (!open) {
      baselineOnlineIdsRef.current = null;
      setNewlyOnlineNode(null);
      return;
    }
    setTab(!effectiveCloudEnabled && initialTab === "account" ? "peer_id" : initialTab);
    setLinuxMirror(normalizeLocaleCode(language) === "zh-CN" ? "cn" : "intl");
  }, [open, initialTab, language, effectiveCloudEnabled]);

  useEffect(() => {
    if (!open || tab !== "linux" || !account?.signed_in) return;
    const expired = !enrollTokenView || enrollTokenView.expires_at_ms <= Date.now() + 15_000;
    if (expired && !mintingToken && !legacyTokenUnsupported && !tokenError) {
      void mintEnrollToken();
    }
  }, [
    open,
    tab,
    account?.signed_in,
    enrollTokenView,
    mintingToken,
    legacyTokenUnsupported,
    tokenError,
    mintEnrollToken,
  ]);

  useEffect(() => {
    if (!open || tab !== "linux") return;
    const timer = window.setInterval(() => setNowTickMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [open, tab]);

  useEffect(() => {
    if (!open || tab !== "linux" || !account?.signed_in || !onPollCloudNodes) return;
    if (!baselineOnlineIdsRef.current) {
      baselineOnlineIdsRef.current = new Set(
        cloudNodes.filter((n) => n.online).map((n) => n.device_id)
      );
    }
    const pollId = window.setInterval(() => {
      void onPollCloudNodes()
        .then((latest) => {
          const base = baselineOnlineIdsRef.current;
          if (!base) return;
          const fresh = latest.find(
            (n) =>
              n.online &&
              !base.has(n.device_id) &&
              (n.os_platform.toLowerCase().includes("linux") ||
                n.node_kind === "linux_server" ||
                n.node_kind === "linux_desktop")
          );
          if (fresh) {
            setNewlyOnlineNode(fresh);
          }
        })
        .catch(() => {});
    }, 2500);
    return () => window.clearInterval(pollId);
  }, [open, tab, account?.signed_in, onPollCloudNodes, cloudNodes]);

  useEffect(() => {
    if (!open || tab !== "linux" || !baselineOnlineIdsRef.current) return;
    const base = baselineOnlineIdsRef.current;
    const fresh = cloudNodes.find(
      (n) =>
        n.online &&
        !base.has(n.device_id) &&
        (n.os_platform.toLowerCase().includes("linux") ||
          n.node_kind === "linux_server" ||
          n.node_kind === "linux_desktop")
    );
    if (fresh) {
      setNewlyOnlineNode(fresh);
    }
  }, [open, tab, cloudNodes]);

  const mirrorOrigin =
    linuxMirror === "cn" ? "https://yc.kukuvm.com" : "https://remote.kukuvm.com";
  const buildLinuxInstallCommand = (): string => {
    const scriptUrl = `${mirrorOrigin}/install.sh`;
    const args: string[] = [];
    if (linuxInstallMode === "server") {
      args.push("--agent", "--systemd");
    } else {
      args.push("--desktop", "--systemd");
    }
    if (enrollTokenView?.enroll_token) {
      args.push("--token", enrollTokenView.enroll_token);
    }
    const trimmedName = linuxPresetName.trim();
    if (trimmedName) {
      args.push("--name", shellQuoteDouble(trimmedName));
    }
    if (linuxAllowMcp) {
      args.push("--allow-mcp");
    }
    if (
      effectiveCloudEnabled &&
      account?.cloud_url &&
      !account.cloud_url.includes("api.kukuvm.com") &&
      !account.cloud_url.includes("cloud.kukuvm.com") &&
      !account.cloud_url.includes("control-remote.kukuvm.com")
    ) {
      args.push("--cloud-url", shellQuoteDouble(account.cloud_url));
    }
    // Headless server command omits `sudo` so install.sh auto-detects root / passwordless sudo
    // vs non-root user-mode without failing or requiring separate UI tabs.
    const runner = linuxInstallMode === "desktop" ? "sudo bash -s --" : "bash -s --";
    return `curl -fsSL ${scriptUrl} | ${runner} ${args.join(" ")}`;
  };

  const remainingSecs = enrollTokenView
    ? Math.max(0, Math.floor((enrollTokenView.expires_at_ms - nowTickMs) / 1000))
    : 0;
  const remainingFmt = `${String(Math.floor(remainingSecs / 60)).padStart(2, "0")}:${String(
    remainingSecs % 60
  ).padStart(2, "0")}`;

  const effectiveDiscovered =
    discoveredPeers && discoveredPeers.length > 0 ? discoveredPeers : localDiscovered;
  const effectiveScanning = scanning || localScanning;

  const handleTriggerLanScan = useCallback(() => {
    if (isWebControllerRuntime() || localScanning) return;
    if (onScanLan) {
      onScanLan();
      return;
    }
    setLocalScanning(true);
    void remoteApi
      .scanLanHosts(650)
      .then((peers) => setLocalDiscovered(peers))
      .catch(() => {})
      .finally(() => setLocalScanning(false));
  }, [localScanning, onScanLan]);

  useEffect(() => {
    if (!open || tab !== "lan" || isWebControllerRuntime()) return;
    handleTriggerLanScan();
  }, [open, tab]);

  const handleSubmitPeerIdOrAddr = () => {
    const trimmed = peerIdInput.trim();
    if (!trimmed || connecting || privateBusy) return;
    if (!isPeerOrHostIdInput(trimmed) && /[.:a-zA-Z]/.test(trimmed)) {
      if (onConnectAddr) {
        onConnectAddr(trimmed, pinInput);
      } else {
        setManualAddr(trimmed);
        onConnectManual();
      }
      return;
    }
    onConnectPeerId();
  };

  if (!open) return null;

  return (
    <div className="kr-modal-backdrop" {...backdropProps}>
      <Card className="min-w-0 overflow-x-hidden p-4 sm:p-5 shadow-none" role="dialog" aria-modal="true" aria-label={t("desk.addTitle")}
        style={{ width: "100%", maxWidth: 544, maxHeight: "90vh", overflowY: "auto", gap: 20 }}
        onClick={(e) => e.stopPropagation()}>
        <header className="flex items-center justify-between gap-2">
          <h2 className="text-lg font-semibold">{t("desk.addTitle")}</h2>
          <Button type="button" variant="ghost" size="icon-sm" aria-label={t("app.cancel")} title={t("app.cancel")} onClick={onClose}>
            <X />
          </Button>
        </header>
        {/* Manual activation: keyboard navigation alone must not start Linux enrollment. */}
        <Tabs value={tab} onValueChange={(value) => setTab(value as AddDeviceTab)} activationMode="manual" className="min-w-0 gap-5">
          <TabsList className={`grid h-auto group-data-horizontal/tabs:h-auto w-full min-w-0 grid-cols-2 gap-1 ${effectiveCloudEnabled ? "sm:grid-cols-4" : "sm:grid-cols-3"}`} aria-label={t("desk.addTitle")}>
            <TabsTrigger className="h-8 min-w-0 truncate" value="peer_id" title={t("hosts.addTabPeerId")}>{t("desk.idLink")}</TabsTrigger>
            <TabsTrigger className="h-8 min-w-0 truncate" value="linux" title={t("linuxEnroll.tabTitle")}>Linux</TabsTrigger>
            <TabsTrigger className="h-8 min-w-0 truncate" value="lan" title={t("hosts.addTabLan")}>{t("desk.lanLink")}</TabsTrigger>
            {effectiveCloudEnabled && (
              <TabsTrigger className="h-8 min-w-0 truncate" value="account" title={t("hosts.addTabAccount")}>{t("desk.cloudLink")}</TabsTrigger>
            )}
          </TabsList>
        {/* ================= TAB 2: ONE-CLICK LINUX INSTALL & AUTO-ONLINE ================= */}
          <TabsContent value="linux" className="min-w-0">
          <div style={{ display: "flex", flexDirection: "column", gap: 10, minWidth: 0 }}>
            {!effectiveCloudEnabled ? null : !account?.signed_in ? (
              <div
                style={{
                  padding: 12,
                  borderRadius: 10,
                  border: "1px solid var(--accent-border)",
                  background: "var(--accent-soft)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ fontSize: 13, fontWeight: 700 }}>{t("hosts.signInPromptTitle")}</div>
                <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                  {t("linuxEnroll.cardDesc")}
                </div>
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  <Button
                    type="button"
                    size="sm"
                    style={{ flex: 1 }}
                    onClick={() => {
                      onClose();
                      onOpenAuthModal(isMobile ? "login" : "qr");
                    }}
                  >
                    {isMobile ? t("app.modeLogin") : t("kuku.modeQrTab")}
                  </Button>
                  <Button
                    type="button"
                    variant="outline" size="sm"
                    style={{ flex: 1 }}
                    onClick={() => {
                      onClose();
                      onOpenAuthModal("register");
                    }}
                  >
                    {t("app.modeRegister")}
                  </Button>
                </div>
              </div>
            ) : (
              <>
                <div
                  style={{
                    padding: "11px 12px",
                    borderRadius: 10,
                    background: "var(--bg-elevated)",
                    border: "1px solid var(--border-subtle)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                    <div style={{ fontSize: 13.5, fontWeight: 700 }}>{t("linuxEnroll.cardTitle")}</div>
                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      {enrollTokenView && (
                        <span
                          style={{
                            fontSize: 11,
                            fontWeight: 600,
                            padding: "2px 8px",
                            borderRadius: 999,
                            background:
                              remainingSecs > 0
                                ? "rgba(16, 185, 129, 0.14)"
                                : "rgba(239, 68, 68, 0.14)",
                            color:
                              remainingSecs > 0 ? "var(--online-text)" : "var(--danger, #ef4444)",
                          }}
                        >
                          {remainingSecs > 0
                            ? t("linuxEnroll.tokenValidBadge", { time: remainingFmt })
                            : t("linuxEnroll.tokenExpiredBadge")}
                        </span>
                      )}
                      {!legacyTokenUnsupported && (
                        <Button
                          type="button"
                          variant="outline" size="sm"
                          style={{ height: 24, minHeight: 24, padding: "0 8px", fontSize: 11 }}
                          disabled={mintingToken}
                          onClick={() => void mintEnrollToken()}
                        >
                          {t("linuxEnroll.refreshTokenBtn")}
                        </Button>
                      )}
                    </div>
                  </div>
                  <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                    {t("linuxEnroll.cardDesc")}
                  </div>

                  {/* Mode selector */}
                  <div className="grid min-w-0 grid-cols-1 gap-1.5 sm:grid-cols-2">
                    {(
                      [
                        ["server", "linuxEnroll.modeServer"],
                        ["desktop", "linuxEnroll.modeDesktop"],
                      ] as const
                    ).map(([mKey, labelKey]) => (
                      <Button
                        key={mKey}
                        type="button"
                        size="sm" variant={linuxInstallMode === mKey ? "default" : "outline"} aria-pressed={linuxInstallMode === mKey}
                        className="h-auto min-h-[28px] min-w-0 whitespace-normal break-words px-2 py-1.5 text-[11.5px] leading-snug"
                        onClick={() => setLinuxInstallMode(mKey)}
                      >
                        {t(labelKey)}
                      </Button>
                    ))}
                  </div>

                  {/* Mirror selector */}
                  <div className="grid min-w-0 grid-cols-1 gap-1.5 sm:grid-cols-2">
                    <Button
                      type="button"
                      size="sm" variant={linuxMirror === "cn" ? "default" : "outline"} aria-pressed={linuxMirror === "cn"}
                      className="h-auto min-h-[28px] min-w-0 whitespace-normal break-words px-2 py-1.5 text-[11.5px] leading-snug"
                      onClick={() => setLinuxMirror("cn")}
                    >
                      {t("linuxEnroll.mirrorCn")}
                    </Button>
                    <Button
                      type="button"
                      size="sm" variant={linuxMirror === "intl" ? "default" : "outline"} aria-pressed={linuxMirror === "intl"}
                      className="h-auto min-h-[28px] min-w-0 whitespace-normal break-words px-2 py-1.5 text-[11.5px] leading-snug"
                      onClick={() => setLinuxMirror("intl")}
                    >
                      {t("linuxEnroll.mirrorGlobal")}
                    </Button>
                  </div>

                  {/* Optional Device Name */}
                  <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                    <span style={{ fontSize: 11.5, color: "var(--text-secondary)", fontWeight: 600 }}>
                      {t("linuxEnroll.nameLabel")}
                    </span>
                    <Input
                      value={linuxPresetName}
                      onChange={(e) => setLinuxPresetName(e.target.value)}
                      placeholder={t("linuxEnroll.namePlaceholder")}
                    />
                  </div>

                  {/* Optional MCP toggle */}
                  <label
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                      fontSize: 12,
                      color: "var(--text-strong)",
                      cursor: "pointer",
                      userSelect: "none",
                    }}
                  >
                    <Checkbox
                      checked={linuxAllowMcp}
                      onCheckedChange={checked => {
                        const nextVal = checked === true;
                        setLinuxAllowMcp(nextVal);
                        if (!legacyTokenUnsupported) {
                          void mintEnrollToken(linuxPresetName, nextVal);
                        }
                      }}
                    />
                    <span>{t("linuxEnroll.allowMcpLabel")}</span>
                  </label>

                  {legacyTokenUnsupported && (
                    <div
                      style={{
                        fontSize: 11.5,
                        color: "var(--text-secondary)",
                        padding: "6px 8px",
                        borderRadius: 7,
                        background: "var(--accent-soft)",
                      }}
                    >
                      {t("linuxEnroll.legacyCoreFallbackHint")}
                    </div>
                  )}
                  {tokenError && (
                    <div style={{ fontSize: 11.5, color: "var(--danger, #ef4444)" }}>
                      {tokenError}
                    </div>
                  )}

                  {/* Generated 1-liner terminal box */}
                  <div
                    style={{
                      padding: "10px 11px",
                      borderRadius: 9,
                      background: "#0b0d14",
                      border: "1px solid rgba(139, 92, 246, 0.35)",
                      color: "#e2e8f0",
                      fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                      fontSize: 11.5,
                      lineHeight: 1.55,
                      wordBreak: "break-all",
                      userSelect: "all",
                    }}
                  >
                    {mintingToken && !enrollTokenView
                      ? t("linuxEnroll.mintingHint")
                      : buildLinuxInstallCommand()}
                  </div>

                  <Button
                    type="button"
                    size="sm"
                    disabled={mintingToken && !enrollTokenView && !legacyTokenUnsupported}
                    onClick={() => {
                      const cmd = buildLinuxInstallCommand();
                      void navigator.clipboard?.writeText(cmd).then(() => {
                        onShowToast?.(t("linuxEnroll.copiedCmdToast"));
                      });
                    }}
                  >
                    {t("linuxEnroll.copyCmdBtn")}
                  </Button>

                  {newlyOnlineNode ? (
                    <div
                      style={{
                        padding: "10px 12px",
                        borderRadius: 9,
                        background: "rgba(16, 185, 129, 0.14)",
                        border: "1px solid rgba(16, 185, 129, 0.45)",
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                      }}
                    >
                      <div style={{ fontSize: 12.5, fontWeight: 700, color: "var(--online-text)" }}>
                        ✓ {t("linuxEnroll.onlineTitle", { name: newlyOnlineNode.display_name })}
                      </div>
                      {onConnectEnrolledNode && (
                        <div style={{ display: "flex", gap: 8 }}>
                          <Button
                            type="button"
                            size="sm"
                            style={{ flex: 1 }}
                            onClick={() => onConnectEnrolledNode(newlyOnlineNode, true)}
                          >
                            {t("linuxEnroll.openTerminalBtn")}
                          </Button>
                          {newlyOnlineNode.node_kind !== "linux_server" && (
                            <Button
                              type="button"
                              variant="outline" size="sm"
                              style={{ flex: 1 }}
                              onClick={() => onConnectEnrolledNode(newlyOnlineNode, false)}
                            >
                              {t("linuxEnroll.openControlBtn")}
                            </Button>
                          )}
                        </div>
                      )}
                    </div>
                  ) : (
                    enrollTokenView && (
                      <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                        ● {t("linuxEnroll.waitingHint")}
                      </div>
                    )
                  )}
                </div>

                {/* Secondary path: Terminal QR Code / Pairing URI (`sudo kuku login`) */}
                <div
                  style={{
                    padding: "10px 12px",
                    borderRadius: 10,
                    border: "1px solid var(--border-subtle)",
                    background: "var(--bg-elevated)",
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 10,
                  }}
                >
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div style={{ fontSize: 12.5, fontWeight: 700 }}>{t("linuxEnroll.cliQrTitle")}</div>
                    <div style={{ fontSize: 11, color: "var(--text-secondary)", marginTop: 2, lineHeight: 1.4 }}>
                      {t("linuxEnroll.cliQrDesc")}
                    </div>
                  </div>
                  <Button
                    type="button"
                    variant="outline" size="sm"
                    style={{ flexShrink: 0, fontSize: 12 }}
                    onClick={() => {
                      onClose();
                      onOpenQrScanner();
                    }}
                  >
                    {t("linuxEnroll.cliQrActionBtn")}
                  </Button>
                </div>
              </>
            )}
          </div>
          </TabsContent>

        {/* ================= TAB 1: PASSWORD / 9-DIGIT PEER ID CONNECT (OFFICIAL + LAN + PRIVATE) ================= */}
          <TabsContent value="peer_id" className="min-w-0">
          <div className="flex min-w-0 flex-col gap-5">
            {/* Target 9-Digit Peer ID / LAN IP / Hostname + Security Code / Custom Password */}
            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <Label htmlFor="ku-add-id">{t("desk.peerId")}</Label>
              <Input id="ku-add-id"
                value={peerIdInput}
                onChange={(e) => setPeerIdInput(e.target.value)}
                placeholder={t("desk.peerHint")}
                style={{ fontFamily: "ui-monospace, SFMono-Regular, monospace", fontSize: 13.5 }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && peerIdInput.trim() && !connecting) {
                    handleSubmitPeerIdOrAddr();
                  }
                }}
              />
              <Label className="mt-2" htmlFor="ku-add-code">{t("desk.secureEntry")}</Label>
              <Input id="ku-add-code"
                type="password"
                value={pinInput}
                onChange={(e) => setPinInput(e.target.value)}
                placeholder={t("hosts.privatePinPlaceholder")}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && peerIdInput.trim() && !connecting) {
                    handleSubmitPeerIdOrAddr();
                  }
                }}
              />
              <Button
                type="button"
                size="sm"
                style={{ marginTop: 8, height: 38 }}
                disabled={connecting || privateBusy || !peerIdInput.trim()}
                onClick={handleSubmitPeerIdOrAddr}
              >
                {connecting ? t("hosts.connectingBtn") : t("desk.connectNow")}
              </Button>
            </div>

            {privateCloud?.peer_code && (
              <div
                style={{
                  padding: "8px 11px",
                  borderRadius: 9,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--accent-border)",
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  flexWrap: "wrap",
                  gap: 8,
                }}
              >
                <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                  {t("hosts.localPeerCodeLabel")}
                </span>
                <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                  <strong
                    style={{
                      fontSize: 14,
                      letterSpacing: "0.05em",
                      fontFamily: "ui-monospace, SFMono-Regular, monospace",
                      color: "var(--text-strong)",
                    }}
                  >
                    {privateCloud.peer_code.replace(/(\d{3})(?=\d)/g, "$1 ")}
                  </strong>
                  <Button
                    type="button"
                    variant="outline" size="sm"
                    style={{ height: 24, minHeight: 24, padding: "0 8px", fontSize: 11 }}
                    onClick={() => onCopyPeerId(privateCloud.peer_code)}
                  >
                    {t("hosts.copyPeerIdBtn")}
                  </Button>
                </div>
              </div>
            )}

            {/* Active Self-Hosted Relay Status + Bookmark Hint + Settings Shortcut */}
            <div
              style={{
                padding: "9px 11px",
                borderRadius: 9,
                background:
                  privateCloud?.connection_state === "online"
                    ? "rgba(16, 185, 129, 0.1)"
                    : "var(--bg-elevated)",
                border:
                  privateCloud?.connection_state === "online"
                    ? "1px solid rgba(16, 185, 129, 0.35)"
                    : "1px solid var(--border-subtle)",
                display: "flex",
                flexDirection: "column",
                gap: 6,
              }}
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                  flexWrap: "wrap",
                }}
              >
                <div style={{ minWidth: 0, flex: 1, display: "flex", alignItems: "center", gap: 6 }}>
                  <span
                    style={{
                      width: 7,
                      height: 7,
                      borderRadius: 999,
                      background:
                        privateCloud?.connection_state === "online"
                          ? "var(--online)"
                          : privateCloud?.connection_state === "degraded"
                            ? "#ef4444"
                            : "var(--text-muted)",
                      flexShrink: 0,
                    }}
                  />
                  <span
                    style={{
                      fontSize: 11.5,
                      fontWeight: 600,
                      color:
                        privateCloud?.connection_state === "online"
                          ? "var(--online-text)"
                          : "var(--text-secondary)",
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {privateCloud?.ws_url
                      ? `${privateCloud.node_name || t("hosts.privateCloudHeaderLabel")}: ${privateCloud.ws_url}`
                      : t("hosts.selfHostedNotConfiguredShort")}
                  </span>
                </div>
                {onOpenRelaySettings && (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    style={{ height: 24, minHeight: 24, padding: "0 8px", fontSize: 11, flexShrink: 0 }}
                    onClick={() => {
                      onClose();
                      onOpenRelaySettings();
                    }}
                  >
                    {t("desk.openPrivateCloudSettingsBtn")}
                  </Button>
                )}
              </div>
              <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45 }}>
                {t("hosts.selfHostedBookmarkHint")}
              </div>
            </div>
          </div>
          </TabsContent>

        {/* ================= TAB 3: LAN SCAN & MANUAL IP:PORT / HOSTNAME ================= */}
          <TabsContent value="lan" className="min-w-0">
          <div style={{ display: "flex", flexDirection: "column", gap: 10, minWidth: 0 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <span style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-secondary)" }}>
                {t("hosts.lanDirectFormTitle")}
              </span>
              {!isWebControllerRuntime() && (
                <Button
                  type="button"
                  variant="outline" size="sm"
                  style={{ height: 27, minHeight: 27, padding: "0 10px", fontSize: 11.5 }}
                  disabled={effectiveScanning}
                  onClick={handleTriggerLanScan}
                >
                  {effectiveScanning ? t("hosts.scanningBtn") : t("hosts.scanLanBtn")}
                </Button>
              )}
            </div>

            {!isWebControllerRuntime() && effectiveDiscovered.length > 0 && (
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  padding: "8px 10px",
                  borderRadius: 9,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                  maxHeight: 168,
                  overflowY: "auto",
                }}
              >
                <div style={{ fontSize: 11, fontWeight: 600, color: "var(--text-secondary)" }}>
                  {t("hosts.lanDiscoveredListTitle", { count: effectiveDiscovered.length })}
                </div>
                {effectiveDiscovered.map((peer) => (
                  <Button
                    key={`${peer.beacon.host_id}:${peer.addr}`}
                    type="button"
                    variant="outline" size="sm"
                    disabled={connecting}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      height: "auto",
                      minHeight: 34,
                      padding: "6px 10px",
                      textAlign: "left",
                    }}
                    onClick={() => {
                      setManualAddr(peer.addr);
                      if (onConnectAddr) {
                        onConnectAddr(peer.addr, pinInput, peer.beacon.host_name);
                      }
                    }}
                  >
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div
                        style={{
                          fontSize: 12.5,
                          fontWeight: 600,
                          color: "var(--text-strong)",
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                      >
                        {peer.beacon.host_name}
                      </div>
                      <div
                        style={{
                          fontSize: 11,
                          color: "var(--text-secondary)",
                          fontFamily: "ui-monospace, SFMono-Regular, monospace",
                        }}
                      >
                        {peer.addr} · {peer.beacon.platform}
                      </div>
                    </div>
                    <span style={{ fontSize: 11.5, fontWeight: 600, color: "var(--accent-text)", flexShrink: 0 }}>
                      {t("hosts.connectBtn")}
                    </span>
                  </Button>
                ))}
              </div>
            )}

            <Input
              aria-label={t("hosts.lanDirectFormTitle")}
              value={manualAddr}
              onChange={(e) => setManualAddr(e.target.value)}
              placeholder={t("hosts.manualAddrPlaceholder")}
              onKeyDown={(e) => {
                if (e.key === "Enter" && manualAddr.trim() && !connecting) {
                  onConnectManual();
                }
              }}
            />
            <Input
              type="password"
              value={pinInput}
              onChange={(e) => setPinInput(e.target.value)}
              aria-label={t("desk.secureEntry")}
              placeholder={t("hosts.pinPlaceholder")}
              onKeyDown={(e) => {
                if (e.key === "Enter" && manualAddr.trim() && !connecting) {
                  onConnectManual();
                }
              }}
            />
            <Button
              type="button"
              size="sm"
              disabled={connecting || !manualAddr.trim()}
              onClick={onConnectManual}
            >
              {connecting ? t("hosts.connectingBtn") : t("hosts.connectBtn")}
            </Button>

            <details style={{ borderTop: "1px solid var(--border-subtle)", paddingTop: 10 }}>
              <summary className="kr-details-toggle">
                <span>{t("hosts.relaySectionTitle")}</span>
                <span>▾</span>
              </summary>
              <div style={{ display: "flex", flexDirection: "column", gap: 8, marginTop: 8 }}>
                {effectiveCloudEnabled && officialNodes.length > 0 && (
                  <KrSelect
                    className="kr-input"
                    ariaLabel={t("hosts.officialNodeSelectLabel")}
                    value={selectedOfficialNodeId}
                    onChange={(val) => setSelectedOfficialNodeId(val)}
                    options={[
                      { value: "", label: t("hosts.officialNodeAuto") },
                      ...sortRelayNodesByPool(officialNodes).map((node) => ({
                        value: node.node_id,
                        label: `[${relayPoolShortTag(node, t)}] ${node.display_name} (${node.region}) · ${
                          node.supports_http_tunnel ? "WSS + HTTPS" : "WSS"
                        }`,
                      })),
                    ]}
                  />
                )}
                <PrivateRelayPrioritySelect
                  nodes={selfHostedNodes}
                  selectedId={selectedSelfHostedId}
                  onChange={setSelectedSelfHostedId}
                  t={t}
                  showAddress
                />
                <details
                  style={{
                    padding: "6px 8px",
                    borderRadius: 8,
                    border: "1px solid var(--border-subtle)",
                    background: "var(--bg-surface)",
                  }}
                >
                  <summary className="kr-details-toggle">
                    <span style={{ fontSize: 11.5 }}>{t("relayDeploy.inlineToggleTitle")}</span>
                    <span>▾</span>
                  </summary>
                  <div style={{ marginTop: 8 }}>
                    <SelfHostedRelayQuickDeployCard
                      t={t}
                      language={language}
                      syncedAccessKey={shKeyInput}
                      onSyncAccessKey={setShKeyInput}
                      onSyncWsUrl={setShUrlInput}
                      onShowToast={onShowToast}
                      compact
                    />
                  </div>
                </details>
                <Input
                  value={shNameInput}
                  onChange={(e) => setShNameInput(e.target.value)}
                  placeholder={t("hosts.selfHostedNamePlaceholder")}
                />
                <Input
                  value={shUrlInput}
                  onChange={(e) => {
                    const nextVal = e.target.value;
                    if (isEncryptedRelayBundleCode(nextVal)) {
                      onShowToast?.(t("relaySync.errEncryptedUseImportBtn"));
                      return;
                    }
                    const parsed = decodeRelayQuickCodeSync(nextVal);
                    if (parsed && parsed.length > 0) {
                      const first = parsed[0];
                      setShNameInput(first.name || "");
                      setShUrlInput(first.ws_url || "");
                      if (first.access_token) setShKeyInput(first.access_token);
                      if (first.server_pubkey_hex) setShPubkeyInput(first.server_pubkey_hex);
                      if (
                        setShLinkModeInput &&
                        (first.link_mode === "https_stream" ||
                          first.link_mode === "https_poll" ||
                          first.link_mode === "auto")
                      ) {
                        setShLinkModeInput(first.link_mode);
                      }
                      onShowToast?.(t("relayDeploy.codeParsedToast"));
                      return;
                    }
                    setShUrlInput(nextVal);
                    if (
                      setShLinkModeInput &&
                      nextVal.trim().toLowerCase().startsWith("https://") &&
                      shLinkModeInput === "auto"
                    ) {
                      setShLinkModeInput("https_stream");
                    }
                  }}
                  placeholder={t("hosts.selfHostedUrlPlaceholder")}
                />
                {isWebControllerRuntime() && setShLinkModeInput && (
                  <KrSelect
                    className="kr-input"
                    ariaLabel={t("hosts.relayLinkModeLabel")}
                    value={shLinkModeInput}
                    onChange={(val) => setShLinkModeInput(val as RelayLinkMode)}
                    options={[
                      { value: "auto", label: t("hosts.relayLinkModeAuto") },
                      { value: "https_stream", label: t("hosts.relayLinkModeHttpsStream") },
                      { value: "https_poll", label: t("hosts.relayLinkModeHttpsPoll") },
                    ]}
                  />
                )}
                <Input
                  value={shPubkeyInput}
                  onChange={(e) => setShPubkeyInput(e.target.value)}
                  placeholder={t("hosts.selfHostedPubkeyPlaceholder")}
                />
                <div style={{ display: "flex", gap: 6 }}>
                  <Input
                    type="password"
                    value={shKeyInput}
                    onChange={(e) => setShKeyInput(e.target.value)}
                    placeholder={t("hosts.selfHostedKeyPlaceholder")}
                  />
                  <Button type="button" variant="outline" size="sm" onClick={onAddSelfHosted}>
                    {t("hosts.addSelfHostedBtn")}
                  </Button>
                </div>
                {((selectedSelfHostedId && !isPrivateRelayPool(selectedSelfHostedId)) || shUrlInput.trim()) && (
                  <div style={{ display: "flex", gap: 6 }}>
                    <Input
                      value={shRoomInput}
                      onChange={(e) => setShRoomInput(e.target.value)}
                      placeholder={t("hosts.selfHostedRoomPlaceholder")}
                    />
                    <Button
                      type="button"
                      size="sm"
                      disabled={connecting || !shRoomInput.trim()}
                      onClick={onConnectSelfHostedRoom}
                    >
                      {t("hosts.connectRoomBtn")}
                    </Button>
                  </div>
                )}
              </div>
            </details>
          </div>
          </TabsContent>

        {/* ================= TAB 4: OFFICIAL CLOUD ACCOUNT AUTO-SYNC & CLI QR PAIRING ================= */}
          <TabsContent value="account" className="min-w-0">
          <div style={{ display: "flex", flexDirection: "column", gap: 10, minWidth: 0 }}>
            <div
              style={{
                padding: 12,
                borderRadius: 10,
                border: "1px solid var(--accent-border)",
                background: "var(--accent-soft)",
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 10,
              }}
            >
              <div style={{ minWidth: 0, flex: 1 }}>
                <div style={{ fontSize: 13, fontWeight: 700 }}>
                  {isMobile ? t("kuku.qrScanDesktopBtn") : t("linuxEnroll.cliQrTitle")}
                </div>
                <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 2, lineHeight: 1.4 }}>
                  {isMobile ? t("kuku.qrScanDesktopDesc") : t("linuxEnroll.cliQrDesc")}
                </div>
              </div>
              <Button
                type="button"
                size="sm"
                style={{ flexShrink: 0 }}
                onClick={() => {
                  onClose();
                  onOpenQrScanner();
                }}
              >
                {isMobile ? t("kuku.modeQrTab") : t("linuxEnroll.cliQrActionBtn")}
              </Button>
            </div>

            {account?.signed_in ? (
              <div
                style={{
                  padding: 12,
                  borderRadius: 10,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ fontSize: 13.5, fontWeight: 700 }}>{t("hosts.accountSyncedTitle")}</div>
                <div style={{ fontSize: 12.5, fontWeight: 600, color: "var(--online-text)" }}>
                  {account.display_name ?? account.email}
                </div>
                <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                  {t("hosts.accountSyncedDesc")}
                </div>
                <Button
                  type="button"
                  size="sm"
                  onClick={() => {
                    onSyncAccountDevices();
                    onClose();
                  }}
                >
                  {t("hosts.cloudRefreshBtn")}
                </Button>
              </div>
            ) : effectiveCloudEnabled ? (
              <div
                style={{
                  padding: 12,
                  borderRadius: 10,
                  border: "1px solid var(--accent-border)",
                  background: "var(--accent-soft)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ fontSize: 13, fontWeight: 700 }}>{t("hosts.signInPromptTitle")}</div>
                <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                  {t("hosts.signInPromptDesc")}
                </div>
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  <Button
                    type="button"
                    size="sm"
                    style={{ flex: 1 }}
                    onClick={() => {
                      onClose();
                      onOpenAuthModal(isMobile ? "login" : "qr");
                    }}
                  >
                    {isMobile ? t("app.modeLogin") : t("kuku.modeQrTab")}
                  </Button>
                  <Button
                    type="button"
                    variant="outline" size="sm"
                    style={{ flex: 1 }}
                    onClick={() => {
                      onClose();
                      onOpenAuthModal("register");
                    }}
                  >
                    {t("app.modeRegister")}
                  </Button>
                </div>
              </div>
            ) : null}
          </div>
          </TabsContent>
        </Tabs>
      </Card>
    </div>
  );
}

export interface LivePendingAuthState {
  attemptId: string;
  hostId: string;
  hostName: string;
  requestId: string;
  timeoutSecs: number;
  expiresAtMs: number;
  credentialAccepted: boolean;
  manualApprovalActive: boolean;
}

interface PinPromptModalProps {
  pinPrompt: {
    label: string;
    addr?: string;
    meshNode?: MeshNodeSummary;
    meshTargetId?: string;
    meshDest?: "window" | "wall" | "transfer" | "terminal" | "none";
    retryWithPin?: (pin: string) => void;
    livePending?: LivePendingAuthState;
    hostTotpMode?: HostTotpMode;
  } | null;
  pinPromptInput: string;
  setPinPromptInput: (v: string) => void;
  pinPromptTotpInput?: string;
  setPinPromptTotpInput?: (v: string) => void;
  pinPromptTotpUseRecovery?: boolean;
  setPinPromptTotpUseRecovery?: (v: boolean) => void;
  submitting?: boolean;
  errorMessage?: string | null;
  onClearError?: () => void;
  onCancel: () => void;
  onConfirm: (trustDevice?: boolean) => void;
  t: (key: string, params?: Record<string, string | number>) => string;
}

export function PinPromptModal({
  pinPrompt,
  pinPromptInput,
  setPinPromptInput,
  pinPromptTotpInput = "",
  setPinPromptTotpInput,
  pinPromptTotpUseRecovery = false,
  setPinPromptTotpUseRecovery,
  submitting = false,
  errorMessage = null,
  onClearError,
  onCancel,
  onConfirm,
  t,
}: PinPromptModalProps) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [trustDevice, setTrustDevice] = useState(true);

  useEffect(() => {
    if (!pinPrompt?.livePending) return;
    setNowMs(Date.now());
    setTrustDevice(true);
    const id = window.setInterval(() => setNowMs(Date.now()), 500);
    return () => window.clearInterval(id);
  }, [pinPrompt?.livePending?.attemptId, pinPrompt?.livePending?.expiresAtMs]);

  if (!pinPrompt) return null;

  const live = pinPrompt.livePending;
  const hostTotpMode: HostTotpMode = pinPrompt.hostTotpMode ?? "off";
  const isTotpOnly = hostTotpMode === "totp_only";
  const isPasswordAndTotp = hostTotpMode === "password_and_totp";
  const secLeft = live ? Math.max(0, Math.ceil((live.expiresAtMs - nowMs) / 1000)) : 0;
  const showCredentialInput = live ? live.credentialAccepted : true;
  const canSubmit = isTotpOnly
    ? Boolean(pinPromptTotpInput.trim())
    : isPasswordAndTotp
      ? Boolean(pinPromptInput.trim() && pinPromptTotpInput.trim())
      : Boolean(pinPromptInput.trim());

  const modalTitle = isPasswordAndTotp
    ? t("hostTotp.promptPasswordAndTotpTitle")
    : isTotpOnly
      ? t("hostTotp.promptTotpOnlyTitle")
      : live
        ? t("stage.authPendingTitle")
        : t("stage.pinModalTitle");

  return (
    <DecisionDialog
      title={modalTitle}
      description={pinPrompt.label}
      icon={KeyRound}
      busy={submitting}
      onCancel={onCancel}
      actions={<>
        <Button type="button" variant="outline" size="sm"
          data-initial-focus={!showCredentialInput || submitting ? "" : undefined} onClick={onCancel}>
          {t("app.cancel")}
        </Button>
        {showCredentialInput && (
          <Button type="button" size="sm" disabled={submitting || !canSubmit} onClick={() => onConfirm(trustDevice)}>
            {submitting ? t("hosts.connectingBtn") : t("stage.pinConfirmBtn")}
          </Button>
        )}
      </>}
    >
      {live && live.manualApprovalActive !== false && (
        <div className="rounded-lg bg-muted p-3 text-sm leading-relaxed tabular-nums" role="timer">
          {t("stage.authPendingBanner", { sec: secLeft })}
        </div>
      )}
      {showCredentialInput && (
        <>
          {!isTotpOnly && (
            <>
              <Label htmlFor="ku-prompt-value" className="text-sm font-normal leading-relaxed">
                {isPasswordAndTotp
                  ? t("hostTotp.promptPasswordLabel")
                  : live
                    ? t("stage.authPendingInputHint")
                    : t("stage.pinModalHint")}
              </Label>
              <Input
                id="ku-prompt-value"
                data-initial-focus={!isPasswordAndTotp || !pinPromptInput.trim() ? "" : undefined}
                aria-invalid={Boolean(errorMessage)}
                aria-describedby={errorMessage ? "ku-prompt-error" : undefined}
                type="password"
                autoComplete="new-password"
                spellCheck={false}
                autoCapitalize="none"
                disabled={submitting}
                value={pinPromptInput}
                onChange={(e) => {
                  if (errorMessage) onClearError?.();
                  setPinPromptInput(e.target.value);
                }}
                placeholder={
                  isPasswordAndTotp
                    ? t("hostTotp.promptPasswordPlaceholder")
                    : t("stage.authDualCodePlaceholder")
                }
                onKeyDown={(e) => {
                  if (e.key === "Enter" && canSubmit && !submitting) {
                    onConfirm(trustDevice);
                  }
                }}
              />
            </>
          )}
          {(isTotpOnly || isPasswordAndTotp) && (
            <div className="flex flex-col gap-2">
              <div className="flex items-center justify-between gap-2">
                <Label htmlFor="ku-prompt-totp" className="text-sm font-normal leading-relaxed">
                  {pinPromptTotpUseRecovery
                    ? t("hostTotp.promptRecoveryLabel")
                    : t("hostTotp.promptTotpLabel")}
                </Label>
                {setPinPromptTotpUseRecovery && (
                  <button
                    type="button"
                    className="text-xs text-primary hover:underline"
                    onClick={() => {
                      if (errorMessage) onClearError?.();
                      setPinPromptTotpUseRecovery(!pinPromptTotpUseRecovery);
                      setPinPromptTotpInput?.("");
                    }}
                  >
                    {pinPromptTotpUseRecovery
                      ? t("hostTotp.useTotp")
                      : t("hostTotp.useRecovery")}
                  </button>
                )}
              </div>
              <p className="text-xs leading-relaxed text-muted-foreground">
                {pinPromptTotpUseRecovery
                  ? t("hostTotp.promptRecoveryHint")
                  : isPasswordAndTotp
                    ? t("hostTotp.promptPasswordAndTotpHint")
                    : t("hostTotp.promptTotpOnlyHint")}
              </p>
              <Input
                id="ku-prompt-totp"
                data-initial-focus={isTotpOnly || Boolean(pinPromptInput.trim()) ? "" : undefined}
                aria-invalid={Boolean(errorMessage)}
                aria-describedby={errorMessage ? "ku-prompt-error" : undefined}
                type="text"
                inputMode={pinPromptTotpUseRecovery ? "text" : "numeric"}
                autoComplete="one-time-code"
                spellCheck={false}
                autoCapitalize="characters"
                maxLength={pinPromptTotpUseRecovery ? 12 : 6}
                disabled={submitting}
                value={pinPromptTotpInput}
                onChange={(e) => {
                  if (errorMessage) onClearError?.();
                  const next = pinPromptTotpUseRecovery
                    ? e.target.value.toUpperCase().slice(0, 12)
                    : e.target.value.replace(/\D/g, "").slice(0, 6);
                  setPinPromptTotpInput?.(next);
                }}
                placeholder={
                  pinPromptTotpUseRecovery
                    ? t("hostTotp.recoveryPlaceholder")
                    : t("hostTotp.codePlaceholder")
                }
                onKeyDown={(e) => {
                  if (e.key === "Enter" && canSubmit && !submitting) {
                    onConfirm(trustDevice);
                  }
                }}
              />
              <p className="text-xs leading-relaxed text-muted-foreground">
                {t("hostTotp.promptNeverCacheNote")}
              </p>
            </div>
          )}
          {live && (
            <div className="flex flex-col gap-1.5">
              <Label className="items-start leading-relaxed">
                <Checkbox className="mt-0.5" checked={trustDevice}
                  onCheckedChange={checked => setTrustDevice(checked === true)} />
                {t("stage.authTrustDeviceLabel")}
              </Label>
              <p className="pl-6 text-xs leading-relaxed text-muted-foreground">
                {t("stage.authTrustDeviceTempCodeNote")}
              </p>
            </div>
          )}
        </>
      )}
      {errorMessage && <p role="alert" id="ku-prompt-error" className="text-sm text-destructive">{errorMessage}</p>}
    </DecisionDialog>
  );
}

export interface VmSwitchGuardState {
  host: ConnectedHostView;
  target: RemoteTargetSummary;
  runningOthers: RemoteTargetSummary[];
}

interface VmSwitchGuardModalProps {
  prompt: VmSwitchGuardState | null;
  onStopOthersAndStart: () => void;
  onStartAnyway: () => void;
  onCancel: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
}

export function VmSwitchGuardModal({
  prompt,
  onStopOthersAndStart,
  onStartAnyway,
  onCancel,
  t,
}: VmSwitchGuardModalProps) {
  if (!prompt) return null;
  const runningNames = prompt.runningOthers.map((tg) => tg.name).join("\u3001");
  return (
    <DecisionDialog
      title={t("hosts.vmGuardTitle")}
      description={t("hosts.vmGuardDesc", {
        host: prompt.host.host_name,
        count: prompt.runningOthers.length,
        running: runningNames,
        target: prompt.target.name,
      })}
      icon={MonitorCog}
      onCancel={onCancel}
      actions={
        <div className="grid w-full min-w-0 grid-cols-1 gap-2">
          <Button type="button" variant="destructive" size="sm" onClick={onStopOthersAndStart}>
            {t("hosts.vmGuardStopOthersBtn", { target: prompt.target.name })}
          </Button>
          <Button type="button" variant="outline" size="sm" onClick={onStartAnyway}>
            {t("hosts.vmGuardMultiBtn", { target: prompt.target.name })}
          </Button>
          <Button type="button" variant="secondary" size="sm" data-initial-focus="" onClick={onCancel}>
            {t("hosts.vmGuardViewOnlyBtn")}
          </Button>
        </div>
      }
    />
  );
}

export interface HostKeyChangedPromptState {
  hostId: string;
  hostLabel: string;
  oldFp: string;
  newFp: string;
}

interface HostKeyChangedModalProps {
  prompt: HostKeyChangedPromptState | null;
  busy: boolean;
  onRetrust: () => void;
  onCancel: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
}

/**
 * Explicit, user-confirmed TOFU re-trust dialog shown when a host presents an identity key that
 * differs from the locally pinned one (Zero Server-Trust: never re-pin silently).
 */
export function HostKeyChangedModal({
  prompt,
  busy,
  onRetrust,
  onCancel,
  t,
}: HostKeyChangedModalProps) {
  if (!prompt) return null;
  return (
    <DecisionDialog
      title={t("errors.hostKeyChangedTitle")}
      description={t("errors.hostKeyChangedDesc", { host: prompt.hostLabel })}
      icon={ShieldAlert}
      onCancel={onCancel}
      busy={busy}
      warning
      actions={<>
        <Button type="button" variant="outline" size="sm" disabled={busy} data-initial-focus="" onClick={onCancel}>
          {t("errors.hostKeyChangedCancelBtn")}
        </Button>
        <Button type="button" variant="destructive" size="sm" disabled={busy} onClick={onRetrust}>
          {t("errors.hostKeyChangedRetrustBtn")}
        </Button>
      </>}
    >
      <dl className="grid min-w-0 grid-cols-1 gap-1 rounded-lg border p-3 text-xs">
        <dt className="text-muted-foreground">{t("errors.hostKeyChangedPinnedFp")}</dt>
        <dd className="mb-2 select-text break-all font-mono">{prompt.oldFp}</dd>
        <dt className="text-muted-foreground">{t("errors.hostKeyChangedPresentedFp")}</dt>
        <dd className="select-text break-all font-mono font-semibold text-destructive">{prompt.newFp}</dd>
      </dl>
      <p className="text-sm font-medium leading-relaxed">{t("errors.hostKeyChangedVerifyHint")}</p>
    </DecisionDialog>
  );
}

export interface SelfHostedFallbackPromptState {
  relayName: string;
  detail: string;
  targetLabel?: string;
  onApproveOnce: () => void;
}

interface SelfHostedFallbackConsentModalProps {
  prompt: SelfHostedFallbackPromptState | null;
  busy?: boolean;
  onApproveOnce: () => void;
  onOpenRelaySettings: () => void;
  onCancel: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
}

/**
 * Explicit user consent modal displayed when Direct P2P and the user's prioritized self-hosted
 * relay fail to connect. Never silently degrades to official/community relays without approval.
 */
export function SelfHostedFallbackConsentModal({
  prompt,
  busy = false,
  onApproveOnce,
  onOpenRelaySettings,
  onCancel,
  t,
}: SelfHostedFallbackConsentModalProps) {
  if (!prompt) return null;

  return (
    <DecisionDialog
      title={t("relayFallback.modalTitle")}
      description={t("relayFallback.modalDesc", {
        relay: prompt.relayName,
        target: prompt.targetLabel || t("relayFallback.defaultTargetLabel"),
      })}
      icon={Route}
      warning
      busy={busy}
      onCancel={onCancel}
      actions={<>
        <Button type="button" size="sm" className="w-full" disabled={busy} onClick={onApproveOnce}>
          {busy ? t("hosts.connectingBtn") : t("relayFallback.approveOnceBtn")}
        </Button>
        <Button type="button" variant="outline" size="sm" className="flex-1" disabled={busy} onClick={onOpenRelaySettings}>
          {t("relayFallback.openSettingsBtn")}
        </Button>
        <Button type="button" variant="outline" size="sm" className="flex-1" disabled={busy} data-initial-focus="" onClick={onCancel}>
          {t("app.cancel")}
        </Button>
      </>}
    >
      {prompt.detail && (
        <div className="max-h-24 select-text overflow-y-auto rounded-lg bg-muted p-3 text-sm">
          {localizeSelfHostedFallbackDetail(prompt.detail, t)}
        </div>
      )}
      <p className="text-sm leading-relaxed">{t("relayFallback.e2eeSafetyNote")}</p>
    </DecisionDialog>
  );
}
