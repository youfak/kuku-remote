import {
  DESKTOP_TOUCH_MODE_KEY,
  loadDesktopTouchMode,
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
