/**
 * Cross-platform physical gamepad normalization & host-capability helper (`docs/31`).
 *
 * Unifies:
 * - Android native `KukuHardwareInputBridge` (`window.__kukuOnNativeGamepadState`)
 * - macOS native `IOHIDManager` (`poll_local_native_gamepad`)
 * - W3C HTML5 `navigator.getGamepads()` (Windows / Linux / Web browsers)
 * into a single canonical KRP `OP_INPUT_GAMEPAD` (`0x05`) wire payload.
 */

export const GAMEPAD_BUTTON_LABELS: readonly [number, string][] = [
  [1 << 0, "A"],
  [1 << 1, "B"],
  [1 << 2, "X"],
  [1 << 3, "Y"],
  [1 << 4, "LB"],
  [1 << 5, "RB"],
  [1 << 6, "LT"],
  [1 << 7, "RT"],
  [1 << 8, "View"],
  [1 << 9, "Menu"],
  [1 << 10, "L3"],
  [1 << 11, "R3"],
  [1 << 12, "D↑"],
  [1 << 13, "D↓"],
  [1 << 14, "D←"],
  [1 << 15, "D→"],
  [1 << 16, "Guide"],
];

export const VIGEMBUS_DOWNLOAD_URL = "https://github.com/nefarius/ViGEmBus/releases/latest";

export interface GamepadWireSnapshot {
  connected: boolean;
  name: string;
  source: "android-native" | "macos-native" | "html5";
  vendorId?: number;
  productId?: number;
  buttons: number;
  lx: number;
  ly: number;
  rx: number;
  ry: number;
  lt: number;
  rt: number;
}

export interface RemoteGamepadBackendStatus {
  kind: "virtual_ready" | "desktop_fallback" | "driver_missing" | "mobile_touch" | "unknown";
  backend: string;
  slots: number;
  downloadUrl?: string;
}

export function quantizeGamepadAxis(raw: number, deadzone = 0.08): number {
  if (!Number.isFinite(raw)) return 0;
  if (Math.abs(raw) < deadzone) return 0;
  const clamped = Math.max(-1, Math.min(1, raw));
  return Math.max(-32767, Math.min(32767, Math.round(clamped * 32767)));
}

export function quantizeGamepadTrigger(raw: number): number {
  if (!Number.isFinite(raw) || raw < 0.03) return 0;
  const clamped = Math.max(0, Math.min(1, raw));
  return Math.max(0, Math.min(65535, Math.round(clamped * 65535)));
}

export function gamepadSignature(s: Pick<GamepadWireSnapshot, "buttons" | "lx" | "ly" | "rx" | "ry" | "lt" | "rt">): string {
  return `${s.buttons >>> 0}:${s.lx | 0}:${s.ly | 0}:${s.rx | 0}:${s.ry | 0}:${s.lt & 0xffff}:${s.rt & 0xffff}`;
}

export function isGamepadSnapshotActive(
  s: Pick<GamepadWireSnapshot, "buttons" | "lx" | "ly" | "rx" | "ry" | "lt" | "rt">
): boolean {
  return (
    (s.buttons >>> 0) !== 0 ||
    s.lt > 2048 ||
    s.rt > 2048 ||
    Math.abs(s.lx) > 2600 ||
    Math.abs(s.ly) > 2600 ||
    Math.abs(s.rx) > 2600 ||
    Math.abs(s.ry) > 2600
  );
}

export function formatGamepadButtons(buttonsMask: number): string[] {
  const mask = buttonsMask >>> 0;
  const out: string[] = [];
  for (let i = 0; i < GAMEPAD_BUTTON_LABELS.length; i += 1) {
    const [bit, label] = GAMEPAD_BUTTON_LABELS[i];
    if ((mask & bit) !== 0) out.push(label);
  }
  return out;
}

export function readHtml5GamepadSnapshot(): GamepadWireSnapshot | null {
  if (typeof navigator === "undefined" || typeof navigator.getGamepads !== "function") {
    return null;
  }
  const pads = navigator.getGamepads();
  if (!pads) return null;
  let pad: Gamepad | null = null;
  for (let i = 0; i < pads.length; i += 1) {
    const candidate = pads[i];
    if (candidate && candidate.connected) {
      pad = candidate;
      break;
    }
  }
  if (!pad) return null;

  let btns = 0;
  const limit = Math.min(pad.buttons.length, 32);
  for (let i = 0; i < limit; i += 1) {
    const b = pad.buttons[i];
    if (b && (b.pressed || b.value > 0.5)) {
      btns |= 1 << i;
    }
  }
  const lx = quantizeGamepadAxis(pad.axes[0] ?? 0);
  const ly = quantizeGamepadAxis(pad.axes[1] ?? 0);
  const rx = quantizeGamepadAxis(pad.axes[2] ?? 0);
  const ry = quantizeGamepadAxis(pad.axes[3] ?? 0);
  const lt = quantizeGamepadTrigger(pad.buttons[6]?.value ?? 0);
  const rt = quantizeGamepadTrigger(pad.buttons[7]?.value ?? 0);
  if (lt >= 10000) btns |= 1 << 6;
  if (rt >= 10000) btns |= 1 << 7;

  return {
    connected: true,
    name: pad.id || "Gamepad",
    source: "html5",
    buttons: btns >>> 0,
    lx,
    ly,
    rx,
    ry,
    lt,
    rt,
  };
}

export function describeRemoteGamepadBackend(
  inputCaps:
    | {
        gamepad?: boolean;
        virtual_gamepad_slots?: number;
        gamepad_backend?: string | null;
      }
    | null
    | undefined,
  nodeKind?: string | null
): RemoteGamepadBackendStatus {
  const backend = (inputCaps?.gamepad_backend ?? "").trim();
  const slots = Number(inputCaps?.virtual_gamepad_slots ?? 0) || 0;
  if (backend === "vigem_x360" || backend === "uinput_x360" || slots > 0) {
    return { kind: "virtual_ready", backend: backend || "vigem_x360", slots: Math.max(1, slots) };
  }
  if (backend === "vigem_missing") {
    return {
      kind: "driver_missing",
      backend,
      slots: 0,
      downloadUrl: VIGEMBUS_DOWNLOAD_URL,
    };
  }
  if (backend === "uinput_unavailable") {
    return { kind: "driver_missing", backend, slots: 0 };
  }
  if (backend === "macos_desktop_fallback") {
    return { kind: "desktop_fallback", backend, slots: 0 };
  }
  if (nodeKind === "android_agent" || nodeKind === "kuku_vm_instance") {
    return { kind: "mobile_touch", backend: "android_touch", slots: 0 };
  }
  return { kind: "unknown", backend, slots: 0 };
}
