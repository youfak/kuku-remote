/**
 * Platform-agnostic semantic key catalog for KuKu Remote Touch Virtual Key Mapping.
 *
 * All virtual controls store semantic labels (e.g. `"W"`, `"CTRL_LEFT+C"`, `"MOUSE_LEFT"`,
 * `"GAMEPAD_A"`) rather than OS-specific virtual key codes or scancodes. At runtime each label
 * resolves onto KuKu Remote's KRP v1 binary input frames (`0x02` USB HID Page 0x07,
 * `0x06` 5-button mouse mask, `0x05` standard XInput/W3C gamepad bitmask).
 */

export type TouchKeyDevice = "keyboard" | "mouse" | "gamepad";

export type TouchKeyCategory =
  | "common"
  | "letters"
  | "digits"
  | "fn"
  | "modifiers"
  | "navigation"
  | "symbols"
  | "mouse"
  | "gamepad";

export interface TouchKeySpec {
  readonly label: string;
  readonly category: TouchKeyCategory;
  readonly shortLabel: string;
  readonly macShortLabel?: string;
  readonly device: TouchKeyDevice;
  /** USB HID Usage Page 0x07 code for keyboard keys. */
  readonly hidUsage?: number;
  /** KRP `OP_INPUT_HID_KEY` modifier bitmask for modifier keys. */
  readonly modifierBit?: number;
  /** KRP `OP_INPUT_POINTER_MOUSE` button bitmask (`0x01..0x10`). */
  readonly mouseButtonMask?: number;
  /** KRP `OP_INPUT_GAMEPAD` 32-bit standard button bitmask. */
  readonly gamepadBit?: number;
  /** Analog trigger channel to assert (`0..65535`) when held. */
  readonly gamepadTrigger?: "lt" | "rt";
}

function kb(
  label: string,
  category: TouchKeyCategory,
  shortLabel: string,
  hidUsage: number,
  extra?: { modifierBit?: number; macShortLabel?: string }
): TouchKeySpec {
  return {
    label,
    category,
    shortLabel,
    ...(extra?.macShortLabel ? { macShortLabel: extra.macShortLabel } : {}),
    device: "keyboard",
    hidUsage,
    ...(extra?.modifierBit ? { modifierBit: extra.modifierBit } : {}),
  };
}

function mouse(label: string, shortLabel: string, mouseButtonMask: number): TouchKeySpec {
  return {
    label,
    category: "mouse",
    shortLabel,
    device: "mouse",
    mouseButtonMask,
  };
}

function pad(
  label: string,
  shortLabel: string,
  gamepadBit: number,
  gamepadTrigger?: "lt" | "rt"
): TouchKeySpec {
  return {
    label,
    category: "gamepad",
    shortLabel,
    device: "gamepad",
    gamepadBit,
    ...(gamepadTrigger ? { gamepadTrigger } : {}),
  };
}

const LETTER_SPECS: readonly TouchKeySpec[] = Array.from({ length: 26 }, (_, i) => {
  const ch = String.fromCharCode(65 + i);
  return kb(ch, "letters", ch, 0x04 + i);
});

const DIGIT_SPECS: readonly TouchKeySpec[] = [
  kb("1", "digits", "1", 0x1e),
  kb("2", "digits", "2", 0x1f),
  kb("3", "digits", "3", 0x20),
  kb("4", "digits", "4", 0x21),
  kb("5", "digits", "5", 0x22),
  kb("6", "digits", "6", 0x23),
  kb("7", "digits", "7", 0x24),
  kb("8", "digits", "8", 0x25),
  kb("9", "digits", "9", 0x26),
  kb("0", "digits", "0", 0x27),
];

const FN_SPECS: readonly TouchKeySpec[] = Array.from({ length: 12 }, (_, i) => {
  const name = `F${i + 1}`;
  return kb(name, "fn", name, 0x3a + i);
});

const MODIFIER_SPECS: readonly TouchKeySpec[] = [
  kb("CTRL_LEFT", "modifiers", "Ctrl", 0xe0, { modifierBit: 0x01, macShortLabel: "Ctrl" }),
  kb("SHIFT_LEFT", "modifiers", "Shift", 0xe1, { modifierBit: 0x02, macShortLabel: "Shift" }),
  kb("ALT_LEFT", "modifiers", "Alt", 0xe2, { modifierBit: 0x04, macShortLabel: "Opt" }),
  kb("META_LEFT", "modifiers", "Win", 0xe3, { modifierBit: 0x08, macShortLabel: "\u2318" }),
  kb("CTRL_RIGHT", "modifiers", "RCtrl", 0xe4, { modifierBit: 0x10, macShortLabel: "RCtrl" }),
  kb("SHIFT_RIGHT", "modifiers", "RShift", 0xe5, { modifierBit: 0x20, macShortLabel: "RShift" }),
  kb("ALT_RIGHT", "modifiers", "RAlt", 0xe6, { modifierBit: 0x40, macShortLabel: "ROpt" }),
  kb("META_RIGHT", "modifiers", "RWin", 0xe7, { modifierBit: 0x80, macShortLabel: "R\u2318" }),
];

const NAVIGATION_SPECS: readonly TouchKeySpec[] = [
  kb("ESCAPE", "navigation", "Esc", 0x29),
  kb("TAB", "navigation", "Tab", 0x2b),
  kb("CAPS_LOCK", "navigation", "Caps", 0x39),
  kb("SPACE", "navigation", "Space", 0x2c),
  kb("ENTER", "navigation", "Enter", 0x28),
  kb("BACKSPACE", "navigation", "Bksp", 0x2a),
  kb("DELETE", "navigation", "Del", 0x4c),
  kb("INSERT", "navigation", "Ins", 0x49),
  kb("HOME", "navigation", "Home", 0x4a),
  kb("END", "navigation", "End", 0x4d),
  kb("PAGE_UP", "navigation", "PgUp", 0x4b),
  kb("PAGE_DOWN", "navigation", "PgDn", 0x4e),
  kb("ARROW_UP", "navigation", "\u2191", 0x52),
  kb("ARROW_DOWN", "navigation", "\u2193", 0x51),
  kb("ARROW_LEFT", "navigation", "\u2190", 0x50),
  kb("ARROW_RIGHT", "navigation", "\u2192", 0x4f),
  kb("PRINT_SCREEN", "navigation", "PrtSc", 0x46),
  kb("PAUSE", "navigation", "Pause", 0x48),
];

const SYMBOL_SPECS: readonly TouchKeySpec[] = [
  kb("BACKQUOTE", "symbols", "`", 0x35),
  kb("MINUS", "symbols", "-", 0x2d),
  kb("EQUAL", "symbols", "=", 0x2e),
  kb("BRACKET_LEFT", "symbols", "[", 0x2f),
  kb("BRACKET_RIGHT", "symbols", "]", 0x30),
  kb("BACKSLASH", "symbols", "\\", 0x31),
  kb("SEMICOLON", "symbols", ";", 0x33),
  kb("QUOTE", "symbols", "'", 0x34),
  kb("COMMA", "symbols", ",", 0x36),
  kb("PERIOD", "symbols", ".", 0x37),
  kb("SLASH", "symbols", "/", 0x38),
  kb("NUMPAD_1", "symbols", "N1", 0x59),
  kb("NUMPAD_2", "symbols", "N2", 0x5a),
  kb("NUMPAD_3", "symbols", "N3", 0x5b),
  kb("NUMPAD_4", "symbols", "N4", 0x5c),
  kb("NUMPAD_5", "symbols", "N5", 0x5d),
  kb("NUMPAD_6", "symbols", "N6", 0x5e),
  kb("NUMPAD_7", "symbols", "N7", 0x5f),
  kb("NUMPAD_8", "symbols", "N8", 0x60),
  kb("NUMPAD_9", "symbols", "N9", 0x61),
  kb("NUMPAD_0", "symbols", "N0", 0x62),
  kb("NUMPAD_ENTER", "symbols", "NEnt", 0x58),
  kb("NUMPAD_PLUS", "symbols", "N+", 0x57),
  kb("NUMPAD_MINUS", "symbols", "N-", 0x56),
];

const MOUSE_SPECS: readonly TouchKeySpec[] = [
  mouse("MOUSE_LEFT", "LMB", 0x01),
  mouse("MOUSE_RIGHT", "RMB", 0x02),
  mouse("MOUSE_MIDDLE", "MMB", 0x04),
  mouse("MOUSE_BACK", "M4", 0x08),
  mouse("MOUSE_FORWARD", "M5", 0x10),
];

const GAMEPAD_SPECS: readonly TouchKeySpec[] = [
  pad("GAMEPAD_A", "A", 1 << 0),
  pad("GAMEPAD_B", "B", 1 << 1),
  pad("GAMEPAD_X", "X", 1 << 2),
  pad("GAMEPAD_Y", "Y", 1 << 3),
  pad("GAMEPAD_LB", "LB", 1 << 4),
  pad("GAMEPAD_RB", "RB", 1 << 5),
  pad("GAMEPAD_LT", "LT", 1 << 6, "lt"),
  pad("GAMEPAD_RT", "RT", 1 << 7, "rt"),
  pad("GAMEPAD_SELECT", "View", 1 << 8),
  pad("GAMEPAD_START", "Menu", 1 << 9),
  pad("GAMEPAD_L3", "L3", 1 << 10),
  pad("GAMEPAD_R3", "R3", 1 << 11),
  pad("GAMEPAD_DPAD_UP", "D\u2191", 1 << 12),
  pad("GAMEPAD_DPAD_DOWN", "D\u2193", 1 << 13),
  pad("GAMEPAD_DPAD_LEFT", "D\u2190", 1 << 14),
  pad("GAMEPAD_DPAD_RIGHT", "D\u2192", 1 << 15),
];

export const TOUCH_KEY_CATALOG: readonly TouchKeySpec[] = [
  ...LETTER_SPECS,
  ...DIGIT_SPECS,
  ...FN_SPECS,
  ...MODIFIER_SPECS,
  ...NAVIGATION_SPECS,
  ...SYMBOL_SPECS,
  ...MOUSE_SPECS,
  ...GAMEPAD_SPECS,
];

const SPEC_BY_LABEL = new Map<string, TouchKeySpec>();
for (let i = 0; i < TOUCH_KEY_CATALOG.length; i += 1) {
  SPEC_BY_LABEL.set(TOUCH_KEY_CATALOG[i].label, TOUCH_KEY_CATALOG[i]);
}

const KEY_LABEL_ALIASES: Record<string, string> = {
  ESC: "ESCAPE",
  RETURN: "ENTER",
  RET: "ENTER",
  SPC: "SPACE",
  SPACEBAR: "SPACE",
  BKSP: "BACKSPACE",
  BS: "BACKSPACE",
  DEL: "DELETE",
  INS: "INSERT",
  PGUP: "PAGE_UP",
  PGDN: "PAGE_DOWN",
  CAPS: "CAPS_LOCK",
  PRTSC: "PRINT_SCREEN",
  PRTSCR: "PRINT_SCREEN",
  UP: "ARROW_UP",
  DOWN: "ARROW_DOWN",
  LEFT: "ARROW_LEFT",
  RIGHT: "ARROW_RIGHT",
  CTRL: "CTRL_LEFT",
  LCTRL: "CTRL_LEFT",
  CONTROL: "CTRL_LEFT",
  CONTROL_LEFT: "CTRL_LEFT",
  RCTRL: "CTRL_RIGHT",
  CONTROL_RIGHT: "CTRL_RIGHT",
  SHIFT: "SHIFT_LEFT",
  LSHIFT: "SHIFT_LEFT",
  RSHIFT: "SHIFT_RIGHT",
  ALT: "ALT_LEFT",
  LALT: "ALT_LEFT",
  OPT: "ALT_LEFT",
  OPTION: "ALT_LEFT",
  RALT: "ALT_RIGHT",
  ROPT: "ALT_RIGHT",
  META: "META_LEFT",
  WIN: "META_LEFT",
  CMD: "META_LEFT",
  COMMAND: "META_LEFT",
  SUPER: "META_LEFT",
  LWIN: "META_LEFT",
  LCMD: "META_LEFT",
  RWIN: "META_RIGHT",
  RCMD: "META_RIGHT",
  LMB: "MOUSE_LEFT",
  MOUSE_PRIMARY: "MOUSE_LEFT",
  LEFT_MOUSE: "MOUSE_LEFT",
  RMB: "MOUSE_RIGHT",
  MOUSE_SECONDARY: "MOUSE_RIGHT",
  RIGHT_MOUSE: "MOUSE_RIGHT",
  MMB: "MOUSE_MIDDLE",
  MOUSE_TERTIARY: "MOUSE_MIDDLE",
  MIDDLE_MOUSE: "MOUSE_MIDDLE",
  MB4: "MOUSE_BACK",
  X1: "MOUSE_BACK",
  MB5: "MOUSE_FORWARD",
  X2: "MOUSE_FORWARD",
  "`": "BACKQUOTE",
  "-": "MINUS",
  "=": "EQUAL",
  "[": "BRACKET_LEFT",
  "]": "BRACKET_RIGHT",
  "\\": "BACKSLASH",
  ";": "SEMICOLON",
  "'": "QUOTE",
  ",": "COMMA",
  ".": "PERIOD",
  "/": "SLASH",
  BUTTON_A: "GAMEPAD_A",
  BUTTON_B: "GAMEPAD_B",
  BUTTON_X: "GAMEPAD_X",
  BUTTON_Y: "GAMEPAD_Y",
  BUTTON_L1: "GAMEPAD_LB",
  BUTTON_R1: "GAMEPAD_RB",
  BUTTON_L2: "GAMEPAD_LT",
  BUTTON_R2: "GAMEPAD_RT",
  BUTTON_THUMBL: "GAMEPAD_L3",
  BUTTON_THUMBR: "GAMEPAD_R3",
  BUTTON_START: "GAMEPAD_START",
  BUTTON_SELECT: "GAMEPAD_SELECT",
  DPAD_UP: "GAMEPAD_DPAD_UP",
  DPAD_DOWN: "GAMEPAD_DPAD_DOWN",
  DPAD_LEFT: "GAMEPAD_DPAD_LEFT",
  DPAD_RIGHT: "GAMEPAD_DPAD_RIGHT",
};

const COMMON_LABEL_ORDER: readonly string[] = [
  "MOUSE_LEFT",
  "MOUSE_RIGHT",
  "MOUSE_MIDDLE",
  "W",
  "A",
  "S",
  "D",
  "SPACE",
  "SHIFT_LEFT",
  "CTRL_LEFT",
  "ALT_LEFT",
  "R",
  "E",
  "Q",
  "F",
  "C",
  "TAB",
  "ESCAPE",
  "ENTER",
  "BACKSPACE",
  "1",
  "2",
  "3",
  "4",
];

/**
 * Resolves a semantic key label (case-insensitive, alias-tolerant) to its [`TouchKeySpec`].
 */
export function resolveTouchKeySpec(rawLabel: string): TouchKeySpec | null {
  if (typeof rawLabel !== "string") return null;
  const trimmed = rawLabel.trim();
  if (!trimmed) return null;
  const upper = trimmed.toUpperCase().replace(/-/g, "_");
  const direct = SPEC_BY_LABEL.get(upper);
  if (direct) return direct;
  const aliasTarget = KEY_LABEL_ALIASES[upper] ?? KEY_LABEL_ALIASES[trimmed];
  if (aliasTarget) {
    return SPEC_BY_LABEL.get(aliasTarget) ?? null;
  }
  return null;
}

/**
 * Parses a `+`-joined combo binding (e.g. `"CTRL_LEFT+SHIFT_LEFT+A"`) into deduplicated key specs.
 */
export function parseComboLabels(binding: string, maxKeys = 4): TouchKeySpec[] {
  if (typeof binding !== "string") return [];
  const cap = Math.max(1, Math.min(8, Math.floor(maxKeys)));
  const parts = binding.split("+");
  const out: TouchKeySpec[] = [];
  const seen = new Set<string>();
  for (let i = 0; i < parts.length && out.length < cap; i += 1) {
    const spec = resolveTouchKeySpec(parts[i]);
    if (!spec || seen.has(spec.label)) continue;
    seen.add(spec.label);
    out.push(spec);
  }
  return out;
}

/**
 * Parses a 4-direction joystick binding (order: `[up, left, down, right]`).
 * Falls back to `W+A+S+D` when fewer than 4 valid labels are present.
 */
export function parseStickFourKeys(
  binding: string
): [TouchKeySpec, TouchKeySpec, TouchKeySpec, TouchKeySpec] {
  const fallback: [TouchKeySpec, TouchKeySpec, TouchKeySpec, TouchKeySpec] = [
    SPEC_BY_LABEL.get("W") as TouchKeySpec,
    SPEC_BY_LABEL.get("A") as TouchKeySpec,
    SPEC_BY_LABEL.get("S") as TouchKeySpec,
    SPEC_BY_LABEL.get("D") as TouchKeySpec,
  ];
  const parsed = parseComboLabels(binding, 4);
  if (parsed.length !== 4) {
    return fallback;
  }
  return [parsed[0], parsed[1], parsed[2], parsed[3]];
}

/**
 * Formats a single label, combo, or 4-way stick binding into a concise button cap display string.
 */
export function formatKeyBindingDisplay(binding: string, isMacTarget = false): string {
  if (typeof binding !== "string") return "";
  const trimmed = binding.trim();
  if (!trimmed) return "";

  const specs = parseComboLabels(trimmed, 4);
  if (specs.length === 0) return trimmed;

  // Common 4-way stick shorthand
  const joinedLabels = specs.map((s) => s.label).join("+");
  if (joinedLabels === "W+A+S+D") return "WASD";
  if (joinedLabels === "ARROW_UP+ARROW_LEFT+ARROW_DOWN+ARROW_RIGHT") return "\u2191\u2190\u2193\u2192";
  if (
    joinedLabels ===
    "GAMEPAD_DPAD_UP+GAMEPAD_DPAD_LEFT+GAMEPAD_DPAD_DOWN+GAMEPAD_DPAD_RIGHT"
  ) {
    return "D-Pad";
  }

  return specs
    .map((spec) => (isMacTarget && spec.macShortLabel ? spec.macShortLabel : spec.shortLabel))
    .join("+");
}

export interface TouchKeyCatalogGroup {
  readonly category: TouchKeyCategory;
  readonly items: readonly TouchKeySpec[];
}

/**
 * Returns categorized key groups ordered for the visual key picker dialog.
 */
export function listTouchKeyCatalogByCategory(): TouchKeyCatalogGroup[] {
  const commonItems: TouchKeySpec[] = [];
  for (let i = 0; i < COMMON_LABEL_ORDER.length; i += 1) {
    const spec = SPEC_BY_LABEL.get(COMMON_LABEL_ORDER[i]);
    if (spec) commonItems.push(spec);
  }
  return [
    { category: "common", items: commonItems },
    { category: "letters", items: LETTER_SPECS },
    { category: "digits", items: DIGIT_SPECS },
    { category: "fn", items: FN_SPECS },
    { category: "modifiers", items: MODIFIER_SPECS },
    { category: "navigation", items: NAVIGATION_SPECS },
    { category: "symbols", items: SYMBOL_SPECS },
    { category: "mouse", items: MOUSE_SPECS },
    { category: "gamepad", items: GAMEPAD_SPECS },
  ];
}
