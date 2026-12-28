import { useEffect, useMemo, useState } from "react";
import { MonitorUp, Copy, Check, ExternalLink } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Switch } from "@/components/ui/switch";
import { copyTextSafe } from "../api/remote";
import { useI18n } from "../i18n";
import type { DesktopTouchMode } from "../utils/kukuDesktopInput";
import {
  STANDARD_SECOND_DISPLAY_PRESETS,
  computeMatchedSecondDisplayResolution,
  shouldAutoEnableHiDpi,
  type WirelessDesktopHostOption,
  type WirelessSecondDisplayLaunchParams,
} from "../utils/secondDisplayEligibility";

export interface WirelessSecondDisplayModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  hosts: WirelessDesktopHostOption[];
  initialHostId?: string | null;
  busy?: boolean;
  error?: string | null;
  isTouchDevice?: boolean;
  onLaunch: (params: WirelessSecondDisplayLaunchParams) => void | Promise<void>;
  onOpenRemoteDesktop?: (option: WirelessDesktopHostOption) => void | Promise<void>;
}

export function WirelessSecondDisplayModal({
  open,
  onOpenChange,
  hosts,
  initialHostId,
  busy = false,
  error = null,
  isTouchDevice = false,
  onLaunch,
  onOpenRemoteDesktop,
}: WirelessSecondDisplayModalProps) {
  const { t } = useI18n();
  const [selectedHostId, setSelectedHostId] = useState<string>("");
  const [presetKey, setPresetKey] = useState<string>("match");
  const [refreshRate, setRefreshRate] = useState<number>(60);
  const [touchMode, setTouchMode] = useState<DesktopTouchMode>(
    isTouchDevice ? "touch" : "trackpad"
  );
  const [hiDpi, setHiDpi] = useState<boolean>(() => shouldAutoEnableHiDpi(false));
  const [hidePhysicalCursor, setHidePhysicalCursor] = useState<boolean>(false);
  const [errorCopied, setErrorCopied] = useState<boolean>(false);

  useEffect(() => {
    if (!open) return;
    const preferred =
      (initialHostId && hosts.some((h) => h.id === initialHostId) ? initialHostId : "") ||
      hosts[0]?.id ||
      "";
    setSelectedHostId(preferred);
    setErrorCopied(false);
  }, [open, initialHostId, hosts]);

  const selectedOption = useMemo(
    () => hosts.find((h) => h.id === selectedHostId) ?? hosts[0] ?? null,
    [hosts, selectedHostId]
  );

  const isMacHost = Boolean(
    selectedOption && /mac|darwin/i.test(selectedOption.osPlatform)
  );
  const isWindowsHost = Boolean(
    selectedOption && /win/i.test(selectedOption.osPlatform)
  );

  useEffect(() => {
    if (selectedOption) {
      setHiDpi(shouldAutoEnableHiDpi(isMacHost));
    }
  }, [selectedOption?.id, isMacHost]);

  const matchedRes = useMemo(
    () => computeMatchedSecondDisplayResolution(isMacHost),
    [isMacHost]
  );

  const resolvedResolution = useMemo(() => {
    if (presetKey === "match") {
      return { width: matchedRes.width, height: matchedRes.height };
    }
    const [wStr, hStr] = presetKey.split("x");
    const w = Number.parseInt(wStr || "1920", 10) || 1920;
    const h = Number.parseInt(hStr || "1080", 10) || 1080;
    return { width: w, height: h };
  }, [presetKey, matchedRes.width, matchedRes.height]);

  const needsDriverProvision =
    selectedOption !== null && selectedOption.virtualDisplayReady === false;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="w-[min(calc(100dvw-24px),36rem)] max-w-xl sm:max-w-xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <MonitorUp className="size-4 text-primary" />
            <span>{t("secondDisplay.title")}</span>
          </DialogTitle>
          <DialogDescription>{t("secondDisplay.subtitle")}</DialogDescription>
        </DialogHeader>

        {hosts.length === 0 ? (
          <div className="rounded-xl border border-border/70 bg-muted/40 px-4 py-6 text-center text-xs leading-relaxed text-muted-foreground">
            {t("secondDisplay.noDesktopHint")}
          </div>
        ) : (
          <div className="flex flex-col gap-3.5 py-1">
            <div className="flex flex-col gap-1.5">
              <label className="text-xs font-semibold text-foreground">
                {t("secondDisplay.hostLabel")}
              </label>
              <select
                className="h-9 w-full rounded-lg border border-input bg-background px-3 text-xs text-foreground outline-none focus:ring-2 focus:ring-ring/40"
                value={selectedOption?.id ?? ""}
                disabled={busy}
                onChange={(e) => setSelectedHostId(e.target.value)}
              >
                {hosts.map((h) => (
                  <option key={h.id} value={h.id}>
                    {h.name} ({h.osPlatform})
                  </option>
                ))}
              </select>
            </div>

            {needsDriverProvision && (
              <div className="rounded-xl border border-amber-500/35 bg-amber-500/10 px-3.5 py-2.5 text-xs leading-relaxed text-foreground">
                <div className="font-semibold">
                  {isWindowsHost
                    ? t("secondDisplay.driverAutoSetupTitle")
                    : t("secondDisplay.driverNoticeTitle")}
                </div>
                <div className="mt-1 text-[11.5px] text-muted-foreground">
                  {isWindowsHost
                    ? t("secondDisplay.driverNoticeWindows")
                    : t("secondDisplay.driverNoticeGeneric")}
                </div>
              </div>
            )}

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="flex flex-col gap-1.5">
                <label className="text-xs font-semibold text-foreground">
                  {t("secondDisplay.resolutionLabel")}
                </label>
                <select
                  className="h-9 w-full rounded-lg border border-input bg-background px-3 text-xs text-foreground outline-none focus:ring-2 focus:ring-ring/40"
                  value={presetKey}
                  disabled={busy}
                  onChange={(e) => setPresetKey(e.target.value)}
                >
                  <option value="match">
                    {t("secondDisplay.presetMatchDevice")} ({matchedRes.width}×{matchedRes.height})
                  </option>
                  {STANDARD_SECOND_DISPLAY_PRESETS.map(([w, h]) => (
                    <option key={`${w}x${h}`} value={`${w}x${h}`}>
                      {w} × {h}
                    </option>
                  ))}
                </select>
              </div>

              <div className="flex flex-col gap-1.5">
                <label className="text-xs font-semibold text-foreground">
                  {t("secondDisplay.refreshRateLabel")}
                </label>
                <select
                  className="h-9 w-full rounded-lg border border-input bg-background px-3 text-xs text-foreground outline-none focus:ring-2 focus:ring-ring/40"
                  value={String(refreshRate)}
                  disabled={busy}
                  onChange={(e) => setRefreshRate(Number(e.target.value) === 120 ? 120 : 60)}
                >
                  <option value="60">60 Hz</option>
                  <option value="120">120 Hz</option>
                </select>
              </div>
            </div>

            {isTouchDevice && (
              <div className="flex flex-col gap-1.5">
                <label className="text-xs font-semibold text-foreground">
                  {t("secondDisplay.pointerModeLabel")}
                </label>
                <div className="grid grid-cols-2 gap-2">
                  <Button
                    type="button"
                    size="sm"
                    variant={touchMode === "touch" ? "default" : "outline"}
                    disabled={busy}
                    onClick={() => setTouchMode("touch")}
                  >
                    {t("secondDisplay.modeTouch")}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant={touchMode === "trackpad" ? "default" : "outline"}
                    disabled={busy}
                    onClick={() => setTouchMode("trackpad")}
                  >
                    {t("secondDisplay.modeAbsolute")}
                  </Button>
                </div>
              </div>
            )}

            <div className="flex flex-col gap-2 rounded-xl border border-border/70 bg-muted/25 p-3">
              <label className="flex cursor-pointer items-center justify-between gap-3">
                <span className="text-xs font-medium text-foreground">
                  {t("secondDisplay.hiDpiLabel")}
                </span>
                <Switch checked={hiDpi} disabled={busy} onCheckedChange={setHiDpi} />
              </label>

              {selectedOption?.supportsHideHostCursor && (
                <label className="flex cursor-pointer items-center justify-between gap-3 border-t border-border/50 pt-2">
                  <span className="text-xs font-medium text-foreground">
                    {t("secondDisplay.hideHostCursorLabel")}
                  </span>
                  <Switch
                    checked={hidePhysicalCursor}
                    disabled={busy}
                    onCheckedChange={setHidePhysicalCursor}
                  />
                </label>
              )}
            </div>

            {error && (
              <div
                role="alert"
                className="flex flex-col gap-2 rounded-xl border border-destructive/40 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive"
              >
                <div className="font-semibold">{t("secondDisplay.errorTitle")}</div>
                <div className="whitespace-pre-wrap break-words text-[11.5px] leading-relaxed">
                  {error}
                </div>
                <div className="flex flex-wrap items-center gap-2 pt-0.5">
                  {selectedOption && onOpenRemoteDesktop && (
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      className="h-7 gap-1 text-[11px]"
                      disabled={busy}
                      onClick={() => void onOpenRemoteDesktop(selectedOption)}
                    >
                      <ExternalLink className="size-3" />
                      {t("secondDisplay.openRemoteToAuthBtn")}
                    </Button>
                  )}
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    className="h-7 gap-1 text-[11px]"
                    onClick={() => {
                      void copyTextSafe(error).then((ok) => {
                        if (ok) {
                          setErrorCopied(true);
                          window.setTimeout(() => setErrorCopied(false), 2000);
                        }
                      });
                    }}
                  >
                    {errorCopied ? <Check className="size-3" /> : <Copy className="size-3" />}
                    {errorCopied
                      ? t("secondDisplay.copiedErrorBtn")
                      : t("secondDisplay.copyErrorBtn")}
                  </Button>
                </div>
              </div>
            )}
          </div>
        )}

        <DialogFooter className="gap-2 sm:justify-end">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={busy}
            onClick={() => onOpenChange(false)}
          >
            {t("common.cancel")}
          </Button>
          {selectedOption && (
            <Button
              type="button"
              size="sm"
              disabled={busy}
              onClick={() =>
                void onLaunch({
                  option: selectedOption,
                  width: resolvedResolution.width,
                  height: resolvedResolution.height,
                  refreshRate,
                  hiDpi,
                  touchMode,
                  hidePhysicalCursor:
                    selectedOption.supportsHideHostCursor && hidePhysicalCursor,
                })
              }
            >
              {busy
                ? needsDriverProvision
                  ? t("secondDisplay.installingConnectingBtn")
                  : t("secondDisplay.connectingBtn")
                : t("secondDisplay.enableConnectBtn")}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
