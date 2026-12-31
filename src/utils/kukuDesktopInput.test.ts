import {
  DESKTOP_TOUCH_MODE_KEY,
  dispatchAndroidMouseWheel,
  loadDesktopTouchMode,
  normalizeDesktopWheel,
  normalizeDesktopMouseButtons,
  resolveDesktopMouseButtonMask,
  saveDesktopTouchMode,
  type DesktopTouchMode,
} from "./kukuDesktopInput.ts";

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it, beforeEach, afterEach } = (await import(NODE_TEST_SPEC)) as {
  describe: (name: string, fn: () => void | Promise<void>) => void;
  it: (name: string, fn: () => void | Promise<void>) => void;
  beforeEach: (fn: () => void) => void;
  afterEach: (fn: () => void) => void;
};
const assert = ((await import(NODE_ASSERT_SPEC)) as {
  default: {
    equal: (actual: unknown, expected: unknown, message?: string) => void;
  };
}).default;

function createMemoryStorage(): Storage {
  const data = new Map<string, string>();
  return {
    get length() {
      return data.size;
    },
    clear() {
      data.clear();
    },
    getItem(key: string) {
      return data.has(key) ? data.get(key)! : null;
    },
    key(index: number) {
      return Array.from(data.keys())[index] ?? null;
    },
    removeItem(key: string) {
      data.delete(key);
    },
    setItem(key: string, value: string) {
      data.set(key, value);
    },
  };
}

describe("kukuDesktopInput desktop touch mode persistence", () => {
  let prevDescriptor: PropertyDescriptor | undefined;
  let storage: Storage;

  beforeEach(() => {
    prevDescriptor = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    storage = createMemoryStorage();
    Object.defineProperty(globalThis, "localStorage", {
      value: storage,
      configurable: true,
      writable: true,
    });
  });

  afterEach(() => {
    if (prevDescriptor) {
      Object.defineProperty(globalThis, "localStorage", prevDescriptor);
    } else {
      delete (globalThis as { localStorage?: Storage }).localStorage;
    }
  });

  it("round-trips trackpad, touch, and multitouch modes", () => {
    const modes: DesktopTouchMode[] = ["trackpad", "touch", "multitouch"];
    for (const mode of modes) {
      saveDesktopTouchMode(mode);
      assert.equal(storage.getItem(DESKTOP_TOUCH_MODE_KEY), mode);
      assert.equal(loadDesktopTouchMode("touch"), mode);
    }
  });

  it("trims whitespace and falls back on unknown values", () => {
    storage.setItem(DESKTOP_TOUCH_MODE_KEY, "  multitouch  ");
    assert.equal(loadDesktopTouchMode("trackpad"), "multitouch");

    storage.setItem(DESKTOP_TOUCH_MODE_KEY, "invalid-mode");
    assert.equal(loadDesktopTouchMode("trackpad"), "trackpad");
    assert.equal(loadDesktopTouchMode("touch"), "touch");

    saveDesktopTouchMode("bogus" as DesktopTouchMode);
    assert.equal(storage.getItem(DESKTOP_TOUCH_MODE_KEY), "invalid-mode");
  });

  it("returns fallback when storage has no entry", () => {
    assert.equal(loadDesktopTouchMode(), "touch");
    assert.equal(loadDesktopTouchMode("trackpad"), "trackpad");
    assert.equal(loadDesktopTouchMode("multitouch"), "multitouch");
  });
});

describe("Android mouse wheel handoff", () => {
  function fixture() {
    const events: WheelEvent[] = [];
    const hit = {
      closest: (_selector: string): object | null => null,
      dispatchEvent: (event: WheelEvent) => events.push(event),
    };
    const doc = {
      hidden: false,
      defaultView: {
        innerWidth: 800, innerHeight: 600,
        WheelEvent: class {
          constructor(type: string, init: WheelEventInit) {
            Object.assign(this, { type, deltaMode: 0 }, init);
          }
        },
      },
      elementFromPoint: (x: number, y: number) => x === 200 && y === 300 ? hit : null,
    };
    const stage = { ownerDocument: doc, contains: (el: object) => el === hit };
    const send = (h: number, v: number) =>
      dispatchAndroidMouseWheel(stage as unknown as HTMLElement, 0.25, 0.5, h, v);
    return { events, hit, doc, stage, send };
  }

  it("hands off exactly one bubbling wheel event per tick, including fractional axes", () => {
    const { send, events } = fixture();
    assert.equal(send(0, 1), true);
    assert.equal(send(0.5, -0.25), true);
    assert.equal(events.length, 2);
    assert.equal(events[0].type, "wheel");
    assert.equal(events[0].bubbles, true);
    assert.equal(events[0].clientX, 200);
    assert.equal(events[0].clientY, 300);
    assert.equal(normalizeDesktopWheel(events[0]).dy, 120);
    assert.equal(normalizeDesktopWheel(events[1]).dx, -60);
    assert.equal(normalizeDesktopWheel(events[1]).dy, -30);
  });

  it("leaves local UI and off-stage scrolling to WebView", () => {
    const { send, events, hit, stage } = fixture();
    hit.closest = (selector) => selector.includes(".kr-kuku-floating-ctl") ? hit : null;
    assert.equal(send(0, 1), false);
    hit.closest = () => null;
    stage.contains = () => false;
    assert.equal(send(0, 1), false);
    assert.equal(events.length, 0);
  });

  it("ignores empty or invalid deltas and hidden documents", () => {
    const { send, events, doc } = fixture();
    assert.equal(send(0, 0), false);
    assert.equal(send(NaN, 1), false);
    assert.equal(send(0, Infinity), false);
    doc.hidden = true;
    assert.equal(send(0, 1), false);
    assert.equal(events.length, 0);
  });
});

describe("kukuDesktopInput desktop mouse button normalization", () => {
  it("remaps Android TV mouse back button (0x08) to right-click (0x02)", () => {
    assert.equal(normalizeDesktopMouseButtons(0x08, true), 0x02);
    assert.equal(normalizeDesktopMouseButtons(0x01 | 0x08, true), 0x03);
    assert.equal(normalizeDesktopMouseButtons(0x02 | 0x08, true), 0x02);
  });

  it("preserves 0x08 side button on non-TV devices", () => {
    assert.equal(normalizeDesktopMouseButtons(0x08, false), 0x08);
    assert.equal(normalizeDesktopMouseButtons(0x01 | 0x08, false), 0x09);
  });

  it("ignores stale externalTrackpadButtons when pointerType is mouse", () => {
    assert.equal(resolveDesktopMouseButtonMask("mouse", 0x01, 0x08, true), 0x01);
    assert.equal(resolveDesktopMouseButtonMask("mouse", 0x00, 0x02, false), 0x00);
    assert.equal(resolveDesktopMouseButtonMask("mouse", 0x08, 0x01, true), 0x02);
    assert.equal(resolveDesktopMouseButtonMask("mouse", 0x08, 0x02, false), 0x08);
  });

  it("merges externalTrackpadButtons when pointerType is not mouse", () => {
    assert.equal(resolveDesktopMouseButtonMask("touch", 0x00, 0x02, false), 0x02);
    assert.equal(resolveDesktopMouseButtonMask("touch", 0x01, 0x08, true), 0x03);
    assert.equal(resolveDesktopMouseButtonMask("pen", 0x01, 0x04, false), 0x05);
    assert.equal(resolveDesktopMouseButtonMask("pen", 0x00, 0x08, true), 0x02);
  });
});
