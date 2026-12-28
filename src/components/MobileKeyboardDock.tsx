import { Plus, X } from "lucide-react";
import { panelNavigation } from "./stagePanelKeys";
import { Button } from "@/components/ui/button";
import { useCallback, useEffect, useRef, useState } from "react";
import { capturePointerSafe, triggerHapticSafe } from "../api/remote";
import {
  formatRemoteComboForDisplay,
  type CustomRemoteComboItem,
} from "../utils/customRemoteCombos";
import {
  loadStageShortcutPreferences,
  saveStageShortcutPreferences,
  STAGE_PREFS_STORAGE_KEY,
  STAGE_PREFS_SYNC_EVENT,
  type MobileImeShortcutBarMode,
  type MobileImeShortcutBarStyle,
  type MobilePcKeyboardLayout,
} from "../utils/stageViewportPreferences";

interface MobileKeyboardDockProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  open: boolean;
  isMacTarget: boolean;
  cssRotated90?: boolean | 0 | 90 | -90;
  imeShortcutBarMode?: MobileImeShortcutBarMode;
  imeShortcutBarStyle?: MobileImeShortcutBarStyle;
  showImeHint?: boolean;
  showImeShortcutBar?: boolean;
  pcKeyboardLayout?: MobilePcKeyboardLayout;
  onChangeImeShortcutBar?: (
    mode: MobileImeShortcutBarMode,
    style?: MobileImeShortcutBarStyle
  ) => void;
  onChangePcKeyboardLayout?: (layout: MobilePcKeyboardLayout) => void;
  isLandscape?: boolean;
  keyboardInsetPx: number;
  softKeyboardVisible?: boolean;
  stickyModifiers: number;
  onSetModifiers: (mask: number) => void;
  onTapHidKey: (usage: number, modifiersOverride?: number) => void;
  onHoldHidKey?: (usage: number, pressed: boolean, modifiers: number) => void;
  onSendKeyCombo?: (combo: string) => void;
  customCombos?: CustomRemoteComboItem[];
  onOpenCustomComboManager?: () => void;
  onDirectText: (text: string) => void;
  onObstaclePxChange?: (obstaclePx: number) => void;
  onClose: () => void;
}

interface PcKeyDef {
  id?: string;
  top?: string;
  main: string;
  usage: number;
  span?: number;
  flex?: number;
  repeatable?: boolean;
  modBit?: number;
  action?: "combo" | "fn";
}

interface PendingKeyGesture {
  pointerId: number;
  usage: number;
  repeatable: boolean;
  startX: number;
  startY: number;
  originRect: DOMRect;
  cancelled: boolean;
  repeated: boolean;
  holdTimerId: number;
}

const MOD_BIT_CTRL = 0x01;
const MOD_BIT_SHIFT = 0x02;
const MOD_BIT_ALT = 0x04;
const MOD_BIT_META = 0x08;

const PAGE1_ROW1: PcKeyDef[] = [
  { top: "_", main: "-", usage: 0x2d },
  { top: "+", main: "=", usage: 0x2e },
  { top: "{", main: "[", usage: 0x2f },
  { top: "}", main: "]", usage: 0x30 },
  { top: "|", main: "\\", usage: 0x31 },
  { top: ":", main: ";", usage: 0x33 },
  { top: '"', main: "'", usage: 0x34 },
  { top: "<", main: ",", usage: 0x36 },
  { top: ">", main: ".", usage: 0x37 },
  { top: "?", main: "/", usage: 0x38 },
];

const PAGE1_ROW2: PcKeyDef[] = [
  { top: "!", main: "1", usage: 0x1e },
  { top: "@", main: "2", usage: 0x1f },
  { top: "#", main: "3", usage: 0x20 },
  { top: "$", main: "4", usage: 0x21 },
  { top: "%", main: "5", usage: 0x22 },
  { top: "^", main: "6", usage: 0x23 },
  { top: "&", main: "7", usage: 0x24 },
  { top: "*", main: "8", usage: 0x25 },
  { top: "(", main: "9", usage: 0x26 },
  { top: ")", main: "0", usage: 0x27 },
];

const PAGE1_ROW3: PcKeyDef[] = [
  { main: "Q", usage: 0x14 },
  { main: "W", usage: 0x1a },
  { main: "E", usage: 0x08 },
  { main: "R", usage: 0x15 },
  { main: "T", usage: 0x17 },
  { main: "Y", usage: 0x1c },
  { main: "U", usage: 0x18 },
  { main: "I", usage: 0x0c },
  { main: "O", usage: 0x12 },
  { main: "P", usage: 0x13 },
];

const PAGE1_ROW4: PcKeyDef[] = [
  { main: "A", usage: 0x04 },
  { main: "S", usage: 0x16 },
  { main: "D", usage: 0x07 },
  { main: "F", usage: 0x09 },
  { main: "G", usage: 0x0a },
  { main: "H", usage: 0x0b },
  { main: "J", usage: 0x0d },
  { main: "K", usage: 0x0e },
  { main: "L", usage: 0x0f },
  { main: "⌫", usage: 0x2a, repeatable: true },
];

const PAGE1_ROW5: PcKeyDef[] = [
  { main: "Z", usage: 0x1d },
  { main: "X", usage: 0x1b },
  { main: "C", usage: 0x06 },
  { main: "V", usage: 0x19 },
  { main: "B", usage: 0x05 },
  { main: "N", usage: 0x11 },
  { main: "M", usage: 0x10 },
  { main: "Space", usage: 0x2c, span: 2, repeatable: true },
  { main: "Enter", usage: 0x28, span: 2 },
];

const FUNCTION_KEYS_F1_F12: PcKeyDef[] = [
  { main: "F1", usage: 0x3a },
  { main: "F2", usage: 0x3b },
  { main: "F3", usage: 0x3c },
  { main: "F4", usage: 0x3d },
  { main: "F5", usage: 0x3e },
  { main: "F6", usage: 0x3f },
  { main: "F7", usage: 0x40 },
  { main: "F8", usage: 0x41 },
  { main: "F9", usage: 0x42 },
  { main: "F10", usage: 0x43 },
  { main: "F11", usage: 0x44 },
  { main: "F12", usage: 0x45 },
];

const ARROW_KEYS_CLUSTER: PcKeyDef[] = [
  { main: "◀", usage: 0x50, repeatable: true },
  { main: "▼", usage: 0x51, repeatable: true },
  { main: "▲", usage: 0x52, repeatable: true },
  { main: "▶", usage: 0x4f, repeatable: true },
];

const TERMUX_ROW1_KEYS: PcKeyDef[] = [
  { main: "Esc", usage: 0x29 },
  { main: "/", usage: 0x38 },
  { main: "-", usage: 0x2d },
  { main: "Home", usage: 0x4a },
  { main: "▲", usage: 0x52, repeatable: true },
  { main: "End", usage: 0x4d },
  { main: "PgUp", usage: 0x4b, repeatable: true },
  { main: "Del", usage: 0x4c, repeatable: true },
];

const FULL_PC_UTILITY_ROW: PcKeyDef[] = [
  { id: "combo", main: "Combo", usage: 0, action: "combo", flex: 1.3 },
  { id: "esc", main: "Esc", usage: 0x29, flex: 1 },
  { id: "fn-toggle", main: "F1-12", usage: 0, action: "fn", flex: 1.2 },
  { id: "prtsc", main: "PrtSc", usage: 0x46, flex: 1 },
  { id: "ins", main: "Ins", usage: 0x49, flex: 1 },
  { id: "del", main: "Del", usage: 0x4c, repeatable: true, flex: 1 },
  { id: "home", main: "Home", usage: 0x4a, flex: 1 },
  { id: "end", main: "End", usage: 0x4d, flex: 1 },
  { id: "pgup", main: "PgUp", usage: 0x4b, repeatable: true, flex: 1 },
  { id: "pgdn", main: "PgDn", usage: 0x4e, repeatable: true, flex: 1 },
];

const FULL_PC_ROW1: PcKeyDef[] = [
  { top: "~", main: "`", usage: 0x35, flex: 1 },
  { top: "!", main: "1", usage: 0x1e, flex: 1 },
  { top: "@", main: "2", usage: 0x1f, flex: 1 },
  { top: "#", main: "3", usage: 0x20, flex: 1 },
  { top: "$", main: "4", usage: 0x21, flex: 1 },
  { top: "%", main: "5", usage: 0x22, flex: 1 },
  { top: "^", main: "6", usage: 0x23, flex: 1 },
  { top: "&", main: "7", usage: 0x24, flex: 1 },
  { top: "*", main: "8", usage: 0x25, flex: 1 },
  { top: "(", main: "9", usage: 0x26, flex: 1 },
  { top: ")", main: "0", usage: 0x27, flex: 1 },
  { top: "_", main: "-", usage: 0x2d, flex: 1 },
  { top: "+", main: "=", usage: 0x2e, flex: 1 },
  { main: "⌫", usage: 0x2a, repeatable: true, flex: 1.6 },
];

const FULL_PC_ROW2: PcKeyDef[] = [
  { main: "Tab", usage: 0x2b, repeatable: true, flex: 1.45 },
  ...PAGE1_ROW3.map((k) => ({ ...k, flex: 1 })),
  { top: "{", main: "[", usage: 0x2f, flex: 1 },
  { top: "}", main: "]", usage: 0x30, flex: 1 },
  { top: "|", main: "\\", usage: 0x31, flex: 1.15 },
];

const FULL_PC_ROW3: PcKeyDef[] = [
  { main: "Caps", usage: 0x39, flex: 1.7 },
  ...PAGE1_ROW4.slice(0, 9).map((k) => ({ ...k, flex: 1 })),
  { top: ":", main: ";", usage: 0x33, flex: 1 },
  { top: '"', main: "'", usage: 0x34, flex: 1 },
  { main: "Enter", usage: 0x28, flex: 1.9 },
];

const FULL_PC_ROW4: PcKeyDef[] = [
  { id: "lshift", main: "Shift", usage: 0xe1, modBit: MOD_BIT_SHIFT, flex: 1.8 },
  ...PAGE1_ROW5.slice(0, 7).map((k) => ({ ...k, flex: 1 })),
  { top: "<", main: ",", usage: 0x36, flex: 1 },
  { top: ">", main: ".", usage: 0x37, flex: 1 },
  { top: "?", main: "/", usage: 0x38, flex: 1 },
  { main: "▲", usage: 0x52, repeatable: true, flex: 1.05 },
  { id: "rshift", main: "Shift", usage: 0xe1, modBit: MOD_BIT_SHIFT, flex: 1.75 },
];

const PAGE2_ROWS: Array<Array<PcKeyDef | null>> = [
  [
    { main: "Esc", usage: 0x29 },
    { main: "Tab", usage: 0x2b, repeatable: true },
    { top: "~", main: "`", usage: 0x35 },
    { main: "PrtScr", usage: 0x46 },
    { main: "ScrLK", usage: 0x47 },
    { main: "Pause", usage: 0x48 },
  ],
  [
    { main: "F1", usage: 0x3a },
    { main: "F2", usage: 0x3b },
    { main: "F3", usage: 0x3c },
    { main: "Ins", usage: 0x49 },
    { main: "Home", usage: 0x4a },
    { main: "PgUp", usage: 0x4b, repeatable: true },
  ],
  [
    { main: "F4", usage: 0x3d },
    { main: "F5", usage: 0x3e },
    { main: "F6", usage: 0x3f },
    { main: "Del", usage: 0x4c, repeatable: true },
    { main: "End", usage: 0x4d },
    { main: "PgDn", usage: 0x4e, repeatable: true },
  ],
  [
    { main: "F7", usage: 0x40 },
    { main: "F8", usage: 0x41 },
    { main: "F9", usage: 0x42 },
    { main: "Caps", usage: 0x39 },
    { main: "▲", usage: 0x52, repeatable: true },
    null,
  ],
  [
    { main: "F10", usage: 0x43 },
    { main: "F11", usage: 0x44 },
    { main: "F12", usage: 0x45 },
    { main: "◀", usage: 0x50, repeatable: true },
    { main: "▼", usage: 0x51, repeatable: true },
    { main: "▶", usage: 0x4f, repeatable: true },
  ],
];

const IME_SENTINEL = "\u200B\u200B";

const SHIFTED_SYMBOL_TO_HID: Record<string, number> = {
  "!": 0x1e,
  "@": 0x1f,
  "#": 0x20,
  $: 0x21,
  "%": 0x22,
  "^": 0x23,
  "&": 0x24,
  "*": 0x25,
  "(": 0x26,
  ")": 0x27,
  _: 0x2d,
  "+": 0x2e,
  "{": 0x2f,
  "}": 0x30,
  "|": 0x31,
  ":": 0x33,
  '"': 0x34,
  "~": 0x35,
  "<": 0x36,
  ">": 0x37,
  "?": 0x38,
};

const UNSHIFTED_SYMBOL_TO_HID: Record<string, number> = {
  "-": 0x2d,
  "=": 0x2e,
  "[": 0x2f,
  "]": 0x30,
  "\\": 0x31,
  ";": 0x33,
  "'": 0x34,
  "`": 0x35,
  ",": 0x36,
  ".": 0x37,
  "/": 0x38,
  " ": 0x2c,
  "\t": 0x2b,
  "\n": 0x28,
  "\r": 0x28,
};

/**
 * Maps a single ASCII character typed on the native iOS/Android soft keyboard while a desktop
 * modifier (`Ctrl` / `Alt` / `Cmd/Win`) is latched into a USB HID Usage Page `0x07` keystroke.
 */
function mapAsciiCharToHidChord(ch: string): { usage: number; extraMod: number } | null {
  if (ch.length !== 1) return null;
  const code = ch.charCodeAt(0);
  if (code >= 97 && code <= 122) {
    return { usage: 0x04 + (code - 97), extraMod: 0 };
  }
  if (code >= 65 && code <= 90) {
    return { usage: 0x04 + (code - 65), extraMod: MOD_BIT_SHIFT };
  }
  if (code === 48) {
    return { usage: 0x27, extraMod: 0 };
  }
  if (code >= 49 && code <= 57) {
    return { usage: 0x1e + (code - 49), extraMod: 0 };
  }
  const unshifted = UNSHIFTED_SYMBOL_TO_HID[ch];
  if (unshifted !== undefined) {
    return { usage: unshifted, extraMod: 0 };
  }
  const shifted = SHIFTED_SYMBOL_TO_HID[ch];
  if (shifted !== undefined) {
    return { usage: shifted, extraMod: MOD_BIT_SHIFT };
  }
  return null;
}

/**
 * Maps DOM `KeyboardEvent.key` for attached iPad Magic Keyboard / Bluetooth Keyboard navigation
 * and function keys while the Direct-IME capture surface is focused.
 */
function mapDomSpecialKeyToHid(key: string): number | null {
  switch (key) {
    case "Escape":
      return 0x29;
    case "Tab":
      return 0x2b;
    case "Delete":
      return 0x4c;
    case "Insert":
      return 0x49;
    case "Home":
      return 0x4a;
    case "End":
      return 0x4d;
    case "PageUp":
      return 0x4b;
    case "PageDown":
      return 0x4e;
    case "ArrowRight":
      return 0x4f;
    case "ArrowLeft":
      return 0x50;
    case "ArrowDown":
      return 0x51;
    case "ArrowUp":
      return 0x52;
    case "Meta":
    case "OS":
    case "Super":
    case "Win":
      return 0xe3;
    default: {
      if (key.startsWith("F") && key.length <= 3) {
        const fnNum = Number(key.slice(1));
        if (Number.isInteger(fnNum) && fnNum >= 1 && fnNum <= 12) {
          return 0x3a + (fnNum - 1);
        }
      }
      return null;
    }
  }
}

/**
 * Commercial-grade mobile & 120Hz ProMotion iPadOS Virtual Keyboard Dock (`docs/08` §6.3, `docs/kuku-remote/ui-spec.md` §3.2):
 * - Deduplicated WebKit (`WKWebView`) & Blink CJK/Pinyin IME composition pipeline (`onCompositionStart` /
 *   `onCompositionEnd` microtask drain) that never double-sends committed candidates or leaks raw Pinyin letters.
 * - Non-blurring Quick Desktop Strip above the native OS soft keyboard (`Esc`, `Tab`, `Ctrl`, `Alt/Option`,
 *   `Win/⌘`, `Shift`, auto-repeating `◀ ▼ ▲ ▶`, `Del`, `F1..F12`) + chord translation when typing on OS IME.
 * - Multi-touch modifier hold + one-shot Combo Mode + responsive single-view iPad Pro wide layout (`>= 700px`).
 * - Real-time `visualViewport` overlap & `env(safe-area-inset-*)` adaptation across iPhone & iPadOS modes.
 */
export function MobileKeyboardDock(props: MobileKeyboardDockProps) {
  const {
    t,
    open,
    isMacTarget,
    cssRotated90 = false,
    imeShortcutBarMode = "landscape_auto",
    imeShortcutBarStyle = "standard",
    showImeHint = true,
    showImeShortcutBar = true,
    pcKeyboardLayout = "classic_2page",
    onChangeImeShortcutBar,
    onChangePcKeyboardLayout,
    isLandscape = false,
    keyboardInsetPx,
    softKeyboardVisible = false,
    stickyModifiers,
    onSetModifiers,
    onTapHidKey,
    onHoldHidKey,
    onSendKeyCombo,
    customCombos: customRemoteCombosProp,
    onOpenCustomComboManager,
    onDirectText,
    onObstaclePxChange,
    onClose,
  } = props;
  const cssRotDeg =
    cssRotated90 === -90 ? -90 : cssRotated90 === 90 || cssRotated90 === true ? 90 : 0;
  const isCssRotated = cssRotDeg !== 0;

  const [tab, setTab] = useState<"ime" | "shortcuts" | "pc">("ime");
  const [pcPage, setPcPage] = useState<0 | 1>(0);
  const [comboMode, setComboMode] = useState(false);
  const [imeFnExpanded, setImeFnExpanded] = useState(false);
  const [fullPcFnExpanded, setFullPcFnExpanded] = useState(false);
  const [heldModMask, setHeldModMask] = useState(0);
  const [measuredVvInsetPx, setMeasuredVvInsetPx] = useState(0);
  const [isWideTabletDeck, setIsWideTabletDeck] = useState(false);
  const [isCompactLandscapeDeck, setIsCompactLandscapeDeck] = useState(false);
  const [storedRemoteCombos, setStoredRemoteCombos] = useState<CustomRemoteComboItem[]>(
    () => loadStageShortcutPreferences().customRemoteCombos
  );

  useEffect(() => {
    const syncPrefs = () => {
      const prefs = loadStageShortcutPreferences();
      setStoredRemoteCombos(prefs.customRemoteCombos);
    };
    const onStorage = (ev: StorageEvent) => {
      if (!ev.key || ev.key === STAGE_PREFS_STORAGE_KEY) syncPrefs();
    };
    window.addEventListener("storage", onStorage);
    window.addEventListener(STAGE_PREFS_SYNC_EVENT, syncPrefs);
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener(STAGE_PREFS_SYNC_EVENT, syncPrefs);
    };
  }, []);

  const effectiveCustomRemoteCombos = customRemoteCombosProp ?? storedRemoteCombos;

  const effectiveLandscape = Boolean(isLandscape || isCompactLandscapeDeck);
  const showInlineImeShortcuts =
    showImeShortcutBar &&
    (imeShortcutBarMode === "always" ||
      (imeShortcutBarMode !== "never" && !effectiveLandscape));

  const dockRootRef = useRef<HTMLDivElement | null>(null);
  const imeRef = useRef<HTMLTextAreaElement | null>(null);

  // CJK / Pinyin IME state machine refs (prevents iOS WKWebView compositionend + input double-send)
  const composingRef = useRef(false);
  const compositionDrainQueuedRef = useRef(false);
  const pendingCompositionDataRef = useRef("");
  const justEndedCompositionAtRef = useRef(0);
  const lastBackspaceKeyDownAtRef = useRef(0);

  // Pointer & auto-repeat state refs
  const swipeStartXRef = useRef<number | null>(null);
  const swipeStartYRef = useRef<number | null>(null);
  const repeatDelayTimerRef = useRef<number>(0);
  const repeatTickTimerRef = useRef<number>(0);
  const activeRepeatPointerIdRef = useRef<number | null>(null);
  const repeatOriginRectRef = useRef<DOMRect | null>(null);
  const pendingKeyGesturesRef = useRef<Map<number, PendingKeyGesture>>(new Map());
  const crcTapStartRef = useRef<{ id: number; x: number; y: number } | null>(null);
  const modPointerMetaRef = useRef<
    Map<number, { bit: number; startX: number; startY: number; swiped: boolean }>
  >(new Map());

  // Multi-touch held modifier state refs
  const heldModMaskRef = useRef(0);
  const chordConsumedWhileModHeldRef = useRef(false);
  const stickyModifiersRef = useRef(stickyModifiers);
  stickyModifiersRef.current = stickyModifiers;
  const comboModeRef = useRef(comboMode);
  comboModeRef.current = comboMode;

  const onTapHidKeyRef = useRef(onTapHidKey);
  onTapHidKeyRef.current = onTapHidKey;
  const onSetModifiersRef = useRef(onSetModifiers);
  onSetModifiersRef.current = onSetModifiers;
  const onHoldHidKeyRef = useRef(onHoldHidKey);
  onHoldHidKeyRef.current = onHoldHidKey;
  const triggerKeyPressRef = useRef<(usage: number) => void>(() => {});

  const stopKeyRepeat = useCallback(() => {
    if (repeatDelayTimerRef.current) {
      window.clearTimeout(repeatDelayTimerRef.current);
      repeatDelayTimerRef.current = 0;
    }
    if (repeatTickTimerRef.current) {
      window.clearTimeout(repeatTickTimerRef.current);
      repeatTickTimerRef.current = 0;
    }
    activeRepeatPointerIdRef.current = null;
    repeatOriginRectRef.current = null;
  }, []);

  const cancelAllPendingKeyGestures = useCallback(() => {
    for (const g of pendingKeyGesturesRef.current.values()) {
      if (g.holdTimerId) {
        window.clearTimeout(g.holdTimerId);
      }
      g.cancelled = true;
    }
    pendingKeyGesturesRef.current.clear();
    modPointerMetaRef.current.clear();
  }, []);

  const releaseAllHeldModifiers = useCallback(() => {
    const prev = heldModMaskRef.current;
    if (prev === 0) return;
    heldModMaskRef.current = 0;
    setHeldModMask(0);
    chordConsumedWhileModHeldRef.current = false;
    const holdCb = onHoldHidKeyRef.current;
    if (holdCb) {
      if (prev & MOD_BIT_CTRL) holdCb(0xe0, false, 0);
      if (prev & MOD_BIT_SHIFT) holdCb(0xe1, false, 0);
      if (prev & MOD_BIT_ALT) holdCb(0xe2, false, 0);
      if (prev & MOD_BIT_META) holdCb(0xe3, false, 0);
    }
    if (!comboModeRef.current) {
      onSetModifiersRef.current(0);
    }
  }, []);

  useEffect(() => {
    const handleGlobalInterrupt = () => {
      stopKeyRepeat();
      cancelAllPendingKeyGestures();
      releaseAllHeldModifiers();
    };
    const handleVisibility = () => {
      if (document.visibilityState !== "visible") {
        handleGlobalInterrupt();
      }
    };
    window.addEventListener("blur", handleGlobalInterrupt);
    document.addEventListener("visibilitychange", handleVisibility);
    return () => {
      stopKeyRepeat();
      cancelAllPendingKeyGestures();
      releaseAllHeldModifiers();
      window.removeEventListener("blur", handleGlobalInterrupt);
      document.removeEventListener("visibilitychange", handleVisibility);
    };
  }, [stopKeyRepeat, cancelAllPendingKeyGestures, releaseAllHeldModifiers]);

  const resetImeSentinel = useCallback(() => {
    const el = imeRef.current;
    if (!el) return;
    if (el.value !== IME_SENTINEL) {
      el.value = IME_SENTINEL;
    }
    try {
      el.setSelectionRange(IME_SENTINEL.length, IME_SENTINEL.length);
    } catch {
      // ignore on older WebViews
    }
  }, []);

  const focusHiddenIme = useCallback(() => {
    const el = imeRef.current;
    if (!el) return;
    composingRef.current = false;
    pendingCompositionDataRef.current = "";
    el.value = IME_SENTINEL;
    el.focus({ preventScroll: true });
    try {
      el.setSelectionRange(IME_SENTINEL.length, IME_SENTINEL.length);
    } catch {
      // ignore on older WebViews
    }
  }, []);

  useEffect(() => {
    if (!showInlineImeShortcuts && imeFnExpanded) {
      setImeFnExpanded(false);
    }
  }, [showInlineImeShortcuts, imeFnExpanded]);

  useEffect(() => {
    if (!open) {
      stopKeyRepeat();
      cancelAllPendingKeyGestures();
      releaseAllHeldModifiers();
      setComboMode(false);
      setImeFnExpanded(false);
      setFullPcFnExpanded(false);
      setMeasuredVvInsetPx(0);
      composingRef.current = false;
      pendingCompositionDataRef.current = "";
      if (stickyModifiersRef.current !== 0) {
        onSetModifiersRef.current(0);
      }
      onObstaclePxChange?.(0);
      imeRef.current?.blur();
      return;
    }
    if (tab === "ime") {
      const id = window.setTimeout(focusHiddenIme, 35);
      return () => window.clearTimeout(id);
    }
    imeRef.current?.blur();
    return undefined;
  }, [
    open,
    tab,
    focusHiddenIme,
    onObstaclePxChange,
    releaseAllHeldModifiers,
    stopKeyRepeat,
    cancelAllPendingKeyGestures,
  ]);

  // Real-time `visualViewport` keyboard/QuickType height & iPad wide-layout observer
  useEffect(() => {
    if (!open) return undefined;
    const vv = window.visualViewport;
    let rafId = 0;

    const measureViewportAndDeck = () => {
      rafId = 0;
      const dockEl = dockRootRef.current;
      const parentEl = (dockEl?.offsetParent as HTMLElement | null) ?? document.documentElement;
      const parentRect = parentEl.getBoundingClientRect();
      const availWidth = isCssRotated ? parentRect.height : parentRect.width;
      const availHeight = isCssRotated ? parentRect.width : parentRect.height;
      // Landscape phones (height < 520px) must keep compact mobile keyboard, never tall tablet deck!
      setIsWideTabletDeck(availWidth >= 700 && availHeight >= 520);
      setIsCompactLandscapeDeck(availWidth > availHeight && availHeight > 0 && availHeight < 520);

      // Prevent iOS WKWebView from shifting document scroll when hidden textarea is focused
      if (tab === "ime" && (window.scrollY !== 0 || window.scrollX !== 0)) {
        window.scrollTo(0, 0);
      }

      if (!vv) {
        setMeasuredVvInsetPx(0);
        return;
      }

      const vvBottom = vv.offsetTop + vv.height;
      const rawOverlap = Math.max(0, Math.round(parentRect.bottom - vvBottom));
      const maxSafeInset = Math.max(
        0,
        Math.round((isCssRotated ? parentRect.width : parentRect.height) - 64)
      );
      // Captures both full docked iPhone/iPad keyboards AND iPadOS 44–55px QuickType predictive bars
      const clampedOverlap = rawOverlap > 8 ? Math.min(rawOverlap, maxSafeInset) : 0;
      setMeasuredVvInsetPx((prev) => (prev === clampedOverlap ? prev : clampedOverlap));
    };

    const scheduleMeasure = () => {
      if (rafId !== 0) return;
      rafId = window.requestAnimationFrame(measureViewportAndDeck);
    };

    measureViewportAndDeck();
    vv?.addEventListener("resize", scheduleMeasure);
    vv?.addEventListener("scroll", scheduleMeasure);
    window.addEventListener("resize", scheduleMeasure, { passive: true });
    window.addEventListener("orientationchange", scheduleMeasure);

    return () => {
      if (rafId !== 0) {
        window.cancelAnimationFrame(rafId);
      }
      vv?.removeEventListener("resize", scheduleMeasure);
      vv?.removeEventListener("scroll", scheduleMeasure);
      window.removeEventListener("resize", scheduleMeasure);
      window.removeEventListener("orientationchange", scheduleMeasure);
    };
  }, [open, tab, cssRotated90]);

  const effectiveKeyboardInsetPx =
    tab === "ime" ? Math.max(0, keyboardInsetPx > 0 ? keyboardInsetPx : measuredVvInsetPx) : 0;

  useEffect(() => {
    if (!onObstaclePxChange) return undefined;
    if (!open) {
      onObstaclePxChange(0);
      return undefined;
    }
    const syncObstacle = () => {
      const dockEl = dockRootRef.current;
      const rect = dockEl ? dockEl.getBoundingClientRect() : null;
      const dockH = rect ? Math.round(isCssRotated ? rect.width : rect.height) : 74;
      onObstaclePxChange(effectiveKeyboardInsetPx + dockH);
    };
    syncObstacle();
    let ro: ResizeObserver | null = null;
    let obstacleRaf = 0;
    if (typeof ResizeObserver !== "undefined" && dockRootRef.current) {
      ro = new ResizeObserver(() => {
        if (obstacleRaf) return;
        obstacleRaf = window.requestAnimationFrame(() => {
          obstacleRaf = 0;
          syncObstacle();
        });
      });
      ro.observe(dockRootRef.current);
    }
    return () => {
      if (obstacleRaf) window.cancelAnimationFrame(obstacleRaf);
      ro?.disconnect();
    };
  }, [
    open,
    tab,
    showInlineImeShortcuts,
    imeShortcutBarStyle,
    pcKeyboardLayout,
    effectiveLandscape,
    effectiveKeyboardInsetPx,
    pcPage,
    imeFnExpanded,
    fullPcFnExpanded,
    isWideTabletDeck,
    effectiveCustomRemoteCombos.length,
    cssRotated90,
    onObstaclePxChange,
  ]);

  if (!open) return null;

  const dispatchTextOrModifiedChord = (text: string) => {
    if (!text) return;
    const activeMods = (comboMode ? stickyModifiers : stickyModifiers) | heldModMaskRef.current;
    if (activeMods !== 0 && text.length === 1) {
      const chord = mapAsciiCharToHidChord(text);
      if (chord) {
        chordConsumedWhileModHeldRef.current = true;
        onTapHidKey(chord.usage, activeMods | chord.extraMod);
        if (stickyModifiers !== 0 || comboMode) {
          onSetModifiers(heldModMaskRef.current);
          setComboMode(false);
        }
        return;
      }
    }
    if (text === "\n" || text === "\r\n") {
      onTapHidKey(0x28, activeMods);
      if (stickyModifiers !== 0 || comboMode) {
        onSetModifiers(heldModMaskRef.current);
        setComboMode(false);
      }
      return;
    }
    onDirectText(text);
  };

  /**
   * Single-source-of-truth IME commit drain:
   * On iOS `WKWebView`, `compositionend` fires BEFORE the final `input` (`onChange`) event, whereas
   * on Blink `input` fires before `compositionend`. Draining `el.value` once and resetting to
   * `IME_SENTINEL` ensures whichever callback runs second sees an empty sentinel and never double-sends.
   */
  const drainImeTextareaValue = (fallbackCommitted?: string) => {
    const el = imeRef.current;
    if (!el || composingRef.current) return;

    const raw = el.value;
    if (raw.length < IME_SENTINEL.length && !raw.replace(/\u200B/g, "")) {
      if (performance.now() - lastBackspaceKeyDownAtRef.current > 28) {
        const deletedCount = Math.max(1, IME_SENTINEL.length - raw.length);
        for (let i = 0; i < deletedCount; i++) {
          onTapHidKey(0x2a, heldModMaskRef.current);
        }
      }
      resetImeSentinel();
      pendingCompositionDataRef.current = "";
      return;
    }

    const clean = raw.replace(/\u200B/g, "");
    const payload = clean || fallbackCommitted || "";
    pendingCompositionDataRef.current = "";
    resetImeSentinel();

    if (payload) {
      dispatchTextOrModifiedChord(payload);
    }
  };

  const startAutoRepeat = (usage: number, initialDelayMs = 280) => {
    stopKeyRepeat();
    let repeatCount = 0;
    const scheduleNextTick = () => {
      const intervalMs = repeatCount >= 8 ? 36 : 55;
      repeatTickTimerRef.current = window.setTimeout(() => {
        repeatCount += 1;
        // Preserve physically held modifiers (e.g. Shift+Arrow selection, Ctrl/Opt+Arrow word jump)
        onTapHidKeyRef.current(usage, heldModMaskRef.current);
        scheduleNextTick();
      }, intervalMs);
    };
    repeatDelayTimerRef.current = window.setTimeout(scheduleNextTick, initialDelayMs);
  };

  const triggerKeyPress = (usage: number) => {
    triggerHapticSafe("light");
    const latchedMods = comboMode ? stickyModifiers : stickyModifiers;
    const activeMods = latchedMods | heldModMaskRef.current;
    if (heldModMaskRef.current !== 0) {
      chordConsumedWhileModHeldRef.current = true;
    }
    onTapHidKey(usage, activeMods);
    // Single-use latched modifiers: clear sticky/combo latch right after 1 chord while keeping
    // any physically held multi-touch modifier finger active.
    if (comboMode || stickyModifiers !== heldModMaskRef.current) {
      onSetModifiers(heldModMaskRef.current);
      if (comboMode) {
        setComboMode(false);
      }
    }
  };
  triggerKeyPressRef.current = triggerKeyPress;

  const toggleImeQuickModifier = (bit: number) => {
    triggerHapticSafe("medium");
    const next = stickyModifiers ^ bit;
    onSetModifiers(next);
  };

  const handlePcModifierPointerDown = (
    e: React.PointerEvent<HTMLButtonElement>,
    bit: number,
    standaloneUsage: number
  ) => {
    e.stopPropagation();
    e.preventDefault();
    modPointerMetaRef.current.set(e.pointerId, {
      bit,
      startX: e.clientX,
      startY: e.clientY,
      swiped: false,
    });
    capturePointerSafe(e.currentTarget, e.pointerId);

    if (comboMode) {
      return;
    }

    triggerHapticSafe("medium");
    if ((heldModMaskRef.current & bit) === 0) {
      chordConsumedWhileModHeldRef.current = false;
      const nextHeld = heldModMaskRef.current | bit;
      heldModMaskRef.current = nextHeld;
      setHeldModMask(nextHeld);
      onHoldHidKey?.(standaloneUsage, true, nextHeld);
      onSetModifiers(stickyModifiers | nextHeld);
    }
  };

  const handlePcModifierPointerMove = (e: React.PointerEvent<HTMLButtonElement>) => {
    const meta = modPointerMetaRef.current.get(e.pointerId);
    if (!meta || meta.swiped) return;
    if (Math.abs(e.clientX - meta.startX) >= 10 || Math.abs(e.clientY - meta.startY) >= 10) {
      meta.swiped = true;
    }
  };

  const handlePcModifierPointerUp = (
    e: React.PointerEvent<HTMLButtonElement>,
    bit: number,
    standaloneUsage: number
  ) => {
    e.stopPropagation();
    const meta = modPointerMetaRef.current.get(e.pointerId);
    modPointerMetaRef.current.delete(e.pointerId);
    if (comboMode) {
      if (!meta?.swiped) {
        triggerHapticSafe("medium");
        const next = stickyModifiers ^ bit;
        onSetModifiers(next);
      }
      return;
    }
    if ((heldModMaskRef.current & bit) === 0) return;

    const wasChordUsed = chordConsumedWhileModHeldRef.current;
    const nextHeld = heldModMaskRef.current & ~bit;
    heldModMaskRef.current = nextHeld;
    setHeldModMask(nextHeld);
    if (nextHeld === 0) {
      chordConsumedWhileModHeldRef.current = false;
    }
    onHoldHidKey?.(standaloneUsage, false, nextHeld);
    onSetModifiers(nextHeld);

    // Quick standalone tap without chord or swipe (e.g. Win opens Start Menu, Shift switches remote IME)
    if (!wasChordUsed && !meta?.swiped) {
      onTapHidKey(standaloneUsage, 0);
    }
  };

  const handlePcModifierPointerCancel = (
    bit: number,
    standaloneUsage: number,
    pointerId?: number
  ) => {
    if (pointerId !== undefined) {
      modPointerMetaRef.current.delete(pointerId);
    }
    if ((heldModMaskRef.current & bit) === 0) return;
    const nextHeld = heldModMaskRef.current & ~bit;
    heldModMaskRef.current = nextHeld;
    setHeldModMask(nextHeld);
    if (nextHeld === 0) {
      chordConsumedWhileModHeldRef.current = false;
    }
    onHoldHidKey?.(standaloneUsage, false, nextHeld);
    if (!comboMode) {
      onSetModifiers(nextHeld);
    }
  };

  const bindRepeatablePointerHandlers = (key: PcKeyDef) => ({
    onPointerDown: (e: React.PointerEvent<HTMLButtonElement>) => {
      e.stopPropagation();
      e.preventDefault();
      stopKeyRepeat();
      const existing = pendingKeyGesturesRef.current.get(e.pointerId);
      if (existing?.holdTimerId) {
        window.clearTimeout(existing.holdTimerId);
      }
      const originRect = e.currentTarget.getBoundingClientRect();
      const gesture: PendingKeyGesture = {
        pointerId: e.pointerId,
        usage: key.usage,
        repeatable: Boolean(key.repeatable),
        startX: e.clientX,
        startY: e.clientY,
        originRect,
        cancelled: false,
        repeated: false,
        holdTimerId: 0,
      };
      pendingKeyGesturesRef.current.set(e.pointerId, gesture);
      capturePointerSafe(e.currentTarget, e.pointerId);

      gesture.holdTimerId = window.setTimeout(() => {
        gesture.holdTimerId = 0;
        const current = pendingKeyGesturesRef.current.get(gesture.pointerId);
        if (!current || current !== gesture || current.cancelled) return;
        if (current.repeatable) {
          current.repeated = true;
          activeRepeatPointerIdRef.current = current.pointerId;
          repeatOriginRectRef.current = current.originRect;
          triggerKeyPressRef.current(current.usage);
          startAutoRepeat(current.usage, 60);
        }
      }, 260);
    },
    onPointerMove: (e: React.PointerEvent<HTMLButtonElement>) => {
      const g = pendingKeyGesturesRef.current.get(e.pointerId);
      if (g && !g.cancelled) {
        if (Math.abs(e.clientX - g.startX) >= 10 || Math.abs(e.clientY - g.startY) >= 10) {
          g.cancelled = true;
          if (g.holdTimerId) {
            window.clearTimeout(g.holdTimerId);
            g.holdTimerId = 0;
          }
          if (activeRepeatPointerIdRef.current === e.pointerId) {
            stopKeyRepeat();
          }
          return;
        }
      }
      if (activeRepeatPointerIdRef.current !== e.pointerId) return;
      const rect = repeatOriginRectRef.current;
      if (!rect) return;
      const slop = 24;
      if (
        e.clientX < rect.left - slop ||
        e.clientX > rect.right + slop ||
        e.clientY < rect.top - slop ||
        e.clientY > rect.bottom + slop
      ) {
        stopKeyRepeat();
      }
    },
    onPointerUp: (e: React.PointerEvent<HTMLButtonElement>) => {
      e.stopPropagation();
      const g = pendingKeyGesturesRef.current.get(e.pointerId);
      if (g) {
        pendingKeyGesturesRef.current.delete(e.pointerId);
        if (g.holdTimerId) {
          window.clearTimeout(g.holdTimerId);
          g.holdTimerId = 0;
        }
      }
      if (activeRepeatPointerIdRef.current === e.pointerId) {
        stopKeyRepeat();
      }
      if (g && !g.cancelled && !g.repeated) {
        triggerKeyPress(g.usage);
      }
    },
    onPointerCancel: (e: React.PointerEvent<HTMLButtonElement>) => {
      const g = pendingKeyGesturesRef.current.get(e.pointerId);
      if (g) {
        g.cancelled = true;
        if (g.holdTimerId) {
          window.clearTimeout(g.holdTimerId);
          g.holdTimerId = 0;
        }
        pendingKeyGesturesRef.current.delete(e.pointerId);
      }
      if (activeRepeatPointerIdRef.current === e.pointerId) {
        stopKeyRepeat();
      }
    },
    onLostPointerCapture: (e: React.PointerEvent<HTMLButtonElement>) => {
      const g = pendingKeyGesturesRef.current.get(e.pointerId);
      if (g) {
        g.cancelled = true;
        if (g.holdTimerId) {
          window.clearTimeout(g.holdTimerId);
          g.holdTimerId = 0;
        }
        pendingKeyGesturesRef.current.delete(e.pointerId);
      }
      if (activeRepeatPointerIdRef.current === e.pointerId) {
        stopKeyRepeat();
      }
    },
  });

  const renderPcKey = (key: PcKeyDef, extraStyle?: React.CSSProperties) => (
    <Button
      variant="ghost"
      size="sm"
      key={key.id ?? `${key.main}-${key.usage}`}
      type="button"
      className="kr-kuku-pckey"
      style={extraStyle}
      {...bindRepeatablePointerHandlers(key)}
    >
      {key.top && <span className="kr-kuku-pckey-top">{key.top}</span>}
      <span className="kr-kuku-pckey-main">{key.main}</span>
    </Button>
  );

  const commitImeShortcutBar = (
    nextMode: MobileImeShortcutBarMode,
    nextStyle?: MobileImeShortcutBarStyle
  ) => {
    if (onChangeImeShortcutBar) {
      onChangeImeShortcutBar(nextMode, nextStyle);
    } else {
      saveStageShortcutPreferences({
        mobileImeShortcutBarMode: nextMode,
        ...(nextStyle !== undefined ? { mobileImeShortcutBarStyle: nextStyle } : {}),
      });
    }
  };

  const commitPcKeyboardLayout = (nextLayout: MobilePcKeyboardLayout) => {
    if (onChangePcKeyboardLayout) {
      onChangePcKeyboardLayout(nextLayout);
    } else {
      saveStageShortcutPreferences({ mobilePcKeyboardLayout: nextLayout });
    }
  };

  const handleCycleImeShortcutBar = () => {
    triggerHapticSafe("light");
    if (!showInlineImeShortcuts) {
      commitImeShortcutBar("always", "standard");
    } else if (imeShortcutBarStyle === "standard") {
      commitImeShortcutBar("always", "termux");
    } else {
      commitImeShortcutBar("never");
    }
  };

  const imeQuickCycleLabel = !showInlineImeShortcuts
    ? t("kuku.imeQuickCycleOff")
    : imeShortcutBarStyle === "termux"
    ? t("kuku.imeQuickCycleTermux")
    : t("kuku.imeQuickCycleStandard");

  const imeActive = Boolean(softKeyboardVisible || effectiveKeyboardInsetPx > 0);
  const activeVisualModMask = (comboMode ? stickyModifiers : stickyModifiers) | heldModMask;

  const fullPcRow5: PcKeyDef[] = [
    { id: "lctrl", main: "Ctrl", usage: 0xe0, modBit: MOD_BIT_CTRL, flex: 1.25 },
    { id: "lmeta", main: isMacTarget ? "⌘" : "Win", usage: 0xe3, modBit: MOD_BIT_META, flex: 1.15 },
    { id: "lalt", main: isMacTarget ? "Opt" : "Alt", usage: 0xe2, modBit: MOD_BIT_ALT, flex: 1.15 },
    { id: "space", main: "Space", usage: 0x2c, repeatable: true, flex: 4.75 },
    { id: "ralt", main: isMacTarget ? "Opt" : "Alt", usage: 0xe2, modBit: MOD_BIT_ALT, flex: 1.15 },
    { id: "rfn", main: "Fn", usage: 0, action: "fn", flex: 1.05 },
    { id: "left", main: "◀", usage: 0x50, repeatable: true, flex: 1.03 },
    { id: "down", main: "▼", usage: 0x51, repeatable: true, flex: 1.03 },
    { id: "right", main: "▶", usage: 0x4f, repeatable: true, flex: 1.04 },
  ];

  const renderFullPcKey = (key: PcKeyDef) => {
    const keyStyle: React.CSSProperties = {
      flex: `${key.flex ?? 1} 1 0`,
      minWidth: 0,
    };
    if (key.action === "combo") {
      return (
        <Button
          variant="ghost"
          size="sm"
          key={key.id ?? key.main}
          type="button"
          aria-pressed={comboMode}
          className={`kr-kuku-pckey kr-kuku-fullpc-fn ${comboMode ? "active" : ""}`}
          style={keyStyle}
          onPointerDown={(e) => {
            e.stopPropagation();
            e.preventDefault();
            triggerHapticSafe("light");
            const next = !comboMode;
            setComboMode(next);
            if (!next && stickyModifiers !== heldModMaskRef.current) {
              onSetModifiers(heldModMaskRef.current);
            }
          }}
        >
          <span className="kr-kuku-pckey-main">
            {comboMode ? `✓ ${t("kuku.comboMode")}` : t("kuku.comboMode")}
          </span>
        </Button>
      );
    }
    if (key.action === "fn") {
      return (
        <Button
          variant="ghost"
          size="sm"
          key={key.id ?? key.main}
          type="button"
          aria-expanded={fullPcFnExpanded}
          className={`kr-kuku-pckey kr-kuku-fullpc-fn ${fullPcFnExpanded ? "active" : ""}`}
          style={keyStyle}
          onPointerDown={(e) => {
            e.stopPropagation();
            e.preventDefault();
            triggerHapticSafe("light");
            setFullPcFnExpanded((prev) => !prev);
          }}
        >
          <span className="kr-kuku-pckey-main">{key.main}</span>
        </Button>
      );
    }
    if (key.modBit !== undefined) {
      const modBit = key.modBit;
      const isActive = (activeVisualModMask & modBit) !== 0;
      return (
        <Button
          variant="ghost"
          size="sm"
          key={key.id ?? `${key.main}-${key.usage}`}
          type="button"
          aria-pressed={isActive}
          className={`kr-kuku-pckey kr-kuku-fullpc-mod ${isActive ? "active" : ""}`}
          style={keyStyle}
          onPointerDown={(e) => handlePcModifierPointerDown(e, modBit, key.usage)}
          onPointerMove={handlePcModifierPointerMove}
          onPointerUp={(e) => handlePcModifierPointerUp(e, modBit, key.usage)}
          onPointerCancel={(e) => handlePcModifierPointerCancel(modBit, key.usage, e.pointerId)}
          onLostPointerCapture={(e) => handlePcModifierPointerCancel(modBit, key.usage, e.pointerId)}
        >
          <span className="kr-kuku-pckey-main">{key.main}</span>
        </Button>
      );
    }
    return renderPcKey(key, keyStyle);
  };

  const quickBarBtnBaseStyle: React.CSSProperties = {
    height: 30,
    minWidth: 0,
    padding: "0 2px",
    borderRadius: 7,
    border: "1px solid var(--input)",
    background: "var(--background)",
    color: "var(--foreground)",
    fontSize: 11.5,
    fontWeight: 600,
    lineHeight: 1,
    overflow: "hidden",
    textOverflow: "ellipsis",
    display: "inline-flex",
    alignItems: "center",
    justifyContent: "center",
    cursor: "pointer",
    userSelect: "none",
    WebkitUserSelect: "none",
    touchAction: "manipulation",
    whiteSpace: "nowrap",
  };

  const quickBarModActiveStyle: React.CSSProperties = {
    ...quickBarBtnBaseStyle,
    background: "var(--primary)",
    borderColor: "var(--primary)",
    color: "var(--primary-foreground)",
  };

  return (
    <div
      ref={dockRootRef}
      className="kr-kuku-kbd-dock kr-kuku-floating-ctl"
      style={{
        position: "absolute",
        left:
          tab === "ime" && effectiveKeyboardInsetPx > 0 && cssRotDeg === -90
            ? `${effectiveKeyboardInsetPx}px`
            : 0,
        right:
          tab === "ime" && effectiveKeyboardInsetPx > 0 && cssRotDeg === 90
            ? `${effectiveKeyboardInsetPx}px`
            : 0,
        bottom:
          tab === "ime" && effectiveKeyboardInsetPx > 0 && !isCssRotated
            ? `${effectiveKeyboardInsetPx}px`
            : 0,
        maxHeight: isCompactLandscapeDeck && tab !== "ime" ? "62vh" : undefined,
        overflowY: isCompactLandscapeDeck && tab !== "ime" ? "auto" : undefined,
        zIndex: 32,
        paddingLeft: "max(var(--kr-stage-safe-left, var(--kuku-safe-left, 0px)), env(safe-area-inset-left, 0px))",
        paddingRight: "max(var(--kr-stage-safe-right, var(--kuku-safe-right, 0px)), env(safe-area-inset-right, 0px))",
        paddingBottom:
          tab === "ime" && imeActive
            ? 0
            : "max(var(--kr-stage-safe-bottom, var(--kuku-safe-bottom, 0px)), env(safe-area-inset-bottom, 0px))",
      }}
      onPointerDown={(e) => e.stopPropagation()}
    >
      {/* Hidden Direct-Streaming OS IME Capture Surface (anchored near top so iOS WKWebView never scrolls) */}
      <textarea
        ref={imeRef}
        data-kuku-remote-ime="1"
        rows={1}
        aria-label={t("desk.remoteIme")}
        inputMode="text"
        enterKeyHint="enter"
        autoCapitalize="none"
        autoCorrect="off"
        autoComplete="off"
        spellCheck={false}
        defaultValue={IME_SENTINEL}
        style={{
          position: "fixed",
          left: 16,
          top: 8,
          width: 1,
          height: 1,
          fontSize: 16,
          opacity: 0.01,
          padding: 0,
          border: "none",
          outline: "none",
          background: "transparent",
          color: "transparent",
          caretColor: "transparent",
          resize: "none",
          pointerEvents: "none",
          zIndex: -1,
        }}
        onCompositionStart={() => {
          composingRef.current = true;
          pendingCompositionDataRef.current = "";
        }}
        onCompositionUpdate={(e) => {
          composingRef.current = true;
          if (e.data) {
            pendingCompositionDataRef.current = e.data;
          }
        }}
        onCompositionEnd={(e) => {
          composingRef.current = false;
          justEndedCompositionAtRef.current = performance.now();
          const committedFromEvent = e.data || pendingCompositionDataRef.current;
          pendingCompositionDataRef.current = committedFromEvent;
          if (!compositionDrainQueuedRef.current) {
            compositionDrainQueuedRef.current = true;
            queueMicrotask(() => {
              compositionDrainQueuedRef.current = false;
              drainImeTextareaValue(pendingCompositionDataRef.current);
            });
          }
        }}
        onChange={(e) => {
          const nativeEv = e.nativeEvent as InputEvent | undefined;
          if (composingRef.current || nativeEv?.isComposing) {
            return;
          }
          drainImeTextareaValue();
        }}
        onKeyDown={(e) => {
          if (composingRef.current || e.nativeEvent.isComposing || e.keyCode === 229) {
            return;
          }
          const sinceCompEndMs = performance.now() - justEndedCompositionAtRef.current;

          if (e.key === "Backspace") {
            if (sinceCompEndMs < 36) return;
            const clean = e.currentTarget.value.replace(/\u200B/g, "");
            if (!clean) {
              e.preventDefault();
              lastBackspaceKeyDownAtRef.current = performance.now();
              onTapHidKey(0x2a, stickyModifiers | heldModMaskRef.current);
              if (stickyModifiers !== 0) onSetModifiers(0);
              resetImeSentinel();
            }
            return;
          }

          if (e.key === "Enter") {
            if (sinceCompEndMs < 36) return;
            e.preventDefault();
            const clean = e.currentTarget.value.replace(/\u200B/g, "");
            if (clean) {
              onDirectText(clean);
            }
            const enterMods =
              (e.shiftKey ? MOD_BIT_SHIFT : 0) |
              (e.ctrlKey ? MOD_BIT_CTRL : 0) |
              (e.altKey ? MOD_BIT_ALT : 0) |
              (e.metaKey ? MOD_BIT_META : 0) |
              stickyModifiers |
              heldModMaskRef.current;
            onTapHidKey(0x28, enterMods);
            if (stickyModifiers !== 0) onSetModifiers(0);
            resetImeSentinel();
            return;
          }

          const hwMods =
            (e.ctrlKey ? MOD_BIT_CTRL : 0) |
            (e.shiftKey ? MOD_BIT_SHIFT : 0) |
            (e.altKey ? MOD_BIT_ALT : 0) |
            (e.metaKey ? MOD_BIT_META : 0) |
            stickyModifiers |
            heldModMaskRef.current;

          const specialHid = mapDomSpecialKeyToHid(e.key);
          if (specialHid !== null) {
            e.preventDefault();
            onTapHidKey(specialHid, hwMods);
            if (stickyModifiers !== 0) onSetModifiers(0);
            return;
          }

          if ((e.ctrlKey || e.altKey || e.metaKey) && e.key.length === 1) {
            const chord = mapAsciiCharToHidChord(e.key);
            if (chord) {
              e.preventDefault();
              onTapHidKey(chord.usage, hwMods | chord.extraMod);
              if (stickyModifiers !== 0) onSetModifiers(0);
              resetImeSentinel();
            }
          }
        }}
      />

      {/* Translucent Header Switcher: IME | (Shortcuts) | PC Keyboard | Close */}
      {(() => {
        const isUltraCompactImeHeader =
          effectiveLandscape && tab === "ime" && !showInlineImeShortcuts;
        const compactTabStyle: React.CSSProperties | undefined = isUltraCompactImeHeader
          ? { height: 28, fontSize: 12.5 }
          : undefined;
        return (
          <div
            {...panelNavigation}
            className="kr-kuku-kbd-header"
            style={
              isUltraCompactImeHeader
                ? {
                    height: 28,
                    minHeight: 28,
                    borderBottom: imeActive ? "none" : undefined,
                  }
                : undefined
            }
          >
            <div
              className="kr-kuku-kbd-tabs"
              role="group"
              aria-label={t("stage.mobileKeyboard")}
            >
              <Button
                variant="ghost"
                size="sm"
                type="button"
                aria-pressed={tab === "ime"}
                className={`kr-kuku-kbd-tab ${tab === "ime" ? "active" : ""}`}
                style={compactTabStyle}
                onPointerDown={(e) => {
                  if (tab === "ime") e.preventDefault();
                }}
                onClick={() => {
                  setTab("ime");
                  focusHiddenIme();
                }}
              >
                {t("kuku.imeTab")}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                type="button"
                aria-pressed={tab === "shortcuts"}
                className={`kr-kuku-kbd-tab ${tab === "shortcuts" ? "active" : ""}`}
                style={compactTabStyle}
                onClick={() => {
                  stopKeyRepeat();
                  setTab("shortcuts");
                  imeRef.current?.blur();
                }}
              >
                {t("kuku.shortcutsTab")}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                type="button"
                aria-pressed={tab === "pc"}
                className={`kr-kuku-kbd-tab ${tab === "pc" ? "active" : ""}`}
                style={compactTabStyle}
                onClick={() => {
                  stopKeyRepeat();
                  setTab("pc");
                  imeRef.current?.blur();
                }}
              >
                {t("kuku.pcKbdTab")}
              </Button>
            </div>
            <div className="kr-kuku-kbd-header-actions">
              {tab === "pc" ? (
                <Button
                  variant="ghost"
                  size="sm"
                  type="button"
                  aria-pressed={pcKeyboardLayout === "full_pc"}
                  className={`kr-kuku-kbd-mode-pill ${
                    pcKeyboardLayout === "full_pc" ? "active" : ""
                  }`}
                  style={isUltraCompactImeHeader ? { height: 22, fontSize: 10.5 } : undefined}
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    e.preventDefault();
                  }}
                  onClick={() => {
                    triggerHapticSafe("light");
                    stopKeyRepeat();
                    commitPcKeyboardLayout(
                      pcKeyboardLayout === "full_pc" ? "classic_2page" : "full_pc"
                    );
                  }}
                >
                  <span>⇄</span>
                  <span>
                    {pcKeyboardLayout === "full_pc"
                      ? t("kuku.pcKbdLayoutFull")
                      : t("kuku.pcKbdLayoutClassic")}
                  </span>
                </Button>
              ) : (
                <Button
                  variant="ghost"
                  size="sm"
                  type="button"
                  aria-pressed={showInlineImeShortcuts}
                  className={`kr-kuku-kbd-mode-pill ${
                    showInlineImeShortcuts && imeShortcutBarStyle === "termux" ? "active" : ""
                  }`}
                  style={isUltraCompactImeHeader ? { height: 22, fontSize: 10.5 } : undefined}
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    if (tab === "ime") e.preventDefault();
                  }}
                  onClick={handleCycleImeShortcutBar}
                >
                  <span>{imeQuickCycleLabel}</span>
                </Button>
              )}
              <Button
                variant="ghost"
                size="sm"
                type="button"
                aria-label={t("desk.remoteCloseKeyboard")}
                className="kr-kuku-kbd-close"
                style={isUltraCompactImeHeader ? { width: 22, height: 22, fontSize: 11 } : undefined}
                onClick={() => {
                  stopKeyRepeat();
                  releaseAllHeldModifiers();
                  imeRef.current?.blur();
                  onClose();
                }}
              >
                <X />
              </Button>
            </div>
          </div>
        );
      })()}

      {/* Mode 1: Zero-Overflow Non-Blurring Quick Desktop Rail + Fn Drawer above System Soft Keyboard */}
      {tab === "ime" && (
        <>
          {showInlineImeShortcuts && (
            <>
              {imeFnExpanded && (
                <div
                  role="group"
                  aria-label={t("desk.remoteFnKeys")}
                  style={{
                    display: "grid",
                    gridTemplateColumns:
                      imeShortcutBarStyle === "termux"
                        ? isWideTabletDeck || effectiveLandscape
                          ? "repeat(13, minmax(0, 1fr))"
                          : "repeat(7, minmax(0, 1fr))"
                        : isWideTabletDeck
                        ? "repeat(15, minmax(0, 1fr))"
                        : "repeat(5, minmax(0, 1fr))",
                    gap: 4,
                    padding: "5px 6px 2px",
                  }}
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    e.preventDefault();
                  }}
                >
                  {FUNCTION_KEYS_F1_F12.map((fnKey) => (
                    <Button
                      variant="ghost"
                      size="sm"
                      key={fnKey.usage}
                      type="button"
                      style={quickBarBtnBaseStyle}
                      {...bindRepeatablePointerHandlers(fnKey)}
                    >
                      {fnKey.main}
                    </Button>
                  ))}
                  {imeShortcutBarStyle === "termux" ? (
                    <Button
                      variant="ghost"
                      size="sm"
                      type="button"
                      style={quickBarBtnBaseStyle}
                      {...bindRepeatablePointerHandlers({ main: "Ins", usage: 0x49 })}
                    >
                      Ins
                    </Button>
                  ) : (
                    <>
                      <Button
                        variant="ghost"
                        size="sm"
                        type="button"
                        style={quickBarBtnBaseStyle}
                        {...bindRepeatablePointerHandlers({ main: "Del", usage: 0x4c, repeatable: true })}
                      >
                        Del
                      </Button>
                      <Button
                        variant="ghost"
                        size="sm"
                        type="button"
                        style={quickBarBtnBaseStyle}
                        {...bindRepeatablePointerHandlers({ main: "Home", usage: 0x4a })}
                      >
                        Home
                      </Button>
                      <Button
                        variant="ghost"
                        size="sm"
                        type="button"
                        style={quickBarBtnBaseStyle}
                        {...bindRepeatablePointerHandlers({ main: "End", usage: 0x4d })}
                      >
                        End
                      </Button>
                    </>
                  )}
                </div>
              )}

              {imeShortcutBarStyle === "termux" ? (
                <div
                  role="toolbar"
                  aria-label="Termux Extra Keys"
                  className="kr-kuku-termux-bar"
                  onPointerDown={(e) => {
                    // Keep hidden `<textarea>` focused so tapping extra keys never collapses native IME!
                    e.stopPropagation();
                    e.preventDefault();
                  }}
                >
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "repeat(8, minmax(0, 1fr))",
                      gap: 4,
                    }}
                  >
                    {TERMUX_ROW1_KEYS.map((key) => (
                      <Button
                        variant="ghost"
                        size="sm"
                        key={key.main}
                        type="button"
                        style={quickBarBtnBaseStyle}
                        {...bindRepeatablePointerHandlers(key)}
                      >
                        {key.main}
                      </Button>
                    ))}
                  </div>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "repeat(10, minmax(0, 1fr))",
                      gap: 4,
                    }}
                  >
                    <Button
                      variant="ghost"
                      size="sm"
                      type="button"
                      style={quickBarBtnBaseStyle}
                      {...bindRepeatablePointerHandlers({ main: "Tab", usage: 0x2b, repeatable: true })}
                    >
                      Tab
                    </Button>
                    {[
                      { bit: MOD_BIT_CTRL, label: "Ctrl" },
                      { bit: MOD_BIT_ALT, label: isMacTarget ? "Opt" : "Alt" },
                      { bit: MOD_BIT_META, label: isMacTarget ? "⌘" : "Win" },
                      { bit: MOD_BIT_SHIFT, label: "Shift" },
                    ].map((mod) => {
                      const active = (activeVisualModMask & mod.bit) !== 0;
                      return (
                        <Button
                          variant="ghost"
                          size="sm"
                          key={mod.bit}
                          type="button"
                          aria-pressed={active}
                          style={active ? quickBarModActiveStyle : quickBarBtnBaseStyle}
                          onPointerDown={(e) => {
                            e.stopPropagation();
                            e.preventDefault();
                            toggleImeQuickModifier(mod.bit);
                          }}
                        >
                          {mod.label}
                        </Button>
                      );
                    })}
                    {[
                      ARROW_KEYS_CLUSTER[0],
                      ARROW_KEYS_CLUSTER[1],
                      ARROW_KEYS_CLUSTER[3],
                      { main: "PgDn", usage: 0x4e, repeatable: true },
                    ].map((nav) => (
                      <Button
                        variant="ghost"
                        size="sm"
                        key={nav.usage}
                        type="button"
                        style={quickBarBtnBaseStyle}
                        {...bindRepeatablePointerHandlers(nav)}
                      >
                        {nav.main}
                      </Button>
                    ))}
                    <Button
                      variant="ghost"
                      size="sm"
                      type="button"
                      aria-expanded={imeFnExpanded}
                      style={imeFnExpanded ? quickBarModActiveStyle : quickBarBtnBaseStyle}
                      onPointerDown={(e) => {
                        e.stopPropagation();
                        e.preventDefault();
                        triggerHapticSafe("light");
                        setImeFnExpanded((prev) => !prev);
                      }}
                    >
                      Fn
                    </Button>
                  </div>
                </div>
              ) : (
                <div
                  role="toolbar"
                  aria-label={t("desk.remoteQuickKeys")}
                  style={{
                    display: "grid",
                    gridTemplateColumns: "repeat(11, minmax(0, 1fr))",
                    gap: 4,
                    padding: "5px 6px",
                  }}
                  onPointerDown={(e) => {
                    // Keep hidden `<textarea>` focused so tapping quick keys never collapses iOS soft keyboard!
                    e.stopPropagation();
                  }}
                >
                  <Button
                    variant="ghost"
                    size="sm"
                    type="button"
                    style={quickBarBtnBaseStyle}
                    {...bindRepeatablePointerHandlers({ main: "Esc", usage: 0x29 })}
                  >
                    Esc
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    type="button"
                    style={quickBarBtnBaseStyle}
                    {...bindRepeatablePointerHandlers({ main: "Tab", usage: 0x2b, repeatable: true })}
                  >
                    Tab
                  </Button>

                  {[
                    { bit: MOD_BIT_CTRL, label: "Ctrl" },
                    { bit: MOD_BIT_ALT, label: isMacTarget ? "Opt" : "Alt" },
                    { bit: MOD_BIT_META, label: isMacTarget ? "⌘" : "Win" },
                    { bit: MOD_BIT_SHIFT, label: "Shift" },
                  ].map((mod) => {
                    const active = (activeVisualModMask & mod.bit) !== 0;
                    return (
                      <Button
                        variant="ghost"
                        size="sm"
                        key={mod.bit}
                        type="button"
                        aria-pressed={active}
                        style={active ? quickBarModActiveStyle : quickBarBtnBaseStyle}
                        onPointerDown={(e) => {
                          e.stopPropagation();
                          e.preventDefault();
                          toggleImeQuickModifier(mod.bit);
                        }}
                      >
                        {mod.label}
                      </Button>
                    );
                  })}

                  {ARROW_KEYS_CLUSTER.map((arrow) => (
                    <Button
                      variant="ghost"
                      size="sm"
                      key={arrow.usage}
                      type="button"
                      style={quickBarBtnBaseStyle}
                      {...bindRepeatablePointerHandlers(arrow)}
                    >
                      {arrow.main}
                    </Button>
                  ))}

                  <Button
                    variant="ghost"
                    size="sm"
                    type="button"
                    aria-expanded={imeFnExpanded}
                    style={imeFnExpanded ? quickBarModActiveStyle : quickBarBtnBaseStyle}
                    onPointerDown={(e) => {
                      e.stopPropagation();
                      e.preventDefault();
                      triggerHapticSafe("light");
                      setImeFnExpanded((prev) => !prev);
                    }}
                  >
                    Fn
                  </Button>
                </div>
              )}
            </>
          )}

          {showImeHint && !imeActive && (
            <Button
              variant="ghost"
              size="sm"
              type="button"
              className="kr-kuku-ime-reopen"
              onClick={focusHiddenIme}
            >
              {t("kuku.imeReopenHint")}
            </Button>
          )}
        </>
      )}

      {/* Mode 1B: Dedicated Compact Shortcuts Panel (Always Accessible Across All Orientations) */}
      {tab === "shortcuts" && (() => {
        const primaryModBit = isMacTarget ? MOD_BIT_META : MOD_BIT_CTRL;
        const primaryPrefix = isMacTarget ? "⌘+" : "Ctrl+";
        const scBtnStyle: React.CSSProperties = {
          ...quickBarBtnBaseStyle,
          height: effectiveLandscape ? 28 : 32,
          fontSize: effectiveLandscape ? 11.5 : 11,
        };
        const scModActiveStyle: React.CSSProperties = {
          ...quickBarModActiveStyle,
          height: effectiveLandscape ? 28 : 32,
          fontSize: effectiveLandscape ? 11.5 : 11,
        };
        const commonCombos: Array<{ label: string; usage: number; modBit: number }> = [
          { label: `${primaryPrefix}C`, usage: 0x06, modBit: primaryModBit },
          { label: `${primaryPrefix}V`, usage: 0x19, modBit: primaryModBit },
          { label: `${primaryPrefix}X`, usage: 0x1b, modBit: primaryModBit },
          { label: `${primaryPrefix}Z`, usage: 0x1d, modBit: primaryModBit },
          { label: `${primaryPrefix}A`, usage: 0x04, modBit: primaryModBit },
          { label: `${primaryPrefix}S`, usage: 0x16, modBit: primaryModBit },
          { label: "Alt+Tab", usage: 0x2b, modBit: MOD_BIT_ALT },
        ];
        const navKeys: PcKeyDef[] = [
          { main: "Home", usage: 0x4a },
          { main: "End", usage: 0x4d },
          { main: "PgUp", usage: 0x4b, repeatable: true },
          { main: "PgDn", usage: 0x4e, repeatable: true },
          ...ARROW_KEYS_CLUSTER,
        ];
        return (
          <div
            role="region"
            aria-label={t("kuku.shortcutsTab")}
            style={{
              display: "flex",
              flexDirection: "column",
              gap: effectiveLandscape ? 4 : 6,
              padding: effectiveLandscape ? "5px 8px 6px" : "8px 8px 10px",
            }}
          >
            {/* Row 1: Modifiers (Ctrl, Alt/Opt, Win/Cmd, Shift) + Esc, Tab, Del, Backspace */}
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(8, minmax(0, 1fr))",
                gap: 4,
              }}
            >
              {[
                { bit: MOD_BIT_CTRL, label: "Ctrl" },
                { bit: MOD_BIT_ALT, label: isMacTarget ? "Opt" : "Alt" },
                { bit: MOD_BIT_META, label: isMacTarget ? "⌘" : "Win" },
                { bit: MOD_BIT_SHIFT, label: "Shift" },
              ].map((mod) => {
                const active = (activeVisualModMask & mod.bit) !== 0;
                return (
                  <Button
                    variant="ghost"
                    size="sm"
                    key={mod.bit}
                    type="button"
                    aria-pressed={active}
                    style={active ? scModActiveStyle : scBtnStyle}
                    onPointerDown={(e) => {
                      e.stopPropagation();
                      e.preventDefault();
                      toggleImeQuickModifier(mod.bit);
                    }}
                  >
                    {mod.label}
                  </Button>
                );
              })}
              {[
                { main: "Esc", usage: 0x29 },
                { main: "Tab", usage: 0x2b, repeatable: true },
                { main: "Del", usage: 0x4c, repeatable: true },
                { main: "⌫", usage: 0x2a, repeatable: true },
              ].map((key) => (
                <Button
                  variant="ghost"
                  size="sm"
                  key={key.usage}
                  type="button"
                  style={scBtnStyle}
                  {...bindRepeatablePointerHandlers(key)}
                >
                  {key.main}
                </Button>
              ))}
            </div>

            {/* Row 2: Common One-Tap Chords + Enter */}
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(8, minmax(0, 1fr))",
                gap: 4,
              }}
            >
              {commonCombos.map((combo) => (
                <Button
                  variant="ghost"
                  size="sm"
                  key={combo.label}
                  type="button"
                  style={scBtnStyle}
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    e.preventDefault();
                    stopKeyRepeat();
                    triggerHapticSafe("light");
                    onTapHidKey(combo.usage, combo.modBit);
                  }}
                >
                  {combo.label}
                </Button>
              ))}
              <Button
                variant="ghost"
                size="sm"
                type="button"
                style={scBtnStyle}
                {...bindRepeatablePointerHandlers({ main: "Enter", usage: 0x28 })}
              >
                Enter
              </Button>
            </div>

            {/* Row 3: Navigation Strip (Home, End, PgUp, PgDn, Arrows) */}
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(8, minmax(0, 1fr))",
                gap: 4,
              }}
            >
              {navKeys.map((nav) => (
                <Button
                  variant="ghost"
                  size="sm"
                  key={nav.usage}
                  type="button"
                  style={scBtnStyle}
                  {...bindRepeatablePointerHandlers(nav)}
                >
                  {nav.main}
                </Button>
              ))}
            </div>

            {/* Compact Function Row (F1..F12) */}
            <div
              style={{
                display: "grid",
                gridTemplateColumns:
                  effectiveLandscape || isWideTabletDeck
                    ? "repeat(12, minmax(0, 1fr))"
                    : "repeat(6, minmax(0, 1fr))",
                gap: 4,
              }}
            >
              {FUNCTION_KEYS_F1_F12.map((fnKey) => (
                <Button
                  variant="ghost"
                  size="sm"
                  key={fnKey.usage}
                  type="button"
                  style={{
                    ...scBtnStyle,
                    height: effectiveLandscape ? 26 : 28,
                    fontSize: 11,
                  }}
                  {...bindRepeatablePointerHandlers(fnKey)}
                >
                  {fnKey.main}
                </Button>
              ))}
            </div>

            {(effectiveCustomRemoteCombos.length > 0 || onOpenCustomComboManager) && (
              <div className="kr-crc-dock-row">
                {effectiveCustomRemoteCombos.map((item) => {
                  const chordText = formatRemoteComboForDisplay(item.combo, isMacTarget);
                  const primaryText = item.label || chordText;
                  return (
                    <Button
                      variant="ghost"
                      size="sm"
                      key={item.id}
                      type="button"
                      title={chordText}
                      className="kr-crc-dock-chip"
                      style={{
                        ...scBtnStyle,
                        flexShrink: 0,
                        paddingInline: 8,
                        width: "auto",
                      }}
                      onPointerDown={(e) => {
                        e.stopPropagation();
                        crcTapStartRef.current = {
                          id: e.pointerId,
                          x: e.clientX,
                          y: e.clientY,
                        };
                      }}
                      onPointerCancel={(e) => {
                        if (crcTapStartRef.current?.id === e.pointerId) {
                          crcTapStartRef.current = null;
                        }
                      }}
                      onPointerUp={(e) => {
                        e.stopPropagation();
                        const start = crcTapStartRef.current;
                        crcTapStartRef.current = null;
                        if (!start || start.id !== e.pointerId) return;
                        if (Math.hypot(e.clientX - start.x, e.clientY - start.y) < 8) {
                          stopKeyRepeat();
                          triggerHapticSafe("light");
                          onSendKeyCombo?.(item.combo);
                        }
                      }}
                    >
                      {primaryText}
                    </Button>
                  );
                })}
                {onOpenCustomComboManager && (
                  <Button
                    variant="ghost"
                    size="sm"
                    type="button"
                    className="kr-crc-dock-add-btn"
                    style={{
                      ...scBtnStyle,
                      flexShrink: 0,
                      paddingInline: 8,
                      gap: 3,
                      width: "auto",
                    }}
                    onPointerDown={(e) => e.stopPropagation()}
                    onClick={() => {
                      stopKeyRepeat();
                      triggerHapticSafe("light");
                      onOpenCustomComboManager();
                    }}
                  >
                    <Plus />
                    <span>{t("kuku.crcAddShort")}</span>
                  </Button>
                )}
              </div>
            )}
          </div>
        );
      })()}

      {/* Mode 2: Translucent Desktop PC Keyboard (Full ANSI PC Layout OR Classic 2-Page Swipable) */}
      {tab === "pc" && pcKeyboardLayout === "full_pc" && (
        <div className="kr-kuku-pc-deck kr-kuku-fullpc-deck">
          <div className="kr-kuku-fullpc-scroll">
            <div className="kr-kuku-fullpc-grid">
              <div className="kr-kuku-fullpc-row kr-kuku-fullpc-util-row">
                {FULL_PC_UTILITY_ROW.map((key) => renderFullPcKey(key))}
              </div>
              {fullPcFnExpanded && (
                <div className="kr-kuku-fullpc-row kr-kuku-fullpc-fn-strip">
                  {FUNCTION_KEYS_F1_F12.map((fnKey) =>
                    renderPcKey(fnKey, { flex: "1 1 0", minWidth: 0 })
                  )}
                </div>
              )}
              <div className="kr-kuku-fullpc-row">{FULL_PC_ROW1.map(renderFullPcKey)}</div>
              <div className="kr-kuku-fullpc-row">{FULL_PC_ROW2.map(renderFullPcKey)}</div>
              <div className="kr-kuku-fullpc-row">{FULL_PC_ROW3.map(renderFullPcKey)}</div>
              <div className="kr-kuku-fullpc-row">{FULL_PC_ROW4.map(renderFullPcKey)}</div>
              <div className="kr-kuku-fullpc-row">{fullPcRow5.map(renderFullPcKey)}</div>
            </div>
          </div>
        </div>
      )}

      {tab === "pc" && pcKeyboardLayout !== "full_pc" && (
        <div
          className="kr-kuku-pc-deck"
          onTouchStart={(e) => {
            swipeStartXRef.current = e.touches[0]?.clientX ?? null;
            swipeStartYRef.current = e.touches[0]?.clientY ?? null;
          }}
          onTouchCancel={() => {
            swipeStartXRef.current = null;
            swipeStartYRef.current = null;
          }}
          onTouchEnd={(e) => {
            const sx = swipeStartXRef.current;
            const sy = swipeStartYRef.current;
            swipeStartXRef.current = null;
            swipeStartYRef.current = null;
            if (sx === null || sy === null) return;
            const endX = e.changedTouches[0]?.clientX ?? sx;
            const endY = e.changedTouches[0]?.clientY ?? sy;
            const rawDx = endX - sx;
            const rawDy = endY - sy;
            const dx = cssRotDeg === 90 ? rawDy : cssRotDeg === -90 ? -rawDy : rawDx;
            const dy = cssRotDeg === 90 ? -rawDx : cssRotDeg === -90 ? rawDx : rawDy;
            if (Math.abs(dx) <= Math.abs(dy) * 1.2) return;
            if (dx < -38 && pcPage === 0) {
              stopKeyRepeat();
              cancelAllPendingKeyGestures();
              setPcPage(1);
            } else if (dx > 38 && pcPage === 1) {
              stopKeyRepeat();
              cancelAllPendingKeyGestures();
              setPcPage(0);
            }
          }}
        >
          {/* Top Modifier Bar: Combo Mode + Esc/Tab (on wide) + Control / Shift / Option / Cmd */}
          <div className="kr-kuku-mod-row">
            <Button
              variant="ghost"
              size="sm"
              type="button"
              aria-pressed={comboMode}
              className={`kr-kuku-combo-toggle ${comboMode ? "checked" : ""}`}
              onClick={() => {
                const next = !comboMode;
                setComboMode(next);
                if (!next && stickyModifiers !== heldModMaskRef.current) {
                  onSetModifiers(heldModMaskRef.current);
                }
              }}
            >
              <span className="kr-kuku-checkbox">{comboMode ? "✓" : ""}</span>
              <span>{t("kuku.comboMode")}</span>
            </Button>

            {isWideTabletDeck && (
              <>
                <Button
                  variant="ghost"
                  size="sm"
                  type="button"
                  className="kr-kuku-mod-btn"
                  style={{ flex: "0 0 52px" }}
                  {...bindRepeatablePointerHandlers({ main: "Esc", usage: 0x29 })}
                >
                  Esc
                </Button>
                <Button
                  variant="ghost"
                  size="sm"
                  type="button"
                  className="kr-kuku-mod-btn"
                  style={{ flex: "0 0 52px" }}
                  {...bindRepeatablePointerHandlers({ main: "Tab", usage: 0x2b, repeatable: true })}
                >
                  Tab
                </Button>
              </>
            )}

            {[
              { bit: MOD_BIT_CTRL, usage: 0xe0, label: "Control" },
              { bit: MOD_BIT_SHIFT, usage: 0xe1, label: "Shift" },
              { bit: MOD_BIT_ALT, usage: 0xe2, label: isMacTarget ? "Option" : "Alt" },
              { bit: MOD_BIT_META, usage: 0xe3, label: isMacTarget ? "⌘" : "Win" },
            ].map((mod) => {
              const isActive = (activeVisualModMask & mod.bit) !== 0;
              return (
                <Button
                  variant="ghost"
                  size="sm"
                  key={mod.bit}
                  type="button"
                  aria-pressed={isActive}
                  className={`kr-kuku-mod-btn ${isActive ? "active" : ""}`}
                  onPointerDown={(e) => handlePcModifierPointerDown(e, mod.bit, mod.usage)}
                  onPointerMove={handlePcModifierPointerMove}
                  onPointerUp={(e) => handlePcModifierPointerUp(e, mod.bit, mod.usage)}
                  onPointerCancel={(e) => handlePcModifierPointerCancel(mod.bit, mod.usage, e.pointerId)}
                  onLostPointerCapture={(e) => handlePcModifierPointerCancel(mod.bit, mod.usage, e.pointerId)}
                >
                  {mod.label}
                </Button>
              );
            })}
          </div>

          {/* Wide iPadOS Pro Dedicated Function Row (`F1..F12` + `Del`) */}
          {isWideTabletDeck && pcPage === 0 && (
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(13, minmax(0, 1fr))",
                gap: 4,
              }}
            >
              {FUNCTION_KEYS_F1_F12.map((fnKey) =>
                renderPcKey(fnKey, { height: 32 })
              )}
              {renderPcKey({ main: "Del", usage: 0x4c, repeatable: true }, { height: 32 })}
            </div>
          )}

          {pcPage === 0 ? (
            <div className="kr-kuku-pc-page">
              <div className="kr-kuku-row-10">{PAGE1_ROW1.map((k) => renderPcKey(k))}</div>
              <div className="kr-kuku-row-10">{PAGE1_ROW2.map((k) => renderPcKey(k))}</div>
              <div className="kr-kuku-row-10">{PAGE1_ROW3.map((k) => renderPcKey(k))}</div>
              <div className="kr-kuku-row-10">{PAGE1_ROW4.map((k) => renderPcKey(k))}</div>
              <div className="kr-kuku-row-bottom">
                {PAGE1_ROW5.map((k) =>
                  renderPcKey(
                    k,
                    k.span ? { flex: `${k.span * 0.78} 1 0` } : { flex: "1 1 0" }
                  )
                )}
                {isWideTabletDeck &&
                  ARROW_KEYS_CLUSTER.map((arrow) =>
                    renderPcKey(arrow, { flex: "0.85 1 0" })
                  )}
              </div>
            </div>
          ) : (
            <div className="kr-kuku-pc-page">
              {PAGE2_ROWS.map((row, rIdx) => (
                <div key={rIdx} className="kr-kuku-row-6">
                  {row.map((cell, cIdx) =>
                    cell ? (
                      renderPcKey(cell)
                    ) : (
                      <div key={`empty-${rIdx}-${cIdx}`} style={{ visibility: "hidden" }} />
                    )
                  )}
                </div>
              ))}
            </div>
          )}

          {/* Name each page so function keys are discoverable without swiping. */}
          <div {...panelNavigation} className="kr-kuku-page-dots">
            <Button
              variant="ghost"
              size="sm"
              type="button"
              aria-label={t("desk.remoteLetterKeys")}
              aria-pressed={pcPage === 0}
              className={`kr-kuku-page-dot kr-kuku-page-tab ${pcPage === 0 ? "active" : ""}`}
              onClick={() => {
                stopKeyRepeat();
                cancelAllPendingKeyGestures();
                setPcPage(0);
              }}
            >
              ABC
            </Button>
            <Button
              variant="ghost"
              size="sm"
              type="button"
              aria-label={t("desk.remoteNavigationKeys")}
              aria-pressed={pcPage === 1}
              className={`kr-kuku-page-dot kr-kuku-page-tab ${pcPage === 1 ? "active" : ""}`}
              onClick={() => {
                stopKeyRepeat();
                cancelAllPendingKeyGestures();
                setPcPage(1);
              }}
            >
              F1–F12 · ↑↓
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}
