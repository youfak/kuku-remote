/**
 * Pure navigation motion & hierarchy direction resolvers for mobile tab transitions,
 * two-level "Me" settings parallax Push/Pop, and bottom-sheet submenu Push/Pop.
 */

export type MobileWorkspaceSection =
  | "devices"
  | "apps"
  | "assist"
  | "transfer"
  | "settings"
  | "plugins"
  | "stage"
  | "terminal"
  | "wall";

export type MobilePageMotionKind = "none" | "tab-fwd" | "tab-back" | "push" | "pop";

export type SheetSubmenuMotionKind = "none" | "push" | "pop";

const MOBILE_TAB_ORDER: Record<string, number> = {
  devices: 0,
  apps: 1,
  assist: 2,
  transfer: 3,
  settings: 4,
  plugins: 4,
};

const IMMERSIVE_SECTIONS = new Set<MobileWorkspaceSection>(["stage", "terminal", "wall"]);

/**
 * Resolves the directional mobile viewport transition between two workspace sections:
 * - Bottom 5-slot tab switches slide horizontally by index delta (`tab-fwd` / `tab-back`),
 *   including 1-tap quick-jumps from `devices` (0) left-swipe "Transfer" -> `transfer` (3).
 * - Entering `plugins` from `settings` ("Me") pushes right-to-left (`push`), and returning pops (`pop`).
 * - Immersive remote stage / terminal transitions return `none` so fixed overlays stay untouched.
 */
export function resolveMobileSectionMotion(
  prevSection: MobileWorkspaceSection,
  nextSection: MobileWorkspaceSection
): MobilePageMotionKind {
  if (prevSection === nextSection) return "none";
  if (IMMERSIVE_SECTIONS.has(prevSection) || IMMERSIVE_SECTIONS.has(nextSection)) {
    return "none";
  }
  if (prevSection === "settings" && nextSection === "plugins") {
    return "push";
  }
  if (prevSection === "plugins" && nextSection === "settings") {
    return "pop";
  }
  const prevIdx = MOBILE_TAB_ORDER[prevSection];
  const nextIdx = MOBILE_TAB_ORDER[nextSection];
  if (prevIdx === undefined || nextIdx === undefined || prevIdx === nextIdx) {
    return "none";
  }
  return nextIdx > prevIdx ? "tab-fwd" : "tab-back";
}

/**
 * Maps MobileControlCenter submenu pages (and nested editors) to a monotonic hierarchy depth
 * so every forward drill-down animates as `push` and every back navigation animates as `pop`.
 */
export function resolveControlCenterPageDepth(page: string, nestedEditorOpen = false): number {
  if (page === "main") return 0;
  if (page === "network" || page === "shortcuts") {
    return nestedEditorOpen ? 3 : 2;
  }
  return nestedEditorOpen ? 2 : 1;
}

/**
 * Resolves horizontal sheet submenu direction (`push` / `pop` / `none`) from depth delta.
 */
export function resolveSheetSubmenuMotion(
  prevDepth: number,
  nextDepth: number
): SheetSubmenuMotionKind {
  if (nextDepth > prevDepth) return "push";
  if (nextDepth < prevDepth) return "pop";
  return "none";
}

/**
 * Determines whether the mobile bottom-bar "Remote Assist" (`远程协助`) item should render
 * as a prominent centered FAB (`[+]`) or as a uniform peer tab button (`VegaConnectIcon`):
 * - Core tabs contribute 1 tab before `assist` (`设备`) and 2 tabs after `assist` (`文件`, `我的`).
 * - The prominent `[+]` FAB style is ONLY balanced when the total tab count is odd AND `assist`
 *   sits at the exact symmetric center (`leftCount === rightCount`, e.g., 5 tabs with `应用` enabled).
 * - Whenever the bar has 4 tabs, any even number of tabs, or an asymmetric layout, `assist`
 *   renders as a standard peer tab button matching all sibling tabs.
 */
export function shouldUseCenteredMobileAssistFab(opts: {
  beforeAssistExtraCount: number;
  afterAssistExtraCount: number;
}): boolean {
  const beforeExtra = Math.max(0, Math.floor(opts.beforeAssistExtraCount));
  const afterExtra = Math.max(0, Math.floor(opts.afterAssistExtraCount));
  const leftCount = 1 + beforeExtra;
  const rightCount = 2 + afterExtra;
  const totalCount = leftCount + 1 + rightCount;
  return totalCount % 2 === 1 && leftCount === rightCount;
}
