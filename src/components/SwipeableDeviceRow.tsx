import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { triggerHapticSafe } from "../api/remote";
import {
  VegaDisconnectIcon,
  VegaFolderIcon,
  VegaSettingsIcon,
  VegaTrashIcon,
} from "./Icons";

export interface SwipeableDeviceRowProps {
  rowKey: string;
  openKey: string | null;
  onOpenKeyChange: (key: string | null) => void;
  deleting?: boolean;
  transferLabel?: string;
  transferDisabled?: boolean;
  transferDisabledHint?: string;
  onTransfer?: () => void;
  manageLabel: string;
  deleteLabel: string;
  isDisconnect?: boolean;
  onManage: () => void;
  onDelete: () => void;
  onTap: () => void;
  children: ReactNode;
}

const ACTION_WIDTH_THREE = 172;
const ACTION_WIDTH_TWO = 122;
const LONG_PRESS_MS = 420;

export function SwipeableDeviceRow({
  rowKey,
  openKey,
  onOpenKeyChange,
  deleting = false,
  transferLabel,
  transferDisabled = false,
  transferDisabledHint,
  onTransfer,
  manageLabel,
  deleteLabel,
  isDisconnect = false,
  onManage,
  onDelete,
  onTap,
  children,
}: SwipeableDeviceRowProps) {
  const hasTransferTile = Boolean(transferLabel);
  const actionWidth = hasTransferTile ? ACTION_WIDTH_THREE : ACTION_WIDTH_TWO;
  const isOpen = openKey === rowKey;
  const [offsetX, setOffsetX] = useState(0);
  const offsetXRef = useRef(0);
  const [dragging, setDragging] = useState(false);
  const [pressing, setPressing] = useState(false);
  const [longPressPulse, setLongPressPulse] = useState(false);

  const startXRef = useRef(0);
  const startYRef = useRef(0);
  const startOffsetRef = useRef(0);
  const startTimeRef = useRef(0);
  const lockedDirRef = useRef<"none" | "horizontal" | "vertical">("none");
  const movedRef = useRef(false);
  const longPressFiredRef = useRef(false);
  const suppressClickRef = useRef(false);
  const longPressTimerRef = useRef<number | null>(null);

  useEffect(() => {
    if (!dragging) {
      const targetX = isOpen ? -actionWidth : 0;
      offsetXRef.current = targetX;
      setOffsetX(targetX);
    }
  }, [isOpen, dragging, actionWidth]);

  useEffect(() => {
    return () => {
      if (longPressTimerRef.current !== null) {
        window.clearTimeout(longPressTimerRef.current);
      }
    };
  }, []);

  const clearLongPress = () => {
    if (longPressTimerRef.current !== null) {
      window.clearTimeout(longPressTimerRef.current);
      longPressTimerRef.current = null;
    }
  };

  const handleTouchStart = (e: React.TouchEvent<HTMLDivElement>) => {
    if (e.touches.length !== 1) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest("button")) return;

    const touch = e.touches[0];
    startXRef.current = touch.clientX;
    startYRef.current = touch.clientY;
    startOffsetRef.current = isOpen ? -actionWidth : 0;
    startTimeRef.current = performance.now();
    lockedDirRef.current = "none";
    movedRef.current = false;
    longPressFiredRef.current = false;
    setPressing(true);

    clearLongPress();
    longPressTimerRef.current = window.setTimeout(() => {
      longPressTimerRef.current = null;
      if (movedRef.current || lockedDirRef.current !== "none") return;
      longPressFiredRef.current = true;
      suppressClickRef.current = true;
      setPressing(false);
      setDragging(false);
      offsetXRef.current = 0;
      setOffsetX(0);
      setLongPressPulse(true);
      triggerHapticSafe("medium");
      if (openKey) onOpenKeyChange(null);
      window.setTimeout(() => setLongPressPulse(false), 260);
      onManage();
    }, LONG_PRESS_MS);
  };

  const handleTouchMove = (e: React.TouchEvent<HTMLDivElement>) => {
    if (e.touches.length !== 1 || longPressFiredRef.current) return;
    const touch = e.touches[0];
    const dx = touch.clientX - startXRef.current;
    const dy = touch.clientY - startYRef.current;

    if (Math.hypot(dx, dy) > 8) {
      movedRef.current = true;
      clearLongPress();
      setPressing(false);
    }

    if (lockedDirRef.current === "none") {
      if (Math.abs(dx) > 10 && Math.abs(dx) > Math.abs(dy) * 1.25) {
        lockedDirRef.current = "horizontal";
        setDragging(true);
        if (openKey && openKey !== rowKey) {
          onOpenKeyChange(null);
        }
      } else if (Math.abs(dy) > 10) {
        lockedDirRef.current = "vertical";
      }
    }

    if (lockedDirRef.current === "horizontal") {
      let next = startOffsetRef.current + dx;
      if (next > 0) {
        next = next * 0.18;
      } else if (next < -actionWidth) {
        const extra = -actionWidth - next;
        next = -actionWidth - extra * 0.25;
      }
      offsetXRef.current = next;
      setOffsetX(next);
    }
  };

  const handleTouchEnd = () => {
    clearLongPress();
    setPressing(false);

    if (lockedDirRef.current === "horizontal") {
      suppressClickRef.current = true;
      const curOffset = offsetXRef.current;
      const elapsed = Math.max(16, performance.now() - startTimeRef.current);
      const delta = curOffset - startOffsetRef.current;
      const velocity = delta / elapsed;
      const shouldOpen = curOffset < -52 || velocity < -0.35;
      setDragging(false);
      if (shouldOpen) {
        if (!isOpen) triggerHapticSafe("light");
        offsetXRef.current = -actionWidth;
        setOffsetX(-actionWidth);
        onOpenKeyChange(rowKey);
      } else {
        offsetXRef.current = 0;
        setOffsetX(0);
        if (isOpen) onOpenKeyChange(null);
      }
      lockedDirRef.current = "none";
      window.setTimeout(() => {
        suppressClickRef.current = false;
      }, 80);
      return;
    }

    lockedDirRef.current = "none";
  };

  const revealProgress = offsetX < -2 ? Math.min(1, (-offsetX - 2) / 28) : 0;
  const isRevealed = offsetX < -4;
  const effectiveTransferDisabled = Boolean(transferDisabled || !onTransfer);

  return (
    <div
      className={`kr-swipe-row${deleting ? " is-deleting" : ""}${isOpen ? " is-swiped" : ""}`}
      data-swipe-cols={hasTransferTile ? "3" : "2"}
      style={{ "--kr-swipe-w": `${actionWidth}px` } as CSSProperties}
      onContextMenu={(e) => {
        e.preventDefault();
        triggerHapticSafe("light");
        onManage();
      }}
    >
      <div
        className="kr-swipe-actions"
        aria-hidden={revealProgress <= 0}
        style={{
          opacity: revealProgress,
          visibility: revealProgress > 0 ? "visible" : "hidden",
          pointerEvents: isOpen ? "auto" : "none",
        }}
      >
        {hasTransferTile && (
          <button
            type="button"
            disabled={effectiveTransferDisabled}
            aria-disabled={effectiveTransferDisabled || undefined}
            tabIndex={isOpen && !effectiveTransferDisabled ? 0 : -1}
            title={
              effectiveTransferDisabled && transferDisabledHint
                ? transferDisabledHint
                : transferLabel
            }
            className="kr-swipe-action-tile is-transfer"
            onClick={(e) => {
              e.stopPropagation();
              if (effectiveTransferDisabled || !onTransfer) return;
              triggerHapticSafe("light");
              onOpenKeyChange(null);
              onTransfer();
            }}
          >
            <VegaFolderIcon size={15} />
            <span className="truncate">{transferLabel}</span>
          </button>
        )}
        <button
          type="button"
          tabIndex={isOpen ? 0 : -1}
          className="kr-swipe-action-tile is-manage"
          onClick={(e) => {
            e.stopPropagation();
            triggerHapticSafe("light");
            onOpenKeyChange(null);
            onManage();
          }}
        >
          <VegaSettingsIcon size={15} />
          <span className="truncate">{manageLabel}</span>
        </button>
        <button
          type="button"
          tabIndex={isOpen ? 0 : -1}
          className="kr-swipe-action-tile is-delete"
          onClick={(e) => {
            e.stopPropagation();
            triggerHapticSafe("medium");
            onOpenKeyChange(null);
            onDelete();
          }}
        >
          {isDisconnect ? <VegaDisconnectIcon size={15} /> : <VegaTrashIcon size={15} />}
          <span className="truncate">{deleteLabel}</span>
        </button>
      </div>

      <div
        className={`kr-swipe-content${isRevealed ? " is-revealed" : ""}${
          pressing ? " is-pressing" : ""
        }${longPressPulse ? " is-longpress-pulse" : ""}${dragging ? " is-dragging" : ""}`}
        style={{
          transform: `translate3d(${offsetX}px, 0, 0)${
            longPressPulse ? " scale(0.972)" : pressing ? " scale(0.988)" : ""
          }`,
        }}
        onTouchStart={handleTouchStart}
        onTouchMove={handleTouchMove}
        onTouchEnd={handleTouchEnd}
        onTouchCancel={handleTouchEnd}
        onClick={(e) => {
          const target = e.target as HTMLElement | null;
          if (target?.closest("button")) return;
          if (suppressClickRef.current) {
            suppressClickRef.current = false;
            return;
          }
          if (isOpen) {
            onOpenKeyChange(null);
            return;
          }
          if (openKey) {
            onOpenKeyChange(null);
            return;
          }
          onTap();
        }}
      >
        {children}
      </div>
    </div>
  );
}
