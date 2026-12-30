import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import type { SheetSubmenuMotionKind } from "../utils/mobileNavMotion";

const useIsomorphicLayoutEffect =
  typeof window !== "undefined" ? useLayoutEffect : useEffect;

function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  try {
    return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  } catch {
    return false;
  }
}

export interface AnimatedSheetStageProps {
  pageKey: string;
  direction: SheetSubmenuMotionKind;
  className?: string;
  panelClassName?: string;
  children: ReactNode;
}

/**
 * Smoothly animates bottom-sheet / control-center internal submenu transitions:
 * - Horizontal `push` / `pop` panel slide (`250ms cubic-bezier(0.32, 0.72, 0, 1)`)
 * - Smooth height interpolation from previous panel height to new panel height,
 *   releasing explicit `height` and `transform` after completion so sticky headers,
 *   dynamic collapsibles, and portals remain unconstrained.
 */
export function AnimatedSheetStage({
  pageKey,
  direction,
  className,
  panelClassName,
  children,
}: AnimatedSheetStageProps) {
  const outerRef = useRef<HTMLDivElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const lastHeightRef = useRef<number>(0);
  const prevKeyRef = useRef<string>(pageKey);
  const cleanupTimerRef = useRef<number | null>(null);
  const [activeMotion, setActiveMotion] = useState<SheetSubmenuMotionKind>("none");

  useEffect(() => {
    const panel = panelRef.current;
    if (!panel || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => {
      if (panel.offsetHeight > 0) {
        lastHeightRef.current = panel.offsetHeight;
      }
    });
    ro.observe(panel);
    if (panel.offsetHeight > 0) {
      lastHeightRef.current = panel.offsetHeight;
    }
    return () => {
      ro.disconnect();
    };
  }, [pageKey]);

  useIsomorphicLayoutEffect(() => {
    if (prevKeyRef.current === pageKey) return;
    prevKeyRef.current = pageKey;

    if (cleanupTimerRef.current !== null) {
      window.clearTimeout(cleanupTimerRef.current);
      cleanupTimerRef.current = null;
    }

    if (direction === "none" || prefersReducedMotion()) {
      setActiveMotion("none");
      if (outerRef.current) {
        outerRef.current.style.height = "";
        outerRef.current.removeAttribute("data-height-animating");
      }
      return;
    }

    const outer = outerRef.current;
    const panel = panelRef.current;
    const fromH = lastHeightRef.current;
    const toH = panel?.offsetHeight ?? 0;

    setActiveMotion(direction);

    if (outer && fromH > 0 && toH > 0 && Math.abs(fromH - toH) > 2) {
      outer.setAttribute("data-height-animating", "true");
      outer.style.transition = "none";
      outer.style.height = `${fromH}px`;
      // Force layout commit before transitioning to target height
      void outer.offsetHeight;
      outer.style.transition = "height 250ms var(--ku-ease-nav, cubic-bezier(0.32, 0.72, 0, 1))";
      outer.style.height = `${toH}px`;
    }

    lastHeightRef.current = toH || fromH;

    cleanupTimerRef.current = window.setTimeout(() => {
      cleanupTimerRef.current = null;
      setActiveMotion("none");
      if (outerRef.current) {
        outerRef.current.style.height = "";
        outerRef.current.style.transition = "";
        outerRef.current.removeAttribute("data-height-animating");
      }
    }, 280);
  }, [pageKey, direction]);

  useEffect(() => {
    return () => {
      if (cleanupTimerRef.current !== null) {
        window.clearTimeout(cleanupTimerRef.current);
      }
    };
  }, []);

  return (
    <div ref={outerRef} className={cn("ku-sheet-stage", className)}>
      <div
        ref={panelRef}
        key={pageKey}
        data-sheet-motion={activeMotion !== "none" ? activeMotion : undefined}
        className={cn("ku-sheet-stage-panel", panelClassName)}
        onAnimationEnd={(e) => {
          if (e.target === e.currentTarget) {
            setActiveMotion("none");
          }
        }}
      >
        {children}
      </div>
    </div>
  );
}
