import { ChevronDown, ChevronUp, EyeOff, MonitorDot, ShieldAlert } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useCallback, useEffect, useRef, useState } from "react";
import { capturePointerSafe, listenHostEvent as listen, remoteApi } from "../api/remote";
import {
  formatControllerActivityText,
  HOST_GUARD_COLLAPSE_RESIZE_GRACE_MS,
  resolveGuardCollapseFromViewport,
  resolveGuardCollapseOnStatusUpdate,
} from "../utils/hostGuardCollapseState";
export { formatControllerActivityText };
import {
  HOST_GUARD_HIDE_PAUSE_BTN_STORAGE_KEY,
  HOST_GUARD_PREFS_EVENT,
  HOST_GUARD_PREFS_LOCAL_EVENT,
  readHideGuardPauseHostBtn,
  type HostGuardPreferencesPayload,
} from "../utils/hostGuardPreferences";
import {
  PLUGIN_ACTIVE_THEME_STORAGE_KEY,
  PLUGIN_HOST_GUARD_STYLE_LOCAL_EVENT,
  PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY,
  readPersistedHostGuardStyle,
  readPersistedPluginThemeSnapshot,
  type RuntimeHostGuardStyle,
} from "../plugins/pluginRuntimeBus";
import { resolveIncomingControllerTransport } from "../utils/lanTransport";
import type {
  ActiveControllerSessionView,
  AgentHostStatusView,
  PendingControlApprovalView,
} from "../types/remote";

type TranslateFn = (key: string, params?: Record<string, string | number>) => string;

function formatElapsedClock(connectedAtMs: number, nowMs: number): string {
  const sec = Math.max(0, Math.floor((nowMs - connectedAtMs) / 1000));
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  if (h > 0) {
    return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function stripLeadingEmoji(text: string): string {
  return text.replace(/^[^\p{L}\p{N}]+/u, "").trim() || text;
}

function resolveCurrentTheme(): "light" | "dark" {
  if (typeof window !== "undefined") {
    const attr = document.documentElement.getAttribute("data-theme");
    if (attr === "light" || attr === "dark") return attr;
    const saved = window.localStorage.getItem("kuku-remote-theme");
    if (saved === "light" || saved === "dark") return saved;
  }
  return "light";
}

function buildGuardInlineCssVars(style: RuntimeHostGuardStyle | null): React.CSSProperties {
  if (!style) return {};
  const vars: Record<string, string> = {};
  if (style.background) vars["--ku-guard-bg"] = style.background;
  if (style.foreground) vars["--ku-guard-fg"] = style.foreground;
  if (style.mutedForeground) vars["--ku-guard-muted-fg"] = style.mutedForeground;
  if (style.borderColor) vars["--ku-guard-border-color"] = style.borderColor;
  if (style.borderWidthPx !== undefined) {
    vars["--ku-guard-border-width"] = `${style.borderWidthPx}px`;
  }
  if (style.borderRadiusPx !== undefined) {
    vars["--ku-guard-radius"] = `${style.borderRadiusPx}px`;
  }
  if (style.accentColor) vars["--ku-guard-accent"] = style.accentColor;
  if (style.dangerColor) vars["--ku-guard-danger"] = style.dangerColor;
  if (style.fontSizePx !== undefined) {
    vars["--ku-guard-font-size"] = `${style.fontSizePx}px`;
  }
  if (style.paddingX !== undefined) vars["--ku-guard-pad-x"] = `${style.paddingX}px`;
  if (style.paddingY !== undefined) vars["--ku-guard-pad-y"] = `${style.paddingY}px`;
  if (style.opacity !== undefined) vars["--ku-guard-opacity"] = String(style.opacity);
  if (style.size?.expanded?.width !== undefined) {
    vars["--ku-guard-floating-w"] = `${style.size.expanded.width}px`;
  }
  return vars as React.CSSProperties;
}

function collectActivePendingApprovals(
  single: PendingControlApprovalView | null | undefined,
  list: PendingControlApprovalView[] | undefined,
  nowMs: number
): PendingControlApprovalView[] {
  const map = new Map<string, PendingControlApprovalView>();
  if (Array.isArray(list)) {
    for (const item of list) {
      if (item && item.expires_at_ms > nowMs) {
        map.set(item.request_id, item);
      }
    }
  }
  if (single && single.expires_at_ms > nowMs && !map.has(single.request_id)) {
    map.set(single.request_id, single);
  }
  return Array.from(map.values()).sort((a, b) => a.expires_at_ms - b.expires_at_ms);
}

/**
 * Standalone Always-On-Top rectangular security bar (`?view=host-guard`) rendered on
 * Desktop (`macOS`, `Windows`, `Linux`) whenever >= 1 remote controller is connected OR
 * an incoming manual approval request (`status.pending_approval`) is awaiting top-right consent.
 */
export function HostGuardFloatingWindow({ t }: { t: TranslateFn }) {
  const initialCollapsed =
    typeof window !== "undefined" &&
    new URLSearchParams(window.location.search).get("collapsed") === "1";
  const [status, setStatus] = useState<AgentHostStatusView | null>(null);
  const [collapsed, setCollapsed] = useState(initialCollapsed);
  const [consentCollapsed, setConsentCollapsed] = useState(false);
  const [hidePauseHostBtn, setHidePauseHostBtn] = useState<boolean>(() =>
    readHideGuardPauseHostBtn()
  );
  const [resolvingId, setResolvingId] = useState<string | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [uiTheme, setUiTheme] = useState<"light" | "dark">(() => resolveCurrentTheme());
  const [guardStyle, setGuardStyle] = useState<RuntimeHostGuardStyle | null>(() =>
    readPersistedHostGuardStyle()
  );
  const appliedPluginTokensRef = useRef<string[]>([]);
  const [isMacPlatform, setIsMacPlatform] = useState<boolean>(
    () => typeof navigator !== "undefined" && /mac/i.test(navigator.platform)
  );

  const collapsedRef = useRef(initialCollapsed);
  const activeSessionIdsRef = useRef<string[]>([]);
  const collapsePendingUntilRef = useRef<number>(0);
  const lastPendingReqIdRef = useRef<string | null>(null);
  const permFollowUpTimersRef = useRef<number[]>([]);

  const applyStatus = useCallback((next: AgentHostStatusView | null) => {
    setStatus(next);
    const nextPending = collectActivePendingApprovals(
      next?.pending_approval,
      next?.pending_approvals,
      Date.now()
    );
    const nextPendingId = nextPending[0]?.request_id ?? null;
    if (!nextPendingId || nextPendingId !== lastPendingReqIdRef.current) {
      setConsentCollapsed(false);
    }
    lastPendingReqIdRef.current = nextPendingId;

    const nextIds = (next?.active_controllers ?? []).map((c) => c.session_id);
    const res = resolveGuardCollapseOnStatusUpdate({
      collapsed: collapsedRef.current,
      prevSessionIds: activeSessionIdsRef.current,
      nextSessionIds: nextIds,
      hasPendingApproval: nextPending.length > 0,
    });
    activeSessionIdsRef.current = res.nextSessionIds;
    if (res.nextCollapsed !== collapsedRef.current) {
      collapsedRef.current = res.nextCollapsed;
      collapsePendingUntilRef.current = 0;
      setCollapsed(res.nextCollapsed);
      if (res.shouldSyncExpandToHost) {
        void remoteApi.setHostGuardCollapsed(false).catch(() => {});
      }
    }
  }, []);

  const syncCollapseWithViewport = useCallback(() => {
    if (typeof window === "undefined") return;
    const res = resolveGuardCollapseFromViewport({
      collapsed: collapsedRef.current,
      viewportWidth: window.innerWidth,
      nowMs: Date.now(),
      collapsePendingUntilMs: collapsePendingUntilRef.current,
    });
    collapsePendingUntilRef.current = res.nextCollapsePendingUntilMs;
    if (res.nextCollapsed !== collapsedRef.current) {
      collapsedRef.current = res.nextCollapsed;
      setCollapsed(res.nextCollapsed);
    }
  }, []);

  const refreshStatusWithFollowUps = useCallback(() => {
    void remoteApi.getAgentHostStatus().then(applyStatus).catch(() => {});
    for (const delay of [600, 1500]) {
      const tid = window.setTimeout(() => {
        permFollowUpTimersRef.current = permFollowUpTimersRef.current.filter((id) => id !== tid);
        void remoteApi.getAgentHostStatus().then(applyStatus).catch(() => {});
      }, delay);
      permFollowUpTimersRef.current.push(tid);
    }
  }, [applyStatus]);

  useEffect(() => {
    const syncTheme = () => {
      const pluginTheme = readPersistedPluginThemeSnapshot();
      const nextGuardStyle = readPersistedHostGuardStyle();
      setGuardStyle(nextGuardStyle);

      const baseMode = resolveCurrentTheme();
      const next =
        pluginTheme?.mode === "light" || pluginTheme?.mode === "dark"
          ? pluginTheme.mode
          : baseMode;
      setUiTheme(next);

      for (const prevTok of appliedPluginTokensRef.current) {
        document.documentElement.style.removeProperty(prevTok);
      }
      const nextToks: string[] = [];
      if (pluginTheme?.tokens) {
        for (const [k, v] of Object.entries(pluginTheme.tokens)) {
          document.documentElement.style.setProperty(k, v);
          nextToks.push(k);
        }
      }
      appliedPluginTokensRef.current = nextToks;

      const bg =
        nextGuardStyle?.background ||
        pluginTheme?.tokens?.["--card"] ||
        pluginTheme?.tokens?.["--background"] ||
        (next === "dark" ? "#0a0a0a" : "#ffffff");
      document.documentElement.setAttribute("data-theme", next);
      document.documentElement.style.background = bg;
      document.body.style.background = bg;
      document.body.style.margin = "0";
      document.body.style.overflow = "hidden";
    };
    syncTheme();

    const onStorage = (ev: StorageEvent) => {
      if (
        !ev.key ||
        ev.key === "kuku-remote-theme" ||
        ev.key === PLUGIN_ACTIVE_THEME_STORAGE_KEY ||
        ev.key === PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY
      ) {
        syncTheme();
      }
      if (!ev.key || ev.key === HOST_GUARD_HIDE_PAUSE_BTN_STORAGE_KEY) {
        setHidePauseHostBtn(readHideGuardPauseHostBtn());
      }
    };
    const onPluginGuardStyle = () => {
      syncTheme();
    };
    const onLocalPrefs = (ev: Event) => {
      const detail = (ev as CustomEvent<HostGuardPreferencesPayload>).detail;
      if (typeof detail?.hidePauseHostBtn === "boolean") {
        setHidePauseHostBtn(detail.hidePauseHostBtn);
      } else {
        setHidePauseHostBtn(readHideGuardPauseHostBtn());
      }
    };
    const onCtxMenu = (ev: MouseEvent) => {
      ev.preventDefault();
    };
    window.addEventListener("contextmenu", onCtxMenu);
    window.addEventListener("storage", onStorage);
    window.addEventListener(PLUGIN_HOST_GUARD_STYLE_LOCAL_EVENT, onPluginGuardStyle);
    window.addEventListener(HOST_GUARD_PREFS_LOCAL_EVENT, onLocalPrefs);
    window.addEventListener("resize", syncCollapseWithViewport);

    const pull = () => {
      if (typeof document !== "undefined" && document.hidden) return;
      syncTheme();
      setHidePauseHostBtn(readHideGuardPauseHostBtn());
      void remoteApi.getAgentHostStatus().then(applyStatus).catch(() => {});
    };
    pull();
    void remoteApi
      .getDesktopPermissions()
      .then((perms) => {
        if (perms?.platform) {
          setIsMacPlatform(perms.platform === "macos");
        }
      })
      .catch(() => {});
    const clockTick = window.setInterval(() => {
      if (typeof document !== "undefined" && document.hidden) return;
      setNowMs(Date.now());
    }, 1000);
    const fallbackPoll = window.setInterval(() => {
      if (typeof document !== "undefined" && document.hidden) return;
      pull();
    }, 8000);

    const onVis = () => {
      if (!document.hidden) {
        setNowMs(Date.now());
        syncCollapseWithViewport();
        pull();
      }
    };
    document.addEventListener("visibilitychange", onVis);

    let unlistenGuard: (() => void) | undefined;
    let unlistenApproval: (() => void) | undefined;
    let unlistenCollapsed: (() => void) | undefined;
    let unlistenPrefs: (() => void) | undefined;
    let unlistenPluginStyle: (() => void) | undefined;
    void listen("agent-host-guard-updated", () => {
      setNowMs(Date.now());
      syncTheme();
      void remoteApi.getAgentHostStatus().then(applyStatus).catch(() => {});
    }).then((fn) => {
      unlistenGuard = fn;
    });
    void listen("incoming-control-approval", () => {
      setNowMs(Date.now());
      syncTheme();
      collapsedRef.current = false;
      collapsePendingUntilRef.current = 0;
      setCollapsed(false);
      setConsentCollapsed(false);
      void remoteApi.setHostGuardCollapsed(false).catch(() => {});
      void remoteApi.getAgentHostStatus().then(applyStatus).catch(() => {});
    }).then((fn) => {
      unlistenApproval = fn;
    });
    void listen<boolean>("host-guard-collapsed-changed", (ev) => {
      const next = Boolean(ev.payload);
      collapsedRef.current = next;
      collapsePendingUntilRef.current = 0;
      setCollapsed(next);
    }).then((fn) => {
      unlistenCollapsed = fn;
    });
    void listen<HostGuardPreferencesPayload>(HOST_GUARD_PREFS_EVENT, (ev) => {
      if (typeof ev.payload?.hidePauseHostBtn === "boolean") {
        setHidePauseHostBtn(ev.payload.hidePauseHostBtn);
      } else {
        setHidePauseHostBtn(readHideGuardPauseHostBtn());
      }
    }).then((fn) => {
      unlistenPrefs = fn;
    });
    void listen("plugin-host-guard-style-updated", () => {
      syncTheme();
    }).then((fn) => {
      unlistenPluginStyle = fn;
    });

    return () => {
      window.removeEventListener("contextmenu", onCtxMenu);
      window.removeEventListener("storage", onStorage);
      window.removeEventListener(PLUGIN_HOST_GUARD_STYLE_LOCAL_EVENT, onPluginGuardStyle);
      window.removeEventListener(HOST_GUARD_PREFS_LOCAL_EVENT, onLocalPrefs);
      window.removeEventListener("resize", syncCollapseWithViewport);
      document.removeEventListener("visibilitychange", onVis);
      window.clearInterval(clockTick);
      window.clearInterval(fallbackPoll);
      unlistenGuard?.();
      unlistenApproval?.();
      unlistenCollapsed?.();
      unlistenPrefs?.();
      unlistenPluginStyle?.();
      for (const tid of permFollowUpTimersRef.current) {
        window.clearTimeout(tid);
      }
      permFollowUpTimersRef.current = [];
    };
  }, [applyStatus, syncCollapseWithViewport]);

  const toggleCollapsed = (next: boolean) => {
    collapsedRef.current = next;
    collapsePendingUntilRef.current = next
      ? Date.now() + HOST_GUARD_COLLAPSE_RESIZE_GRACE_MS
      : 0;
    setCollapsed(next);
    void remoteApi.setHostGuardCollapsed(next).catch(() => {});
  };

  const dragRef = useRef<{
    pointerId: number;
    lastScreenX: number;
    lastScreenY: number;
  } | null>(null);

  const handleDragPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const el = e.target as HTMLElement | null;
    if (el?.closest("button")) return;
    dragRef.current = {
      pointerId: e.pointerId,
      lastScreenX: e.screenX,
      lastScreenY: e.screenY,
    };
    capturePointerSafe(e.currentTarget, e.pointerId);
  };

  const handleDragPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    const dx = Math.round(e.screenX - drag.lastScreenX);
    const dy = Math.round(e.screenY - drag.lastScreenY);
    if (dx === 0 && dy === 0) return;
    drag.lastScreenX += dx;
    drag.lastScreenY += dy;
    void remoteApi.moveHostGuardWindow(dx, dy).catch(() => {});
  };

  const handleDragPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (dragRef.current && dragRef.current.pointerId === e.pointerId) {
      dragRef.current = null;
      try {
        if (e.currentTarget.hasPointerCapture?.(e.pointerId)) {
          e.currentTarget.releasePointerCapture(e.pointerId);
        }
      } catch {
        // ignore
      }
    }
  };

  const handleResolveApproval = (reqId: string, approved: boolean) => {
    if (resolvingId === reqId) return;
    setResolvingId(reqId);
    void remoteApi
      .resolveManualApproval(reqId, approved, approved)
      .then((next) => applyStatus(next))
      .catch(() => {})
      .finally(() => setResolvingId(null));
  };

  const controllers = status?.active_controllers ?? [];
  const primary = controllers[0];
  const rawStatus = status as unknown as {
    mic_uplink_active?: boolean;
    mic_uplink_controller_name?: string | null;
  } | null;
  const micUplinkActive = Boolean(rawStatus?.mic_uplink_active);
  const micUplinkControllerName = rawStatus?.mic_uplink_controller_name ?? null;
  const pendingApprovals = collectActivePendingApprovals(
    status?.pending_approval,
    status?.pending_approvals,
    nowMs
  );
  const pendingReq = pendingApprovals[0] ?? null;
  const extraPendingCount = Math.max(0, pendingApprovals.length - 1);

  if (!primary && !pendingReq) {
    return (
      <div
        className="size-full bg-background"
        onContextMenu={(e) => e.preventDefault()}
      />
    );
  }

  return (
    <div
      className="ku-guard-window"
      data-theme={uiTheme}
      data-guard-preset={guardStyle?.layoutPreset ?? "default"}
      style={buildGuardInlineCssVars(guardStyle)}
      onContextMenu={(e) => e.preventDefault()}
      onPointerDown={handleDragPointerDown}
      onPointerMove={handleDragPointerMove}
      onPointerUp={handleDragPointerUp}
      onPointerCancel={handleDragPointerUp}
    >
      <GuardContent
        t={t}
        pending={pendingReq}
        queued={extraPendingCount}
        busy={Boolean(pendingReq && resolvingId === pendingReq.request_id)}
        controllers={controllers}
        streams={status?.active_port_mapping_streams ?? 0}
        nowMs={nowMs}
        collapsed={pendingReq ? consentCollapsed : collapsed}
        onToggle={pendingReq ? setConsentCollapsed : toggleCollapsed}
        hidePauseHostBtn={hidePauseHostBtn}
        missingMacScreenCapture={
          isMacPlatform &&
          Boolean(status?.supported) &&
          status?.screen_capture_granted === false
        }
        onOpenMacScreenCapture={() => {
          void remoteApi
            .requestDesktopPermission("screen")
            .catch(() => {})
            .finally(() => refreshStatusWithFollowUps());
        }}
        missingMacAccessibility={
          isMacPlatform &&
          Boolean(status?.supported) &&
          status?.input_control_granted === false
        }
        onOpenMacAccessibility={() => {
          void remoteApi
            .requestDesktopPermission("accessibility")
            .catch(() => {})
            .finally(() => refreshStatusWithFollowUps());
        }}
        onResolve={handleResolveApproval}
        onDisconnect={() => { void remoteApi.disconnectActiveAgentSessions("desktop_guard_disconnect"); }}
        onStop={() => { void remoteApi.stopAllAgentSessions("desktop_guard_pause_host"); }}
        onHideToTray={() => { void remoteApi.hideHostGuardForSession().catch(() => {}); }}
        micUplinkActive={micUplinkActive}
        micUplinkControllerName={micUplinkControllerName}
        isMacPlatform={isMacPlatform}
        onCutMicUplink={() => {
          const api = remoteApi as unknown as {
            hostMuteMicUplink?: (reason?: string) => Promise<unknown>;
          };
          if (typeof api.hostMuteMicUplink === "function") {
            void api.hostMuteMicUplink("guard_banner_cut").catch(() => {});
          }
        }}
        standalone
      />
    </div>
  );
}

/**
 * In-app live security & manual-consent banner displayed inside `KuKu Remote` on Desktop and
 * Mobile whenever this device is actively being controlled or has an incoming consent request.
 */
export function InAppHostGuardStrip({
  t,
  controllers,
  pendingApproval = null,
  pendingApprovals,
  activePortMappingStreams = 0,
  onResolveApproval,
  floatingTopRight = false,
  onDisconnectActive,
  onStopHosting,
  missingMacScreenCapture = false,
  onOpenMacScreenCapture,
  missingMacAccessibility = false,
  onOpenMacAccessibility,
  micUplinkActive = false,
  micUplinkControllerName = null,
  onCutMicUplink,
}: {
  t: TranslateFn;
  controllers: ActiveControllerSessionView[];
  pendingApproval?: PendingControlApprovalView | null;
  pendingApprovals?: PendingControlApprovalView[];
  activePortMappingStreams?: number;
  onResolveApproval?: (requestId: string, approved: boolean, trustDevice: boolean) => void;
  floatingTopRight?: boolean;
  onDisconnectActive: () => void;
  onStopHosting: () => void;
  missingMacScreenCapture?: boolean;
  onOpenMacScreenCapture?: () => void;
  missingMacAccessibility?: boolean;
  onOpenMacAccessibility?: () => void;
  micUplinkActive?: boolean;
  micUplinkControllerName?: string | null;
  onCutMicUplink?: () => void;
}) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [collapsed, setCollapsed] = useState(false);
  const [hidePauseHostBtn, setHidePauseHostBtn] = useState<boolean>(() =>
    readHideGuardPauseHostBtn()
  );
  const [guardStyle, setGuardStyle] = useState<RuntimeHostGuardStyle | null>(() =>
    readPersistedHostGuardStyle()
  );

  useEffect(() => {
    const onStorage = (ev: StorageEvent) => {
      if (!ev.key || ev.key === HOST_GUARD_HIDE_PAUSE_BTN_STORAGE_KEY) {
        setHidePauseHostBtn(readHideGuardPauseHostBtn());
      }
      if (
        !ev.key ||
        ev.key === PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY ||
        ev.key === PLUGIN_ACTIVE_THEME_STORAGE_KEY
      ) {
        setGuardStyle(readPersistedHostGuardStyle());
      }
    };
    const onPluginGuardStyle = () => {
      setGuardStyle(readPersistedHostGuardStyle());
    };
    const onLocalPrefs = (ev: Event) => {
      const detail = (ev as CustomEvent<HostGuardPreferencesPayload>).detail;
      if (typeof detail?.hidePauseHostBtn === "boolean") {
        setHidePauseHostBtn(detail.hidePauseHostBtn);
      } else {
        setHidePauseHostBtn(readHideGuardPauseHostBtn());
      }
    };
    window.addEventListener("storage", onStorage);
    window.addEventListener(PLUGIN_HOST_GUARD_STYLE_LOCAL_EVENT, onPluginGuardStyle);
    window.addEventListener(HOST_GUARD_PREFS_LOCAL_EVENT, onLocalPrefs);
    let unlistenPrefs: (() => void) | undefined;
    let unlistenPluginStyle: (() => void) | undefined;
    void listen<HostGuardPreferencesPayload>(HOST_GUARD_PREFS_EVENT, (ev) => {
      if (typeof ev.payload?.hidePauseHostBtn === "boolean") {
        setHidePauseHostBtn(ev.payload.hidePauseHostBtn);
      } else {
        setHidePauseHostBtn(readHideGuardPauseHostBtn());
      }
    }).then((fn) => {
      unlistenPrefs = fn;
    });
    void listen("plugin-host-guard-style-updated", () => {
      setGuardStyle(readPersistedHostGuardStyle());
    }).then((fn) => {
      unlistenPluginStyle = fn;
    });
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener(PLUGIN_HOST_GUARD_STYLE_LOCAL_EVENT, onPluginGuardStyle);
      window.removeEventListener(HOST_GUARD_PREFS_LOCAL_EVENT, onLocalPrefs);
      unlistenPrefs?.();
      unlistenPluginStyle?.();
    };
  }, []);

  const activeList = collectActivePendingApprovals(pendingApproval, pendingApprovals, nowMs);
  const activePending = activeList[0] ?? null;
  const extraPendingCount = Math.max(0, activeList.length - 1);

  useEffect(() => {
    const hasAnyPending = Boolean(pendingApproval || (pendingApprovals && pendingApprovals.length > 0));
    if (controllers.length === 0 && !hasAnyPending) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => {
      if (typeof document !== "undefined" && document.hidden) return;
      setNowMs(Date.now());
    }, 1000);
    return () => window.clearInterval(timer);
  }, [
    controllers.length,
    pendingApproval?.request_id,
    pendingApproval?.expires_at_ms,
    pendingApprovals?.length,
  ]);

  useEffect(() => {
    if (controllers.length === 0 && !activePending) {
      setCollapsed(false);
    }
  }, [controllers.length, activePending]);

  const primary = controllers[0];
  if (!primary && !activePending) return null;

  return (
    <div
      className={floatingTopRight ? "ku-guard-floating" : "ku-guard-inline"}
      data-guard-preset={guardStyle?.layoutPreset ?? "default"}
      style={buildGuardInlineCssVars(guardStyle)}
    >
      <GuardContent
        t={t}
        pending={activePending}
        queued={extraPendingCount}
        controllers={controllers}
        streams={activePortMappingStreams}
        nowMs={nowMs}
        collapsed={collapsed}
        onToggle={setCollapsed}
        hidePauseHostBtn={hidePauseHostBtn}
        missingMacScreenCapture={missingMacScreenCapture}
        onOpenMacScreenCapture={onOpenMacScreenCapture}
        missingMacAccessibility={missingMacAccessibility}
        onOpenMacAccessibility={onOpenMacAccessibility}
        onResolve={(requestId, approved) => onResolveApproval?.(requestId, approved, approved)}
        onDisconnect={onDisconnectActive}
        onStop={onStopHosting}
        micUplinkActive={micUplinkActive}
        micUplinkControllerName={micUplinkControllerName}
        onCutMicUplink={onCutMicUplink}
      />
    </div>
  );
}

// The native window and in-app banners share visuals only. Window sizing,
// expiry, dragging and consent remain owned by the original two callers.
function GuardContent({
  t, pending, queued, controllers, streams, nowMs, collapsed, onToggle,
  onResolve, onDisconnect, onStop, onHideToTray, busy = false, standalone = false, hidePauseHostBtn = false,
  missingMacScreenCapture = false, onOpenMacScreenCapture,
  missingMacAccessibility = false, onOpenMacAccessibility,
  micUplinkActive = false, micUplinkControllerName = null, onCutMicUplink,
  isMacPlatform,
}: {
  t: TranslateFn;
  pending: PendingControlApprovalView | null;
  queued: number;
  controllers: ActiveControllerSessionView[];
  streams: number;
  nowMs: number;
  collapsed: boolean;
  onToggle: (collapsed: boolean) => void;
  onResolve: (requestId: string, approved: boolean) => void;
  onDisconnect: () => void;
  onStop: () => void;
  onHideToTray?: () => void;
  busy?: boolean;
  standalone?: boolean;
  hidePauseHostBtn?: boolean;
  missingMacScreenCapture?: boolean;
  onOpenMacScreenCapture?: () => void;
  missingMacAccessibility?: boolean;
  onOpenMacAccessibility?: () => void;
  micUplinkActive?: boolean;
  micUplinkControllerName?: string | null;
  onCutMicUplink?: () => void;
  isMacPlatform?: boolean;
}) {
  const effectiveIsMac =
    isMacPlatform ??
    (typeof navigator !== "undefined" &&
      /mac/i.test(navigator.platform || navigator.userAgent || ""));
  const disconnectHotkey = effectiveIsMac ? "⌃⌥⇧D" : "Ctrl+Alt+Shift+D";
  const toggleLabel = t(collapsed ? "kuku.guardExpandBtn" : "kuku.guardCollapseBtn");
  const toggle = (
    <Button type="button" variant="ghost" size="icon-xs" title={toggleLabel}
      aria-label={toggleLabel} aria-expanded={!collapsed} onClick={() => onToggle(!collapsed)}>
      {collapsed ? <ChevronDown /> : <ChevronUp />}
    </Button>
  );
  const size = standalone ? "xs" : "sm";

  if (pending) {
    const sec = Math.max(1, Math.ceil((pending.expires_at_ms - nowMs) / 1000));
    const request = t("kuku.guardConsentTitle", { name: pending.client_name, os: pending.client_platform });
    return (
      <div className="ku-guard ku-guard-consent" data-compact={collapsed}>
        <div className="ku-guard-copy">
          <ShieldAlert className="ku-guard-icon" aria-hidden="true" />
          <div className="min-w-0">
            <strong className="block truncate" title={request} role="alert">
              {collapsed ? pending.client_name : request}
            </strong>
            <div className="ku-guard-meta">
              {collapsed && <Badge variant="secondary" className="ku-guard-platform">{pending.client_platform}</Badge>}
              <span className="tabular-nums" role="timer">
                {collapsed ? sec + "s" : t("kuku.guardConsentCountdown", { sec })}
              </span>
              {queued > 0 && <Badge variant="secondary">{t("kuku.guardConsentQueueMore", { count: queued })}</Badge>}
            </div>
          </div>
        </div>
        <div className="ku-guard-actions">
          <Button type="button" size={size} disabled={busy} onClick={() => onResolve(pending.request_id, true)}>
            {t(collapsed ? "kuku.guardApproveShort" : "kuku.guardApproveBtn")}
          </Button>
          <Button type="button" variant="outline" size={size} disabled={busy} onClick={() => onResolve(pending.request_id, false)}>
            {t(collapsed ? "kuku.guardRejectShort" : "kuku.guardRejectBtn")}
          </Button>
          {toggle}
        </div>
      </div>
    );
  }

  const primary = controllers[0];
  if (!primary) return null;
  const elapsed = formatElapsedClock(primary.connected_at_ms, nowMs);
  const activity =
    missingMacScreenCapture && primary.last_activity_kind === "stream_view"
      ? t("macosPerm.guardScreenMissingActivity")
      : stripLeadingEmoji(formatControllerActivityText(t, primary));
  const transport = resolveIncomingControllerTransport(t, primary);
  const title = controllers.length > 1
    ? t("kuku.guardTitleMulti", { count: controllers.length, name: primary.client_name })
    : t("kuku.guardTitleSingle", { name: primary.client_name });
  const timer = <span role="timer" className="tabular-nums">{elapsed}</span>;
  const path = <Badge variant="secondary" className="ku-guard-path" title={transport.label}>{transport.label}</Badge>;

  if (collapsed) {
    return (
      <div className="ku-guard ku-guard-mini" aria-label={title}>
        <span className="ku-guard-dot" aria-hidden="true" />
        {micUplinkActive && (
          <Badge
            variant="destructive"
            role="alert"
            title={
              micUplinkControllerName
                ? `MIC ON · ${micUplinkControllerName}`
                : "MIC ON"
            }
          >
            MIC
          </Badge>
        )}
        {timer}
        {path}
        {toggle}
      </div>
    );
  }

  return (
    <div className="ku-guard ku-guard-active">
      <div className="ku-guard-copy">
        <MonitorDot className="ku-guard-icon" aria-hidden="true" />
        <div className="min-w-0">
          <div className="flex min-w-0 items-center gap-2">
            <strong className="truncate" title={title} role="status">{title}</strong>
            {!standalone && <span className="truncate">{primary.client_platform}</span>}
            {!standalone && timer}
          </div>
          <div className="ku-guard-meta">
            {standalone && timer}
            {path}
            {micUplinkActive && (
              <Badge variant="destructive" role="alert">
                {micUplinkControllerName
                  ? t("micUplink.hostActiveWithController", { name: micUplinkControllerName })
                  : t("micUplink.hostActive")}
              </Badge>
            )}
            {streams > 0 && <Badge variant="outline">{t("portMapping.guardActivePill", { count: streams })}</Badge>}
            <span className="truncate" title={activity}>{activity}</span>
            {!standalone && (
              <span
                className="min-w-0 shrink truncate opacity-75"
                title={t("kuku.guardDisconnectHotkeyHint", { hotkey: disconnectHotkey })}
              >
                {disconnectHotkey}
              </span>
            )}
          </div>
        </div>
      </div>
      <div className="ku-guard-actions">
        {missingMacScreenCapture && onOpenMacScreenCapture ? (
          <Button
            type="button"
            variant="outline"
            size={size}
            className="border-amber-500/60 text-amber-600 dark:text-amber-300"
            onClick={onOpenMacScreenCapture}
          >
            {t("macosPerm.guardScreenMissingBtn")}
          </Button>
        ) : (
          missingMacAccessibility &&
          onOpenMacAccessibility && (
            <Button
              type="button"
              variant="outline"
              size={size}
              className="border-amber-500/60 text-amber-600 dark:text-amber-300"
              onClick={onOpenMacAccessibility}
            >
              {t("macosPerm.guardA11yMissingBtn")}
            </Button>
          )
        )}
        {micUplinkActive && onCutMicUplink && (
          <Button
            type="button"
            variant="destructive"
            size={size}
            onClick={onCutMicUplink}
          >
            {t("micUplink.hostCutBtn")}
          </Button>
        )}
        <Button
          type="button"
          variant="destructive"
          size={size}
          title={t("kuku.guardDisconnectBtnTitle", { hotkey: disconnectHotkey })}
          onClick={onDisconnect}
        >
          {t("kuku.guardDisconnectBtn")}
        </Button>
        {!hidePauseHostBtn && (
          <Button type="button" variant="outline" size={size} onClick={onStop}>
            {t("kuku.guardPauseHostBtn")}
          </Button>
        )}
        {standalone && !micUplinkActive && onHideToTray && (
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            title={t("hostGuard.hideToTrayTooltip")}
            aria-label={t("hostGuard.hideToTrayTooltip")}
            onClick={onHideToTray}
          >
            <EyeOff />
          </Button>
        )}
        {toggle}
      </div>
    </div>
  );
}
