import type { ReactNode } from "react";
import {
  ChevronRight,
  Download,
  Files,
  FolderOpen,
  FolderSync,
  Grid2x2,
  LayoutGrid,
  MonitorUp,
  Network,
  PackagePlus,
  Power,
  Puzzle,
  RotateCcw,
  SquareTerminal,
  Terminal,
  Upload,
  Webhook,
  type LucideIcon,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { DropdownMenuItem } from "@/components/ui/dropdown-menu";
import { RailNavButton } from "../components/RailNavButton";
import {
  VegaAppsIcon,
  VegaConnectIcon,
  VegaFolderIcon,
  VegaPluginsIcon,
  VegaTransferIcon,
  VegaWallIcon,
} from "../components/Icons";
import {
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemMedia,
  ItemTitle,
} from "@/components/ui/item";
import {
  usePluginActionContributions,
  type HostActionSlotId,
  type HostPluginActionContext,
  type PluginActionIconName,
} from "./pluginActionContributions";

const ACTION_ICON_MAP: Record<PluginActionIconName, LucideIcon> = {
  "folder-open": FolderOpen,
  "folder-sync": FolderSync,
  files: Files,
  upload: Upload,
  download: Download,
  "package-plus": PackagePlus,
  terminal: SquareTerminal,
  "terminal-config": Terminal,
  network: Network,
  "layout-grid": LayoutGrid,
  "grid-2x2": Grid2x2,
  "monitor-up": MonitorUp,
  power: Power,
  "rotate-ccw": RotateCcw,
  webhook: Webhook,
  puzzle: Puzzle,
};

export function resolvePluginActionIcon(name: PluginActionIconName): LucideIcon {
  return ACTION_ICON_MAP[name] ?? Puzzle;
}

function renderVegaNavActionIcon(name: PluginActionIconName, size: number): ReactNode {
  switch (name) {
    case "grid-2x2":
      return <VegaAppsIcon size={size} />;
    case "layout-grid":
      return <VegaWallIcon size={size} />;
    case "files":
      return <VegaTransferIcon size={size} />;
    case "folder-open":
      return <VegaFolderIcon size={size} />;
    case "monitor-up":
      return <VegaConnectIcon size={size} />;
    case "puzzle":
      return <VegaPluginsIcon size={size} />;
    default: {
      const Icon = resolvePluginActionIcon(name);
      return <Icon className="shrink-0" style={{ width: size, height: size }} />;
    }
  }
}

export type PluginActionSlotVariant =
  | "mobile-sheet-quick"
  | "mobile-sheet-power"
  | "mobile-sheet-tool"
  | "dashboard-row"
  | "pro-toolbar"
  | "bento-action"
  | "bento-tool"
  | "bento-dropdown"
  | "wall-tile"
  | "rail"
  | "mobile-tab"
  | "toolbox-items";

export function PluginActionQuickRow({
  slot,
  ctx,
  leading,
}: {
  slot: HostActionSlotId;
  ctx: HostPluginActionContext;
  leading: ReactNode;
}) {
  const actions = usePluginActionContributions(slot, ctx);
  return (
    <div
      style={{
        display: "grid",
        gridTemplateColumns: actions.length > 0 ? "1fr 1fr" : "1fr",
        gap: 8,
      }}
    >
      {leading}
      {actions.map((action) => (
        <Button
          key={action.id}
          variant="outline"
          size="default"
          type="button"
          disabled={action.disabled}
          data-plugin-action={action.id}
          onClick={action.onInvoke}
        >
          {action.label}
        </Button>
      ))}
    </div>
  );
}

/**
 * Renders declarative plugin-contributed actions for a host mount slot.
 * Deliberately NOT gated on `__KUKU_STORE_CHANNEL__` so statically bundled official
 * plugins in Store builds inject the exact same actions when enabled via `plugins-state.json`.
 */
export function PluginActionSlot({
  slot,
  variant,
  ctx,
  group,
  collapsed = false,
}: {
  slot: HostActionSlotId;
  variant: PluginActionSlotVariant;
  ctx: HostPluginActionContext;
  group?: string;
  collapsed?: boolean;
}) {
  const actions = usePluginActionContributions(slot, ctx, { group });
  if (actions.length === 0) return null;

  if (variant === "mobile-sheet-quick") {
    return (
      <>
        {actions.map((action) => (
          <Button
            key={action.id}
            variant="outline"
            size="default"
            type="button"
            disabled={action.disabled}
            data-plugin-action={action.id}
            onClick={action.onInvoke}
          >
            {action.label}
          </Button>
        ))}
      </>
    );
  }

  if (variant === "mobile-sheet-power") {
    const powerButtons = actions.filter((a) => a.group !== "webhook");
    const extraButtons = actions.filter((a) => a.group === "webhook");
    return (
      <>
        {powerButtons.length > 0 && (
          <div
            style={{
              display: "grid",
              gridTemplateColumns: powerButtons.length > 1 ? "1fr 1fr" : "1fr",
              gap: 8,
            }}
          >
            {powerButtons.map((action) => {
              const Icon = resolvePluginActionIcon(action.icon);
              return (
                <Button
                  key={action.id}
                  variant="outline"
                  size="default"
                  type="button"
                  disabled={action.disabled}
                  data-plugin-action={action.id}
                  className={
                    action.tone === "destructive"
                      ? "border-[var(--destructive-border)] text-destructive hover:bg-[var(--destructive-soft)] hover:text-destructive"
                      : undefined
                  }
                  onClick={action.onInvoke}
                >
                  <Icon aria-hidden="true" />
                  <span>{action.label}</span>
                </Button>
              );
            })}
          </div>
        )}
        {extraButtons.map((action) => {
          const Icon = resolvePluginActionIcon(action.icon);
          return (
            <Button
              key={action.id}
              variant="outline"
              size="default"
              type="button"
              disabled={action.disabled}
              data-plugin-action={action.id}
              onClick={action.onInvoke}
            >
              <Icon aria-hidden="true" />
              <span>{action.label}</span>
              {action.badge !== null && (
                <Badge variant="secondary" className="ml-auto px-1.5 py-0 text-[10px]">
                  {action.badge}
                </Badge>
              )}
            </Button>
          );
        })}
      </>
    );
  }

  if (variant === "mobile-sheet-tool") {
    return (
      <>
        {actions.map((action) => {
          const Icon = resolvePluginActionIcon(action.icon);
          return (
            <Button
              key={action.id}
              variant="outline"
              size="default"
              type="button"
              disabled={action.disabled}
              data-plugin-action={action.id}
              onClick={action.onInvoke}
            >
              <Icon className="size-[15px] shrink-0" aria-hidden="true" />
              <span>{action.label}</span>
              {action.badge !== null && (
                <Badge variant="secondary" className="ml-auto px-1.5 py-0 text-[10px]">
                  {action.badge}
                </Badge>
              )}
            </Button>
          );
        })}
      </>
    );
  }

  if (variant === "dashboard-row") {
    return (
      <>
        {actions.map((action) => (
          <Button
            key={action.id}
            variant="outline"
            size="sm"
            type="button"
            className="kr-btn"
            style={action.badge !== null ? { gap: 5 } : undefined}
            disabled={action.disabled}
            data-plugin-action={action.id}
            onClick={action.onInvoke}
          >
            <span>{action.label}</span>
            {action.badge !== null && (
              <span
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  justifyContent: "center",
                  minWidth: 16,
                  height: 16,
                  padding: "0 4px",
                  borderRadius: 999,
                  fontSize: 10.5,
                  fontWeight: 700,
                  lineHeight: 1,
                  background: "var(--online-soft)",
                  color: "var(--online-text)",
                  border: "1px solid var(--online-border)",
                }}
              >
                {action.badge}
              </span>
            )}
          </Button>
        ))}
      </>
    );
  }

  if (variant === "pro-toolbar") {
    return (
      <>
        {actions.map((action) => {
          const Icon = resolvePluginActionIcon(action.icon);
          return (
            <Button
              key={action.id}
              variant={action.tone === "outline" ? "outline" : "ghost"}
              size="xs"
              type="button"
              disabled={action.disabled}
              data-plugin-action={action.id}
              className={`kr-pro-tool-btn${action.active ? " selected" : ""}`}
              onClick={action.onInvoke}
            >
              <Icon className="size-4 shrink-0" aria-hidden="true" />
              <span>{action.label}</span>
              {action.badge !== null && (
                <span
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    justifyContent: "center",
                    minWidth: 18,
                    height: 18,
                    padding: "0 5px",
                    borderRadius: 999,
                    fontSize: 11,
                    fontWeight: 700,
                    lineHeight: 1,
                    background: "var(--online-soft)",
                    color: "var(--online-text)",
                    border: "1px solid var(--online-border)",
                  }}
                >
                  {action.badge}
                </span>
              )}
            </Button>
          );
        })}
      </>
    );
  }

  if (variant === "bento-action") {
    return (
      <>
        {actions.map((action) => {
          const Icon = resolvePluginActionIcon(action.icon);
          return (
            <Button
              key={action.id}
              variant="ghost"
              disabled={action.disabled}
              aria-pressed={action.active || undefined}
              data-plugin-action={action.id}
              onClick={action.onInvoke}
            >
              <Icon />
              {action.label}
              {action.badge !== null && <Badge variant="secondary">{action.badge}</Badge>}
              <ChevronRight />
            </Button>
          );
        })}
      </>
    );
  }

  if (variant === "bento-tool") {
    return (
      <>
        {actions.map((action) => {
          const Icon = resolvePluginActionIcon(action.icon);
          return (
            <Button
              key={action.id}
              variant={action.tone === "destructive" ? "destructive" : "outline"}
              disabled={action.disabled}
              title={action.tooltip}
              data-plugin-action={action.id}
              onClick={action.onInvoke}
            >
              <Icon />
              {action.label}
              {action.badge !== null && <Badge variant="secondary">{action.badge}</Badge>}
            </Button>
          );
        })}
      </>
    );
  }

  if (variant === "bento-dropdown") {
    return (
      <>
        {actions.map((action) => {
          const Icon = resolvePluginActionIcon(action.icon);
          return (
            <DropdownMenuItem
              key={action.id}
              disabled={action.disabled}
              data-plugin-action={action.id}
              onSelect={action.onInvoke}
            >
              <Icon />
              <span className="flex-1 truncate">{action.label}</span>
              {action.badge !== null && (
                <Badge variant="secondary" className="ml-auto px-1.5 py-0 text-[10px]">
                  {action.badge}
                </Badge>
              )}
            </DropdownMenuItem>
          );
        })}
      </>
    );
  }

  if (variant === "wall-tile") {
    return (
      <>
        {actions.map((action) => {
          const Icon = resolvePluginActionIcon(action.icon);
          return (
            <Button
              key={action.id}
              type="button"
              size="sm"
              variant="ghost"
              disabled={action.disabled}
              title={action.tooltip ?? action.label}
              aria-label={action.tooltip ?? action.label}
              data-plugin-action={action.id}
              onClick={action.onInvoke}
            >
              <Icon className="size-3.5 shrink-0" aria-hidden="true" />
              <span>{action.label}</span>
            </Button>
          );
        })}
      </>
    );
  }

  if (variant === "rail") {
    return (
      <>
        {actions.map((action) => (
          <RailNavButton
            key={action.id}
            pageId={action.dataKey}
            pluginActionId={action.id}
            label={action.label}
            active={action.active}
            collapsed={collapsed}
            badge={action.badge}
            icon={renderVegaNavActionIcon(action.icon, 17)}
            disabled={action.disabled}
            onClick={action.onInvoke}
          />
        ))}
      </>
    );
  }

  if (variant === "mobile-tab") {
    return (
      <>
        {actions.map((action) => (
          <Button
            key={action.id}
            variant="ghost"
            size="sm"
            type="button"
            data-page={action.dataKey}
            data-plugin-action={action.id}
            aria-current={action.active ? "page" : undefined}
            className={`kr-mobile-tab-btn ${action.active ? "active" : ""}`}
            onClick={action.onInvoke}
          >
            {renderVegaNavActionIcon(action.icon, 19)}
            <span>{action.label}</span>
            {action.dot && (
              <span
                style={{
                  position: "absolute",
                  top: 6,
                  right: "24%",
                  width: 6,
                  height: 6,
                  borderRadius: 999,
                  background: "var(--online)",
                }}
              />
            )}
          </Button>
        ))}
      </>
    );
  }

  // variant === "toolbox-items"
  return (
    <>
      {actions.map((action) => {
        const Icon = resolvePluginActionIcon(action.icon);
        return (
          <Item
            key={action.id}
            role="listitem"
            className="ku-tool"
            data-tool={action.dataKey ?? action.id}
            data-plugin-action={action.id}
          >
            <ItemMedia className="ku-tool-icon">
              <Icon className="size-[19px]" />
            </ItemMedia>
            <ItemContent>
              <ItemTitle>{action.label}</ItemTitle>
              {action.description && (
                <ItemDescription
                  id={"ku-tool-" + (action.dataKey ?? action.id)}
                  className="text-[13px]"
                >
                  {action.description}
                </ItemDescription>
              )}
            </ItemContent>
            <ItemActions>
              {action.badge !== null && <Badge variant="secondary">{action.badge}</Badge>}
              {!action.disabled && <ChevronRight className="size-4 text-muted-foreground" />}
            </ItemActions>
            <Button
              type="button"
              variant="ghost"
              className="absolute inset-0 size-full hover:bg-transparent"
              aria-label={action.label}
              aria-describedby={
                action.description ? "ku-tool-" + (action.dataKey ?? action.id) : undefined
              }
              disabled={action.disabled}
              onClick={action.onInvoke}
            />
          </Item>
        );
      })}
    </>
  );
}
