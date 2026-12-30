import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import {
  ArrowRight, ChevronDown, ChevronRight, ChevronsUpDown, CircleHelp,
  CircleUserRound, Info, Lock, LogOut, Monitor, Moon,
  PanelLeftClose, PanelLeftOpen, Pencil, Plus, RefreshCw, ShieldCheck, Sun,
  Unplug, LoaderCircle,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel,
  DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Separator } from "@/components/ui/separator";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  KukuLogo,
  RemoteAssistPlusIcon,
  VegaConnectIcon,
  VegaFolderIcon,
  VegaHomeIcon,
  VegaManagerIcon,
  VegaMeIcon,
  VegaMonitorIcon,
  VegaPluginsIcon,
  VegaSettingsIcon,
  VegaToolboxIcon,
  VegaTransferIcon,
} from "./Icons";
import type { DesktopSplitHomeProps } from "./DesktopSplitHome";
import { resolveEffectiveAvatar, UserAvatar } from "./UserAvatar";
import { CLOUD_COMPILED_IN } from "../config/cloudFeature";
import { isWebControllerRuntime, remoteApi } from "../api/remote";
import {
  isStorePluginChannel,
  usePluginsSnapshot,
} from "../plugins/pluginRegistry";
import { PluginActionSlot } from "../plugins/PluginActionSlot";
import { usePluginActionContributions } from "../plugins/pluginActionContributions";
import { PluginSlotMount } from "../plugins/PluginSlotMount";
import {
  formatWorkspaceRailAriaKeyShortcuts,
  formatWorkspaceRailShortcutLabel,
  resolveWorkspaceRailVisibility,
} from "../utils/workspaceSidebarState";
import { shouldUseCenteredMobileAssistFab } from "../utils/mobileNavMotion";
import { RailNavButton } from "./RailNavButton";

export { RailNavButton };

type T = DesktopSplitHomeProps["t"];
export type WorkPane = "device" | "manager" | "assist" | "toolbox";

const useIsomorphicLayoutEffect =
  typeof window !== "undefined" ? useLayoutEffect : useEffect;

export function WorkspaceRail({
  model,
  pane,
  setPane,
  userTitle,
  onJumpToReceive,
  collapsed = false,
  wallFullscreen = false,
  collapsedDevicesSlot,
  children,
}: {
  model: DesktopSplitHomeProps;
  pane: WorkPane;
  setPane: (next: WorkPane) => void;
  userTitle: string;
  onJumpToReceive?: () => void;
  collapsed?: boolean;
  wallFullscreen?: boolean;
  collapsedDevicesSlot?: ReactNode;
  children: ReactNode;
}) {
  const {
    t,
    activeSection,
    onChangeSection,
    account,
    privateCloud,
    localAvatar,
    agentHostStatus,
    onToggleLocalHosting,
    onRefreshAgentHostStatus,
    onOpenSettings,
    onOpenAvatarPicker,
    onSignOut,
    onOpenAuthModal,
    onOpenFeedback,
  } = model;

  const { isIconRailMode, isRailHiddenFromAssistiveTech } = resolveWorkspaceRailVisibility({
    railCollapsed: collapsed,
    wallFullscreen,
  });

  const navRef = useRef<HTMLElement | null>(null);

  useIsomorphicLayoutEffect(() => {
    const nav = navRef.current;
    if (!nav) return;

    let disposed = false;
    let rafId = 0;

    const measure = () => {
      if (disposed) return;
      const activeEl = nav.querySelector<HTMLElement>('.ku-nav-action[aria-current="page"]');
      if (!activeEl || activeEl.offsetHeight <= 0) {
        nav.removeAttribute("data-pill-ready");
        return;
      }
      nav.style.setProperty("--ku-rail-pill-y", `${activeEl.offsetTop}px`);
      nav.style.setProperty("--ku-rail-pill-h", `${activeEl.offsetHeight}px`);
      if (nav.getAttribute("data-pill-ready") !== "true") {
        nav.setAttribute("data-pill-ready", "true");
      }
    };

    const scheduleMeasure = () => {
      if (rafId) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => {
        rafId = 0;
        measure();
      });
    };

    measure();

    const ro =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => {
            measure();
          })
        : null;
    ro?.observe(nav);

    const mo = new MutationObserver(() => {
      measure();
    });
    mo.observe(nav, {
      attributes: true,
      attributeFilter: ["aria-current", "class"],
      subtree: true,
      childList: true,
    });

    window.addEventListener("resize", scheduleMeasure);
    return () => {
      disposed = true;
      if (rafId) window.cancelAnimationFrame(rafId);
      mo.disconnect();
      ro?.disconnect();
      window.removeEventListener("resize", scheduleMeasure);
    };
  }, [activeSection, pane, isIconRailMode]);

  const showRailHostBar =
    !isWebControllerRuntime() && (Boolean(agentHostStatus?.supported) || agentHostStatus === null);
  const hostBarLabel =
    agentHostStatus === null
      ? t("desk.railHostLoading")
      : agentHostStatus.listening
      ? t("desk.railHostOn")
      : t("desk.railHostOff");
  const cloudEnabled = CLOUD_COMPILED_IN && (model.cloudEnabled ?? true);
  const signedIn = Boolean((cloudEnabled && account?.signed_in) || privateCloud?.enabled);
  const temporary = cloudEnabled && account?.signed_in && account.trust_mode === "temporary";
  const pluginSnap = usePluginsSnapshot();
  const enabledPluginCount = Object.values(pluginSnap.plugins).filter(
    (s) => s.installed && s.enabled && !s.quarantined
  ).length;
  const isStoreChannel = isStorePluginChannel();
  const current =
    activeSection === "devices"
      ? pane
      : // The terminal belongs to a device: its sidebar device cell is highlighted instead of a rail link.
      activeSection === "terminal"
      ? null
      : activeSection;

  const coreLinksBeforePlugins = [
    ["device", <VegaHomeIcon size={17} />, t("bento.navHome")],
    ["assist", <VegaConnectIcon size={17} />, t("bento.navRemoteConnect")],
    ["manager", <VegaManagerIcon size={17} />, t("bento.navDeviceMgr")],
  ] as const;

  const coreLinksAfterPlugins = [
    ["toolbox", <VegaToolboxIcon size={17} />, t("bento.navToolbox"), null],
    [
      "plugins",
      <VegaPluginsIcon size={17} />,
      isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle"),
      enabledPluginCount > 0 ? enabledPluginCount : null,
    ],
  ] as const;

  const avatarNode = signedIn ? (
    <UserAvatar
      avatar={resolveEffectiveAvatar(account, localAvatar)}
      seed={account?.email || account?.device_id || userTitle}
      size={28}
      signedIn
      online={Boolean(account?.cloud_online || privateCloud?.enabled)}
    />
  ) : (
    <CircleUserRound className="size-5 shrink-0 text-muted-foreground" />
  );

  const identity = isIconRailMode ? (
    avatarNode
  ) : (
    <>
      {avatarNode}
      <span className="min-w-0 flex-1 truncate text-left">{userTitle}</span>
      {temporary && (
        <Badge variant="secondary" className="shrink-0">
          {t("proHome.tempLoginBadge")}
        </Badge>
      )}
      {signedIn ? (
        <ChevronsUpDown className="size-4 shrink-0 text-muted-foreground" />
      ) : (
        <ChevronRight className="size-4 shrink-0 text-muted-foreground" />
      )}
    </>
  );

  return (
    <aside
      className="ku-rail"
      data-collapsed={isIconRailMode ? "true" : "false"}
      aria-hidden={isRailHiddenFromAssistiveTech || undefined}
      inert={isRailHiddenFromAssistiveTech || undefined}
    >
      <div className="ku-brand" data-tauri-drag-region>
        <KukuLogo size={isIconRailMode ? 26 : 29} />
        {!isIconRailMode && <span data-tauri-drag-region>{t("app.brand")}</span>}
      </div>
      <div className={cn("ku-rail-scroll kr-scroll", isIconRailMode && "ku-rail-scroll-collapsed")}>
        <nav
          ref={navRef}
          aria-label={t("desk.navigation")}
          className={cn(
            "ku-rail-nav relative flex min-w-0 flex-col gap-0.5 py-2",
            isIconRailMode ? "px-2" : "px-3"
          )}
        >
          <span className="ku-rail-pill" aria-hidden="true" />
          {coreLinksBeforePlugins.map(([id, iconNode, label]) => (
            <RailNavButton
              key={id}
              pageId={id}
              label={label}
              active={current === id}
              collapsed={isIconRailMode}
              icon={iconNode}
              onClick={() => {
                onChangeSection("devices");
                setPane(id);
              }}
            />
          ))}
          <RailNavButton
            pageId="transfer"
            label={t("proHome.toolbarTransfer")}
            active={activeSection === "transfer"}
            collapsed={isIconRailMode}
            icon={<VegaTransferIcon size={17} />}
            onClick={() => onChangeSection(activeSection === "transfer" ? "devices" : "transfer")}
          />
          <PluginActionSlot
            slot="nav.workspace.rail"
            variant="rail"
            collapsed={isIconRailMode}
            ctx={{
              t,
              activeSection,
              wallCount: model.wallCount,
              onOpenWorkspaceSection: (section) =>
                onChangeSection(activeSection === section ? "devices" : section),
            }}
          />
          {coreLinksAfterPlugins.map(([id, iconNode, label, badgeCount]) => (
            <RailNavButton
              key={id}
              pageId={id}
              label={label}
              active={current === id}
              collapsed={isIconRailMode}
              badge={badgeCount}
              icon={iconNode}
              onClick={() => {
                if (id === "plugins") {
                  onChangeSection(activeSection === id ? "devices" : id);
                } else {
                  onChangeSection("devices");
                  setPane(id);
                }
              }}
            />
          ))}
          <PluginSlotMount
            slotId="nav.workspace"
            variant="rail"
            collapsed={isIconRailMode}
            t={t}
            platform={isWebControllerRuntime() ? "web" : "desktop"}
          />
        </nav>
        {isIconRailMode ? collapsedDevicesSlot : children}
      </div>
      <div
        className={cn(
          "ku-rail-footer flex min-w-0 flex-none flex-col gap-1 pb-3 pt-2",
          isIconRailMode ? "items-center px-2" : "px-3"
        )}
      >
        {showRailHostBar &&
          (isIconRailMode ? (
            <Tooltip>
              <TooltipTrigger asChild>
                <button
                  type="button"
                  data-rail-host-mini=""
                  aria-label={hostBarLabel}
                  className="ku-host-mini"
                  onClick={() => {
                    if (agentHostStatus === null && onRefreshAgentHostStatus) {
                      onRefreshAgentHostStatus();
                      return;
                    }
                    onJumpToReceive?.();
                  }}
                >
                  <span
                    className={cn(
                      "size-2 shrink-0 rounded-full",
                      agentHostStatus === null
                        ? "animate-pulse ku-status-dot-pending"
                        : agentHostStatus.listening
                        ? "ku-live-dot ku-status-dot-live"
                        : "bg-muted-foreground/65"
                    )}
                    aria-hidden="true"
                  />
                </button>
              </TooltipTrigger>
              <TooltipContent side="right" sideOffset={10}>
                {hostBarLabel}
              </TooltipContent>
            </Tooltip>
          ) : (
            <div className="flex min-w-0 items-center gap-1.5 rounded-lg border border-border/70 bg-muted/40 px-2 py-1.5">
              <button
                type="button"
                className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-xs font-medium text-foreground transition-opacity hover:opacity-80"
                title={hostBarLabel}
                onClick={() => onJumpToReceive?.()}
              >
                <span
                  className={cn(
                    "size-1.5 shrink-0 rounded-full",
                    agentHostStatus === null
                      ? "animate-pulse ku-status-dot-pending"
                      : agentHostStatus.listening
                      ? "ku-live-dot ku-status-dot-live"
                      : "bg-muted-foreground"
                  )}
                  aria-hidden="true"
                />
                <span className="min-w-0 truncate">{hostBarLabel}</span>
              </button>
              {agentHostStatus === null ? (
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  className="h-6 shrink-0 px-2 text-[11px]"
                  onClick={() => onRefreshAgentHostStatus?.()}
                >
                  {t("desk.railHostRetry")}
                </Button>
              ) : (
                <Button
                  type="button"
                  variant={agentHostStatus.listening ? "outline" : "default"}
                  size="xs"
                  className="h-6 shrink-0 px-2 text-[11px]"
                  onClick={() => onToggleLocalHosting(!agentHostStatus.listening)}
                >
                  {agentHostStatus.listening
                    ? t("desk.railHostToggleOff")
                    : t("desk.railHostToggleOn")}
                </Button>
              )}
            </div>
          ))}
        <RailNavButton
          pageId="settings"
          label={t("desk.settings")}
          active={activeSection === "settings"}
          collapsed={isIconRailMode}
          icon={<VegaSettingsIcon size={17} />}
          onClick={() => onOpenSettings(undefined, { toggleIfActive: true })}
        />
        <Separator className={cn("my-1", isIconRailMode && "w-8")} />
        {signedIn ? (
          <DropdownMenu>
            {isIconRailMode ? (
              <Tooltip>
                <TooltipTrigger asChild>
                  <DropdownMenuTrigger asChild>
                    <Button
                      type="button"
                      variant="ghost"
                      aria-label={userTitle}
                      className="ku-rail-account ku-rail-account-collapsed size-10 justify-center p-0"
                    >
                      {identity}
                    </Button>
                  </DropdownMenuTrigger>
                </TooltipTrigger>
                <TooltipContent side="right" sideOffset={10}>
                  {userTitle}
                </TooltipContent>
              </Tooltip>
            ) : (
              <DropdownMenuTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  className="ku-rail-account h-11 w-full min-w-0 justify-start gap-2.5 overflow-hidden px-2.5"
                >
                  {identity}
                </Button>
              </DropdownMenuTrigger>
            )}
            <DropdownMenuContent
              align={isIconRailMode ? "end" : "start"}
              side={isIconRailMode ? "right" : "top"}
              sideOffset={isIconRailMode ? 10 : 4}
              className="w-60"
            >
              <DropdownMenuLabel className="truncate">{userTitle}</DropdownMenuLabel>
              {cloudEnabled && account?.signed_in && (
                <p className="flex items-center gap-1.5 px-2 pb-1.5 text-xs text-muted-foreground">
                  <ShieldCheck className="size-3.5" />
                  {temporary
                    ? t("kuku.trustBadgeTemp", { mins: account.temp_idle_timeout_mins ?? 30 })
                    : t("kuku.trustBadgeTrusted")}
                </p>
              )}
              <DropdownMenuSeparator />
              {onOpenAvatarPicker && (
                <DropdownMenuItem onSelect={onOpenAvatarPicker}>
                  <Pencil />
                  {t("avatar.editEntryBtn")}
                </DropdownMenuItem>
              )}
              {model.appLockEnabled && model.onLockNow ? (
                <DropdownMenuItem onSelect={model.onLockNow}>
                  <Lock />
                  {t("kuku.appLockNowBtn")}
                </DropdownMenuItem>
              ) : model.onOpenAppLockSetup ? (
                <DropdownMenuItem onSelect={model.onOpenAppLockSetup}>
                  <Lock />
                  {t("kuku.appLockSetupBtn")}
                </DropdownMenuItem>
              ) : null}
              <DropdownMenuItem onSelect={onOpenFeedback}>
                <CircleHelp />
                {t("proHome.footerHelp")}
              </DropdownMenuItem>
              {privateCloud?.enabled && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem
                    variant="destructive"
                    onSelect={() => {
                      void remoteApi
                        .clearPrivateCloudConfig()
                        .then((next) => {
                          window.dispatchEvent(
                            new CustomEvent("kuku-private-cloud-updated", {
                              detail: { status: next, switchedOfficial: true },
                            })
                          );
                        })
                        .catch((err) => {
                          window.dispatchEvent(
                            new CustomEvent("kuku-private-cloud-updated", {
                              detail: { error: String(err) },
                            })
                          );
                        });
                    }}
                  >
                    <Unplug />
                    {t("hosts.selfHostedDisconnectOfficialBtn")}
                  </DropdownMenuItem>
                </>
              )}
              {cloudEnabled && account?.signed_in && onSignOut && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem variant="destructive" onSelect={onSignOut}>
                    <LogOut />
                    {t("app.signOutBtn")}
                  </DropdownMenuItem>
                </>
              )}
            </DropdownMenuContent>
          </DropdownMenu>
        ) : isIconRailMode ? (
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                type="button"
                variant="ghost"
                aria-label={userTitle}
                className="ku-rail-account ku-rail-account-collapsed size-10 justify-center p-0"
                onClick={() =>
                  cloudEnabled ? onOpenAuthModal("qr") : onOpenSettings("private_net")
                }
              >
                {identity}
              </Button>
            </TooltipTrigger>
            <TooltipContent side="right" sideOffset={10}>
              {userTitle}
            </TooltipContent>
          </Tooltip>
        ) : cloudEnabled ? (
          <Button
            type="button"
            variant="ghost"
            className="ku-rail-account h-10 w-full min-w-0 justify-start gap-2.5 overflow-hidden px-2.5"
            onClick={() => onOpenAuthModal("qr")}
          >
            {identity}
          </Button>
        ) : (
          <Button
            type="button"
            variant="ghost"
            className="ku-rail-account h-10 w-full min-w-0 justify-start gap-2.5 overflow-hidden px-2.5"
            onClick={() => onOpenSettings("private_net")}
          >
            {identity}
          </Button>
        )}
      </div>
    </aside>
  );
}

export function WorkspaceHeader({
  model,
  pane,
  showAdd,
  showRefresh,
  railCollapsed = false,
  onToggleRail,
}: {
  model: DesktopSplitHomeProps;
  pane: WorkPane;
  showAdd: boolean;
  showRefresh: boolean;
  railCollapsed?: boolean;
  onToggleRail?: () => void;
}) {
  const {
    t,
    activeSection,
    onOpenFeedback,
    theme,
    onToggleTheme,
    onOpenAddModal,
    onRefreshSync,
    scanning,
  } = model;
  const [refreshPulse, setRefreshPulse] = useState(false);
  const pulseTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (pulseTimerRef.current !== null) {
        window.clearTimeout(pulseTimerRef.current);
      }
    };
  }, []);

  const cloudEnabled = CLOUD_COMPILED_IN && (model.cloudEnabled ?? true);
  const isStoreChannel = isStorePluginChannel();
  const title = {
    devices: {
      device: t("bento.navHome"),
      manager: t("bento.navDeviceMgr"),
      assist: t("bento.navRemoteConnect"),
      toolbox: t("bento.navToolbox"),
    }[pane],
    assist: t("bento.navRemoteConnect"),
    wall: t("proHome.toolbarWall"),
    stage: t("bento.navRemoteConnect"),
    transfer: t("proHome.toolbarTransfer"),
    apps: t("mobile.tabApps"),
    settings: t("desk.settings"),
    plugins: isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle"),
    terminal: t("desk.terminal"),
  }[activeSection];

  const handleTriggerRefresh = () => {
    setRefreshPulse(true);
    if (pulseTimerRef.current !== null) {
      window.clearTimeout(pulseTimerRef.current);
    }
    pulseTimerRef.current = window.setTimeout(() => {
      pulseTimerRef.current = null;
      setRefreshPulse(false);
    }, 560);
    onRefreshSync();
  };

  const railShortcutLabel = formatWorkspaceRailShortcutLabel();
  const railAriaKeyShortcuts = formatWorkspaceRailAriaKeyShortcuts();

  return (
    <header className="ku-topbar" data-tauri-drag-region>
      {onToggleRail && (
        <IconAction
          title={railCollapsed ? t("desk.expandRailBtn") : t("desk.collapseRailBtn")}
          shortcutHint={railShortcutLabel}
          ariaKeyShortcuts={railAriaKeyShortcuts}
          onClick={onToggleRail}
          ariaExpanded={!railCollapsed}
          className="mr-1.5"
        >
          {railCollapsed ? <PanelLeftOpen /> : <PanelLeftClose />}
        </IconAction>
      )}
      <h1 className="truncate" data-tauri-drag-region>
        {title}
      </h1>
      <div className="h-full flex-1" data-tauri-drag-region />
      {showAdd && (
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="mr-1.5"
          onClick={onOpenAddModal}
        >
          <Plus />
          {t("mobile.addDeviceBtn")}
        </Button>
      )}
      {showRefresh && (
        <IconAction
          title={t("proHome.toolbarRefresh")}
          onClick={handleTriggerRefresh}
          disabled={scanning}
        >
          <RefreshCw
            className={cn(
              scanning ? "animate-spin" : refreshPulse ? "ku-spin-once" : undefined
            )}
          />
        </IconAction>
      )}
      {(showAdd || showRefresh) && (
        <Separator
          orientation="vertical"
          className="mx-2.5 data-vertical:self-center data-[orientation=vertical]:h-4"
        />
      )}
      {model.appLockEnabled && model.onLockNow && (
        <IconAction title={t("kuku.appLockTopbarTooltip")} onClick={model.onLockNow}>
          <Lock />
        </IconAction>
      )}
      <IconAction
        title={theme === "dark" ? t("app.themeLight") : t("app.themeDark")}
        onClick={onToggleTheme}
      >
        <span key={theme} className="ku-theme-icon-pop inline-flex items-center justify-center">
          {theme === "dark" ? <Sun /> : <Moon />}
        </span>
      </IconAction>
      {cloudEnabled ? model.announcementsButton : null}
      <IconAction title={t("proHome.toolbarHelp")} onClick={onOpenFeedback}>
        <CircleHelp />
      </IconAction>
    </header>
  );
}

export function IconAction({
  title,
  shortcutHint,
  ariaKeyShortcuts,
  children,
  onClick,
  disabled,
  ariaExpanded,
  className,
}: {
  title: string;
  shortcutHint?: string;
  ariaKeyShortcuts?: string;
  children: ReactNode;
  onClick: () => void;
  disabled?: boolean;
  ariaExpanded?: boolean;
  className?: string;
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          type="button"
          size="icon-sm"
          className={cn("relative", className)}
          variant="ghost"
          aria-label={title}
          aria-keyshortcuts={ariaKeyShortcuts}
          aria-expanded={ariaExpanded}
          onClick={onClick}
          disabled={disabled}
        >
          {children}
        </Button>
      </TooltipTrigger>
      <TooltipContent>
        <span>{title}</span>
        {shortcutHint && <kbd className="ku-tooltip-kbd">{shortcutHint}</kbd>}
      </TooltipContent>
    </Tooltip>
  );
}

export function MobileWorkspaceTabBar({
  t,
  activeSection,
  hostsCount,
  onSelectSection,
  onSelectSettingsTab,
}: {
  t: T;
  activeSection: DesktopSplitHomeProps["activeSection"];
  hostsCount: number;
  onSelectSection: (
    section: "devices" | "wall" | "stage" | "apps" | "transfer" | "terminal" | "plugins" | "assist"
  ) => void;
  onSelectSettingsTab: () => void;
}) {
  const navRef = useRef<HTMLElement | null>(null);
  const pluginCtx = {
    t,
    activeSection,
    hostsCount,
    onOpenWorkspaceSection: (
      section: "devices" | "wall" | "stage" | "apps" | "transfer" | "terminal" | "plugins"
    ) => onSelectSection(section),
  };
  const beforeAssistActions = usePluginActionContributions("nav.workspace.mobile_tab", pluginCtx, {
    group: "before_assist",
  });
  const afterAssistActions = usePluginActionContributions("nav.workspace.mobile_tab", pluginCtx, {
    group: "after_assist",
  });
  const useCenteredAssistFab = shouldUseCenteredMobileAssistFab({
    beforeAssistExtraCount: beforeAssistActions.length,
    afterAssistExtraCount: afterAssistActions.length,
  });

  useIsomorphicLayoutEffect(() => {
    const nav = navRef.current;
    if (!nav) return;

    let disposed = false;
    let rafId = 0;

    const measure = () => {
      if (disposed) return;
      const activeBtn = nav.querySelector<HTMLElement>(
        'button[aria-current="page"]:not([data-assist-mode="fab"])'
      );
      if (!activeBtn || activeBtn.offsetWidth <= 0) {
        nav.removeAttribute("data-indicator-ready");
        return;
      }
      nav.style.setProperty("--ku-mtab-x", `${activeBtn.offsetLeft}px`);
      nav.style.setProperty("--ku-mtab-w", `${activeBtn.offsetWidth}px`);
      if (nav.getAttribute("data-indicator-ready") !== "true") {
        nav.setAttribute("data-indicator-ready", "true");
      }
    };

    const scheduleMeasure = () => {
      if (rafId) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => {
        rafId = 0;
        measure();
      });
    };

    measure();

    const ro =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => {
            measure();
          })
        : null;
    ro?.observe(nav);

    const mo = new MutationObserver(() => {
      measure();
    });
    mo.observe(nav, {
      attributes: true,
      attributeFilter: ["aria-current", "class", "data-assist-mode"],
      subtree: true,
      childList: true,
    });

    window.addEventListener("resize", scheduleMeasure);
    return () => {
      disposed = true;
      if (rafId) window.cancelAnimationFrame(rafId);
      mo.disconnect();
      ro?.disconnect();
      window.removeEventListener("resize", scheduleMeasure);
    };
  }, [activeSection, useCenteredAssistFab, beforeAssistActions.length, afterAssistActions.length]);

  const totalTabs = 1 + beforeAssistActions.length + 1 + 2 + afterAssistActions.length;

  return (
    <nav
      ref={navRef}
      data-tab-count={totalTabs}
      data-assist-centered={useCenteredAssistFab ? "true" : "false"}
      className="kr-mobile-tabs ku-mobile-tabs"
      aria-label={t("desk.mobileHeading")}
    >
      <Button
        variant="ghost"
        size="sm"
        type="button"
        data-page="devices"
        aria-current={activeSection === "devices" ? "page" : undefined}
        className={`kr-mobile-tab-btn ${activeSection === "devices" ? "active" : ""}`}
        onClick={() => onSelectSection("devices")}
      >
        <VegaMonitorIcon size={19} />
        <span>{t("mobile.tabDevices")}</span>
      </Button>
      <PluginActionSlot
        slot="nav.workspace.mobile_tab"
        variant="mobile-tab"
        group="before_assist"
        ctx={pluginCtx}
      />
      {useCenteredAssistFab ? (
        <Button
          variant="ghost"
          size="sm"
          type="button"
          data-page="assist"
          data-assist-mode="fab"
          aria-current={activeSection === "assist" ? "page" : undefined}
          className={`kr-fab-wrap ${activeSection === "assist" ? "active" : ""}`}
          onClick={() => onSelectSection("assist")}
        >
          <span className="kr-fab-circle">
            <RemoteAssistPlusIcon size={21} />
          </span>
          <span>{t("mobile.tabAssist")}</span>
        </Button>
      ) : (
        <Button
          variant="ghost"
          size="sm"
          type="button"
          data-page="assist"
          data-assist-mode="tab"
          aria-current={activeSection === "assist" ? "page" : undefined}
          className={`kr-mobile-tab-btn ${activeSection === "assist" ? "active" : ""}`}
          onClick={() => onSelectSection("assist")}
        >
          <VegaConnectIcon size={19} />
          <span>{t("mobile.tabAssist")}</span>
        </Button>
      )}
      <Button
        variant="ghost"
        size="sm"
        type="button"
        data-page="transfer"
        aria-current={activeSection === "transfer" ? "page" : undefined}
        className={`kr-mobile-tab-btn ${activeSection === "transfer" ? "active" : ""}`}
        onClick={() => onSelectSection("transfer")}
      >
        <VegaFolderIcon size={19} />
        <span>{t("mobile.tabTools")}</span>
      </Button>
      <PluginActionSlot
        slot="nav.workspace.mobile_tab"
        variant="mobile-tab"
        group="after_assist"
        ctx={pluginCtx}
      />
      <Button
        variant="ghost"
        size="sm"
        type="button"
        data-page="settings"
        aria-current={
          activeSection === "settings" || activeSection === "plugins" ? "page" : undefined
        }
        className={`kr-mobile-tab-btn ${
          activeSection === "settings" || activeSection === "plugins" ? "active" : ""
        }`}
        onClick={onSelectSettingsTab}
      >
        <VegaMeIcon size={19} />
        <span>{t("mobile.tabMe")}</span>
      </Button>
    </nav>
  );
}

export function HostForm({
  t,
  peerId,
  changeId,
  code,
  changeCode,
  busy,
  connect,
}: {
  t: T;
  peerId: string;
  changeId: (v: string) => void;
  code: string;
  changeCode: (v: string) => void;
  busy: boolean;
  connect: DesktopSplitHomeProps["onConnectAssistInput"];
}) {
  const uid = useId();
  return (
    <form
      className="ku-host-form"
      onSubmit={(event) => {
        event.preventDefault();
        if (!busy && peerId.trim()) connect(peerId.trim(), code.trim());
      }}
    >
      <div className="grid gap-2">
        <div className="flex items-center justify-between">
          <Label htmlFor={uid + "-device"}>{t("desk.peerId")}</Label>
          <Popover>
            <PopoverTrigger asChild>
              <Button
                type="button"
                variant="link"
                size="xs"
                className="h-auto px-0 text-muted-foreground"
              >
                <Info className="size-3.5" />
                {t("desk.where")}
              </Button>
            </PopoverTrigger>
            <PopoverContent className="w-72 text-sm" align="end">
              {t("desk.whereHelp")}
            </PopoverContent>
          </Popover>
        </div>
        <div className="relative">
          <Monitor className="pointer-events-none absolute top-1/2 left-3.5 size-[17px] -translate-y-1/2 text-muted-foreground" />
          <Input
            id={uid + "-device"}
            value={peerId}
            autoComplete="off"
            spellCheck={false}
            autoCapitalize="none"
            className="h-11 pl-10"
            onChange={(e) => changeId(e.target.value)}
            placeholder={t("desk.peerHint")}
          />
        </div>
      </div>
      <div className="grid gap-2">
        <Label htmlFor={uid + "-code"}>
          {t("desk.password")}
          <span className="font-normal text-muted-foreground">{t("desk.ifSet")}</span>
        </Label>
        <Input
          id={uid + "-code"}
          type="password"
          autoComplete="off"
          value={code}
          className="h-11 px-3.5"
          onChange={(e) => changeCode(e.target.value)}
          placeholder={t("desk.codeHint")}
        />
      </div>
      <Button
        type="submit"
        size="lg"
        className="mt-1 h-11 w-full disabled:opacity-65"
        disabled={busy || !peerId.trim()}
      >
        {busy ? <LoaderCircle className="animate-spin" /> : null}
        {busy ? t("desk.connecting") : t("proHome.assistConnectBtn")}
        {!busy && <ArrowRight className="ml-1" />}
      </Button>
    </form>
  );
}

export function FirstConnection({
  t,
  form,
  login,
  receive,
}: {
  t: T;
  form: ReactNode;
  login?: () => void;
  receive: () => void;
}) {
  return (
    <section className="ku-first">
      <div className="ku-pairing">
        <PairingArt />
        <h2>{t("desk.start")}</h2>
        {form}
        <div className="mt-4 flex w-full items-center justify-center gap-2">
          {login && (
            <>
              <Button
                type="button"
                variant="link"
                size="sm"
                className="font-normal text-muted-foreground"
                onClick={login}
              >
                {t("desk.sync")}
              </Button>
              <Separator
                orientation="vertical"
                className="data-vertical:self-center data-[orientation=vertical]:h-3.5"
              />
            </>
          )}
          <Button
            type="button"
            variant="link"
            size="sm"
            className="font-normal text-muted-foreground"
            onClick={receive}
          >
            {t("desk.receive")}
            <ChevronDown className="size-3.5 -rotate-90" />
          </Button>
        </div>
      </div>
    </section>
  );
}

function PairingArt() {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 224 100"
      width="188"
      height="84"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.65"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path
        d="M41 65 H17 Q10 65 10 58 V14 Q10 7 17 7 H95 Q102 7 102 14 V32"
        fill="var(--muted)"
      />
      <rect x="10" y="7" width="92" height="58" rx="6" fill="var(--card)" />
      <path d="M48 65 L45 76 H67 L64 65 M36 77 H76" fill="var(--muted)" />
      <path d="M17 14 H95 V56 H17Z" fill="var(--muted)" stroke="none" />
      <path d="M33 24 L35 43 L40 37 L46 46 L50 43 L44 34 L52 32 Z" fill="currentColor" />
      <path d="M75 38 H113 Q120 38 120 45 V58 Q120 65 127 65 H150" strokeDasharray="3 4" />
      <path
        d="M143 87 L148 39 Q149 35 154 35 H207 Q213 35 212 40 L207 87 Z"
        fill="var(--card)"
      />
      <path
        d="M143 87 L148 39 Q149 35 154 35 H207 Q213 35 212 40 L207 87 L143 87Z"
        fill="var(--card)"
      />
      <path d="M153 41 H206 L201 81 H149Z" fill="var(--muted)" stroke="none" />
      <path d="M117 87 H207 Q206 94 198 94 H129 Q120 94 117 87Z" fill="var(--card)" />
      <path
        d="M172 51 L174 70 L179 64 L185 73 L189 70 L183 61 L191 59 Z"
        fill="var(--foreground)"
      />
      <circle cx="75" cy="38" r="3" fill="var(--foreground)" />
      <circle cx="145" cy="65" r="3" fill="var(--foreground)" />
    </svg>
  );
}
