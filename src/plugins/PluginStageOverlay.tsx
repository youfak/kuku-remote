import { ShieldAlert } from "lucide-react";
import { useEffect, useRef } from "react";
import { Button } from "@/components/ui/button";
import {
  subscribeStageLongPressProgress,
  subscribeStagePointerPosition,
  triggerPluginInputEmergencyStop,
  usePluginInputInjectActive,
  usePluginStageCursor,
} from "./pluginRuntimeBus";

export interface PluginStageOverlayProps {
  t: (key: string, params?: Record<string, string | number>) => string;
}

const RING_CIRCUMFERENCE = 2 * Math.PI * 18;

/**
 * Zero-re-render 144Hz stage overlay for ABI v1.2 custom cursors, long-press hold rings,
 * and the plugin input injection emergency-stop pill.
 */
export function PluginStageOverlay({ t }: PluginStageOverlayProps) {
  const cursor = usePluginStageCursor();
  const injectActive = usePluginInputInjectActive();
  const cursorElRef = useRef<HTMLDivElement | null>(null);
  const lpElRef = useRef<HTMLDivElement | null>(null);
  const lpCircleRef = useRef<SVGCircleElement | null>(null);

  useEffect(() => {
    if (!cursor) return;
    return subscribeStagePointerPosition((pos) => {
      const el = cursorElRef.current;
      if (!el) return;
      if (!pos) {
        el.style.display = "none";
        return;
      }
      const x = pos.x - cursor.sizePx / 2 + cursor.hotspotX;
      const y = pos.y - cursor.sizePx / 2 + cursor.hotspotY;
      el.style.display = "block";
      el.style.transform = `translate3d(${x}px, ${y}px, 0)`;
    });
  }, [cursor]);

  useEffect(() => {
    return subscribeStageLongPressProgress((state) => {
      const el = lpElRef.current;
      const circle = lpCircleRef.current;
      if (!el || !circle) return;
      if (!state) {
        el.style.display = "none";
        return;
      }
      const clamped = Math.min(1, Math.max(0, state.progress));
      el.style.display = "block";
      el.style.transform = `translate3d(${state.x - 22}px, ${state.y - 22}px, 0)`;
      circle.setAttribute("stroke-dashoffset", String(RING_CIRCUMFERENCE * (1 - clamped)));
    });
  }, []);

  return (
    <div
      className="pointer-events-none absolute inset-0 z-20 overflow-hidden"
      aria-hidden="true"
    >
      {cursor && (
        <div
          ref={cursorElRef}
          style={{
            display: "none",
            position: "absolute",
            left: 0,
            top: 0,
            width: cursor.sizePx,
            height: cursor.sizePx,
            willChange: "transform",
          }}
        >
          {cursor.style === "custom_svg" && cursor.svgDataUri ? (
            <img
              src={cursor.svgDataUri}
              alt=""
              style={{ width: "100%", height: "100%", objectFit: "contain" }}
            />
          ) : cursor.style === "crosshair" ? (
            <svg width={cursor.sizePx} height={cursor.sizePx} viewBox="0 0 24 24">
              <line x1="12" y1="2" x2="12" y2="22" stroke={cursor.color || "#3b82f6"} strokeWidth="1.75" />
              <line x1="2" y1="12" x2="22" y2="12" stroke={cursor.color || "#3b82f6"} strokeWidth="1.75" />
              <circle cx="12" cy="12" r="3" fill="none" stroke={cursor.color || "#3b82f6"} strokeWidth="1.5" />
            </svg>
          ) : cursor.style === "spotlight" ? (
            <div
              style={{
                width: "100%",
                height: "100%",
                borderRadius: "9999px",
                background: `radial-gradient(circle, ${cursor.color || "#3b82f6"}44 0%, transparent 72%)`,
                border: `1.5px solid ${cursor.color || "#3b82f6"}aa`,
              }}
            />
          ) : (
            <div
              style={{
                width: "100%",
                height: "100%",
                borderRadius: "9999px",
                border: `2px solid ${cursor.color || "#3b82f6"}`,
              }}
            />
          )}
        </div>
      )}

      <div
        ref={lpElRef}
        style={{
          display: "none",
          position: "absolute",
          left: 0,
          top: 0,
          width: 44,
          height: 44,
          willChange: "transform",
        }}
      >
        <svg width="44" height="44" viewBox="0 0 44 44">
          <circle
            cx="22"
            cy="22"
            r="18"
            fill="none"
            stroke="rgba(59,130,246,0.22)"
            strokeWidth="3.5"
          />
          <circle
            ref={lpCircleRef}
            cx="22"
            cy="22"
            r="18"
            fill="none"
            stroke="rgb(59,130,246)"
            strokeWidth="3.5"
            strokeDasharray={String(RING_CIRCUMFERENCE)}
            strokeDashoffset={String(RING_CIRCUMFERENCE)}
            transform="rotate(-90 22 22)"
          />
        </svg>
      </div>

      {injectActive && (
        <div className="pointer-events-auto absolute right-3 top-3">
          <Button
            type="button"
            variant="destructive"
            size="sm"
            className="h-7 gap-1.5 px-2.5 text-xs shadow-md"
            onClick={() => triggerPluginInputEmergencyStop()}
          >
            <ShieldAlert className="size-3.5" />
            {t("plugins.stopInputInjectBtn")}
          </Button>
        </div>
      )}
    </div>
  );
}
