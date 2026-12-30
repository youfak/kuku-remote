import type { ReactNode } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";

export interface RailNavButtonProps {
  label: string;
  tooltipLabel?: string;
  expandedTitle?: string;
  pageId?: string;
  pluginActionId?: string;
  pluginSlotKey?: string;
  active: boolean;
  collapsed: boolean;
  badge?: number | string | null;
  icon: ReactNode;
  disabled?: boolean;
  onClick: () => void;
}

/**
 * Shared desktop Vega rail navigation item used across core sections (`WorkspaceChrome`),
 * built-in plugin action slots (`PluginActionSlot`), and custom plugin slots (`PluginSlotMount`).
 * Guarantees consistent expanded/collapsed `aria-label`, count badges, and right-side Tooltips.
 */
export function RailNavButton({
  label,
  tooltipLabel,
  expandedTitle,
  pageId,
  pluginActionId,
  pluginSlotKey,
  active,
  collapsed,
  badge,
  icon,
  disabled,
  onClick,
}: RailNavButtonProps) {
  const hasBadge = badge !== undefined && badge !== null && badge !== "" && badge !== 0;
  const baseTooltip = tooltipLabel ?? label;
  const tipLabel = hasBadge ? `${baseTooltip} (${badge})` : baseTooltip;

  const btn = (
    <Button
      type="button"
      variant="ghost"
      data-page={pageId}
      data-plugin-action={pluginActionId}
      data-plugin-slot={pluginSlotKey}
      className="ku-nav-action"
      title={collapsed ? undefined : expandedTitle}
      aria-label={collapsed ? tipLabel : undefined}
      aria-current={active ? "page" : undefined}
      disabled={disabled}
      onClick={onClick}
    >
      <span className="ku-nav-ico-wrap">
        {icon}
        {collapsed && hasBadge && (
          <span className="ku-rail-count-dot" aria-hidden="true">
            {badge}
          </span>
        )}
      </span>
      {!collapsed && (
        <span className="ku-rail-label min-w-0 flex-1 truncate text-left">{label}</span>
      )}
      {!collapsed && hasBadge && (
        <Badge variant="secondary" className="ku-rail-badge ml-auto shrink-0">
          {badge}
        </Badge>
      )}
    </Button>
  );

  if (!collapsed) return btn;

  return (
    <Tooltip>
      <TooltipTrigger asChild>{btn}</TooltipTrigger>
      <TooltipContent side="right" sideOffset={10}>
        {tipLabel}
      </TooltipContent>
    </Tooltip>
  );
}
