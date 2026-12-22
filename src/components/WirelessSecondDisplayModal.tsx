import { useEffect, useState } from "react";
import type { ConnectedHostView, MeshNodeSummary, RemoteTargetSummary } from "../types/remote";
import type { DesktopTouchMode } from "../utils/kukuDesktopInput";
import { MonitorSmartphone, X } from "lucide-react";
import { DecisionDialog } from "./DecisionDialog";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Checkbox } from "@/components/ui/checkbox";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";

export interface WirelessDesktopHostOption {
  id: string;
  name: string;
  osPlatform: string;
  online: boolean;
  connectedHost?: ConnectedHostView;
  cloudNode?: MeshNodeSummary;
  virtualDisplayReady: boolean | null;
  supportsHideHostCursor: boolean;
}

const DESKTOP_NODE_KINDS = new Set([
  "windows_desktop",
  "mac_os_desktop",
  "linux_desktop",
]);

function isExcludedNonDesktopKind(kind?: string | null): boolean {
  return (
    kind === "android_device" ||
    kind === "kuku_vm_instance" ||
    kind === "linux_server" ||
    kind === "harmony_os_mobile" ||
    kind === "harmony_os_desktop"
  );
}

function isDesktopOsName(osPlatform: string): boolean {
  const p = osPlatform.toLowerCase();
  if (p.includes("android") || p.includes("ios") || p.includes("iphone") || p.includes("ipad") || p.includes("harmony") || p.includes("ohos")) {
    return false;
  }
  return p.includes("win") || p.includes("mac") || p.includes("darwin") || p.includes("linux");
}

export function isDesktopTargetSecondDisplayEligible(
  target: RemoteTargetSummary | null | undefined
): boolean {
  if (!target) return false;
  const kind = target.capabilities.node_kind;
  if (isExcludedNonDesktopKind(kind)) return false;
  if (target.capabilities.android?.supports_vm_lifecycle) return false;
  const isDesktopKind = DESKTOP_NODE_KINDS.has(kind) || Boolean(target.capabilities.desktop);
  if (!isDesktopKind) return false;
  return target.capabilities.desktop?.supports_virtual_display !== false;
}

export function isConnectedHostSecondDisplayEligible(host: ConnectedHostView): boolean {
  if (!isDesktopOsName(host.host_platform)) return false;
  if (
    host.targets.some(
      (tg) =>
        tg.capabilities.node_kind === "kuku_vm_instance" ||
        tg.capabilities.android?.supports_vm_lifecycle
    )
  ) {
    return false;
  }
  if (host.targets.length === 0) {
    return true;
  }
  return host.targets.some((tg) => isDesktopTargetSecondDisplayEligible(tg));
}

export function isMeshNodeSecondDisplayEligible(node: MeshNodeSummary): boolean {
  if (isExcludedNonDesktopKind(node.node_kind)) return false;
  if (!isDesktopOsName(node.os_platform)) return false;
  if (
    node.targets.some(
      (tg) =>
        tg.capabilities.node_kind === "kuku_vm_instance" ||
        tg.capabilities.android?.supports_vm_lifecycle
    )
  ) {
    return false;
  }
  if (node.targets.length > 0) {
    return node.targets.some((tg) => isDesktopTargetSecondDisplayEligible(tg));
  }
  return DESKTOP_NODE_KINDS.has(node.node_kind);
}

export function buildEligibleSecondDisplayHosts(
  hosts: ConnectedHostView[],
  cloudNodes: MeshNodeSummary[],
  selfDeviceId?: string | null
): WirelessDesktopHostOption[] {
  const out: WirelessDesktopHostOption[] = [];
  const seen = new Set<string>();

  for (const h of hosts) {
    if (!h.connected) continue;
    if (selfDeviceId && h.host_id === selfDeviceId) continue;
    if (!isConnectedHostSecondDisplayEligible(h)) continue;
    seen.add(h.host_id);
    const primary = h.targets.find((tg) => isDesktopTargetSecondDisplayEligible(tg)) ?? h.targets[0];
    const readyRaw = primary?.capabilities.desktop?.virtual_display_ready;
    out.push({
      id: h.host_id,
      name: h.host_name,
      osPlatform: h.host_platform,
      online: true,
      connectedHost: h,
      virtualDisplayReady: readyRaw === undefined ? null : readyRaw,
      supportsHideHostCursor: primary?.capabilities.desktop?.supports_hide_host_cursor !== false,
    });
  }

  for (const n of cloudNodes) {
    if (seen.has(n.device_id)) continue;
    if (selfDeviceId && n.device_id === selfDeviceId) continue;
    if (!n.online || n.krp_port <= 0) continue;
    if (!isMeshNodeSecondDisplayEligible(n)) continue;
    seen.add(n.device_id);
    const primary = n.targets.find((tg) => isDesktopTargetSecondDisplayEligible(tg)) ?? n.targets[0];
    const readyRaw = primary?.capabilities.desktop?.virtual_display_ready;
    out.push({
      id: n.device_id,
      name: n.display_name,
      osPlatform: n.os_platform,
      online: n.online,
      cloudNode: n,
      virtualDisplayReady: readyRaw === undefined ? null : readyRaw,
      supportsHideHostCursor: primary?.capabilities.desktop?.supports_hide_host_cursor !== false,
    });
  }

  return out;
}

export function shouldAutoEnableHiDpi(isMacHost = false): boolean {
  if (isMacHost) return true;
  if (typeof window === "undefined") return true;
  return (window.devicePixelRatio || 1) >= 1.25;
}

export function computeMatchedSecondDisplayResolution(isMacHost = false): {
  width: number;
  height: number;
  hiDpi: boolean;
} {
  if (typeof window === "undefined" || !window.screen) {
    return { width: 1920, height: 1080, hiDpi: shouldAutoEnableHiDpi(isMacHost) };
  }
  const dpr = Math.min(4, Math.max(1, window.devicePixelRatio || 1));
  const winW = window.innerWidth || window.screen.width || 1280;
  const winH = window.innerHeight || window.screen.height || 720;
  if (Math.min(winW, winH) >= 540) {
    let w = winW * dpr;
    let h = winH * dpr;
    if (w > 3840 || h > 3840) {
      const scale = Math.min(3840 / w, 3840 / h);
      w *= scale;
      h *= scale;
    }
    const evenW = Math.max(800, Math.min(3840, Math.round(w / 2) * 2));
    const evenH = Math.max(600, Math.min(3840, Math.round(h / 2) * 2));
    return { width: evenW, height: evenH, hiDpi: shouldAutoEnableHiDpi(isMacHost) };
  }
  const rawW = Math.max(window.screen.width || 1280, window.screen.height || 720) * dpr;
  const rawH = Math.min(window.screen.width || 1280, window.screen.height || 720) * dpr;
  let w = rawW;
  let h = rawH;
  if (w > 3840 || h > 2400) {
    const scale = Math.min(3840 / w, 2400 / h);
    w *= scale;
    h *= scale;
  }
  const evenW = Math.max(1280, Math.min(3840, Math.round(w / 2) * 2));
  const evenH = Math.max(720, Math.min(2400, Math.round(h / 2) * 2));
  return { width: evenW, height: evenH, hiDpi: shouldAutoEnableHiDpi(isMacHost) };
}

export interface WirelessSecondDisplayLaunchParams {
  option: WirelessDesktopHostOption;
  width: number;
  height: number;
  refreshRate: number;
  hiDpi: boolean;
  touchMode: DesktopTouchMode;
  hidePhysicalCursor: boolean;
}

interface WirelessSecondDisplayModalProps {
  open: boolean;
  onClose: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
  options: WirelessDesktopHostOption[];
  initialHostId?: string | null;
  isMobile: boolean;
  busy: boolean;
  error?: string | null;
  onDismissError?: () => void;
  onOpenRemoteDesktop?: (option: WirelessDesktopHostOption) => Promise<void> | void;
  onEnableAndConnect: (params: WirelessSecondDisplayLaunchParams) => Promise<void> | void;
}

export function WirelessSecondDisplayModal(props: WirelessSecondDisplayModalProps) {
  const {
    open,
    onClose,
    t,
    options,
    initialHostId,
    isMobile,
    busy,
    error,
    onDismissError,
    onOpenRemoteDesktop,
    onEnableAndConnect,
  } = props;

  const [matched, setMatched] = useState(() => computeMatchedSecondDisplayResolution());

  useEffect(() => {
    if (typeof window === "undefined") return;
    const updateMatched = () => {
      setMatched(computeMatchedSecondDisplayResolution());
    };
    updateMatched();
    window.addEventListener("resize", updateMatched);
    window.addEventListener("orientationchange", updateMatched);
    return () => {
      window.removeEventListener("resize", updateMatched);
      window.removeEventListener("orientationchange", updateMatched);
    };
  }, [open]);
  const [selectedHostId, setSelectedHostId] = useState<string>("");
  const [presetKey, setPresetKey] = useState<"match" | "1080p" | "1440p" | "2160p">("match");
  const [refreshRate, setRefreshRate] = useState<60 | 120>(60);
  const [hiDpi, setHiDpi] = useState<boolean>(matched.hiDpi);
  const [hiDpiTouched, setHiDpiTouched] = useState<boolean>(false);
  const [touchMode, setTouchMode] = useState<DesktopTouchMode>(isMobile ? "touch" : "trackpad");
  const [hidePhysicalCursor, setHidePhysicalCursor] = useState<boolean>(false);
  const [copiedError, setCopiedError] = useState<boolean>(false);

  useEffect(() => {
    setCopiedError(false);
  }, [error, open]);

  useEffect(() => {
    if (!open) return;
    if (initialHostId && options.some((o) => o.id === initialHostId)) {
      setSelectedHostId(initialHostId);
    } else if (!options.some((o) => o.id === selectedHostId)) {
      setSelectedHostId(options[0]?.id ?? "");
    }
  }, [open, initialHostId, options, selectedHostId]);

  useEffect(() => {
    if (!open || hiDpiTouched) return;
    const opt = options.find((o) => o.id === selectedHostId) ?? options[0] ?? null;
    const isMacOpt = Boolean(
      opt && /mac|darwin/i.test(opt.osPlatform)
    );
    setHiDpi(shouldAutoEnableHiDpi(isMacOpt));
  }, [open, hiDpiTouched, options, selectedHostId]);

  if (!open) return null;

  const selectedOption = options.find((o) => o.id === selectedHostId) ?? options[0] ?? null;
  const resolvedDims =
    presetKey === "1080p"
      ? { width: 1920, height: 1080 }
      : presetKey === "1440p"
      ? { width: 2560, height: 1440 }
      : presetKey === "2160p"
      ? { width: 3840, height: 2160 }
      : { width: matched.width, height: matched.height };
  const isWindowsHost = Boolean(
    selectedOption && selectedOption.osPlatform.toLowerCase().includes("win")
  );
  const isNotReady = selectedOption?.virtualDisplayReady === false;

  return (
    <DecisionDialog icon={MonitorSmartphone} title={t("secondDisplay.title")}
      description={t("secondDisplay.subtitle")} busy={busy} onCancel={onClose}
      actions={<>
        <Button type="button" variant="outline" disabled={busy} onClick={onClose}>{t("common.cancel")}</Button>
        {selectedOption && (
          <Button type="button" disabled={busy}
            onClick={() => {
              void onEnableAndConnect({
                option: selectedOption,
                width: resolvedDims.width,
                height: resolvedDims.height,
                refreshRate,
                hiDpi,
                touchMode,
                hidePhysicalCursor,
              });
            }}
          >
            {busy
              ? isWindowsHost && isNotReady
                ? t("secondDisplay.installingConnectingBtn")
                : t("secondDisplay.connectingBtn")
              : t("secondDisplay.enableConnectBtn")}
          </Button>
        )}
      </>}
    >
      <Button type="button" variant="ghost" size="icon-sm" className="absolute top-3 right-3"
        aria-label={t("common.cancel")} disabled={busy} onClick={onClose}>
        <X />
      </Button>
      {error && error.trim() && (
        <div role="alert" className="space-y-2 rounded-lg border border-destructive/30 p-3 text-sm">
          <div className="flex flex-wrap items-center gap-2">
            <strong className="mr-auto text-destructive">{t("secondDisplay.errorTitle")}</strong>
            <Button type="button" size="xs" variant="outline"
              onClick={() => {
                if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
                  void navigator.clipboard
                    .writeText(error)
                    .then(() => setCopiedError(true))
                    .catch(() => {});
                }
              }}
            >
              {copiedError ? t("secondDisplay.copiedErrorBtn") : t("secondDisplay.copyErrorBtn")}
            </Button>
            <Button type="button" variant="ghost" size="icon-xs"
              aria-label={t("common.close")} onClick={() => onDismissError?.()}>
              <X />
            </Button>
          </div>
          <p className="max-h-28 select-text overflow-auto whitespace-pre-wrap leading-relaxed">{error}</p>
          {selectedOption && onOpenRemoteDesktop && (
            <Button type="button" variant="outline" className="h-auto min-h-8 max-w-full whitespace-normal"
              disabled={busy} onClick={() => { void onOpenRemoteDesktop(selectedOption); }}>
              {t("secondDisplay.openRemoteToAuthBtn")}
            </Button>
          )}
        </div>
      )}
      {options.length === 0 ? (
        <p className="rounded-md border p-4 text-sm">{t("secondDisplay.noDesktopHint")}</p>
      ) : (
        <>
          <div className="grid min-w-0 gap-2">
            <Label htmlFor="ku-secondary-target">{t("secondDisplay.hostLabel")}</Label>
            <Select value={selectedOption?.id ?? ""} disabled={busy} onValueChange={value => {
              setSelectedHostId(value);
              onDismissError?.();
            }}>
              <SelectTrigger id="ku-secondary-target" className="w-full" data-initial-focus="">
                <SelectValue />
              </SelectTrigger>
              <SelectContent className="z-[101]">
                {options.map(opt => (
                  <SelectItem key={opt.id} value={opt.id}>{opt.name} ({opt.osPlatform})</SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          {isNotReady && (
            <div role="status" className="rounded-lg border bg-muted/60 p-3 text-sm leading-relaxed">
              <strong>{isWindowsHost ? t("secondDisplay.driverAutoSetupTitle") : t("secondDisplay.driverNoticeTitle")}</strong>
              <p className="mt-1 text-muted-foreground">{isWindowsHost
                ? t("secondDisplay.driverNoticeWindows")
                : t("secondDisplay.driverNoticeGeneric")}</p>
            </div>
          )}
          <div className="grid gap-2">
            <span className="text-sm font-medium" id="ku-secondary-size">{t("secondDisplay.resolutionLabel")}</span>
            <ToggleGroup type="single" variant="outline" aria-labelledby="ku-secondary-size" className="ku-display-options"
              value={presetKey} onValueChange={value => {
                if (value === "match" || value === "1080p" || value === "1440p" || value === "2160p") setPresetKey(value);
              }}>
              <ToggleGroupItem value="match">
                <span>{t("secondDisplay.presetMatchDevice")}</span>
                <span className="text-xs">{matched.width}×{matched.height}</span>
              </ToggleGroupItem>
              <ToggleGroupItem value="1080p">1080P<span className="text-xs">1920×1080</span></ToggleGroupItem>
              <ToggleGroupItem value="1440p">2K<span className="text-xs">2560×1440</span></ToggleGroupItem>
              <ToggleGroupItem value="2160p">4K<span className="text-xs">3840×2160</span></ToggleGroupItem>
            </ToggleGroup>
          </div>
          <div className="ku-display-choice">
            <span id="ku-secondary-refresh">{t("secondDisplay.refreshRateLabel")}</span>
            <ToggleGroup type="single" variant="outline" aria-labelledby="ku-secondary-refresh"
              value={String(refreshRate)} onValueChange={value => {
                if (value === "60" || value === "120") setRefreshRate(value === "60" ? 60 : 120);
              }}>
              <ToggleGroupItem value="60">60Hz</ToggleGroupItem>
              <ToggleGroupItem value="120">120Hz</ToggleGroupItem>
            </ToggleGroup>
          </div>
          <div className="ku-display-choice">
            <span id="ku-secondary-pointer">{t("secondDisplay.pointerModeLabel")}</span>
            <ToggleGroup type="single" variant="outline" aria-labelledby="ku-secondary-pointer"
              value={touchMode} onValueChange={value => {
                if (value === "touch" || value === "trackpad") setTouchMode(value);
              }}>
              <ToggleGroupItem value="touch">{t("secondDisplay.modeTouch")}</ToggleGroupItem>
              <ToggleGroupItem value="trackpad">{t("secondDisplay.modeAbsolute")}</ToggleGroupItem>
            </ToggleGroup>
          </div>
          <Label className="items-start leading-snug">
            <Checkbox checked={hiDpi} onCheckedChange={checked => {
              setHiDpiTouched(true);
              setHiDpi(checked === true);
            }} />
            {t("secondDisplay.hiDpiLabel")}
          </Label>
          {selectedOption?.supportsHideHostCursor && (
            <Label className="items-start leading-snug">
              <Checkbox checked={hidePhysicalCursor} onCheckedChange={checked => setHidePhysicalCursor(checked === true)} />
              {t("secondDisplay.hideHostCursorLabel")}
            </Label>
          )}
        </>
      )}
    </DecisionDialog>
  );
}
