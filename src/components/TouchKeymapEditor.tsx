import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Eye,
  Grid2x2,
  Pencil,
  Plus,
  Redo2,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from "react";
import { capturePointerSafe } from "../api/remote";
import type { TargetCapabilities } from "../types/remote";
import {
  formatKeyBindingDisplay,
  listTouchKeyCatalogByCategory,
  parseComboLabels,
  parseStickFourKeys,
  type TouchKeyCategory,
} from "../utils/touchKeymapCatalog";
import {
  clampControlCenter,
  computeControlRadiusPx,
  controlPercentToPx,
  controlPxToPercent,
  detectControlCollisions,
  resolveNonOverlappingPosition,
  type TouchKeymapBounds,
} from "../utils/touchKeymapRuntime";
import {
  MAX_CONTROLS_PER_PLAN,
  MAX_DISPLAY_NAME_LEN,
  MAX_GRID_ITEMS,
  MAX_MACRO_STEPS,
  MAX_PLAN_NAME_LEN,
  MAX_RADIAL_ITEMS,
  clonePlanAsCustom,
  cloneTouchKeymapPlan,
  createDefaultControl,
  type TouchCaptureHalf,
  type TouchControlKind,
  type TouchKeymapControl,
  type TouchKeymapPlan,
  type TouchMacroAction,
  type TouchPlanCategory,
  type TouchScrollDirection,
  type TouchViewportZone,
} from "../utils/touchKeymapSchema";
import { computeToggleMoveDelta } from "../utils/touchVirtualMouseEngine";
import { TouchKeymapOverlay, renderTouchControlVisual } from "./TouchKeymapOverlay";
import { panelNavigation } from "./stagePanelKeys";

export interface TouchKeymapEditorProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  plan: TouchKeymapPlan;
  globalOpacity: number;
  globalScale?: number;
  isMacTarget: boolean;
  capabilities?: TargetCapabilities["input"];
  cssRotated90: 0 | 90 | 180 | -90;
  stageWrapRef?: RefObject<HTMLDivElement | null>;
  onChangeGlobalOpacity: (opacity: number) => void;
  onSave: (plan: TouchKeymapPlan) => void;
  onCancel: () => void;
}

const CONTROL_KINDS: readonly TouchControlKind[] = [
  "single_key",
  "combo_key",
  "dpad_stick",
  "scroll_bidirectional",
  "scroll_oneway",
  "radial_menu",
  "grid_menu",
  "macro",
];

const KIND_LABEL_KEYS: Record<TouchControlKind, string> = {
  single_key: "touchKeymap.kindSingle",
  combo_key: "touchKeymap.kindCombo",
  dpad_stick: "touchKeymap.kindStick",
  scroll_bidirectional: "touchKeymap.kindScroll2d",
  scroll_oneway: "touchKeymap.kindScroll1d",
  radial_menu: "touchKeymap.kindRadial",
  grid_menu: "touchKeymap.kindGrid",
  macro: "touchKeymap.kindMacro",
};

const CATEGORY_LABEL_KEYS: Record<TouchKeyCategory, string> = {
  common: "touchKeymap.catCommon",
  letters: "touchKeymap.catLetters",
  digits: "touchKeymap.catDigits",
  fn: "touchKeymap.catFn",
  modifiers: "touchKeymap.catModifiers",
  navigation: "touchKeymap.catNavigation",
  symbols: "touchKeymap.catSymbols",
  mouse: "touchKeymap.catMouse",
  gamepad: "touchKeymap.catGamepad",
};

type PickerTarget =
  | { kind: "binding" }
  | { kind: "stick_slot"; index: 0 | 1 | 2 | 3 }
  | { kind: "sub_item"; itemId: string }
  | { kind: "macro_step"; stepId: string }
  | { kind: "macro_record" };

export function TouchKeymapEditor({
  t,
  plan,
  globalOpacity,
  globalScale = 1,
  isMacTarget,
  capabilities,
  cssRotated90,
  onChangeGlobalOpacity,
  onSave,
  onCancel,
}: TouchKeymapEditorProps) {
  const editorRootRef = useRef<HTMLDivElement | null>(null);
  const [draft, setDraft] = useState<TouchKeymapPlan>(() => {
    if (!plan.builtin) return cloneTouchKeymapPlan(plan);
    const baseName = plan.nameKey ? t(plan.nameKey) : plan.name;
    return clonePlanAsCustom(plan, `${baseName} (${t("touchKeymap.catCustom")})`);
  });
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [editingPlanName, setEditingPlanName] = useState(false);
  const [toolbarCollapsed, setToolbarCollapsed] = useState(false);
  const [addMenuOpen, setAddMenuOpen] = useState(false);
  const [viewportPanelOpen, setViewportPanelOpen] = useState(false);
  const [previewMode, setPreviewMode] = useState(false);
  const [pickerTarget, setPickerTarget] = useState<PickerTarget | null>(null);
  const [pickerCategory, setPickerCategory] = useState<TouchKeyCategory>("common");
  const [recordingMacro, setRecordingMacro] = useState(false);
  const [snapToGrid, setSnapToGrid] = useState(false);
  const [inspectorCollapsed, setInspectorCollapsed] = useState(false);
  const [isDraggingNode, setIsDraggingNode] = useState(false);
  const [historyVersion, setHistoryVersion] = useState(0);
  const historyPastRef = useRef<TouchKeymapPlan[]>([]);
  const historyFutureRef = useRef<TouchKeymapPlan[]>([]);
  const dragSnapshotRef = useRef<TouchKeymapPlan | null>(null);
  const lastRecordTsRef = useRef<number>(0);

  const MAX_UNDO_STEPS = 30;
  const pushUndoSnapshot = (snap: TouchKeymapPlan) => {
    historyPastRef.current.push(cloneTouchKeymapPlan(snap));
    if (historyPastRef.current.length > MAX_UNDO_STEPS) {
      historyPastRef.current.shift();
    }
    historyFutureRef.current = [];
    setHistoryVersion((v) => v + 1);
  };

  const handleUndo = () => {
    const prev = historyPastRef.current.pop();
    if (!prev) return;
    historyFutureRef.current.push(cloneTouchKeymapPlan(draft));
    setDraft(prev);
    setSelectedId((cur) =>
      cur && prev.controls.some((c) => c.id === cur) ? cur : (prev.controls[0]?.id ?? null)
    );
    setHistoryVersion((v) => v + 1);
  };

  const handleRedo = () => {
    const next = historyFutureRef.current.pop();
    if (!next) return;
    historyPastRef.current.push(cloneTouchKeymapPlan(draft));
    setDraft(next);
    setSelectedId((cur) =>
      cur && next.controls.some((c) => c.id === cur) ? cur : (next.controls[0]?.id ?? null)
    );
    setHistoryVersion((v) => v + 1);
  };

  const undoRedoRef = useRef<{
    undo: () => void;
    redo: () => void;
    deleteSelected: () => void;
  }>({
    undo: () => {},
    redo: () => {},
    deleteSelected: () => {},
  });
  const canUndo = historyVersion >= 0 && historyPastRef.current.length > 0;
  const canRedo = historyVersion >= 0 && historyFutureRef.current.length > 0;

  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if (previewMode) return;
      const tag = (ev.target as HTMLElement | null)?.tagName?.toLowerCase();
      if (tag === "input" || tag === "textarea" || tag === "select") return;
      const mod = ev.metaKey || ev.ctrlKey;
      if (mod && ev.key.toLowerCase() === "z" && !ev.shiftKey) {
        ev.preventDefault();
        undoRedoRef.current.undo();
      } else if (
        mod &&
        ((ev.key.toLowerCase() === "z" && ev.shiftKey) || ev.key.toLowerCase() === "y")
      ) {
        ev.preventDefault();
        undoRedoRef.current.redo();
      } else if (!mod && (ev.key === "Delete" || ev.key === "Backspace")) {
        ev.preventDefault();
        undoRedoRef.current.deleteSelected();
      }
    };
    const onBlur = () => {
      dragRef.current = null;
      dragSnapshotRef.current = null;
      setIsDraggingNode(false);
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("blur", onBlur);
    };
  }, [previewMode]);

  const [bounds, setBounds] = useState<TouchKeymapBounds>({
    width: typeof window !== "undefined" ? window.innerWidth : 800,
    height: typeof window !== "undefined" ? window.innerHeight : 450,
    safeLeft: 12,
    safeTop: 64,
    safeRight: 12,
    safeBottom: 16,
  });

  const dragRef = useRef<{
    id: string;
    pointerId: number;
    startX: number;
    startY: number;
    originX: number;
    originY: number;
  } | null>(null);

  useEffect(() => {
    const el = editorRootRef.current;
    if (!el) return;
    const update = () => {
      const rect = el.getBoundingClientRect();
      const fallbackW = cssRotated90 === 90 || cssRotated90 === -90 ? rect.height : rect.width;
      const fallbackH = cssRotated90 === 90 || cssRotated90 === -90 ? rect.width : rect.height;
      const w = el.clientWidth > 0 ? el.clientWidth : fallbackW;
      const h = el.clientHeight > 0 ? el.clientHeight : fallbackH;
      setBounds({
        width: Math.max(240, Math.round(w)),
        height: Math.max(200, Math.round(h)),
        safeLeft: 12,
        safeTop: 64,
        safeRight: 12,
        safeBottom: 16,
      });
    };
    update();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(update);
      ro.observe(el);
      return () => ro.disconnect();
    }
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, [cssRotated90]);

  const catalogGroups = useMemo(() => listTouchKeyCatalogByCategory(), []);
  const activeGroup = useMemo(
    () => catalogGroups.find((g) => g.category === pickerCategory) ?? catalogGroups[0],
    [catalogGroups, pickerCategory]
  );

  const collisions = useMemo(
    () => detectControlCollisions(draft.controls, bounds, 2, globalScale),
    [draft.controls, bounds, globalScale]
  );

  const selectedControl = useMemo(
    () => draft.controls.find((c) => c.id === selectedId) ?? null,
    [draft.controls, selectedId]
  );

  const updateControl = (
    id: string,
    updater: (c: TouchKeymapControl) => TouchKeymapControl,
    recordUndo = true
  ) => {
    setDraft((prev) => {
      if (recordUndo) {
        pushUndoSnapshot(prev);
      }
      return {
        ...prev,
        controls: prev.controls.map((c) => (c.id === id ? updater(c) : c)),
      };
    });
  };

  const handleAddControl = (kind: TouchControlKind) => {
    setAddMenuOpen(false);
    if (draft.controls.length >= MAX_CONTROLS_PER_PLAN) return;
    pushUndoSnapshot(draft);
    const fresh = createDefaultControl(kind, 50, 50);
    const r = computeControlRadiusPx(fresh.kind, fresh.rate, globalScale);
    const placed = resolveNonOverlappingPosition(
      bounds.width * 0.5,
      bounds.height * 0.5,
      r,
      draft.controls,
      bounds,
      6,
      globalScale
    );
    fresh.position = controlPxToPercent(placed.x, placed.y, bounds);
    setDraft((prev) => ({ ...prev, controls: [...prev.controls, fresh] }));
    setSelectedId(fresh.id);
    setViewportPanelOpen(false);
  };

  const handleClearAll = () => {
    if (draft.controls.length === 0) return;
    pushUndoSnapshot(draft);
    setDraft((prev) => ({ ...prev, controls: [] }));
    setSelectedId(null);
    setAddMenuOpen(false);
  };

  const handleAutoSeparate = () => {
    pushUndoSnapshot(draft);
    setDraft((prev) => {
      const next: TouchKeymapControl[] = [];
      for (let i = 0; i < prev.controls.length; i += 1) {
        const ctl = prev.controls[i];
        if (!ctl.visible) {
          next.push(ctl);
          continue;
        }
        const r = computeControlRadiusPx(ctl.kind, ctl.rate, globalScale);
        const raw = controlPercentToPx(ctl.position, bounds);
        const solved = resolveNonOverlappingPosition(
          raw.x,
          raw.y,
          r,
          next,
          bounds,
          6,
          globalScale
        );
        next.push({ ...ctl, position: controlPxToPercent(solved.x, solved.y, bounds) });
      }
      return { ...prev, controls: next };
    });
  };

  const handleDuplicateSelected = () => {
    if (!selectedControl || draft.controls.length >= MAX_CONTROLS_PER_PLAN) return;
    pushUndoSnapshot(draft);
    const copy: TouchKeymapControl = {
      ...selectedControl,
      id: `k_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`,
      position: { ...selectedControl.position },
      extra: { ...selectedControl.extra },
      ...(selectedControl.macroSteps
        ? { macroSteps: selectedControl.macroSteps.map((s) => ({ ...s })) }
        : {}),
      ...(selectedControl.subItems
        ? { subItems: selectedControl.subItems.map((s) => ({ ...s })) }
        : {}),
    };
    const r = computeControlRadiusPx(copy.kind, copy.rate, globalScale);
    const origin = controlPercentToPx(copy.position, bounds);
    const placed = resolveNonOverlappingPosition(
      origin.x + r * 2,
      origin.y,
      r,
      draft.controls,
      bounds,
      6,
      globalScale
    );
    copy.position = controlPxToPercent(placed.x, placed.y, bounds);
    setDraft((prev) => ({ ...prev, controls: [...prev.controls, copy] }));
    setSelectedId(copy.id);
  };

  const handleDeleteSelected = () => {
    if (!selectedControl) return;
    pushUndoSnapshot(draft);
    setDraft((prev) => {
      const remaining = prev.controls.filter((c) => c.id !== selectedControl.id);
      setSelectedId(remaining[0]?.id ?? null);
      return { ...prev, controls: remaining };
    });
  };

  undoRedoRef.current = {
    undo: handleUndo,
    redo: handleRedo,
    deleteSelected: handleDeleteSelected,
  };

  const handleNodePointerDown = (
    e: ReactPointerEvent<HTMLDivElement>,
    ctl: TouchKeymapControl
  ) => {
    e.stopPropagation();
    e.preventDefault();
    capturePointerSafe(e.currentTarget, e.pointerId);
    setSelectedId(ctl.id);
    setViewportPanelOpen(false);
    setAddMenuOpen(false);
    dragSnapshotRef.current = cloneTouchKeymapPlan(draft);
    setIsDraggingNode(true);
    const center = controlPercentToPx(ctl.position, bounds);
    dragRef.current = {
      id: ctl.id,
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      originX: center.x,
      originY: center.y,
    };
  };

  const handleNodePointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    e.stopPropagation();
    const ctl = draft.controls.find((c) => c.id === d.id);
    if (!ctl) return;
    const { dx, dy } = computeToggleMoveDelta(
      e.clientX - d.startX,
      e.clientY - d.startY,
      cssRotated90
    );
    const r = computeControlRadiusPx(ctl.kind, ctl.rate, globalScale);
    const clamped = clampControlCenter(d.originX + dx, d.originY + dy, r, bounds);
    const rawPos = controlPxToPercent(clamped.x, clamped.y, bounds);
    const pos = snapToGrid
      ? {
          relX: Math.round(rawPos.relX / 2) * 2,
          relY: Math.round(rawPos.relY / 2) * 2,
        }
      : rawPos;
    updateControl(d.id, (prev) => ({ ...prev, position: pos }), false);
  };

  const handleNodePointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    if (dragSnapshotRef.current) {
      pushUndoSnapshot(dragSnapshotRef.current);
      dragSnapshotRef.current = null;
    }
    setIsDraggingNode(false);
    dragRef.current = null;
  };

  const handlePickKey = (keyLabel: string) => {
    if (!selectedControl || !pickerTarget) return;
    if (pickerTarget.kind === "binding") {
      if (selectedControl.kind === "combo_key") {
        const cur = parseComboLabels(selectedControl.label, 4).map((s) => s.label);
        const idx = cur.indexOf(keyLabel);
        const next = idx >= 0 ? cur.filter((x) => x !== keyLabel) : [...cur, keyLabel].slice(0, 4);
        updateControl(selectedControl.id, (c) => ({
          ...c,
          label: next.length > 0 ? next.join("+") : keyLabel,
        }));
      } else {
        updateControl(selectedControl.id, (c) => ({ ...c, label: keyLabel }));
        setPickerTarget(null);
      }
      return;
    }

    if (pickerTarget.kind === "stick_slot") {
      const slots = parseStickFourKeys(selectedControl.label).map((s) => s.label);
      slots[pickerTarget.index] = keyLabel;
      updateControl(selectedControl.id, (c) => ({ ...c, label: slots.join("+") }));
      setPickerTarget(null);
      return;
    }

    if (pickerTarget.kind === "sub_item") {
      updateControl(selectedControl.id, (c) => ({
        ...c,
        subItems: (c.subItems ?? []).map((it) =>
          it.id === pickerTarget.itemId ? { ...it, label: keyLabel } : it
        ),
      }));
      setPickerTarget(null);
      return;
    }

    if (pickerTarget.kind === "macro_step") {
      updateControl(selectedControl.id, (c) => ({
        ...c,
        macroSteps: (c.macroSteps ?? []).map((s) =>
          s.id === pickerTarget.stepId ? { ...s, label: keyLabel } : s
        ),
      }));
      setPickerTarget(null);
      return;
    }

    if (pickerTarget.kind === "macro_record") {
      const now = Date.now();
      const gap = lastRecordTsRef.current > 0 ? Math.min(2000, now - lastRecordTsRef.current) : 40;
      lastRecordTsRef.current = now;
      updateControl(selectedControl.id, (c) => {
        const cur = c.macroSteps ?? [];
        if (cur.length >= MAX_MACRO_STEPS) return c;
        return {
          ...c,
          macroSteps: [
            ...cur,
            {
              id: `rec_${now.toString(36)}_${cur.length}`,
              action: "tap",
              label: keyLabel,
              delayMs: gap,
            },
          ],
        };
      });
    }
  };

  const selectedComboLabels =
    selectedControl && selectedControl.kind === "combo_key"
      ? parseComboLabels(selectedControl.label, 4).map((s) => s.label)
      : [];

  return (
    <div
      ref={editorRootRef}
      className="kr-tkm-editor-root kr-kuku-floating-ctl"
      role="dialog"
      aria-label={t("touchKeymap.editorTitle")}
      {...panelNavigation}
      onPointerDown={(e) => {
        e.stopPropagation();
        if (e.target === editorRootRef.current) {
          setAddMenuOpen(false);
          setSelectedId(null);
          setEditingPlanName(false);
        }
      }}
      onWheel={(e) => e.stopPropagation()}
    >
      {/* Top-Left Inline Editable Plan Name Pill */}
      {editingPlanName ? (
        <div
          className="kr-tkm-editor-name-pill"
          style={{ cursor: "text" }}
          onPointerDown={(e) => e.stopPropagation()}
        >
          <input
            type="text"
            autoFocus
            className="kr-tkm-editor-name-input"
            style={{ height: 24, width: 132, background: "transparent", border: "none", padding: 0 }}
            value={draft.name}
            maxLength={MAX_PLAN_NAME_LEN}
            aria-label={t("touchKeymap.planName")}
            onChange={(e) => setDraft((prev) => ({ ...prev, name: e.target.value }))}
            onBlur={() => setEditingPlanName(false)}
            onKeyDown={(e) => {
              if (e.key === "Enter") setEditingPlanName(false);
            }}
          />
        </div>
      ) : (
        <button
          type="button"
          className="kr-tkm-editor-name-pill"
          onClick={() => setEditingPlanName(true)}
          title={t("touchKeymap.planName")}
        >
          <span>{draft.name || "Custom Layout"}</span>
          <Pencil size={12} />
        </button>
      )}

      {/* Top-Right Tuckable Floating Action Bar (Image 4 style) */}
      <div
        className={`kr-tkm-editor-action-wrap${toolbarCollapsed ? " collapsed" : ""}`}
        onPointerDown={(e) => e.stopPropagation()}
      >
        <div className="kr-tkm-editor-action-bar">
          <button
            type="button"
            className="kr-tkm-editor-bar-btn"
            onClick={() => handleAddControl("single_key")}
          >
            <Plus size={13} />
            <span>{t("touchKeymap.addSingleKey")}</span>
          </button>

          <button
            type="button"
            className="kr-tkm-editor-bar-btn"
            onClick={() => handleAddControl("combo_key")}
          >
            <Plus size={13} />
            <span>{t("touchKeymap.addComboKey")}</span>
          </button>

          <button
            type="button"
            className="kr-tkm-editor-bar-btn"
            style={addMenuOpen ? { background: "rgba(59, 130, 246, 0.85)" } : undefined}
            onClick={() => {
              setAddMenuOpen((v) => !v);
              setViewportPanelOpen(false);
            }}
          >
            <Plus size={13} />
            <span>{t("touchKeymap.moreTools")}</span>
          </button>

          <button
            type="button"
            className="kr-tkm-editor-bar-btn"
            onClick={handleClearAll}
          >
            {t("touchKeymap.clearAll")}
          </button>

          <button
            type="button"
            className="kr-tkm-editor-bar-btn"
            onClick={onCancel}
          >
            {t("touchKeymap.cancel")}
          </button>

          <button
            type="button"
            disabled={draft.controls.length === 0}
            className="kr-tkm-editor-bar-btn primary"
            onClick={() => {
              if (draft.controls.length === 0) return;
              onSave({ ...draft, name: draft.name.trim() || "Custom Layout" });
            }}
          >
            {t("touchKeymap.save")}
          </button>
        </div>

        <button
          type="button"
          className="kr-tkm-editor-pull-tab"
          aria-label={toolbarCollapsed ? t("touchKeymap.expandToolbar") : t("touchKeymap.collapseToolbar")}
          onClick={() => {
            setToolbarCollapsed((v) => !v);
            setAddMenuOpen(false);
          }}
        >
          {toolbarCollapsed ? <ChevronDown size={13} /> : <ChevronUp size={13} />}
        </button>

        {/* Overflow Add & Advanced Tools Popover */}
        {addMenuOpen && !previewMode && !toolbarCollapsed && (
          <div className="kr-tkm-editor-more-menu">
            <div style={{ display: "grid", gridTemplateColumns: "repeat(2, 1fr)", gap: 6 }}>
              {CONTROL_KINDS.filter((k) => k !== "single_key" && k !== "combo_key").map((kind) => (
                <button
                  key={kind}
                  type="button"
                  className="kr-tkm-editor-btn"
                  onClick={() => handleAddControl(kind)}
                >
                  {t(KIND_LABEL_KEYS[kind])}
                </button>
              ))}
            </div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap", borderTop: "1px solid rgba(148,163,184,0.22)", paddingTop: 8 }}>
              <button
                type="button"
                className={`kr-tkm-editor-btn${viewportPanelOpen ? " active" : ""}`}
                onClick={() => {
                  setViewportPanelOpen((v) => !v);
                  setAddMenuOpen(false);
                }}
              >
                {t("touchKeymap.viewportLook")}
              </button>
              <button
                type="button"
                className="kr-tkm-editor-btn"
                disabled={!canUndo}
                title={t("touchKeymap.undo")}
                style={{ opacity: canUndo ? 1 : 0.42 }}
                onClick={handleUndo}
              >
                <Undo2 size={13} />
              </button>
              <button
                type="button"
                className="kr-tkm-editor-btn"
                disabled={!canRedo}
                title={t("touchKeymap.redo")}
                style={{ opacity: canRedo ? 1 : 0.42 }}
                onClick={handleRedo}
              >
                <Redo2 size={13} />
              </button>
              <button
                type="button"
                className={`kr-tkm-editor-btn${snapToGrid ? " active" : ""}`}
                title={t("touchKeymap.snapGrid")}
                onClick={() => setSnapToGrid((v) => !v)}
              >
                <Grid2x2 size={13} />
              </button>
              <button
                type="button"
                className={`kr-tkm-editor-btn${previewMode ? " active" : ""}`}
                onClick={() => {
                  setPreviewMode((v) => !v);
                  setAddMenuOpen(false);
                }}
              >
                <Eye size={13} />
                <span>{previewMode ? t("touchKeymap.exitPreview") : t("touchKeymap.previewTest")}</span>
              </button>
            </div>
            <div className="kr-tkm-inspector-row" style={{ paddingTop: 2 }}>
              <span className="kr-tkm-inspector-label">
                {t("touchKeymap.opacity")} {Math.round(globalOpacity * 100)}%
              </span>
              <input
                type="range"
                min={0.15}
                max={1}
                step={0.05}
                value={globalOpacity}
                aria-label={t("touchKeymap.opacity")}
                style={{ width: 120 }}
                onChange={(e) => onChangeGlobalOpacity(Number(e.target.value))}
              />
            </div>
          </div>
        )}
      </div>

      {/* Preview Mode Exit Pill */}
      {previewMode && (
        <button
          type="button"
          className="kr-tkm-editor-bar-btn primary"
          style={{
            position: "fixed",
            top: "max(12px, env(safe-area-inset-top))",
            right: "max(14px, env(safe-area-inset-right))",
            zIndex: 101,
          }}
          onClick={() => setPreviewMode(false)}
        >
          {t("touchKeymap.exitPreview")}
        </button>
      )}

      {/* Preview Mode vs Edit Mode Canvas */}
      {previewMode ? (
        <TouchKeymapOverlay
          t={t}
          plan={draft}
          visible={true}
          controlsVisible={true}
          globalOpacity={globalOpacity}
          globalScale={globalScale}
          isMacTarget={isMacTarget}
          capabilities={capabilities}
          cssRotated90={cssRotated90}
          stageWrapRef={editorRootRef}
          previewMode={true}
        />
      ) : (
        <>
          <div className="kr-tkm-editor-grid" onPointerDown={() => { setAddMenuOpen(false); setSelectedId(null); }} />
          {draft.viewportControl.enabled && draft.viewportControl.zone !== "off" && (
            <div className={`kr-tkm-editor-zone-hint zone-${draft.viewportControl.zone}`}>
              {t("touchKeymap.viewportZoneHint")}
            </div>
          )}

          {draft.controls.map((ctl) => {
            const r = computeControlRadiusPx(ctl.kind, ctl.rate, globalScale);
            const rawPos = controlPercentToPx(ctl.position, bounds);
            const clamped = clampControlCenter(rawPos.x, rawPos.y, r, bounds);
            const isSelected = ctl.id === selectedId;
            const hasCollision = collisions.has(ctl.id);

            if (ctl.kind === "dpad_stick") {
              const stickLabels = parseStickFourKeys(ctl.label);
              return (
                <div
                  key={ctl.id}
                  className={`kr-tkm-control kr-tkm-stick kr-tkm-editor-node${isSelected ? " selected" : ""}${hasCollision ? " collision" : ""}`}
                  style={{
                    left: clamped.x,
                    top: clamped.y,
                    width: r * 2,
                    height: r * 2,
                    opacity: ctl.alpha ?? globalOpacity,
                    cursor: "grab",
                  }}
                  onPointerDown={(e) => handleNodePointerDown(e, ctl)}
                  onPointerMove={handleNodePointerMove}
                  onPointerUp={handleNodePointerUp}
                  onPointerCancel={handleNodePointerUp}
                  onLostPointerCapture={handleNodePointerUp}
                >
                  <span className="kr-tkm-stick-dir up">{stickLabels[0].shortLabel}</span>
                  <span className="kr-tkm-stick-dir left">{stickLabels[1].shortLabel}</span>
                  <span className="kr-tkm-stick-dir down">{stickLabels[2].shortLabel}</span>
                  <span className="kr-tkm-stick-dir right">{stickLabels[3].shortLabel}</span>
                  <div className="kr-tkm-stick-thumb" />
                </div>
              );
            }

            return (
              <div
                key={ctl.id}
                className={`kr-tkm-control kr-tkm-btn kr-tkm-btn-kind-${ctl.kind} kr-tkm-editor-node${isSelected ? " selected" : ""}${hasCollision ? " collision" : ""}`}
                style={{
                  left: clamped.x,
                  top: clamped.y,
                  width: r * 2,
                  height: r * 2,
                  opacity: ctl.alpha ?? globalOpacity,
                  fontSize: Math.max(10, Math.min(18, Math.round(r * 0.36))),
                  cursor: "grab",
                }}
                onPointerDown={(e) => handleNodePointerDown(e, ctl)}
                onPointerMove={handleNodePointerMove}
                onPointerUp={handleNodePointerUp}
                onPointerCancel={handleNodePointerUp}
                onLostPointerCapture={handleNodePointerUp}
              >
                {renderTouchControlVisual(ctl, isMacTarget)}
              </div>
            );
          })}

          {/* Empty Layout Save Guard */}
          {draft.controls.length === 0 && (
            <div className="kr-tkm-collision-pill" style={{ background: "rgba(180, 83, 9, 0.92)", borderColor: "#fcd34d" }}>
              <AlertTriangle size={14} />
              <span>{t("touchKeymap.emptyPlanSaveWarning")}</span>
            </div>
          )}

          {/* Collision Warning Pill */}
          {collisions.size > 0 && (
            <div className="kr-tkm-collision-pill">
              <AlertTriangle size={14} />
              <span>{t("touchKeymap.collisionWarning", { count: collisions.size })}</span>
              <button
                type="button"
                className="kr-tkm-editor-btn"
                style={{ height: 24, padding: "0 8px", fontSize: 11 }}
                onClick={handleAutoSeparate}
              >
                {t("touchKeymap.autoSeparate")}
              </button>
            </div>
          )}

          {/* Viewport Look Zone Inspector */}
          {viewportPanelOpen && (
            <div className="kr-tkm-editor-inspector">
              <div className="kr-tkm-inspector-row">
                <strong style={{ fontSize: 13 }}>{t("touchKeymap.viewportLook")}</strong>
                <button
                  type="button"
                  className="kr-tkm-editor-btn"
                  style={{ height: 26, padding: "0 8px" }}
                  onClick={() => setViewportPanelOpen(false)}
                >
                  <X size={13} />
                </button>
              </div>
              <div className="kr-tkm-inspector-row">
                <span className="kr-tkm-inspector-label">{t("touchKeymap.planCategory")}</span>
                <select
                  className="kr-tkm-editor-name-input"
                  style={{ maxWidth: 150 }}
                  value={draft.category}
                  onChange={(e) =>
                    setDraft((prev) => ({
                      ...prev,
                      category: e.target.value as TouchPlanCategory,
                    }))
                  }
                >
                  <option value="fps">FPS</option>
                  <option value="moba">MOBA</option>
                  <option value="rpg">RPG</option>
                  <option value="desktop">{t("touchKeymap.filterDesktop")}</option>
                  <option value="gamepad">{t("touchKeymap.catGamepad")}</option>
                  <option value="custom">{t("touchKeymap.catCustom")}</option>
                </select>
              </div>
              <div className="kr-tkm-inspector-row">
                <span className="kr-tkm-inspector-label">{t("touchKeymap.enableViewportZone")}</span>
                <input
                  type="checkbox"
                  checked={draft.viewportControl.enabled}
                  onChange={(e) =>
                    setDraft((prev) => ({
                      ...prev,
                      viewportControl: {
                        ...prev.viewportControl,
                        enabled: e.target.checked,
                        zone: e.target.checked && prev.viewportControl.zone === "off"
                          ? "right_half"
                          : prev.viewportControl.zone,
                      },
                    }))
                  }
                />
              </div>
              <div className="kr-tkm-inspector-row">
                <span className="kr-tkm-inspector-label">{t("touchKeymap.zoneArea")}</span>
                <select
                  className="kr-tkm-editor-name-input"
                  style={{ maxWidth: 150 }}
                  value={draft.viewportControl.zone}
                  onChange={(e) => {
                    const zone = e.target.value as TouchViewportZone;
                    setDraft((prev) => ({
                      ...prev,
                      viewportControl: {
                        ...prev.viewportControl,
                        zone,
                        enabled: zone !== "off",
                      },
                    }));
                  }}
                >
                  <option value="off">{t("touchKeymap.zoneOff")}</option>
                  <option value="right_half">{t("touchKeymap.zoneRight")}</option>
                  <option value="left_half">{t("touchKeymap.zoneLeft")}</option>
                  <option value="full">{t("touchKeymap.zoneFull")}</option>
                </select>
              </div>
              <div className="kr-tkm-inspector-row">
                <span className="kr-tkm-inspector-label">
                  {t("touchKeymap.sensX")}: {draft.viewportControl.sensX.toFixed(2)}
                </span>
                <input
                  type="range"
                  min={0.2}
                  max={5}
                  step={0.1}
                  value={draft.viewportControl.sensX}
                  onChange={(e) =>
                    setDraft((prev) => ({
                      ...prev,
                      viewportControl: { ...prev.viewportControl, sensX: Number(e.target.value) },
                    }))
                  }
                />
              </div>
              <div className="kr-tkm-inspector-row">
                <span className="kr-tkm-inspector-label">
                  {t("touchKeymap.sensY")}: {draft.viewportControl.sensY.toFixed(2)}
                </span>
                <input
                  type="range"
                  min={0.2}
                  max={5}
                  step={0.1}
                  value={draft.viewportControl.sensY}
                  onChange={(e) =>
                    setDraft((prev) => ({
                      ...prev,
                      viewportControl: { ...prev.viewportControl, sensY: Number(e.target.value) },
                    }))
                  }
                />
              </div>
              <div className="kr-tkm-inspector-row">
                <span className="kr-tkm-inspector-label">{t("touchKeymap.forbidDirectTouch")}</span>
                <input
                  type="checkbox"
                  checked={Boolean(draft.viewportControl.forbidDirectTouch)}
                  onChange={(e) =>
                    setDraft((prev) => ({
                      ...prev,
                      viewportControl: {
                        ...prev.viewportControl,
                        forbidDirectTouch: e.target.checked,
                      },
                    }))
                  }
                />
              </div>
            </div>
          )}

          {/* Selected Control Inspector */}
          {!viewportPanelOpen && selectedControl && (
            <div
              className={`kr-tkm-editor-inspector${isDraggingNode ? " dragging-pass" : ""}${inspectorCollapsed ? " collapsed" : ""}`}
            >
              <div className="kr-tkm-inspector-row">
                <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                  <strong style={{ fontSize: 13 }}>{t(KIND_LABEL_KEYS[selectedControl.kind])}</strong>
                  <span style={{ fontSize: 10.5, color: "#94a3b8", fontFamily: "monospace" }}>
                    {t("touchKeymap.positionCoords", {
                      x: Math.round(selectedControl.position.relX),
                      y: Math.round(selectedControl.position.relY),
                    })}
                  </span>
                </div>
                <div style={{ display: "flex", gap: 6 }}>
                  <button
                    type="button"
                    className="kr-tkm-editor-btn"
                    style={{ height: 26, padding: "0 7px" }}
                    title={
                      inspectorCollapsed
                        ? t("touchKeymap.expandInspector")
                        : t("touchKeymap.collapseInspector")
                    }
                    onClick={() => setInspectorCollapsed((v) => !v)}
                  >
                    {inspectorCollapsed ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
                  </button>
                  <button
                    type="button"
                    className="kr-tkm-editor-btn"
                    style={{ height: 26, padding: "0 8px" }}
                    title={t("touchKeymap.duplicate")}
                    onClick={handleDuplicateSelected}
                  >
                    <Copy size={13} />
                  </button>
                  <button
                    type="button"
                    className="kr-tkm-editor-btn danger"
                    style={{ height: 26, padding: "0 8px" }}
                    title={t("touchKeymap.delete")}
                    onClick={handleDeleteSelected}
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              </div>

              {!inspectorCollapsed && (
                <>
              <div className="kr-tkm-inspector-row">
                <span className="kr-tkm-inspector-label">{t("touchKeymap.displayName")}</span>
                <input
                  type="text"
                  className="kr-tkm-editor-name-input"
                  style={{ maxWidth: 160 }}
                  maxLength={MAX_DISPLAY_NAME_LEN}
                  value={selectedControl.displayName}
                  placeholder={formatKeyBindingDisplay(selectedControl.label, isMacTarget)}
                  onChange={(e) =>
                    updateControl(selectedControl.id, (c) => ({
                      ...c,
                      displayName: e.target.value,
                    }))
                  }
                />
              </div>

              {/* Key Binding Picker Trigger */}
              {(selectedControl.kind === "single_key" || selectedControl.kind === "combo_key") && (
                <div className="kr-tkm-inspector-row">
                  <span className="kr-tkm-inspector-label">{t("touchKeymap.keyBinding")}</span>
                  <button
                    type="button"
                    className="kr-tkm-editor-btn active"
                    onClick={() => setPickerTarget({ kind: "binding" })}
                  >
                    {formatKeyBindingDisplay(selectedControl.label, isMacTarget) ||
                      t("touchKeymap.pickKey")}
                  </button>
                </div>
              )}

              {/* 4-Way Joystick Slot Picker */}
              {selectedControl.kind === "dpad_stick" && (() => {
                const slots = parseStickFourKeys(selectedControl.label);
                const dirNames = ["\u2191", "\u2190", "\u2193", "\u2192"];
                return (
                  <div style={{ display: "grid", gridTemplateColumns: "repeat(4, 1fr)", gap: 6 }}>
                    {([0, 1, 2, 3] as const).map((idx) => (
                      <button
                        key={idx}
                        type="button"
                        className="kr-tkm-editor-btn"
                        style={{ justifyContent: "center", padding: "0 4px" }}
                        onClick={() => setPickerTarget({ kind: "stick_slot", index: idx })}
                      >
                        {dirNames[idx]} {slots[idx].shortLabel}
                      </button>
                    ))}
                  </div>
                );
              })()}

              {/* Size Rate 1..20 */}
              <div className="kr-tkm-inspector-row">
                <span className="kr-tkm-inspector-label">
                  {t("touchKeymap.sizeRate")}: {selectedControl.rate}/20
                </span>
                <input
                  type="range"
                  min={1}
                  max={20}
                  step={1}
                  value={selectedControl.rate}
                  onChange={(e) =>
                    updateControl(selectedControl.id, (c) => ({
                      ...c,
                      rate: Number(e.target.value),
                    }))
                  }
                />
              </div>

              {/* Per-key Opacity */}
              <div className="kr-tkm-inspector-row">
                <span className="kr-tkm-inspector-label">
                  {t("touchKeymap.opacity")}:{" "}
                  {Math.round((selectedControl.alpha ?? globalOpacity) * 100)}%
                </span>
                <input
                  type="range"
                  min={0.15}
                  max={1}
                  step={0.05}
                  value={selectedControl.alpha ?? globalOpacity}
                  onChange={(e) =>
                    updateControl(selectedControl.id, (c) => ({
                      ...c,
                      alpha: Number(e.target.value),
                    }))
                  }
                />
              </div>

              {/* Single / Combo behavior options */}
              {(selectedControl.kind === "single_key" || selectedControl.kind === "combo_key") && (
                <>
                  <div className="kr-tkm-inspector-row">
                    <span className="kr-tkm-inspector-label">{t("touchKeymap.pressAndDrag")}</span>
                    <input
                      type="checkbox"
                      checked={Boolean(selectedControl.extra.pressCanBeDragged)}
                      onChange={(e) =>
                        updateControl(selectedControl.id, (c) => ({
                          ...c,
                          extra: { ...c.extra, pressCanBeDragged: e.target.checked },
                        }))
                      }
                    />
                  </div>
                  {selectedControl.extra.pressCanBeDragged && (
                    <>
                      <div className="kr-tkm-inspector-row">
                        <span className="kr-tkm-inspector-label">
                          {t("touchKeymap.dragSensX")}: {(selectedControl.extra.dragSensX ?? 1.2).toFixed(1)}
                        </span>
                        <input
                          type="range"
                          min={0.2}
                          max={5}
                          step={0.1}
                          value={selectedControl.extra.dragSensX ?? 1.2}
                          onChange={(e) =>
                            updateControl(selectedControl.id, (c) => ({
                              ...c,
                              extra: { ...c.extra, dragSensX: Number(e.target.value) },
                            }))
                          }
                        />
                      </div>
                      <div className="kr-tkm-inspector-row">
                        <span className="kr-tkm-inspector-label">
                          {t("touchKeymap.dragSensY")}: {(selectedControl.extra.dragSensY ?? 1.2).toFixed(1)}
                        </span>
                        <input
                          type="range"
                          min={0.2}
                          max={5}
                          step={0.1}
                          value={selectedControl.extra.dragSensY ?? 1.2}
                          onChange={(e) =>
                            updateControl(selectedControl.id, (c) => ({
                              ...c,
                              extra: { ...c.extra, dragSensY: Number(e.target.value) },
                            }))
                          }
                        />
                      </div>
                    </>
                  )}
                  <div className="kr-tkm-inspector-row">
                    <span className="kr-tkm-inspector-label">{t("touchKeymap.pressAndLock")}</span>
                    <input
                      type="checkbox"
                      checked={Boolean(selectedControl.extra.pressAndLock)}
                      onChange={(e) =>
                        updateControl(selectedControl.id, (c) => ({
                          ...c,
                          extra: { ...c.extra, pressAndLock: e.target.checked },
                        }))
                      }
                    />
                  </div>
                  <div className="kr-tkm-inspector-row">
                    <span className="kr-tkm-inspector-label">{t("touchKeymap.captureHalf")}</span>
                    <select
                      className="kr-tkm-editor-name-input"
                      style={{ maxWidth: 130 }}
                      value={selectedControl.extra.captureHalf ?? "none"}
                      onChange={(e) =>
                        updateControl(selectedControl.id, (c) => ({
                          ...c,
                          extra: { ...c.extra, captureHalf: e.target.value as TouchCaptureHalf },
                        }))
                      }
                    >
                      <option value="none">{t("touchKeymap.halfNone")}</option>
                      <option value="left">{t("touchKeymap.halfLeft")}</option>
                      <option value="right">{t("touchKeymap.halfRight")}</option>
                    </select>
                  </div>
                </>
              )}

              {/* Joystick Deadzone */}
              {selectedControl.kind === "dpad_stick" && (
                <div className="kr-tkm-inspector-row">
                  <span className="kr-tkm-inspector-label">
                    {t("touchKeymap.deadzone")}: {selectedControl.extra.deadzonePercent ?? 16}%
                  </span>
                  <input
                    type="range"
                    min={0}
                    max={45}
                    step={1}
                    value={selectedControl.extra.deadzonePercent ?? 16}
                    onChange={(e) =>
                      updateControl(selectedControl.id, (c) => ({
                        ...c,
                        extra: { ...c.extra, deadzonePercent: Number(e.target.value) },
                      }))
                    }
                  />
                </div>
              )}

              {/* Scroll sensitivity & direction */}
              {(selectedControl.kind === "scroll_bidirectional" ||
                selectedControl.kind === "scroll_oneway") && (
                <div className="kr-tkm-inspector-row">
                  <span className="kr-tkm-inspector-label">
                    {t("touchKeymap.scrollSens")}: {selectedControl.extra.sensitivity ?? 50}
                  </span>
                  <input
                    type="range"
                    min={10}
                    max={100}
                    step={5}
                    value={selectedControl.extra.sensitivity ?? 50}
                    onChange={(e) =>
                      updateControl(selectedControl.id, (c) => ({
                        ...c,
                        extra: { ...c.extra, sensitivity: Number(e.target.value) },
                      }))
                    }
                  />
                </div>
              )}
              {selectedControl.kind === "scroll_oneway" && (
                <div className="kr-tkm-inspector-row">
                  <span className="kr-tkm-inspector-label">{t("touchKeymap.scrollDir")}</span>
                  <select
                    className="kr-tkm-editor-name-input"
                    style={{ maxWidth: 120 }}
                    value={selectedControl.extra.scrollDirection ?? "down"}
                    onChange={(e) =>
                      updateControl(selectedControl.id, (c) => ({
                        ...c,
                        extra: {
                          ...c.extra,
                          scrollDirection: e.target.value as TouchScrollDirection,
                        },
                      }))
                    }
                  >
                    <option value="up">{t("touchKeymap.dirUp")}</option>
                    <option value="down">{t("touchKeymap.dirDown")}</option>
                    <option value="left">{t("touchKeymap.dirLeft")}</option>
                    <option value="right">{t("touchKeymap.dirRight")}</option>
                  </select>
                </div>
              )}

              {/* Radial / Grid Sub-Items */}
              {(selectedControl.kind === "radial_menu" || selectedControl.kind === "grid_menu") && (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  {selectedControl.kind === "radial_menu" && (
                    <div className="kr-tkm-inspector-row">
                      <span className="kr-tkm-inspector-label">
                        {t("touchKeymap.sectorCount")}: {selectedControl.extra.sectorCount ?? 4}
                      </span>
                      <input
                        type="range"
                        min={2}
                        max={8}
                        step={1}
                        value={selectedControl.extra.sectorCount ?? 4}
                        onChange={(e) =>
                          updateControl(selectedControl.id, (c) => ({
                            ...c,
                            extra: { ...c.extra, sectorCount: Number(e.target.value) },
                          }))
                        }
                      />
                    </div>
                  )}
                  <div className="kr-tkm-inspector-row">
                    <span className="kr-tkm-inspector-label">{t("touchKeymap.autoHideMenu")}</span>
                    <input
                      type="checkbox"
                      checked={selectedControl.extra.autoHide !== false}
                      onChange={(e) =>
                        updateControl(selectedControl.id, (c) => ({
                          ...c,
                          extra: { ...c.extra, autoHide: e.target.checked },
                        }))
                      }
                    />
                  </div>
                  <div className="kr-tkm-inspector-row">
                    <span className="kr-tkm-inspector-label">{t("touchKeymap.subItems")}</span>
                    <button
                      type="button"
                      className="kr-tkm-editor-btn"
                      style={{ height: 24, padding: "0 8px", fontSize: 11 }}
                      onClick={() =>
                        updateControl(selectedControl.id, (c) => {
                          const maxItems =
                            c.kind === "radial_menu" ? MAX_RADIAL_ITEMS : MAX_GRID_ITEMS;
                          const cur = c.subItems ?? [];
                          if (cur.length >= maxItems) return c;
                          return {
                            ...c,
                            subItems: [
                              ...cur,
                              {
                                id: `sub_${Date.now().toString(36)}_${cur.length}`,
                                label: String((cur.length % 9) + 1),
                                displayName: "",
                              },
                            ],
                          };
                        })
                      }
                    >
                      <Plus size={12} /> {t("touchKeymap.addItem")}
                    </button>
                  </div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {(selectedControl.subItems ?? []).map((item) => (
                      <span key={item.id} className="kr-tkm-sub-chip">
                        <button
                          type="button"
                          style={{
                            background: "none",
                            border: "none",
                            color: "inherit",
                            cursor: "pointer",
                            padding: 0,
                            fontWeight: 700,
                          }}
                          onClick={() => setPickerTarget({ kind: "sub_item", itemId: item.id })}
                        >
                          {item.displayName || formatKeyBindingDisplay(item.label, isMacTarget)}
                        </button>
                        <button
                          type="button"
                          style={{
                            background: "none",
                            border: "none",
                            color: "#fca5a5",
                            cursor: "pointer",
                            padding: 0,
                          }}
                          aria-label={t("touchKeymap.delete")}
                          onClick={() =>
                            updateControl(selectedControl.id, (c) => ({
                              ...c,
                              subItems: (c.subItems ?? []).filter((x) => x.id !== item.id),
                            }))
                          }
                        >
                          <X size={11} />
                        </button>
                      </span>
                    ))}
                  </div>
                </div>
              )}

              {/* Macro Sequence Editor + Live Key-Tap Recorder */}
              {selectedControl.kind === "macro" && (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div className="kr-tkm-inspector-row">
                    <span className="kr-tkm-inspector-label">{t("touchKeymap.macroSteps")}</span>
                    <div style={{ display: "flex", gap: 4 }}>
                      <button
                        type="button"
                        className={`kr-tkm-editor-btn${recordingMacro ? " danger" : ""}`}
                        style={{ height: 24, padding: "0 8px", fontSize: 11 }}
                        onClick={() => {
                          if (recordingMacro) {
                            setRecordingMacro(false);
                            setPickerTarget(null);
                          } else {
                            lastRecordTsRef.current = 0;
                            setRecordingMacro(true);
                            setPickerTarget({ kind: "macro_record" });
                          }
                        }}
                      >
                        <span className="kr-tkm-macro-record-dot" />
                        {recordingMacro
                          ? t("touchKeymap.stopRecord")
                          : t("touchKeymap.recordMacro")}
                      </button>
                      <button
                        type="button"
                        className="kr-tkm-editor-btn"
                        style={{ height: 24, padding: "0 8px", fontSize: 11 }}
                        onClick={() =>
                          updateControl(selectedControl.id, (c) => {
                            const cur = c.macroSteps ?? [];
                            if (cur.length >= MAX_MACRO_STEPS) return c;
                            return {
                              ...c,
                              macroSteps: [
                                ...cur,
                                {
                                  id: `ms_${Date.now().toString(36)}_${cur.length}`,
                                  action: "tap",
                                  label: "SPACE",
                                  delayMs: 50,
                                },
                              ],
                            };
                          })
                        }
                      >
                        <Plus size={12} />
                      </button>
                    </div>
                  </div>
                  {(selectedControl.macroSteps ?? []).map((step, idx, arr) => (
                    <div key={step.id} className="kr-tkm-step-row">
                      <select
                        value={step.action}
                        style={{
                          background: "#0f172a",
                          color: "#f8fafc",
                          borderRadius: 6,
                          border: "1px solid rgba(148,163,184,0.3)",
                          fontSize: 11,
                          height: 24,
                        }}
                        onChange={(e) =>
                          updateControl(selectedControl.id, (c) => ({
                            ...c,
                            macroSteps: (c.macroSteps ?? []).map((s) =>
                              s.id === step.id
                                ? { ...s, action: e.target.value as TouchMacroAction }
                                : s
                            ),
                          }))
                        }
                      >
                        <option value="tap">{t("touchKeymap.stepTap")}</option>
                        <option value="press">{t("touchKeymap.stepPress")}</option>
                        <option value="release">{t("touchKeymap.stepRelease")}</option>
                        <option value="delay">{t("touchKeymap.stepDelay")}</option>
                      </select>
                      {step.action !== "delay" && (
                        <button
                          type="button"
                          className="kr-tkm-editor-btn"
                          style={{ height: 24, padding: "0 6px", fontSize: 11 }}
                          onClick={() => setPickerTarget({ kind: "macro_step", stepId: step.id })}
                        >
                          {formatKeyBindingDisplay(step.label, isMacTarget) || "?"}
                        </button>
                      )}
                      <input
                        type="number"
                        min={0}
                        max={10000}
                        step={10}
                        value={step.delayMs}
                        style={{
                          width: 54,
                          height: 24,
                          borderRadius: 6,
                          border: "1px solid rgba(148,163,184,0.3)",
                          background: "#0f172a",
                          color: "#f8fafc",
                          fontSize: 11,
                          padding: "0 4px",
                        }}
                        onChange={(e) =>
                          updateControl(selectedControl.id, (c) => ({
                            ...c,
                            macroSteps: (c.macroSteps ?? []).map((s) =>
                              s.id === step.id
                                ? { ...s, delayMs: Math.max(0, Math.min(10000, Number(e.target.value) || 0)) }
                                : s
                            ),
                          }))
                        }
                      />
                      <span style={{ fontSize: 10, color: "#94a3b8" }}>ms</span>
                      <button
                        type="button"
                        disabled={idx === 0}
                        style={{ background: "none", border: "none", color: "#cbd5e1", cursor: "pointer", padding: 1 }}
                        onClick={() =>
                          updateControl(selectedControl.id, (c) => {
                            const next = (c.macroSteps ?? []).slice();
                            const tmp = next[idx - 1];
                            next[idx - 1] = next[idx];
                            next[idx] = tmp;
                            return { ...c, macroSteps: next };
                          })
                        }
                      >
                        <ArrowUp size={12} />
                      </button>
                      <button
                        type="button"
                        disabled={idx === arr.length - 1}
                        style={{ background: "none", border: "none", color: "#cbd5e1", cursor: "pointer", padding: 1 }}
                        onClick={() =>
                          updateControl(selectedControl.id, (c) => {
                            const next = (c.macroSteps ?? []).slice();
                            const tmp = next[idx + 1];
                            next[idx + 1] = next[idx];
                            next[idx] = tmp;
                            return { ...c, macroSteps: next };
                          })
                        }
                      >
                        <ArrowDown size={12} />
                      </button>
                      <button
                        type="button"
                        style={{ background: "none", border: "none", color: "#fca5a5", cursor: "pointer", padding: 1 }}
                        onClick={() =>
                          updateControl(selectedControl.id, (c) => ({
                            ...c,
                            macroSteps: (c.macroSteps ?? []).filter((s) => s.id !== step.id),
                          }))
                        }
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                  ))}
                </div>
              )}
                </>
              )}
            </div>
          )}

          {/* Categorized Key Picker Modal */}
          {pickerTarget && (
            <div
              className="kr-tkm-drawer-backdrop"
              style={{ zIndex: 82 }}
              onPointerDown={(e) => {
                e.stopPropagation();
                if (e.target === e.currentTarget) {
                  setRecordingMacro(false);
                  setPickerTarget(null);
                }
              }}
            >
              <div
                className="kr-tkm-drawer-card"
                style={{
                  background: "rgba(15, 23, 42, 0.98)",
                  color: "#f8fafc",
                  borderColor: "rgba(148, 163, 184, 0.35)",
                }}
                onPointerDown={(e) => e.stopPropagation()}
              >
                <div className="kr-tkm-drawer-header" style={{ borderColor: "rgba(148,163,184,0.2)" }}>
                  <strong style={{ fontSize: 14 }}>
                    {pickerTarget.kind === "macro_record"
                      ? t("touchKeymap.recordMacroHint")
                      : t("touchKeymap.pickKey")}
                  </strong>
                  <button
                    type="button"
                    className="kr-tkm-editor-btn primary"
                    style={{ height: 28 }}
                    onClick={() => {
                      setRecordingMacro(false);
                      setPickerTarget(null);
                    }}
                  >
                    <Check size={13} />
                    <span>{t("touchKeymap.done")}</span>
                  </button>
                </div>
                <div className="kr-tkm-drawer-tabs" style={{ overflowX: "auto" }}>
                  {catalogGroups.map((g) => (
                    <button
                      key={g.category}
                      type="button"
                      className={`kr-tkm-editor-btn${g.category === pickerCategory ? " active" : ""}`}
                      onClick={() => setPickerCategory(g.category)}
                    >
                      {t(CATEGORY_LABEL_KEYS[g.category])}
                    </button>
                  ))}
                </div>
                <div className="kr-tkm-drawer-body">
                  <div className="kr-tkm-picker-grid">
                    {activeGroup.items.map((spec) => {
                      const isSel =
                        pickerTarget.kind === "binding" &&
                        selectedControl &&
                        (selectedControl.kind === "combo_key"
                          ? selectedComboLabels.includes(spec.label)
                          : selectedControl.label === spec.label);
                      return (
                        <button
                          key={spec.label}
                          type="button"
                          className={`kr-tkm-picker-key${isSel ? " selected" : ""}`}
                          onClick={() => handlePickKey(spec.label)}
                        >
                          {isMacTarget && spec.macShortLabel ? spec.macShortLabel : spec.shortLabel}
                        </button>
                      );
                    })}
                  </div>
                </div>
              </div>
            </div>
          )}
        </>
      )}
    </div>
  );
}
