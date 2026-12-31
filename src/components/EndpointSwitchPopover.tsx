import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Check,
  ChevronDown,
  Globe,
  Loader2,
  Network,
  Plus,
  RefreshCw,
  Route,
  Server,
  ShieldCheck,
  Sparkles,
  Wifi,
} from "lucide-react";
import { remoteApi } from "../api/remote";
import type {
  DeviceEndpointCandidate,
  DeviceEndpointKind,
  DirectEndpointProbeResult,
} from "../types/remote";
import { formatEndpointDisplayAddr, normalizeEndpointDialAddr } from "../utils/deviceEndpoints";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { cn } from "@/lib/utils";

type TranslateFn = (key: string, params?: Record<string, string | number>) => string;

export interface EndpointSelectionPayload {
  /** `null` means Auto Optimal; otherwise canonical `ip:port` / `[ipv6]:port` / hostname. */
  addr: string | null;
  forceRelay?: boolean;
  /** Defaults to `true` in pickers and `false` (or user-checked) in fallback retry dialogs. */
  persist?: boolean;
}

function kindBadgeLabel(t: TranslateFn, kind: DeviceEndpointKind): string {
  switch (kind) {
    case "lan":
      return "LAN";
    case "overlay":
      return "Overlay";
    case "ipv6":
      return "IPv6";
    case "wan":
      return "WAN";
    default:
      return t("endpointSwitch.kindCustom");
  }
}

function KindIcon({ kind, className }: { kind: DeviceEndpointKind; className?: string }) {
  switch (kind) {
    case "lan":
      return <Wifi className={className} />;
    case "overlay":
      return <Network className={className} />;
    case "ipv6":
      return <Globe className={className} />;
    case "wan":
      return <Route className={className} />;
    default:
      return <Server className={className} />;
  }
}

function matchesEndpointAddr(a: string | null | undefined, b: string | null | undefined, defaultPort?: number): boolean {
  if (!a || !b) return false;
  const na = normalizeEndpointDialAddr(a, defaultPort) ?? a.trim().toLowerCase();
  const nb = normalizeEndpointDialAddr(b, defaultPort) ?? b.trim().toLowerCase();
  return na.toLowerCase() === nb.toLowerCase();
}

export interface EndpointSwitchListProps {
  t: TranslateFn;
  candidates: DeviceEndpointCandidate[];
  defaultPort?: number;
  selectedAddr: string | null;
  isForceRelay?: boolean;
  liveRttMs?: number;
  autoProbeOnMount?: boolean;
  showAddCustom?: boolean;
  allowRelayOption?: boolean;
  variant?: "default" | "dark-hud";
  busy?: boolean;
  onSelect: (payload: EndpointSelectionPayload) => void;
  onAddCustomEndpoint?: (addr: string) => Promise<void> | void;
  onShowToast?: (msg: string) => void;
}

export function EndpointSwitchList({
  t,
  candidates,
  defaultPort = 17582,
  selectedAddr,
  isForceRelay = false,
  liveRttMs,
  autoProbeOnMount = false,
  showAddCustom = true,
  allowRelayOption = true,
  variant = "default",
  busy = false,
  onSelect,
  onAddCustomEndpoint,
  onShowToast,
}: EndpointSwitchListProps) {
  const isDarkHud = variant === "dark-hud";
  const [probing, setProbing] = useState(false);
  const [probeMap, setProbeMap] = useState<Record<string, DirectEndpointProbeResult>>({});
  const [customDraft, setCustomDraft] = useState("");
  const [addingCustom, setAddingCustom] = useState(false);

  const probeAddrs = useMemo(() => candidates.map((c) => c.addr), [candidates]);
  const probeKey = useMemo(() => probeAddrs.join("|"), [probeAddrs]);

  const runProbe = useCallback(async () => {
    if (probeAddrs.length === 0) return;
    setProbing(true);
    try {
      const results = await remoteApi.probeDirectEndpoints(probeAddrs, defaultPort, 1200);
      const next: Record<string, DirectEndpointProbeResult> = {};
      for (const item of results) {
        next[item.addr.toLowerCase()] = item;
      }
      setProbeMap(next);
    } catch {
      // ignore probe transport failures in unsupported environments
    } finally {
      setProbing(false);
    }
  }, [defaultPort, probeAddrs]);

  useEffect(() => {
    if (!autoProbeOnMount || !probeKey) return;
    let cancelled = false;
    setProbing(true);
    remoteApi
      .probeDirectEndpoints(probeAddrs, defaultPort, 1200)
      .then((results) => {
        if (cancelled) return;
        const next: Record<string, DirectEndpointProbeResult> = {};
        for (const item of results) {
          next[item.addr.toLowerCase()] = item;
        }
        setProbeMap(next);
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) setProbing(false);
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoProbeOnMount, probeKey, defaultPort]);

  const handleSubmitCustom = async () => {
    const raw = customDraft.trim();
    if (!raw || addingCustom) return;
    const normalized = normalizeEndpointDialAddr(raw, defaultPort);
    if (!normalized) {
      onShowToast?.(t("hosts.endpointInvalid"));
      return;
    }
    setAddingCustom(true);
    try {
      if (onAddCustomEndpoint) {
        await onAddCustomEndpoint(normalized);
      }
      setCustomDraft("");
      onSelect({ addr: normalized, forceRelay: false, persist: true });
    } catch {
      // caller reports toast
    } finally {
      setAddingCustom(false);
    }
  };

  const isAutoSelected = !isForceRelay && !selectedAddr;

  const rowBase = isDarkHud
    ? "w-full min-w-0 max-w-full overflow-hidden flex items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left text-xs transition-colors border"
    : "w-full min-w-0 max-w-full overflow-hidden flex items-center justify-between gap-2 rounded-md px-2.5 py-2 text-left text-xs transition-colors border";
  const rowActive = isDarkHud
    ? "border-sky-400/50 bg-sky-400/15 text-sky-50"
    : "border-primary/40 bg-primary/10 text-foreground";
  const rowIdle = isDarkHud
    ? "border-white/10 bg-white/5 text-zinc-200 hover:bg-white/10"
    : "border-border/70 bg-muted/30 text-foreground hover:bg-muted/70";
  const mutedText = isDarkHud ? "text-zinc-400" : "text-muted-foreground";

  return (
    <div className="flex w-full min-w-0 max-w-full flex-col gap-2 overflow-hidden">
      <div className="flex w-full min-w-0 items-center justify-between gap-2">
        <span className={cn("text-[11px] font-medium", mutedText)}>
          {t("endpointSwitch.listHeader")}
        </span>
        {candidates.length > 0 && (
          <button
            type="button"
            disabled={probing}
            onClick={() => void runProbe()}
            className={cn(
              "inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] transition-colors cursor-pointer disabled:opacity-50",
              isDarkHud
                ? "text-zinc-300 hover:bg-white/10"
                : "text-muted-foreground hover:bg-muted hover:text-foreground"
            )}
          >
            {probing ? (
              <Loader2 className="size-3 animate-spin" />
            ) : (
              <RefreshCw className="size-3" />
            )}
            {probing ? t("endpointSwitch.probingBtn") : t("endpointSwitch.probeBtn")}
          </button>
        )}
      </div>

      {/* Auto Optimal */}
      <button
        type="button"
        disabled={busy}
        onClick={() => onSelect({ addr: null, forceRelay: false })}
        className={cn(rowBase, isAutoSelected ? rowActive : rowIdle)}
      >
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <Sparkles className="size-3.5 shrink-0 opacity-80" />
          <div className="min-w-0">
            <div className="font-medium leading-tight">{t("endpointSwitch.autoOptimal")}</div>
            <div className={cn("text-[10.5px] leading-tight mt-0.5 truncate", mutedText)}>
              {t("endpointSwitch.autoOptimalDesc")}
            </div>
          </div>
        </div>
        {isAutoSelected && <Check className="size-3.5 shrink-0" />}
      </button>

      {/* Candidate direct endpoints */}
      {candidates.length > 0 ? (
        <div className="flex max-h-52 flex-col gap-1.5 overflow-y-auto pr-0.5">
          {candidates.map((cand) => {
            const active =
              !isForceRelay && matchesEndpointAddr(selectedAddr, cand.addr, defaultPort);
            const probe = probeMap[cand.addr.toLowerCase()];
            const browserUnsupported = probe?.error === "browser_unsupported";
            const liveRttRounded =
              liveRttMs != null && Number.isFinite(liveRttMs) && liveRttMs > 0
                ? Math.round(liveRttMs)
                : null;
            const probeOk = Boolean(probe?.reachable && probe.rtt_ms != null);
            const activeLiveFallback = Boolean(
              cand.isActive && liveRttRounded != null && !probeOk
            );
            const effectiveRttMs = probeOk
              ? (probe?.rtt_ms ?? 0)
              : activeLiveFallback
              ? (liveRttRounded ?? 0)
              : null;
            const probeErr = probe?.error ?? "";
            const rttText = activeLiveFallback
              ? `~${liveRttRounded} ms`
              : browserUnsupported
              ? null
              : probing && !probe
              ? t("endpointSwitch.probingShort")
              : probeOk
              ? `${probe?.rtt_ms} ms`
              : probe && !probe.reachable
              ? /timeout/i.test(probeErr)
                ? t("endpointSwitch.probeTimeout")
                : /refused/i.test(probeErr)
                ? t("endpointSwitch.probeRefused")
                : t("endpointSwitch.probeUnreachable")
              : null;
            const showHealthyDot = probeOk || activeLiveFallback;
            const rttTone = showHealthyDot
              ? (effectiveRttMs ?? 0) <= 30
                ? isDarkHud
                  ? "text-emerald-300"
                  : "text-emerald-600 dark:text-emerald-400"
                : isDarkHud
                ? "text-amber-300"
                : "text-amber-600 dark:text-amber-400"
              : mutedText;
            const rttTitle =
              !probeOk && probeErr && !browserUnsupported ? probeErr : undefined;

            return (
              <button
                key={cand.addr}
                type="button"
                disabled={busy}
                onClick={() => onSelect({ addr: cand.addr, forceRelay: false })}
                className={cn(rowBase, active ? rowActive : rowIdle)}
              >
                <div className="flex min-w-0 flex-1 items-center gap-2">
                  <KindIcon kind={cand.kind} className="size-3.5 shrink-0 opacity-75" />
                  <div className="flex min-w-0 flex-1 items-center gap-1.5">
                    <span className="truncate font-mono text-[11.5px] font-medium">
                      {cand.displayAddr}
                    </span>
                    <Badge
                      variant="secondary"
                      className={cn(
                        "shrink-0 px-1 py-0 text-[9.5px] leading-4",
                        isDarkHud && "bg-white/10 text-zinc-200 border-0"
                      )}
                    >
                      {kindBadgeLabel(t, cand.kind)}
                    </Badge>
                    {cand.isActive && (
                      <span
                        className={cn(
                          "shrink-0 text-[10px] font-medium",
                          isDarkHud
                            ? "text-emerald-300"
                            : "text-emerald-600 dark:text-emerald-400"
                        )}
                      >
                        {t("endpointSwitch.currentBadge")}
                      </span>
                    )}
                  </div>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  {rttText && (
                    <span
                      className={cn("font-mono text-[10.5px] tabular-nums", rttTone)}
                      title={rttTitle}
                    >
                      {showHealthyDot && (
                        <span
                          className={cn(
                            "mr-1 inline-block size-1.5 rounded-full align-middle",
                            (effectiveRttMs ?? 0) <= 30 ? "bg-emerald-500" : "bg-amber-500"
                          )}
                        />
                      )}
                      {rttText}
                    </span>
                  )}
                  {active && <Check className="size-3.5 shrink-0" />}
                </div>
              </button>
            );
          })}
        </div>
      ) : (
        <div className={cn("px-1 py-1.5 text-[11px]", mutedText)}>
          {t("endpointSwitch.noCandidatesHint")}
        </div>
      )}

      {/* Force Relay */}
      {allowRelayOption && (
        <button
          type="button"
          disabled={busy}
          onClick={() => onSelect({ addr: null, forceRelay: true })}
          className={cn(rowBase, isForceRelay ? rowActive : rowIdle)}
        >
          <div className="flex min-w-0 flex-1 items-center gap-2">
            <ShieldCheck className="size-3.5 shrink-0 opacity-80" />
            <div className="min-w-0">
              <div className="font-medium leading-tight">{t("endpointSwitch.forceRelay")}</div>
              <div className={cn("text-[10.5px] leading-tight mt-0.5 truncate", mutedText)}>
                {t("endpointSwitch.forceRelayDesc")}
              </div>
            </div>
          </div>
          {isForceRelay && <Check className="size-3.5 shrink-0" />}
        </button>
      )}

      {/* Add custom endpoint */}
      {showAddCustom && (
        <div
          className={cn(
            "flex w-full min-w-0 items-center gap-1.5 pt-1.5 border-t",
            isDarkHud ? "border-white/10" : "border-border/70"
          )}
        >
          <Input
            value={customDraft}
            disabled={addingCustom || busy}
            onChange={(e) => setCustomDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                void handleSubmitCustom();
              }
            }}
            placeholder={t("endpointSwitch.customPlaceholder")}
            aria-label={t("endpointSwitch.customPlaceholder")}
            className={cn(
              "h-7 min-w-0 flex-1 font-mono text-[11px]",
              isDarkHud &&
                "border-white/15 bg-white/5 text-zinc-100 placeholder:text-zinc-500"
            )}
          />
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={addingCustom || busy || !customDraft.trim()}
            onClick={() => void handleSubmitCustom()}
            className={cn(
              "h-7 shrink-0 px-2 text-[11px]",
              isDarkHud && "border-white/15 bg-white/10 text-zinc-100 hover:bg-white/20"
            )}
          >
            <Plus className="size-3" />
            {t("endpointSwitch.customUseBtn")}
          </Button>
        </div>
      )}
    </div>
  );
}

export interface EndpointSwitchPopoverProps {
  t: TranslateFn;
  candidates: DeviceEndpointCandidate[];
  defaultPort?: number;
  selectedAddr: string | null;
  isForceRelay?: boolean;
  liveRttMs?: number;
  variant?: "default" | "dark-hud";
  align?: "start" | "center" | "end";
  triggerClassName?: string;
  showAddCustom?: boolean;
  allowRelayOption?: boolean;
  busy?: boolean;
  onSelect: (payload: EndpointSelectionPayload) => void;
  onAddCustomEndpoint?: (addr: string) => Promise<void> | void;
  onShowToast?: (msg: string) => void;
}

export function EndpointSwitchPopover({
  t,
  candidates,
  defaultPort = 17582,
  selectedAddr,
  isForceRelay = false,
  liveRttMs,
  variant = "default",
  align = "end",
  triggerClassName,
  showAddCustom = true,
  allowRelayOption = true,
  busy = false,
  onSelect,
  onAddCustomEndpoint,
  onShowToast,
}: EndpointSwitchPopoverProps) {
  const [open, setOpen] = useState(false);
  const isDarkHud = variant === "dark-hud";

  const triggerLabel = isForceRelay
    ? t("endpointSwitch.forceRelay")
    : selectedAddr
    ? formatEndpointDisplayAddr(selectedAddr, defaultPort)
    : t("endpointSwitch.autoOptimalShort");

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          type="button"
          variant={isDarkHud ? "ghost" : "outline"}
          size="sm"
          className={cn(
            "h-7 max-w-full gap-1.5 px-2 text-xs font-normal",
            isDarkHud &&
              "border border-white/15 bg-white/8 text-zinc-100 hover:bg-white/15 hover:text-white",
            triggerClassName
          )}
        >
          <span className={cn("truncate", selectedAddr && !isForceRelay && "font-mono")}>
            {triggerLabel}
          </span>
          <ChevronDown className="size-3 shrink-0 opacity-70" />
        </Button>
      </PopoverTrigger>
      <PopoverContent
        align={align}
        sideOffset={6}
        collisionPadding={12}
        onPointerDown={(ev) => ev.stopPropagation()}
        onWheel={(ev) => ev.stopPropagation()}
        onTouchMove={(ev) => ev.stopPropagation()}
        className={cn(
          "z-[140] w-[310px] max-w-[calc(100vw-24px)] max-h-[min(420px,var(--radix-popover-content-available-height,420px))] overflow-y-auto overscroll-contain touch-pan-y p-3",
          isDarkHud &&
            "border-white/15 bg-zinc-950/95 text-zinc-100 backdrop-blur-xl shadow-2xl"
        )}
      >
        <EndpointSwitchList
          t={t}
          candidates={candidates}
          defaultPort={defaultPort}
          selectedAddr={selectedAddr}
          isForceRelay={isForceRelay}
          liveRttMs={liveRttMs}
          autoProbeOnMount={open}
          showAddCustom={showAddCustom}
          allowRelayOption={allowRelayOption}
          variant={variant}
          busy={busy}
          onSelect={(payload) => {
            setOpen(false);
            onSelect({ ...payload, persist: payload.persist ?? true });
          }}
          onAddCustomEndpoint={onAddCustomEndpoint}
          onShowToast={onShowToast}
        />
      </PopoverContent>
    </Popover>
  );
}

export interface ConnectRouteFallbackDialogProps {
  t: TranslateFn;
  open: boolean;
  deviceTitle: string;
  errorText: string;
  failedPinnedAddr: string | null;
  candidates: DeviceEndpointCandidate[];
  defaultPort?: number;
  currentPinnedAddr: string | null;
  isForceRelay?: boolean;
  onRetryWith: (payload: EndpointSelectionPayload) => void;
  onAddCustomEndpoint?: (addr: string) => Promise<void> | void;
  onClose: () => void;
  onShowToast?: (msg: string) => void;
}

export function ConnectRouteFallbackDialog({
  t,
  open,
  deviceTitle,
  errorText,
  failedPinnedAddr,
  candidates,
  defaultPort = 17582,
  currentPinnedAddr,
  isForceRelay = false,
  onRetryWith,
  onAddCustomEndpoint,
  onClose,
  onShowToast,
}: ConnectRouteFallbackDialogProps) {
  const [rememberPref, setRememberPref] = useState(false);

  useEffect(() => {
    if (open) {
      setRememberPref(false);
    }
  }, [open]);

  const cleanFailedAddr = failedPinnedAddr
    ? formatEndpointDisplayAddr(failedPinnedAddr, defaultPort)
    : null;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) onClose();
      }}
    >
      <DialogContent className="w-[calc(100vw-2rem)] max-w-[420px] min-w-0 grid-cols-1 gap-4 overflow-x-hidden max-h-[calc(100dvh-2rem)] overflow-y-auto p-4 sm:p-6">
        <DialogHeader className="min-w-0">
          <DialogTitle className="pr-7 break-words">
            {cleanFailedAddr
              ? t("endpointSwitch.fallbackTitlePinned", { device: deviceTitle })
              : t("endpointSwitch.fallbackTitle", { device: deviceTitle })}
          </DialogTitle>
          <DialogDescription className="break-words">
            {errorText}
          </DialogDescription>
        </DialogHeader>

        {cleanFailedAddr && (
          <Button
            type="button"
            className="w-full max-w-full min-w-0 justify-center gap-2"
            onClick={() => {
              onClose();
              onRetryWith({ addr: null, forceRelay: false, persist: true });
            }}
          >
            <Sparkles className="size-4 shrink-0" />
            <span className="truncate">{t("endpointSwitch.switchBackAutoRetryBtn")}</span>
          </Button>
        )}

        <EndpointSwitchList
          t={t}
          candidates={candidates}
          defaultPort={defaultPort}
          selectedAddr={currentPinnedAddr}
          isForceRelay={isForceRelay}
          autoProbeOnMount={open}
          showAddCustom={Boolean(onAddCustomEndpoint)}
          allowRelayOption
          onSelect={(payload) => {
            onClose();
            onRetryWith({
              addr: payload.addr,
              forceRelay: payload.forceRelay,
              persist: rememberPref,
            });
          }}
          onAddCustomEndpoint={onAddCustomEndpoint}
          onShowToast={onShowToast}
        />

        <div className="flex min-w-0 items-center gap-2 pt-1">
          <Checkbox
            id="ku-remember-endpoint-pref"
            checked={rememberPref}
            onCheckedChange={(checked) => setRememberPref(checked === true)}
          />
          <Label
            htmlFor="ku-remember-endpoint-pref"
            className="min-w-0 cursor-pointer text-xs font-normal leading-snug text-muted-foreground break-words"
          >
            {t("endpointSwitch.rememberPrefLabel")}
          </Label>
        </div>

        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            {t("common.cancel")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
