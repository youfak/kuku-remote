import { panelNavigation } from "./stagePanelKeys";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Hand, Keyboard, Maximize2, MousePointer2, Mouse, PictureInPicture2, SlidersHorizontal, X } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { capturePointerSafe, triggerHapticSafe } from "../api/remote";
import {
  loadMobileEdgeTriggersCollapsed,
  saveMobileEdgeTriggersCollapsed,
  STAGE_PREFS_SYNC_EVENT,
  type StageShortcutPreferences,
} from "../utils/stageViewportPreferences";

interface MobileGestureGuideProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  open: boolean;
  onClose: () => void;
}

/**
 * 3-step interactive KuKu mobile remote control tutorial.
 */
export function MobileGestureGuide({ t, open, onClose }: MobileGestureGuideProps) {
  const [step, setStep] = useState<0 | 1 | 2>(0);

  if (!open) return null;

  const nextOrDone = () => {
    if (step < 2) {
      setStep((s) => (s + 1) as 0 | 1 | 2);
    } else {
      setStep(0);
      onClose();
    }
  };

  const pages = [
    {
      title: t("kuku.guideS1Title"),
      items: [
        [MousePointer2, t("kuku.guideS1A"), t("kuku.guideS1ADesc")],
        [Maximize2, t("kuku.guideS1B"), t("kuku.guideS1BDesc")],
        [Mouse, t("kuku.guideS1C"), t("kuku.guideS1CDesc")],
      ],
    },
    {
      title: t("kuku.guideS2Title"),
      items: [
        [Hand, t("kuku.guideS2A"), t("kuku.guideS2ADesc")],
        [Mouse, t("kuku.virtualMouse"), t("kuku.guideVirtualMouse")],
        [Keyboard, t("kuku.guideS2B"), t("kuku.guideS2BDesc")],
      ],
    },
    {
      title: t("kuku.guideS3Title"),
      items: [
        [SlidersHorizontal, t("kuku.guideS3A"), t("kuku.guideS3ADesc")],
        [PictureInPicture2, t("kuku.guideS3B"), t("kuku.guideS3BDesc")],
      ],
    },
  ] as const;

  return (
    <div className="kr-kuku-guide-backdrop kr-kuku-floating-ctl" onClick={nextOrDone}>
      <Card {...panelNavigation} className="kr-kuku-guide-card ku-gesture-guide"
        role="dialog" aria-labelledby="ku-guide-title"
        onClick={(e) => e.stopPropagation()}>
        <header className="flex items-center justify-between gap-2">
          <span className="text-xs font-medium text-muted-foreground">
            {t("kuku.guideBadge", { step: step + 1 })}
          </span>
          <Button type="button" size="icon" variant="ghost" className="kr-kuku-kbd-close"
            aria-label={t("common.close")}
            onClick={() => {
              setStep(0);
              onClose();
            }}>
            <X />
          </Button>
        </header>
        <h2 id="ku-guide-title" aria-live="polite" className="text-lg font-semibold tracking-tight">
          {pages[step].title}
        </h2>
        <ul className="grid list-none gap-4 p-0">
          {pages[step].items.map(([Icon, label, detail]) => (
            <li key={label} className="flex items-start gap-3">
              <span className="inline-flex size-9 shrink-0 items-center justify-center rounded-lg bg-muted">
                <Icon aria-hidden="true" size={18} />
              </span>
              <div>
                <h3 className="text-sm font-medium">{label}</h3>
                <p className="mt-1 text-[13px] leading-relaxed text-muted-foreground">{detail}</p>
              </div>
            </li>
          ))}
        </ul>
        <footer className="flex flex-wrap items-center justify-between gap-1 border-t border-border pt-3">
          <div className="flex">
            {pages.map(({ title }, idx) => (
              <Button type="button" key={idx} variant="ghost" size="icon-sm"
                aria-label={title} aria-current={step === idx ? "step" : undefined}
                onClick={() => setStep(idx as 0 | 1 | 2)}>
                <span className={step === idx ? "h-1.5 w-4 rounded-full bg-foreground" : "size-1.5 rounded-full bg-input"} />
              </Button>
            ))}
          </div>
          <div className="flex items-center gap-1">
            {step > 0 && (
              <Button type="button" variant="ghost"
                onClick={() => setStep((s) => (s - 1) as 0 | 1 | 2)}>
                {t("kuku.guidePrev")}
              </Button>
            )}
            <Button type="button" onClick={nextOrDone}>
              {step < 2 ? t("kuku.guideNext") : t("kuku.guideStart")}
            </Button>
          </div>
        </footer>
      </Card>
    </div>
  );
}

interface LandscapeEdgeTriggersProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  visible: boolean;
  isMacTarget: boolean;
  rightClickModeHeld: boolean;
  onRightClickModeHold: (held: boolean) => void;
  onModifierHold: (bit: number, held: boolean) => void;
}

/**
 * Translucent left-edge hold zones in landscape mode.
 */
export function LandscapeEdgeTriggers(props: LandscapeEdgeTriggersProps) {
  const {
    t,
    visible,
    isMacTarget,
    rightClickModeHeld,
    onRightClickModeHold,
    onModifierHold,
  } = props;
  const [collapsed, setCollapsed] = useState<boolean>(() => loadMobileEdgeTriggersCollapsed());
  const [modifiers, setModifiers] = useState(0);
  const owners = useRef(new Map<number, number>());
  const callbacks = useRef({ onRightClickModeHold, onModifierHold });
  callbacks.current = { onRightClickModeHold, onModifierHold };

  useEffect(() => {
    const sync = (ev: Event) => {
      const detail = (ev as CustomEvent<StageShortcutPreferences>).detail;
      if (detail && typeof detail.mobileEdgeTriggersCollapsed === "boolean") {
        setCollapsed(detail.mobileEdgeTriggersCollapsed);
      } else {
        setCollapsed(loadMobileEdgeTriggersCollapsed());
      }
    };
    window.addEventListener(STAGE_PREFS_SYNC_EVENT, sync);
    return () => window.removeEventListener(STAGE_PREFS_SYNC_EVENT, sync);
  }, []);

  useLayoutEffect(() => {
    const previous = callbacks.current;
    const clear = () => {
      for (const bit of owners.current.keys()) {
        if (bit) previous.onModifierHold(bit, false);
        else previous.onRightClickModeHold(false);
      }
      owners.current.clear();
      setModifiers(0);
    };
    const checkHidden = () => { if (document.hidden) clear(); };
    window.addEventListener("pagehide", clear);
    window.addEventListener("blur", clear);
    window.addEventListener("kuku-system-pip", clear);
    document.addEventListener("visibilitychange", checkHidden);
    return () => {
      window.removeEventListener("pagehide", clear);
      window.removeEventListener("blur", clear);
      window.removeEventListener("kuku-system-pip", clear);
      document.removeEventListener("visibilitychange", checkHidden);
      clear();
    };
  }, [visible, isMacTarget, collapsed]);

  if (!visible) return null;
  if (collapsed) {
    return (
      <div className="kr-kuku-edge-zones is-collapsed">
        <button
          type="button"
          className="kr-kuku-edge-reveal-tab kr-kuku-floating-ctl"
          aria-label={t("stage.expandEdgeTriggersAria")}
          title={t("stage.expandEdgeTriggersAria")}
          onClick={(e) => {
            e.stopPropagation();
            triggerHapticSafe("light");
            setCollapsed(false);
            saveMobileEdgeTriggersCollapsed(false);
          }}
        >
          <svg
            width="13"
            height="13"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2.2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <polyline points="9 18 15 12 9 6" />
          </svg>
        </button>
      </div>
    );
  }
  const hold = (bit: number) => {
    const end = (e: ReactPointerEvent<HTMLButtonElement>) => {
      e.stopPropagation();
      if (owners.current.get(bit) !== e.pointerId) return;
      owners.current.delete(bit);
      if (!bit) onRightClickModeHold(false);
      else {
        setModifiers(value => value & ~bit);
        onModifierHold(bit, false);
      }
    };
    return {
      onPointerDown: (e: ReactPointerEvent<HTMLButtonElement>) => {
        e.stopPropagation();
        if (owners.current.has(bit)) return;
        capturePointerSafe(e.currentTarget, e.pointerId);
        owners.current.set(bit, e.pointerId);
        triggerHapticSafe("light");
        if (!bit) onRightClickModeHold(true);
        else {
          setModifiers(value => value | bit);
          onModifierHold(bit, true);
        }
      },
      onPointerUp: end, onPointerCancel: end, onLostPointerCapture: end,
    };
  };
  const command = isMacTarget ? 0x08 : 0x01;
  return (
    <div className="kr-kuku-edge-zones">
      <button
        type="button"
        className="kr-kuku-edge-toggle kr-kuku-floating-ctl"
        aria-label={t("stage.collapseEdgeTriggersAria")}
        title={t("stage.collapseEdgeTriggersAria")}
        onClick={(e) => {
          e.stopPropagation();
          triggerHapticSafe("light");
          setCollapsed(true);
          saveMobileEdgeTriggersCollapsed(true);
        }}
      >
        <svg
          width="12"
          height="12"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2.2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <polyline points="15 18 9 12 15 6" />
        </svg>
      </button>
      {[
        { bit: 0, label: t("kuku.edgeRightClickShort"), ariaLabel: t("kuku.edgeRightClick") },
        { bit: 2, label: "Shift" },
        { bit: command, label: isMacTarget ? "⌘" : "Ctrl" },
      ].map(({ bit, label, ariaLabel }) => {
        const pressed = bit ? Boolean(modifiers & bit) : rightClickModeHeld;
        return (
          <Button variant="ghost" size="sm" key={bit} type="button" aria-pressed={pressed}
            aria-label={ariaLabel} title={ariaLabel}
            className={`kr-kuku-edge-pill kr-kuku-floating-ctl ${pressed ? "pressed" : ""}`} {...hold(bit)}>
            {label}
          </Button>
        );
      })}
    </div>
  );
}
