/**
 * Data schema, curated official presets, localStorage persistence, and compact offline
 * share-code serialization (`kuku-keymap://v1/...`) for KuKu Remote Touch Virtual Key Mapping.
 */

import { resolveTouchKeySpec } from "./touchKeymapCatalog.ts";

export type TouchControlKind =
  | "single_key"
  | "combo_key"
  | "dpad_stick"
  | "scroll_bidirectional"
  | "scroll_oneway"
  | "radial_menu"
  | "grid_menu"
  | "macro";

export type TouchCaptureHalf = "none" | "left" | "right";
export type TouchScrollDirection = "up" | "down" | "left" | "right";
export type TouchViewportZone = "off" | "right_half" | "left_half" | "full";
export type TouchPlanCategory = "fps" | "moba" | "rpg" | "desktop" | "gamepad" | "custom";
export type TouchMacroAction = "press" | "release" | "tap" | "delay";

export interface TouchControlPosition {
  /** Horizontal center percentage `[0, 100]` relative to stage container width. */
  relX: number;
  /** Vertical center percentage `[0, 100]` relative to stage container height. */
  relY: number;
}

export interface TouchControlExtra {
  /** Hold and drag emits relative mouse motion deltas (camera aim / recoil control). */
  pressCanBeDragged?: boolean;
  /** Tap latches the control ON/OFF until tapped again or released globally. */
  pressAndLock?: boolean;
  /** Scroll sensitivity `[1, 100]`, default `50`. */
  sensitivity?: number;
  /** Horizontal relative-mouse drag sensitivity multiplier `[0.2, 5.0]`, default `1.2`. */
  dragSensX?: number;
  /** Vertical relative-mouse drag sensitivity multiplier `[0.2, 5.0]`, default `1.2`. */
  dragSensY?: number;
  /** Joystick radial deadzone percentage `[0, 45]`, default `16`. */
  deadzonePercent?: number;
  /** Collapse radial/grid menu immediately after activating an item. */
  autoHide?: boolean;
  /** Number of sectors `[2, 8]` for `radial_menu`. */
  sectorCount?: number;
  /** Optional exclusive half-screen trigger capture area. */
  captureHalf?: TouchCaptureHalf;
  /** Direction emitted by `scroll_oneway`. */
  scrollDirection?: TouchScrollDirection;
}

export interface TouchMacroStep {
  id: string;
  action: TouchMacroAction;
  label: string;
  /** Delay in milliseconds `[0, 10000]` applied after/during this step. */
  delayMs: number;
}

export interface TouchSubKeyItem {
  id: string;
  label: string;
  displayName: string;
}

export interface TouchKeymapControl {
  id: string;
  kind: TouchControlKind;
  label: string;
  displayName: string;
  position: TouchControlPosition;
  /** DPI-independent size step `[1, 20]`. */
  rate: number;
  /** Optional per-control opacity override `[0.15, 1.0]`. */
  alpha?: number;
  visible: boolean;
  extra: TouchControlExtra;
  macroSteps?: TouchMacroStep[];
  subItems?: TouchSubKeyItem[];
}

export interface TouchViewportControlConfig {
  enabled: boolean;
  zone: TouchViewportZone;
  sensX: number;
  sensY: number;
  forbidDirectTouch: boolean;
}

export interface TouchKeymapPlan {
  id: string;
  name: string;
  nameKey?: string;
  descKey?: string;
  category: TouchPlanCategory;
  builtin?: boolean;
  cloudSynced?: boolean;
  sourceOfficialId?: string;
  cloudOwner?: string;
  updatedAtMs: number;
  viewportControl: TouchViewportControlConfig;
  controls: TouchKeymapControl[];
}

export interface TouchKeymapStoreState {
  v: 1;
  enabled: boolean;
  controlsVisible: boolean;
  globalOpacity: number;
  /** Global button scale multiplier `[0.7, 1.5]`, default `1.0`. */
  globalScale: number;
  /** Global camera / drag sensitivity multiplier `[0.3, 3.0]`, default `1.0`. */
  cameraSens: number;
  /** Allow two-finger pinch-zoom on stage while touch keymap is active. */
  pinchZoomEnabled: boolean;
  /** Trigger light haptic feedback when tapping mapped buttons. */
  hapticEnabled: boolean;
  activePlanId: string;
  cloudAccountKey?: string;
  planByHost: Record<string, string>;
  plans: TouchKeymapPlan[];
}

export const TOUCH_KEYMAP_STORAGE_KEY = "kuku.remote.touchKeymap.v1";
export const TOUCH_KEYMAP_SYNC_EVENT = "kuku-touch-keymap-changed";
export const TOUCH_KEYMAP_SHARE_PREFIX = "kuku-keymap://v1/";
export const MAX_CUSTOM_TOUCH_PLANS = 32;
export const MAX_CONTROLS_PER_PLAN = 48;
export const MAX_MACRO_STEPS = 32;
export const MAX_RADIAL_ITEMS = 8;
export const MAX_GRID_ITEMS = 12;
export const MAX_DISPLAY_NAME_LEN = 20;
export const MAX_PLAN_NAME_LEN = 36;

export const DEFAULT_VIEWPORT_CONTROL: TouchViewportControlConfig = {
  enabled: false,
  zone: "off",
  sensX: 1.4,
  sensY: 1.4,
  forbidDirectTouch: false,
};

const VALID_CONTROL_KINDS: readonly TouchControlKind[] = [
  "single_key",
  "combo_key",
  "dpad_stick",
  "scroll_bidirectional",
  "scroll_oneway",
  "radial_menu",
  "grid_menu",
  "macro",
];

const VALID_CATEGORIES: readonly TouchPlanCategory[] = [
  "fps",
  "moba",
  "rpg",
  "desktop",
  "gamepad",
  "custom",
];

const VALID_VIEWPORT_ZONES: readonly TouchViewportZone[] = [
  "off",
  "right_half",
  "left_half",
  "full",
];

const VALID_CAPTURE_HALVES: readonly TouchCaptureHalf[] = ["none", "left", "right"];
const VALID_SCROLL_DIRS: readonly TouchScrollDirection[] = ["up", "down", "left", "right"];
const VALID_MACRO_ACTIONS: readonly TouchMacroAction[] = ["press", "release", "tap", "delay"];

function clampNum(value: unknown, min: number, max: number, fallback: number): number {
  const num = Number(value);
  if (!Number.isFinite(num)) return fallback;
  return Math.min(max, Math.max(min, num));
}

function makeControlId(prefix = "ctl"): string {
  const rand = Math.random().toString(36).slice(2, 8);
  return `${prefix}_${Date.now().toString(36)}_${rand}`;
}

function makePlanId(): string {
  const rand = Math.random().toString(36).slice(2, 8);
  return `plan_${Date.now().toString(36)}_${rand}`;
}

function getStorageSafe(): Storage | null {
  if (typeof window !== "undefined") {
    try {
      return window.localStorage ?? null;
    } catch {
      return null;
    }
  }
  if (typeof globalThis !== "undefined") {
    const desc = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    if (desc && "value" in desc && desc.value) {
      return desc.value as Storage;
    }
  }
  return null;
}

function sanitizeLabelList(rawLabel: string): string {
  const trimmed = rawLabel.trim();
  if (!trimmed) return "";
  const parts = trimmed.split("+");
  const normalized: string[] = [];
  for (let i = 0; i < parts.length && normalized.length < 4; i += 1) {
    const spec = resolveTouchKeySpec(parts[i]);
    if (spec) {
      normalized.push(spec.label);
    }
  }
  return normalized.length > 0 ? normalized.join("+") : trimmed.toUpperCase().slice(0, 48);
}

function sanitizeMacroSteps(raw: unknown): TouchMacroStep[] {
  if (!Array.isArray(raw)) return [];
  const out: TouchMacroStep[] = [];
  for (let i = 0; i < raw.length && out.length < MAX_MACRO_STEPS; i += 1) {
    const entry = raw[i];
    if (!entry || typeof entry !== "object") continue;
    const obj = entry as Record<string, unknown>;
    const actionRaw = typeof obj.action === "string" ? obj.action : "tap";
    const action: TouchMacroAction = VALID_MACRO_ACTIONS.includes(actionRaw as TouchMacroAction)
      ? (actionRaw as TouchMacroAction)
      : "tap";
    const label = action === "delay" ? "" : sanitizeLabelList(typeof obj.label === "string" ? obj.label : "");
    if (action !== "delay" && !label) continue;
    const id =
      typeof obj.id === "string" && obj.id.trim().length > 0
        ? obj.id.trim().slice(0, 40)
        : `ms_${i + 1}`;
    const delayMs = Math.round(clampNum(obj.delayMs, 0, 10000, action === "delay" ? 120 : 40));
    out.push({ id, action, label, delayMs });
  }
  return out;
}

function sanitizeSubItems(raw: unknown, maxCount: number): TouchSubKeyItem[] {
  if (!Array.isArray(raw)) return [];
  const out: TouchSubKeyItem[] = [];
  for (let i = 0; i < raw.length && out.length < maxCount; i += 1) {
    const entry = raw[i];
    if (!entry || typeof entry !== "object") continue;
    const obj = entry as Record<string, unknown>;
    const label = sanitizeLabelList(typeof obj.label === "string" ? obj.label : "");
    if (!label) continue;
    const id =
      typeof obj.id === "string" && obj.id.trim().length > 0
        ? obj.id.trim().slice(0, 40)
        : `sub_${i + 1}`;
    const displayName =
      typeof obj.displayName === "string" ? obj.displayName.trim().slice(0, MAX_DISPLAY_NAME_LEN) : "";
    out.push({ id, label, displayName });
  }
  return out;
}

function sanitizeExtra(raw: unknown): TouchControlExtra {
  if (!raw || typeof raw !== "object") return {};
  const obj = raw as Record<string, unknown>;
  const extra: TouchControlExtra = {};
  if (typeof obj.pressCanBeDragged === "boolean") extra.pressCanBeDragged = obj.pressCanBeDragged;
  if (typeof obj.pressAndLock === "boolean") extra.pressAndLock = obj.pressAndLock;
  if (obj.sensitivity !== undefined) {
    extra.sensitivity = Math.round(clampNum(obj.sensitivity, 1, 100, 50));
  }
  if (obj.dragSensX !== undefined) {
    extra.dragSensX = Math.round(clampNum(obj.dragSensX, 0.2, 5.0, 1.2) * 100) / 100;
  }
  if (obj.dragSensY !== undefined) {
    extra.dragSensY = Math.round(clampNum(obj.dragSensY, 0.2, 5.0, 1.2) * 100) / 100;
  }
  if (obj.deadzonePercent !== undefined) {
    extra.deadzonePercent = Math.round(clampNum(obj.deadzonePercent, 0, 45, 16));
  }
  if (typeof obj.autoHide === "boolean") extra.autoHide = obj.autoHide;
  if (obj.sectorCount !== undefined) {
    extra.sectorCount = Math.round(clampNum(obj.sectorCount, 2, 8, 4));
  }
  if (typeof obj.captureHalf === "string" && VALID_CAPTURE_HALVES.includes(obj.captureHalf as TouchCaptureHalf)) {
    extra.captureHalf = obj.captureHalf as TouchCaptureHalf;
  }
  if (
    typeof obj.scrollDirection === "string" &&
    VALID_SCROLL_DIRS.includes(obj.scrollDirection as TouchScrollDirection)
  ) {
    extra.scrollDirection = obj.scrollDirection as TouchScrollDirection;
  }
  return extra;
}

export function sanitizeTouchControl(raw: unknown, index = 0): TouchKeymapControl | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const kindRaw = typeof obj.kind === "string" ? obj.kind : "";
  if (!VALID_CONTROL_KINDS.includes(kindRaw as TouchControlKind)) return null;
  const kind = kindRaw as TouchControlKind;
  const posObj = obj.position && typeof obj.position === "object" ? (obj.position as Record<string, unknown>) : {};
  const relX = Math.round(clampNum(posObj.relX, 0, 100, 50) * 100) / 100;
  const relY = Math.round(clampNum(posObj.relY, 0, 100, 50) * 100) / 100;
  const defaultRate = kind === "dpad_stick" ? 14 : 7;
  const rate = Math.round(clampNum(obj.rate, 1, 20, defaultRate));
  const id =
    typeof obj.id === "string" && obj.id.trim().length > 0
      ? obj.id.trim().slice(0, 48)
      : `ctl_${index + 1}`;
  const label = sanitizeLabelList(typeof obj.label === "string" ? obj.label : "");
  const displayName =
    typeof obj.displayName === "string" ? obj.displayName.trim().slice(0, MAX_DISPLAY_NAME_LEN) : "";
  const alpha =
    obj.alpha !== undefined ? Math.round(clampNum(obj.alpha, 0.15, 1.0, 0.72) * 100) / 100 : undefined;
  const visible = typeof obj.visible === "boolean" ? obj.visible : true;
  const extra = sanitizeExtra(obj.extra);

  const out: TouchKeymapControl = {
    id,
    kind,
    label,
    displayName,
    position: { relX, relY },
    rate,
    ...(alpha !== undefined ? { alpha } : {}),
    visible,
    extra,
  };
  if (kind === "macro") {
    out.macroSteps = sanitizeMacroSteps(obj.macroSteps);
  }
  if (kind === "radial_menu") {
    out.subItems = sanitizeSubItems(obj.subItems, MAX_RADIAL_ITEMS);
  } else if (kind === "grid_menu") {
    out.subItems = sanitizeSubItems(obj.subItems, MAX_GRID_ITEMS);
  }
  return out;
}

export function sanitizeViewportControl(raw: unknown): TouchViewportControlConfig {
  if (!raw || typeof raw !== "object") return { ...DEFAULT_VIEWPORT_CONTROL };
  const obj = raw as Record<string, unknown>;
  const zoneRaw = typeof obj.zone === "string" ? obj.zone : "off";
  const zone: TouchViewportZone = VALID_VIEWPORT_ZONES.includes(zoneRaw as TouchViewportZone)
    ? (zoneRaw as TouchViewportZone)
    : "off";
  return {
    enabled: Boolean(obj.enabled) && zone !== "off",
    zone,
    sensX: Math.round(clampNum(obj.sensX, 0.2, 5.0, 1.4) * 100) / 100,
    sensY: Math.round(clampNum(obj.sensY, 0.2, 5.0, 1.4) * 100) / 100,
    forbidDirectTouch: Boolean(obj.forbidDirectTouch),
  };
}

export function sanitizeTouchKeymapPlan(
  raw: unknown,
  opts?: { forceCustom?: boolean; preserveBuiltin?: boolean }
): TouchKeymapPlan | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const rawControls = Array.isArray(obj.controls) ? obj.controls : [];
  const controls: TouchKeymapControl[] = [];
  const seenIds = new Set<string>();
  for (let i = 0; i < rawControls.length && controls.length < MAX_CONTROLS_PER_PLAN; i += 1) {
    const ctl = sanitizeTouchControl(rawControls[i], i);
    if (!ctl) continue;
    if (seenIds.has(ctl.id)) {
      ctl.id = makeControlId(`c${i}`);
    }
    seenIds.add(ctl.id);
    controls.push(ctl);
  }
  const categoryRaw = typeof obj.category === "string" ? obj.category : "custom";
  const category: TouchPlanCategory = VALID_CATEGORIES.includes(categoryRaw as TouchPlanCategory)
    ? (categoryRaw as TouchPlanCategory)
    : "custom";
  const rawName = typeof obj.name === "string" ? obj.name.trim() : "";
  const name = (rawName || "Custom Layout").slice(0, MAX_PLAN_NAME_LEN);
  const builtin = opts?.forceCustom ? false : Boolean(opts?.preserveBuiltin && obj.builtin);
  const id =
    !opts?.forceCustom && typeof obj.id === "string" && obj.id.trim().length > 0
      ? obj.id.trim().slice(0, 64)
      : makePlanId();
  const updatedAtMs =
    typeof obj.updatedAtMs === "number" && Number.isFinite(obj.updatedAtMs) && obj.updatedAtMs > 0
      ? Math.trunc(obj.updatedAtMs)
      : Date.now();
  const sourceOfficialId =
    !builtin && !opts?.forceCustom && typeof obj.sourceOfficialId === "string" && obj.sourceOfficialId.trim()
      ? obj.sourceOfficialId.trim().slice(0, 64)
      : undefined;
  const cloudOwner =
    !builtin && !opts?.forceCustom && typeof obj.cloudOwner === "string" && obj.cloudOwner.trim()
      ? obj.cloudOwner.trim().toLowerCase().slice(0, 128)
      : undefined;
  return {
    id,
    name,
    ...(builtin && typeof obj.nameKey === "string" ? { nameKey: obj.nameKey } : {}),
    ...(builtin && typeof obj.descKey === "string" ? { descKey: obj.descKey } : {}),
    category,
    ...(builtin ? { builtin: true } : {}),
    ...(obj.cloudSynced === true && !builtin && !opts?.forceCustom ? { cloudSynced: true } : {}),
    ...(sourceOfficialId ? { sourceOfficialId } : {}),
    ...(cloudOwner ? { cloudOwner } : {}),
    updatedAtMs,
    viewportControl: sanitizeViewportControl(obj.viewportControl),
    controls,
  };
}

export function createDefaultControl(
  kind: TouchControlKind,
  relX = 50,
  relY = 50
): TouchKeymapControl {
  const rx = Math.round(clampNum(relX, 4, 96, 50) * 100) / 100;
  const ry = Math.round(clampNum(relY, 8, 92, 50) * 100) / 100;
  const id = makeControlId("k");
  switch (kind) {
    case "single_key":
      return { id, kind, label: "SPACE", displayName: "", position: { relX: rx, relY: ry }, rate: 8, visible: true, extra: {} };
    case "combo_key":
      return { id, kind, label: "CTRL_LEFT+C", displayName: "", position: { relX: rx, relY: ry }, rate: 8, visible: true, extra: {} };
    case "dpad_stick":
      return {
        id,
        kind,
        label: "W+A+S+D",
        displayName: "WASD",
        position: { relX: rx, relY: ry },
        rate: 14,
        visible: true,
        extra: { deadzonePercent: 16 },
      };
    case "scroll_bidirectional":
      return {
        id,
        kind,
        label: "",
        displayName: "",
        position: { relX: rx, relY: ry },
        rate: 8,
        visible: true,
        extra: { sensitivity: 50 },
      };
    case "scroll_oneway":
      return {
        id,
        kind,
        label: "",
        displayName: "",
        position: { relX: rx, relY: ry },
        rate: 7,
        visible: true,
        extra: { sensitivity: 50, scrollDirection: "down" },
      };
    case "radial_menu":
      return {
        id,
        kind,
        label: "",
        displayName: "Wheel",
        position: { relX: rx, relY: ry },
        rate: 9,
        visible: true,
        extra: { sectorCount: 4, autoHide: true },
        subItems: [
          { id: `${id}_1`, label: "1", displayName: "1" },
          { id: `${id}_2`, label: "2", displayName: "2" },
          { id: `${id}_3`, label: "3", displayName: "3" },
          { id: `${id}_4`, label: "4", displayName: "4" },
        ],
      };
    case "grid_menu":
      return {
        id,
        kind,
        label: "",
        displayName: "Grid",
        position: { relX: rx, relY: ry },
        rate: 8,
        visible: true,
        extra: { autoHide: true },
        subItems: [
          { id: `${id}_1`, label: "F1", displayName: "F1" },
          { id: `${id}_2`, label: "F2", displayName: "F2" },
          { id: `${id}_3`, label: "F5", displayName: "F5" },
          { id: `${id}_4`, label: "TAB", displayName: "Tab" },
        ],
      };
    case "macro":
      return {
        id,
        kind,
        label: "MACRO",
        displayName: "M1",
        position: { relX: rx, relY: ry },
        rate: 8,
        visible: true,
        extra: {},
        macroSteps: [
          { id: `${id}_s1`, action: "tap", label: "R", delayMs: 60 },
          { id: `${id}_s2`, action: "tap", label: "E", delayMs: 60 },
        ],
      };
  }
}

export const BUILTIN_TOUCH_KEYMAP_PLANS: readonly TouchKeymapPlan[] = [
  {
    id: "preset-default-general",
    name: "Default Layout",
    nameKey: "touchKeymap.presetDefault",
    descKey: "touchKeymap.presetDefaultDesc",
    category: "desktop",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: {
      enabled: false,
      zone: "off",
      sensX: 1.4,
      sensY: 1.4,
      forbidDirectTouch: false,
    },
    controls: [
      { id: "def_esc", kind: "single_key", label: "ESCAPE", displayName: "", position: { relX: 5, relY: 8 }, rate: 4, visible: true, extra: {} },
      { id: "def_f1", kind: "single_key", label: "F1", displayName: "", position: { relX: 56, relY: 8 }, rate: 4, visible: true, extra: {} },
      { id: "def_f2", kind: "single_key", label: "F2", displayName: "", position: { relX: 63, relY: 8 }, rate: 4, visible: true, extra: {} },
      { id: "def_f3", kind: "single_key", label: "F3", displayName: "", position: { relX: 70, relY: 8 }, rate: 4, visible: true, extra: {} },
      { id: "def_f4", kind: "single_key", label: "F4", displayName: "", position: { relX: 77, relY: 8 }, rate: 4, visible: true, extra: {} },
      { id: "def_scroll", kind: "scroll_bidirectional", label: "", displayName: "", position: { relX: 5, relY: 45 }, rate: 2, visible: true, extra: { sensitivity: 55 } },
      { id: "def_stick", kind: "dpad_stick", label: "W+A+S+D", displayName: "WASD", position: { relX: 16, relY: 73 }, rate: 11, visible: true, extra: { deadzonePercent: 16 } },
      { id: "def_alt", kind: "single_key", label: "ALT_LEFT", displayName: "", position: { relX: 30, relY: 90 }, rate: 2, visible: true, extra: {} },
      { id: "def_ctrl", kind: "single_key", label: "CTRL_LEFT", displayName: "", position: { relX: 37, relY: 90 }, rate: 2, visible: true, extra: {} },
      { id: "def_1", kind: "single_key", label: "1", displayName: "", position: { relX: 95, relY: 27 }, rate: 2, visible: true, extra: {} },
      { id: "def_2", kind: "single_key", label: "2", displayName: "", position: { relX: 95, relY: 39 }, rate: 2, visible: true, extra: {} },
      { id: "def_3", kind: "single_key", label: "3", displayName: "", position: { relX: 95, relY: 51 }, rate: 2, visible: true, extra: {} },
      { id: "def_4", kind: "single_key", label: "4", displayName: "", position: { relX: 95, relY: 63 }, rate: 2, visible: true, extra: {} },
      { id: "def_lmb", kind: "single_key", label: "MOUSE_LEFT", displayName: "", position: { relX: 80, relY: 75 }, rate: 2, visible: true, extra: { pressCanBeDragged: true } },
      { id: "def_rmb", kind: "single_key", label: "MOUSE_RIGHT", displayName: "", position: { relX: 87, relY: 75 }, rate: 2, visible: true, extra: {} },
      { id: "def_space", kind: "single_key", label: "SPACE", displayName: "", position: { relX: 81, relY: 89 }, rate: 4, visible: true, extra: {} },
      { id: "def_enter", kind: "single_key", label: "ENTER", displayName: "", position: { relX: 89, relY: 89 }, rate: 4, visible: true, extra: {} },
    ],
  },
  {
    id: "preset-fps-standard",
    name: "FPS Shooter",
    nameKey: "touchKeymap.presetFps",
    descKey: "touchKeymap.presetFpsDesc",
    category: "fps",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: {
      enabled: true,
      zone: "right_half",
      sensX: 1.5,
      sensY: 1.35,
      forbidDirectTouch: false,
    },
    controls: [
      { id: "fps_stick", kind: "dpad_stick", label: "W+A+S+D", displayName: "WASD", position: { relX: 16, relY: 72 }, rate: 14, visible: true, extra: { deadzonePercent: 16 } },
      { id: "fps_fire", kind: "single_key", label: "MOUSE_LEFT", displayName: "", position: { relX: 83, relY: 66 }, rate: 11, visible: true, extra: { pressCanBeDragged: true, dragSensX: 1.3, dragSensY: 1.3 } },
      { id: "fps_aim", kind: "single_key", label: "MOUSE_RIGHT", displayName: "", position: { relX: 87, relY: 42 }, rate: 8, visible: true, extra: { pressAndLock: true } },
      { id: "fps_jump", kind: "single_key", label: "SPACE", displayName: "", position: { relX: 90, relY: 80 }, rate: 8, visible: true, extra: {} },
      { id: "fps_sprint", kind: "single_key", label: "SHIFT_LEFT", displayName: "", position: { relX: 12, relY: 42 }, rate: 7, visible: true, extra: { pressAndLock: true } },
      { id: "fps_reload", kind: "single_key", label: "R", displayName: "", position: { relX: 73, relY: 80 }, rate: 7, visible: true, extra: {} },
      { id: "fps_crouch", kind: "single_key", label: "C", displayName: "", position: { relX: 80, relY: 87 }, rate: 7, visible: true, extra: { pressAndLock: true } },
      { id: "fps_use", kind: "single_key", label: "F", displayName: "", position: { relX: 68, relY: 64 }, rate: 7, visible: true, extra: {} },
      {
        id: "fps_weapons",
        kind: "radial_menu",
        label: "",
        displayName: "1-3",
        position: { relX: 73, relY: 36 },
        rate: 8,
        visible: true,
        extra: { sectorCount: 3, autoHide: true },
        subItems: [
          { id: "fps_w1", label: "1", displayName: "1" },
          { id: "fps_w2", label: "2", displayName: "2" },
          { id: "fps_w3", label: "3", displayName: "3" },
        ],
      },
      { id: "fps_menu", kind: "single_key", label: "ESCAPE", displayName: "", position: { relX: 91, relY: 16 }, rate: 6, visible: true, extra: {} },
    ],
  },
  {
    id: "preset-moba-arena",
    name: "MOBA Arena",
    nameKey: "touchKeymap.presetMoba",
    descKey: "touchKeymap.presetMobaDesc",
    category: "moba",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: { ...DEFAULT_VIEWPORT_CONTROL },
    controls: [
      { id: "moba_stick", kind: "dpad_stick", label: "W+A+S+D", displayName: "WASD", position: { relX: 16, relY: 73 }, rate: 14, visible: true, extra: { deadzonePercent: 15 } },
      { id: "moba_atk", kind: "single_key", label: "MOUSE_RIGHT", displayName: "", position: { relX: 86, relY: 76 }, rate: 11, visible: true, extra: {} },
      { id: "moba_q", kind: "single_key", label: "Q", displayName: "", position: { relX: 72, relY: 82 }, rate: 8, visible: true, extra: {} },
      { id: "moba_w", kind: "single_key", label: "W", displayName: "", position: { relX: 73, relY: 64 }, rate: 8, visible: true, extra: {} },
      { id: "moba_e", kind: "single_key", label: "E", displayName: "", position: { relX: 81, relY: 50 }, rate: 8, visible: true, extra: {} },
      { id: "moba_r", kind: "single_key", label: "R", displayName: "", position: { relX: 91, relY: 46 }, rate: 9, visible: true, extra: {} },
      { id: "moba_d", kind: "single_key", label: "D", displayName: "", position: { relX: 63, relY: 84 }, rate: 6, visible: true, extra: {} },
      { id: "moba_f", kind: "single_key", label: "F", displayName: "", position: { relX: 63, relY: 70 }, rate: 6, visible: true, extra: {} },
      { id: "moba_b", kind: "single_key", label: "B", displayName: "", position: { relX: 54, relY: 85 }, rate: 6, visible: true, extra: {} },
      { id: "moba_cam", kind: "single_key", label: "SPACE", displayName: "", position: { relX: 92, relY: 30 }, rate: 6, visible: true, extra: {} },
      { id: "moba_tab", kind: "single_key", label: "TAB", displayName: "", position: { relX: 91, relY: 16 }, rate: 6, visible: true, extra: {} },
      {
        id: "moba_items",
        kind: "grid_menu",
        label: "",
        displayName: "1-6",
        position: { relX: 12, relY: 40 },
        rate: 7,
        visible: true,
        extra: { autoHide: true },
        subItems: [
          { id: "moba_i1", label: "1", displayName: "1" },
          { id: "moba_i2", label: "2", displayName: "2" },
          { id: "moba_i3", label: "3", displayName: "3" },
          { id: "moba_i4", label: "4", displayName: "4" },
          { id: "moba_i5", label: "5", displayName: "5" },
          { id: "moba_i6", label: "6", displayName: "6" },
        ],
      },
    ],
  },
  {
    id: "preset-action-rpg",
    name: "Action RPG",
    nameKey: "touchKeymap.presetRpg",
    descKey: "touchKeymap.presetRpgDesc",
    category: "rpg",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: {
      enabled: true,
      zone: "right_half",
      sensX: 1.35,
      sensY: 1.2,
      forbidDirectTouch: false,
    },
    controls: [
      { id: "rpg_stick", kind: "dpad_stick", label: "W+A+S+D", displayName: "WASD", position: { relX: 16, relY: 73 }, rate: 14, visible: true, extra: { deadzonePercent: 16 } },
      { id: "rpg_atk", kind: "single_key", label: "MOUSE_LEFT", displayName: "", position: { relX: 85, relY: 74 }, rate: 11, visible: true, extra: { pressCanBeDragged: true, dragSensX: 1.1, dragSensY: 1.1 } },
      { id: "rpg_dodge", kind: "single_key", label: "SHIFT_LEFT", displayName: "", position: { relX: 90, relY: 54 }, rate: 8, visible: true, extra: {} },
      { id: "rpg_skill", kind: "single_key", label: "E", displayName: "", position: { relX: 73, relY: 76 }, rate: 8, visible: true, extra: {} },
      { id: "rpg_burst", kind: "single_key", label: "Q", displayName: "", position: { relX: 77, relY: 56 }, rate: 8, visible: true, extra: {} },
      { id: "rpg_jump", kind: "single_key", label: "SPACE", displayName: "", position: { relX: 86, relY: 88 }, rate: 7, visible: true, extra: {} },
      { id: "rpg_use", kind: "single_key", label: "F", displayName: "", position: { relX: 66, relY: 60 }, rate: 7, visible: true, extra: {} },
      { id: "rpg_map", kind: "single_key", label: "M", displayName: "", position: { relX: 9, relY: 20 }, rate: 6, visible: true, extra: {} },
      { id: "rpg_zoom", kind: "scroll_bidirectional", label: "", displayName: "", position: { relX: 11, relY: 44 }, rate: 7, visible: true, extra: { sensitivity: 55 } },
    ],
  },
  {
    id: "preset-desktop-office",
    name: "Desktop Productivity",
    nameKey: "touchKeymap.presetDesktop",
    descKey: "touchKeymap.presetDesktopDesc",
    category: "desktop",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: { ...DEFAULT_VIEWPORT_CONTROL },
    controls: [
      { id: "desk_copy", kind: "combo_key", label: "CTRL_LEFT+C", displayName: "", position: { relX: 10, relY: 36 }, rate: 8, visible: true, extra: {} },
      { id: "desk_paste", kind: "combo_key", label: "CTRL_LEFT+V", displayName: "", position: { relX: 10, relY: 50 }, rate: 8, visible: true, extra: {} },
      { id: "desk_undo", kind: "combo_key", label: "CTRL_LEFT+Z", displayName: "", position: { relX: 10, relY: 64 }, rate: 8, visible: true, extra: {} },
      { id: "desk_save", kind: "combo_key", label: "CTRL_LEFT+S", displayName: "", position: { relX: 10, relY: 78 }, rate: 8, visible: true, extra: {} },
      { id: "desk_switch", kind: "combo_key", label: "ALT_LEFT+TAB", displayName: "", position: { relX: 22, relY: 78 }, rate: 8, visible: true, extra: {} },
      { id: "desk_lmb", kind: "single_key", label: "MOUSE_LEFT", displayName: "", position: { relX: 78, relY: 74 }, rate: 8, visible: true, extra: { pressCanBeDragged: true } },
      { id: "desk_rmb", kind: "single_key", label: "MOUSE_RIGHT", displayName: "", position: { relX: 89, relY: 74 }, rate: 8, visible: true, extra: {} },
      { id: "desk_enter", kind: "single_key", label: "ENTER", displayName: "", position: { relX: 89, relY: 56 }, rate: 8, visible: true, extra: {} },
      { id: "desk_bksp", kind: "single_key", label: "BACKSPACE", displayName: "", position: { relX: 89, relY: 42 }, rate: 7, visible: true, extra: {} },
      { id: "desk_esc", kind: "single_key", label: "ESCAPE", displayName: "", position: { relX: 89, relY: 28 }, rate: 7, visible: true, extra: {} },
      { id: "desk_scroll", kind: "scroll_bidirectional", label: "", displayName: "", position: { relX: 78, relY: 56 }, rate: 8, visible: true, extra: { sensitivity: 55 } },
      {
        id: "desk_fn",
        kind: "grid_menu",
        label: "",
        displayName: "Fn",
        position: { relX: 78, relY: 36 },
        rate: 7,
        visible: true,
        extra: { autoHide: true },
        subItems: [
          { id: "desk_f2", label: "F2", displayName: "F2" },
          { id: "desk_f5", label: "F5", displayName: "F5" },
          { id: "desk_del", label: "DELETE", displayName: "Del" },
          { id: "desk_home", label: "HOME", displayName: "Home" },
          { id: "desk_end", label: "END", displayName: "End" },
          { id: "desk_tab", label: "TAB", displayName: "Tab" },
        ],
      },
    ],
  },
  {
    id: "preset-office-cad",
    name: "Office CAD",
    nameKey: "touchKeymap.presetOfficeCad",
    descKey: "touchKeymap.presetOfficeCadDesc",
    category: "desktop",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: { ...DEFAULT_VIEWPORT_CONTROL },
    controls: [
      { id: "cad_esc", kind: "single_key", label: "ESCAPE", displayName: "", position: { relX: 7, relY: 14 }, rate: 8, visible: true, extra: {} },
      { id: "cad_scroll", kind: "scroll_bidirectional", label: "", displayName: "", position: { relX: 7, relY: 46 }, rate: 7, visible: true, extra: { sensitivity: 60 } },
      { id: "cad_undo", kind: "combo_key", label: "CTRL_LEFT+Z", displayName: "", position: { relX: 9, relY: 72 }, rate: 8, visible: true, extra: {} },
      { id: "cad_save", kind: "combo_key", label: "CTRL_LEFT+S", displayName: "", position: { relX: 9, relY: 85 }, rate: 8, visible: true, extra: {} },
      { id: "cad_l", kind: "single_key", label: "L", displayName: "Line", position: { relX: 20, relY: 85 }, rate: 7, visible: true, extra: {} },
      { id: "cad_c", kind: "single_key", label: "C", displayName: "Arc", position: { relX: 29, relY: 85 }, rate: 7, visible: true, extra: {} },
      { id: "cad_m", kind: "single_key", label: "M", displayName: "Move", position: { relX: 38, relY: 85 }, rate: 7, visible: true, extra: {} },
      { id: "cad_lmb", kind: "single_key", label: "MOUSE_LEFT", displayName: "", position: { relX: 76, relY: 72 }, rate: 8, visible: true, extra: { pressCanBeDragged: true } },
      { id: "cad_mmb", kind: "single_key", label: "MOUSE_MIDDLE", displayName: "", position: { relX: 84, relY: 72 }, rate: 8, visible: true, extra: { pressCanBeDragged: true } },
      { id: "cad_rmb", kind: "single_key", label: "MOUSE_RIGHT", displayName: "", position: { relX: 92, relY: 72 }, rate: 8, visible: true, extra: {} },
      { id: "cad_space", kind: "single_key", label: "SPACE", displayName: "", position: { relX: 80, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "cad_enter", kind: "single_key", label: "ENTER", displayName: "", position: { relX: 90, relY: 86 }, rate: 8, visible: true, extra: {} },
    ],
  },
  {
    id: "preset-office-docs",
    name: "Office / WPS",
    nameKey: "touchKeymap.presetOfficeDocs",
    descKey: "touchKeymap.presetOfficeDocsDesc",
    category: "desktop",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: { ...DEFAULT_VIEWPORT_CONTROL },
    controls: [
      { id: "doc_copy", kind: "combo_key", label: "CTRL_LEFT+C", displayName: "", position: { relX: 9, relY: 32 }, rate: 8, visible: true, extra: {} },
      { id: "doc_paste", kind: "combo_key", label: "CTRL_LEFT+V", displayName: "", position: { relX: 9, relY: 46 }, rate: 8, visible: true, extra: {} },
      { id: "doc_cut", kind: "combo_key", label: "CTRL_LEFT+X", displayName: "", position: { relX: 9, relY: 60 }, rate: 8, visible: true, extra: {} },
      { id: "doc_undo", kind: "combo_key", label: "CTRL_LEFT+Z", displayName: "", position: { relX: 9, relY: 74 }, rate: 8, visible: true, extra: {} },
      { id: "doc_save", kind: "combo_key", label: "CTRL_LEFT+S", displayName: "", position: { relX: 9, relY: 87 }, rate: 8, visible: true, extra: {} },
      { id: "doc_find", kind: "combo_key", label: "CTRL_LEFT+F", displayName: "", position: { relX: 21, relY: 87 }, rate: 8, visible: true, extra: {} },
      { id: "doc_bold", kind: "combo_key", label: "CTRL_LEFT+B", displayName: "", position: { relX: 33, relY: 87 }, rate: 8, visible: true, extra: {} },
      { id: "doc_scroll", kind: "scroll_bidirectional", label: "", displayName: "", position: { relX: 92, relY: 44 }, rate: 7, visible: true, extra: { sensitivity: 55 } },
      { id: "doc_bksp", kind: "single_key", label: "BACKSPACE", displayName: "", position: { relX: 90, relY: 60 }, rate: 7, visible: true, extra: {} },
      { id: "doc_lmb", kind: "single_key", label: "MOUSE_LEFT", displayName: "", position: { relX: 79, relY: 74 }, rate: 8, visible: true, extra: { pressCanBeDragged: true } },
      { id: "doc_rmb", kind: "single_key", label: "MOUSE_RIGHT", displayName: "", position: { relX: 89, relY: 74 }, rate: 8, visible: true, extra: {} },
      { id: "doc_enter", kind: "single_key", label: "ENTER", displayName: "", position: { relX: 89, relY: 87 }, rate: 8, visible: true, extra: {} },
    ],
  },
  {
    id: "preset-office-editor",
    name: "Video Editing",
    nameKey: "touchKeymap.presetOfficeEditor",
    descKey: "touchKeymap.presetOfficeEditorDesc",
    category: "desktop",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: { ...DEFAULT_VIEWPORT_CONTROL },
    controls: [
      { id: "ed_undo", kind: "combo_key", label: "CTRL_LEFT+Z", displayName: "", position: { relX: 9, relY: 72 }, rate: 8, visible: true, extra: {} },
      { id: "ed_save", kind: "combo_key", label: "CTRL_LEFT+S", displayName: "", position: { relX: 9, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "ed_split", kind: "combo_key", label: "CTRL_LEFT+B", displayName: "Split", position: { relX: 21, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "ed_del", kind: "single_key", label: "DELETE", displayName: "", position: { relX: 33, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "ed_prev", kind: "single_key", label: "ARROW_LEFT", displayName: "", position: { relX: 70, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "ed_play", kind: "single_key", label: "SPACE", displayName: "Play", position: { relX: 80, relY: 86 }, rate: 9, visible: true, extra: {} },
      { id: "ed_next", kind: "single_key", label: "ARROW_RIGHT", displayName: "", position: { relX: 90, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "ed_j", kind: "single_key", label: "J", displayName: "Rev", position: { relX: 73, relY: 70 }, rate: 7, visible: true, extra: {} },
      { id: "ed_k", kind: "single_key", label: "K", displayName: "Stop", position: { relX: 81, relY: 70 }, rate: 7, visible: true, extra: {} },
      { id: "ed_l", kind: "single_key", label: "L", displayName: "Fwd", position: { relX: 89, relY: 70 }, rate: 7, visible: true, extra: {} },
      { id: "ed_scroll", kind: "scroll_bidirectional", label: "", displayName: "", position: { relX: 7, relY: 46 }, rate: 7, visible: true, extra: { sensitivity: 60 } },
    ],
  },
  {
    id: "preset-office-code",
    name: "Code IDE",
    nameKey: "touchKeymap.presetOfficeCode",
    descKey: "touchKeymap.presetOfficeCodeDesc",
    category: "desktop",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: { ...DEFAULT_VIEWPORT_CONTROL },
    controls: [
      { id: "ide_esc", kind: "single_key", label: "ESCAPE", displayName: "", position: { relX: 7, relY: 14 }, rate: 8, visible: true, extra: {} },
      { id: "ide_scroll", kind: "scroll_bidirectional", label: "", displayName: "", position: { relX: 7, relY: 46 }, rate: 7, visible: true, extra: { sensitivity: 55 } },
      { id: "ide_cmd", kind: "combo_key", label: "CTRL_LEFT+SHIFT_LEFT+P", displayName: "Cmd", position: { relX: 10, relY: 72 }, rate: 8, visible: true, extra: {} },
      { id: "ide_open", kind: "combo_key", label: "CTRL_LEFT+P", displayName: "File", position: { relX: 10, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "ide_find", kind: "combo_key", label: "CTRL_LEFT+F", displayName: "", position: { relX: 22, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "ide_save", kind: "combo_key", label: "CTRL_LEFT+S", displayName: "", position: { relX: 34, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "ide_comment", kind: "combo_key", label: "CTRL_LEFT+SLASH", displayName: "//", position: { relX: 46, relY: 86 }, rate: 8, visible: true, extra: {} },
      { id: "ide_f5", kind: "single_key", label: "F5", displayName: "Run", position: { relX: 90, relY: 26 }, rate: 7, visible: true, extra: {} },
      { id: "ide_tab", kind: "single_key", label: "TAB", displayName: "", position: { relX: 90, relY: 56 }, rate: 7, visible: true, extra: {} },
      { id: "ide_lmb", kind: "single_key", label: "MOUSE_LEFT", displayName: "", position: { relX: 79, relY: 72 }, rate: 8, visible: true, extra: { pressCanBeDragged: true } },
      { id: "ide_rmb", kind: "single_key", label: "MOUSE_RIGHT", displayName: "", position: { relX: 89, relY: 72 }, rate: 8, visible: true, extra: {} },
      { id: "ide_enter", kind: "single_key", label: "ENTER", displayName: "", position: { relX: 89, relY: 86 }, rate: 8, visible: true, extra: {} },
    ],
  },
  {
    id: "preset-gamepad-standard",
    name: "Virtual Gamepad",
    nameKey: "touchKeymap.presetGamepad",
    descKey: "touchKeymap.presetGamepadDesc",
    category: "gamepad",
    builtin: true,
    updatedAtMs: 0,
    viewportControl: { ...DEFAULT_VIEWPORT_CONTROL },
    controls: [
      {
        id: "pad_dpad",
        kind: "dpad_stick",
        label: "GAMEPAD_DPAD_UP+GAMEPAD_DPAD_LEFT+GAMEPAD_DPAD_DOWN+GAMEPAD_DPAD_RIGHT",
        displayName: "D-Pad",
        position: { relX: 16, relY: 70 },
        rate: 14,
        visible: true,
        extra: { deadzonePercent: 18 },
      },
      { id: "pad_lb", kind: "single_key", label: "GAMEPAD_LB", displayName: "LB", position: { relX: 14, relY: 32 }, rate: 8, visible: true, extra: {} },
      { id: "pad_lt", kind: "single_key", label: "GAMEPAD_LT", displayName: "LT", position: { relX: 14, relY: 18 }, rate: 8, visible: true, extra: {} },
      { id: "pad_rb", kind: "single_key", label: "GAMEPAD_RB", displayName: "RB", position: { relX: 86, relY: 32 }, rate: 8, visible: true, extra: {} },
      { id: "pad_rt", kind: "single_key", label: "GAMEPAD_RT", displayName: "RT", position: { relX: 86, relY: 18 }, rate: 8, visible: true, extra: {} },
      { id: "pad_y", kind: "single_key", label: "GAMEPAD_Y", displayName: "Y", position: { relX: 82, relY: 54 }, rate: 8, visible: true, extra: {} },
      { id: "pad_x", kind: "single_key", label: "GAMEPAD_X", displayName: "X", position: { relX: 72, relY: 68 }, rate: 8, visible: true, extra: {} },
      { id: "pad_b", kind: "single_key", label: "GAMEPAD_B", displayName: "B", position: { relX: 91, relY: 68 }, rate: 8, visible: true, extra: {} },
      { id: "pad_a", kind: "single_key", label: "GAMEPAD_A", displayName: "A", position: { relX: 82, relY: 82 }, rate: 8, visible: true, extra: {} },
      { id: "pad_select", kind: "single_key", label: "GAMEPAD_SELECT", displayName: "View", position: { relX: 42, relY: 84 }, rate: 6, visible: true, extra: {} },
      { id: "pad_start", kind: "single_key", label: "GAMEPAD_START", displayName: "Menu", position: { relX: 58, relY: 84 }, rate: 6, visible: true, extra: {} },
    ],
  },
];

export const DEFAULT_TOUCH_KEYMAP_STORE: TouchKeymapStoreState = {
  v: 1,
  enabled: false,
  controlsVisible: true,
  globalOpacity: 0.72,
  globalScale: 1.0,
  cameraSens: 1.0,
  pinchZoomEnabled: false,
  hapticEnabled: true,
  activePlanId: BUILTIN_TOUCH_KEYMAP_PLANS[0].id,
  planByHost: {},
  plans: [],
};

export function cloneTouchKeymapPlan(plan: TouchKeymapPlan): TouchKeymapPlan {
  return {
    ...plan,
    viewportControl: { ...plan.viewportControl },
    controls: plan.controls.map((c) => ({
      ...c,
      position: { ...c.position },
      extra: { ...c.extra },
      ...(c.macroSteps ? { macroSteps: c.macroSteps.map((s) => ({ ...s })) } : {}),
      ...(c.subItems ? { subItems: c.subItems.map((s) => ({ ...s })) } : {}),
    })),
  };
}

export function clonePlanAsCustom(plan: TouchKeymapPlan, newName?: string): TouchKeymapPlan {
  const copy = cloneTouchKeymapPlan(plan);
  delete copy.builtin;
  delete copy.nameKey;
  delete copy.descKey;
  copy.id = makePlanId();
  copy.name = (newName ?? `${plan.name} Copy`).trim().slice(0, MAX_PLAN_NAME_LEN) || "Custom Layout";
  copy.updatedAtMs = Date.now();
  return copy;
}

export function createBlankCustomPlan(name = "Custom Layout"): TouchKeymapPlan {
  return {
    id: makePlanId(),
    name: name.trim().slice(0, MAX_PLAN_NAME_LEN) || "Custom Layout",
    category: "custom",
    updatedAtMs: Date.now(),
    viewportControl: { ...DEFAULT_VIEWPORT_CONTROL },
    controls: [],
  };
}

export function findTouchKeymapPlan(
  store: TouchKeymapStoreState,
  planId: string | null | undefined
): TouchKeymapPlan | null {
  if (!planId) return null;
  const custom = store.plans.find((p) => p.id === planId);
  if (custom) return custom;
  const builtin = BUILTIN_TOUCH_KEYMAP_PLANS.find((p) => p.id === planId);
  return builtin ?? null;
}

export function resolveEffectivePlan(
  store: TouchKeymapStoreState,
  hostId?: string | null
): TouchKeymapPlan {
  if (hostId && store.planByHost[hostId]) {
    const byHost = findTouchKeymapPlan(store, store.planByHost[hostId]);
    if (byHost) return byHost;
  }
  const active = findTouchKeymapPlan(store, store.activePlanId);
  if (active) return active;
  return store.plans[0] ?? BUILTIN_TOUCH_KEYMAP_PLANS[0];
}

export function upsertCustomPlan(
  store: TouchKeymapStoreState,
  plan: TouchKeymapPlan,
  hostId?: string | null,
  opts?: { preserveCloudSynced?: boolean }
): TouchKeymapStoreState {
  const sanitized = sanitizeTouchKeymapPlan(
    {
      ...plan,
      cloudSynced: opts?.preserveCloudSynced ? plan.cloudSynced : false,
      updatedAtMs: Date.now(),
    },
    { forceCustom: false, preserveBuiltin: false }
  );
  if (!sanitized) return store;
  const idx = store.plans.findIndex((p) => p.id === sanitized.id);
  let nextPlans: TouchKeymapPlan[];
  if (idx >= 0) {
    nextPlans = store.plans.slice();
    nextPlans[idx] = sanitized;
  } else {
    nextPlans = [sanitized, ...store.plans].slice(0, MAX_CUSTOM_TOUCH_PLANS);
  }
  const nextByHost = hostId
    ? { ...store.planByHost, [hostId]: sanitized.id }
    : { ...store.planByHost };
  return {
    ...store,
    activePlanId: sanitized.id,
    planByHost: nextByHost,
    plans: nextPlans,
  };
}

export function deleteCustomPlan(
  store: TouchKeymapStoreState,
  planId: string
): TouchKeymapStoreState {
  const nextPlans = store.plans.filter((p) => p.id !== planId);
  if (nextPlans.length === store.plans.length) return store;
  const fallbackId = nextPlans[0]?.id ?? BUILTIN_TOUCH_KEYMAP_PLANS[0].id;
  const nextByHost: Record<string, string> = {};
  for (const [hid, pid] of Object.entries(store.planByHost)) {
    nextByHost[hid] = pid === planId ? fallbackId : pid;
  }
  return {
    ...store,
    activePlanId: store.activePlanId === planId ? fallbackId : store.activePlanId,
    planByHost: nextByHost,
    plans: nextPlans,
  };
}

export function loadTouchKeymapStore(): TouchKeymapStoreState {
  const storage = getStorageSafe();
  if (!storage) {
    return { ...DEFAULT_TOUCH_KEYMAP_STORE, planByHost: {}, plans: [] };
  }
  try {
    const raw = storage.getItem(TOUCH_KEYMAP_STORAGE_KEY);
    if (!raw) {
      return { ...DEFAULT_TOUCH_KEYMAP_STORE, planByHost: {}, plans: [] };
    }
    const parsed = JSON.parse(raw) as Partial<TouchKeymapStoreState>;
    const plans: TouchKeymapPlan[] = [];
    if (Array.isArray(parsed.plans)) {
      for (let i = 0; i < parsed.plans.length && plans.length < MAX_CUSTOM_TOUCH_PLANS; i += 1) {
        const clean = sanitizeTouchKeymapPlan(parsed.plans[i], { preserveBuiltin: false });
        if (clean) plans.push(clean);
      }
    }
    const planByHost: Record<string, string> = {};
    if (parsed.planByHost && typeof parsed.planByHost === "object" && !Array.isArray(parsed.planByHost)) {
      const entries = Object.entries(parsed.planByHost as Record<string, unknown>).slice(0, 64);
      for (let i = 0; i < entries.length; i += 1) {
        const [k, v] = entries[i];
        if (typeof k === "string" && k.trim() && typeof v === "string" && v.trim()) {
          planByHost[k.trim().slice(0, 96)] = v.trim().slice(0, 64);
        }
      }
    }
    const activePlanId =
      typeof parsed.activePlanId === "string" && parsed.activePlanId.trim()
        ? parsed.activePlanId.trim()
        : BUILTIN_TOUCH_KEYMAP_PLANS[0].id;
    const cloudAccountKey =
      typeof parsed.cloudAccountKey === "string" && parsed.cloudAccountKey.trim()
        ? parsed.cloudAccountKey.trim().toLowerCase().slice(0, 128)
        : undefined;
    return {
      v: 1,
      enabled: Boolean(parsed.enabled),
      controlsVisible: typeof parsed.controlsVisible === "boolean" ? parsed.controlsVisible : true,
      globalOpacity: Math.round(clampNum(parsed.globalOpacity, 0.15, 1.0, 0.72) * 100) / 100,
      globalScale: Math.round(clampNum(parsed.globalScale, 0.7, 1.5, 1.0) * 100) / 100,
      cameraSens: Math.round(clampNum(parsed.cameraSens, 0.3, 3.0, 1.0) * 100) / 100,
      pinchZoomEnabled: Boolean(parsed.pinchZoomEnabled),
      hapticEnabled: typeof parsed.hapticEnabled === "boolean" ? parsed.hapticEnabled : true,
      activePlanId,
      ...(cloudAccountKey ? { cloudAccountKey } : {}),
      planByHost,
      plans,
    };
  } catch {
    return { ...DEFAULT_TOUCH_KEYMAP_STORE, planByHost: {}, plans: [] };
  }
}

export function saveTouchKeymapStore(next: TouchKeymapStoreState): TouchKeymapStoreState {
  const sanitized: TouchKeymapStoreState = {
    v: 1,
    enabled: Boolean(next.enabled),
    controlsVisible: Boolean(next.controlsVisible),
    globalOpacity: Math.round(clampNum(next.globalOpacity, 0.15, 1.0, 0.72) * 100) / 100,
    globalScale: Math.round(clampNum(next.globalScale, 0.7, 1.5, 1.0) * 100) / 100,
    cameraSens: Math.round(clampNum(next.cameraSens, 0.3, 3.0, 1.0) * 100) / 100,
    pinchZoomEnabled: Boolean(next.pinchZoomEnabled),
    hapticEnabled: typeof next.hapticEnabled === "boolean" ? next.hapticEnabled : true,
    activePlanId: next.activePlanId || BUILTIN_TOUCH_KEYMAP_PLANS[0].id,
    ...(next.cloudAccountKey?.trim()
      ? { cloudAccountKey: next.cloudAccountKey.trim().toLowerCase().slice(0, 128) }
      : {}),
    planByHost: { ...next.planByHost },
    plans: next.plans.slice(0, MAX_CUSTOM_TOUCH_PLANS),
  };
  const storage = getStorageSafe();
  if (storage) {
    try {
      storage.setItem(TOUCH_KEYMAP_STORAGE_KEY, JSON.stringify(sanitized));
    } catch {
      // Ignore quota / private-mode storage errors.
    }
  }
  if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
    try {
      window.dispatchEvent(new CustomEvent(TOUCH_KEYMAP_SYNC_EVENT, { detail: sanitized }));
    } catch {
      // Ignore non-browser event environments.
    }
  }
  return sanitized;
}

// ---------------------------------------------------------------------------
// Safari 14-safe UTF-8 <-> base64url offline share codes (`kuku-keymap://v1/...`)
// ---------------------------------------------------------------------------

function utf8ToBase64Url(input: string): string {
  const bytes = new TextEncoder().encode(input);
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  const b64 = btoa(binary);
  return b64.replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function base64UrlToUtf8(b64url: string): string {
  const normalized = b64url.replace(/-/g, "+").replace(/_/g, "/");
  const padLen = (4 - (normalized.length % 4)) % 4;
  const padded = normalized + "=".repeat(padLen);
  const binary = atob(padded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
}

interface CompactShareWireV1 {
  v: 1;
  n: string;
  c: TouchPlanCategory;
  vc: { e: 0 | 1; z: TouchViewportZone; sx: number; sy: number; f: 0 | 1 };
  ks: Array<Record<string, unknown>>;
}

/**
 * Encodes a [`TouchKeymapPlan`] into a compact offline share string (`kuku-keymap://v1/...`).
 */
export function encodeTouchKeymapShareCode(plan: TouchKeymapPlan): string {
  const payload: CompactShareWireV1 = {
    v: 1,
    n: plan.name.slice(0, MAX_PLAN_NAME_LEN),
    c: plan.category,
    vc: {
      e: plan.viewportControl.enabled ? 1 : 0,
      z: plan.viewportControl.zone,
      sx: plan.viewportControl.sensX,
      sy: plan.viewportControl.sensY,
      f: plan.viewportControl.forbidDirectTouch ? 1 : 0,
    },
    ks: plan.controls.slice(0, MAX_CONTROLS_PER_PLAN).map((ctl) => {
      const compact: Record<string, unknown> = {
        k: ctl.kind,
        l: ctl.label,
        x: ctl.position.relX,
        y: ctl.position.relY,
        r: ctl.rate,
      };
      if (ctl.displayName) compact.d = ctl.displayName;
      if (ctl.alpha !== undefined) compact.a = ctl.alpha;
      if (!ctl.visible) compact.v = 0;
      if (Object.keys(ctl.extra).length > 0) compact.e = ctl.extra;
      if (ctl.macroSteps && ctl.macroSteps.length > 0) {
        compact.m = ctl.macroSteps.map((s) => [s.action, s.label, s.delayMs]);
      }
      if (ctl.subItems && ctl.subItems.length > 0) {
        compact.s = ctl.subItems.map((s) => [s.label, s.displayName]);
      }
      return compact;
    }),
  };
  return `${TOUCH_KEYMAP_SHARE_PREFIX}${utf8ToBase64Url(JSON.stringify(payload))}`;
}

export type DecodeTouchKeymapResult =
  | { ok: true; plan: TouchKeymapPlan }
  | { ok: false; error: "empty" | "invalid_format" | "invalid_payload" | "empty_controls" };

/**
 * Decodes either a `kuku-keymap://v1/...` share code or raw JSON plan into a sanitized custom plan.
 */
export function decodeTouchKeymapShareCode(raw: string): DecodeTouchKeymapResult {
  if (typeof raw !== "string") return { ok: false, error: "empty" };
  const trimmed = raw.trim();
  if (!trimmed) return { ok: false, error: "empty" };

  let parsed: unknown;
  if (trimmed.startsWith(TOUCH_KEYMAP_SHARE_PREFIX)) {
    const encoded = trimmed.slice(TOUCH_KEYMAP_SHARE_PREFIX.length).trim();
    if (!encoded) return { ok: false, error: "invalid_format" };
    try {
      const jsonStr = base64UrlToUtf8(encoded);
      parsed = JSON.parse(jsonStr);
    } catch {
      return { ok: false, error: "invalid_format" };
    }
  } else if (trimmed.startsWith("{")) {
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      return { ok: false, error: "invalid_format" };
    }
  } else {
    return { ok: false, error: "invalid_format" };
  }

  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return { ok: false, error: "invalid_payload" };
  }

  const obj = parsed as Record<string, unknown>;
  let plan: TouchKeymapPlan | null = null;

  // Compact wire format (`kuku-keymap://v1/...`)
  if (Array.isArray(obj.ks)) {
    const vcObj = obj.vc && typeof obj.vc === "object" ? (obj.vc as Record<string, unknown>) : {};
    const expandedControls = obj.ks.map((entry, idx) => {
      if (!entry || typeof entry !== "object") return null;
      const e = entry as Record<string, unknown>;
      const macroSteps = Array.isArray(e.m)
        ? e.m.map((tuple, mi) => {
            if (!Array.isArray(tuple)) return null;
            return { id: `ms_${mi + 1}`, action: tuple[0], label: tuple[1], delayMs: tuple[2] };
          })
        : undefined;
      const subItems = Array.isArray(e.s)
        ? e.s.map((tuple, si) => {
            if (!Array.isArray(tuple)) return null;
            return { id: `sub_${si + 1}`, label: tuple[0], displayName: tuple[1] ?? "" };
          })
        : undefined;
      return {
        id: `imp_${idx + 1}`,
        kind: e.k,
        label: e.l ?? "",
        displayName: e.d ?? "",
        position: { relX: e.x, relY: e.y },
        rate: e.r,
        alpha: e.a,
        visible: e.v !== 0,
        extra: e.e ?? {},
        ...(macroSteps ? { macroSteps } : {}),
        ...(subItems ? { subItems } : {}),
      };
    });
    plan = sanitizeTouchKeymapPlan(
      {
        name: obj.n,
        category: obj.c ?? "custom",
        viewportControl: {
          enabled: vcObj.e === 1,
          zone: vcObj.z ?? "off",
          sensX: vcObj.sx ?? 1.4,
          sensY: vcObj.sy ?? 1.4,
          forbidDirectTouch: vcObj.f === 1,
        },
        controls: expandedControls,
      },
      { forceCustom: true }
    );
  } else {
    // Full JSON plan format
    plan = sanitizeTouchKeymapPlan(obj, { forceCustom: true });
  }

  if (!plan) return { ok: false, error: "invalid_payload" };
  if (plan.controls.length === 0) return { ok: false, error: "empty_controls" };
  return { ok: true, plan };
}

/**
 * Returns `true` when `raw` looks like a short alphanumeric cloud share code (e.g. `KM7P4X9R`),
 * distinct from offline `kuku-keymap://v1/...` URIs and raw JSON payloads.
 */
export function isCloudShortShareCode(raw: string): boolean {
  if (typeof raw !== "string") return false;
  const trimmed = raw.trim();
  if (trimmed.length < 6 || trimmed.length > 16) return false;
  if (trimmed.startsWith(TOUCH_KEYMAP_SHARE_PREFIX) || trimmed.startsWith("{")) return false;
  return /^[A-Za-z0-9]+$/.test(trimmed);
}

/**
 * Last-Write-Wins merge of remote cloud user plans into the local store, preserving newer local
 * edits while importing remote-only plans and flagging synced entries.
 */
export function mergeCloudKeymapPlansIntoStore(
  store: TouchKeymapStoreState,
  remotePlans: readonly TouchKeymapPlan[]
): TouchKeymapStoreState {
  const byId = new Map<string, TouchKeymapPlan>();
  for (let i = 0; i < store.plans.length; i += 1) {
    const p = store.plans[i];
    byId.set(p.id, p);
  }
  for (let i = 0; i < remotePlans.length; i += 1) {
    const remote = remotePlans[i];
    if (remote.builtin) continue;
    const local = byId.get(remote.id);
    if (!local || remote.updatedAtMs >= local.updatedAtMs) {
      byId.set(remote.id, { ...remote, builtin: undefined, cloudSynced: true });
    }
  }
  const merged = Array.from(byId.values())
    .sort((a, b) => b.updatedAtMs - a.updatedAtMs)
    .slice(0, MAX_CUSTOM_TOUCH_PLANS);
  return {
    ...store,
    plans: merged,
  };
}

/**
 * Finds an existing local custom plan previously cloned from the given Cloud Official preset ID.
 */
export function findLocalPlanByOfficialId(
  store: TouchKeymapStoreState,
  officialId: string
): TouchKeymapPlan | null {
  const target = officialId.trim();
  if (!target) return null;
  return store.plans.find((p) => !p.builtin && p.sourceOfficialId === target) ?? null;
}

/**
 * Isolates synced cloud plans across user account switches while preserving anonymous local
 * presets on first sign-in and keeping offline plans untouched when signing out.
 */
export function reconcileStoreForCloudAccount(
  store: TouchKeymapStoreState,
  nextAccountKey: string | null | undefined
): TouchKeymapStoreState {
  const nextKey = typeof nextAccountKey === "string" ? nextAccountKey.trim().toLowerCase() : "";
  if (!nextKey) return store;
  const prevKey = store.cloudAccountKey?.trim().toLowerCase() ?? "";
  if (!prevKey) {
    return { ...store, cloudAccountKey: nextKey };
  }
  if (prevKey === nextKey) {
    return store;
  }
  const surviving: TouchKeymapPlan[] = [];
  const survivingIds = new Set<string>();
  for (let i = 0; i < store.plans.length; i += 1) {
    const p = store.plans[i];
    const ownedByPrevCloud = p.cloudSynced === true && (!p.cloudOwner || p.cloudOwner === prevKey);
    if (ownedByPrevCloud) continue;
    const copy = p.cloudOwner ? { ...p, cloudOwner: undefined } : p;
    surviving.push(copy);
    survivingIds.add(copy.id);
  }
  const fallbackId = surviving[0]?.id ?? BUILTIN_TOUCH_KEYMAP_PLANS[0].id;
  const isBuiltinId = (id: string) => BUILTIN_TOUCH_KEYMAP_PLANS.some((b) => b.id === id);
  const nextActiveId =
    survivingIds.has(store.activePlanId) || isBuiltinId(store.activePlanId)
      ? store.activePlanId
      : fallbackId;
  const nextByHost: Record<string, string> = {};
  for (const [hid, pid] of Object.entries(store.planByHost)) {
    nextByHost[hid] = survivingIds.has(pid) || isBuiltinId(pid) ? pid : fallbackId;
  }
  return {
    ...store,
    cloudAccountKey: nextKey,
    activePlanId: nextActiveId,
    planByHost: nextByHost,
    plans: surviving,
  };
}

export interface OfficialPresetI18nMeta {
  nameKey: string;
  descKey: string;
  rawEnglishName: string;
}

const OFFICIAL_PRESET_I18N_MAP: Readonly<Record<string, OfficialPresetI18nMeta>> = {
  "official-default-general": {
    nameKey: "touchKeymap.presetDefault",
    descKey: "touchKeymap.presetDefaultDesc",
    rawEnglishName: "Default Layout",
  },
  "preset-default-general": {
    nameKey: "touchKeymap.presetDefault",
    descKey: "touchKeymap.presetDefaultDesc",
    rawEnglishName: "Default Layout",
  },
  "official-fps-standard": {
    nameKey: "touchKeymap.presetFps",
    descKey: "touchKeymap.presetFpsDesc",
    rawEnglishName: "FPS Shooter",
  },
  "preset-fps-standard": {
    nameKey: "touchKeymap.presetFps",
    descKey: "touchKeymap.presetFpsDesc",
    rawEnglishName: "FPS Shooter",
  },
  "official-moba-arena": {
    nameKey: "touchKeymap.presetMoba",
    descKey: "touchKeymap.presetMobaDesc",
    rawEnglishName: "MOBA Arena",
  },
  "preset-moba-arena": {
    nameKey: "touchKeymap.presetMoba",
    descKey: "touchKeymap.presetMobaDesc",
    rawEnglishName: "MOBA Arena",
  },
  "official-action-rpg": {
    nameKey: "touchKeymap.presetRpg",
    descKey: "touchKeymap.presetRpgDesc",
    rawEnglishName: "Action RPG",
  },
  "preset-action-rpg": {
    nameKey: "touchKeymap.presetRpg",
    descKey: "touchKeymap.presetRpgDesc",
    rawEnglishName: "Action RPG",
  },
  "official-desktop-office": {
    nameKey: "touchKeymap.presetDesktop",
    descKey: "touchKeymap.presetDesktopDesc",
    rawEnglishName: "Desktop Office",
  },
  "preset-desktop-office": {
    nameKey: "touchKeymap.presetDesktop",
    descKey: "touchKeymap.presetDesktopDesc",
    rawEnglishName: "Desktop Office",
  },
  "official-office-cad": {
    nameKey: "touchKeymap.presetOfficeCad",
    descKey: "touchKeymap.presetOfficeCadDesc",
    rawEnglishName: "Office CAD",
  },
  "preset-office-cad": {
    nameKey: "touchKeymap.presetOfficeCad",
    descKey: "touchKeymap.presetOfficeCadDesc",
    rawEnglishName: "Office CAD",
  },
  "official-office-docs": {
    nameKey: "touchKeymap.presetOfficeDocs",
    descKey: "touchKeymap.presetOfficeDocsDesc",
    rawEnglishName: "Office / WPS",
  },
  "preset-office-docs": {
    nameKey: "touchKeymap.presetOfficeDocs",
    descKey: "touchKeymap.presetOfficeDocsDesc",
    rawEnglishName: "Office / WPS",
  },
  "official-office-editor": {
    nameKey: "touchKeymap.presetOfficeEditor",
    descKey: "touchKeymap.presetOfficeEditorDesc",
    rawEnglishName: "Video Editing",
  },
  "preset-office-editor": {
    nameKey: "touchKeymap.presetOfficeEditor",
    descKey: "touchKeymap.presetOfficeEditorDesc",
    rawEnglishName: "Video Editing",
  },
  "official-office-code": {
    nameKey: "touchKeymap.presetOfficeCode",
    descKey: "touchKeymap.presetOfficeCodeDesc",
    rawEnglishName: "Code IDE",
  },
  "preset-office-code": {
    nameKey: "touchKeymap.presetOfficeCode",
    descKey: "touchKeymap.presetOfficeCodeDesc",
    rawEnglishName: "Code IDE",
  },
  "official-gamepad-standard": {
    nameKey: "touchKeymap.presetGamepad",
    descKey: "touchKeymap.presetGamepadDesc",
    rawEnglishName: "Virtual Gamepad",
  },
  "preset-gamepad-standard": {
    nameKey: "touchKeymap.presetGamepad",
    descKey: "touchKeymap.presetGamepadDesc",
    rawEnglishName: "Virtual Gamepad",
  },
};

export function resolveOfficialPresetI18nMeta(id: string): OfficialPresetI18nMeta | null {
  return OFFICIAL_PRESET_I18N_MAP[id.trim()] ?? null;
}

export function localizeOfficialPresetSummary(
  id: string,
  fallbackName: string,
  fallbackDesc: string,
  t: (key: string) => string
): { name: string; description: string } {
  const meta = resolveOfficialPresetI18nMeta(id);
  if (!meta) {
    return { name: fallbackName, description: fallbackDesc };
  }
  return {
    name: t(meta.nameKey),
    description: t(meta.descKey),
  };
}
