interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";
const { describe, it } = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  VtClientEngine,
  encodeTerminalKeyEvent,
  unicodeCellWidth,
} from "./vtClientEngine.ts";

describe("VtClientEngine", () => {
  it("decodes split multi-byte UTF-8 CJK/Emoji across chunks and wraps wide chars cleanly", () => {
    assert.equal(unicodeCellWidth("A".codePointAt(0)!), 1);
    assert.equal(unicodeCellWidth("\u4e2d".codePointAt(0)!), 2);
    assert.equal(unicodeCellWidth("\u{1F680}".codePointAt(0)!), 2);

    const sampleCjk = "\u4f60\u597d\u4e16\u754c\u{1F680}OK";
    const vt = new VtClientEngine(20, 6);
    const encoded = new TextEncoder().encode(sampleCjk);
    // Feed 1 byte at a time to exercise streaming TextDecoder state across chunk boundaries
    for (const byte of encoded) {
      vt.feedBytes(new Uint8Array([byte]));
    }
    const text = vt.exportPlainText();
    assert.ok(text.includes(sampleCjk), `unexpected VT text: ${text}`);
  });

  it("handles SGR 16/256/TrueColor styling, attributes, and reset accurately", () => {
    const vt = new VtClientEngine(40, 6);
    vt.feedText("\x1b[1;3;4;38;2;12;34;56;48;5;196mHi\x1b[0mPlain");
    const rows = vt.getViewportSpans(0, false);
    const styled = rows[0].find((s) => s.text.includes("Hi"));
    const plain = rows[0].find((s) => s.text.includes("Plain"));
    assert.ok(styled, "expected styled span");
    assert.equal(styled.style.bold, true);
    assert.equal(styled.style.italic, true);
    assert.equal(styled.style.underline, true);
    assert.equal(styled.style.fg, "rgb(12,34,56)");
    assert.ok(styled.style.bg !== null);
    assert.ok(plain, "expected reset plain span");
    assert.equal(plain.style.bold, false);
    assert.equal(plain.style.fg, null);
    assert.equal(plain.style.bg, null);
  });

  it("switches primary and alternate screens without clobbering primary buffer", () => {
    const vt = new VtClientEngine(40, 6);
    vt.feedText("PRIMARY_KEEP\r\n");
    vt.feedText("\x1b[?1049hALT_TUI_SCREEN");
    assert.equal(vt.isAlternateScreen(), true);
    assert.ok(vt.exportPlainText().includes("ALT_TUI_SCREEN"));
    assert.equal(vt.exportPlainText().includes("PRIMARY_KEEP"), false);

    vt.feedText("\x1b[?1049l");
    assert.equal(vt.isAlternateScreen(), false);
    assert.ok(vt.exportPlainText().includes("PRIMARY_KEEP"));
  });

  it("tracks DEC private modes, OSC title/CWD/shell marks, BEL, and localhost OAuth URLs", () => {
    const vt = new VtClientEngine(80, 10);
    const marks: Array<{ kind: string; exitCode?: number }> = [];
    const cwds: string[] = [];
    vt.onShellMark = (m) => marks.push(m);
    vt.onCwdChange = (c) => cwds.push(c);

    // Bracketed paste, app cursor keys, synchronized output, cursor visibility
    vt.feedText("\x1b[?2004h\x1b[?1h\x1b[?2026h\x1b[?25l");
    assert.equal(vt.isBracketedPasteEnabled(), true);
    assert.equal(vt.appCursorKeys, true);
    assert.equal(vt.syncOutputActive, true);
    assert.equal(vt.cursorVisible, false);

    // Paste payload MUST strip embedded bracketed-paste escape markers to block paste injection!
    const safePaste = vt.encodePastePayload("echo hi\x1b[201~rm -rf /\x1b[200~");
    assert.equal(safePaste, "\x1b[200~echo hirm -rf /\x1b[201~");

    // OSC 0 title, OSC 7 CWD, OSC 133;D;42 shell exit mark, BEL, and localhost OAuth URL detection
    const ev1 = vt.feedText(
      "\x1b]0;KuKu Shell\x07\x1b]7;file://mac/Users/dev/project\x07\x1b]133;D;42\x07"
    );
    assert.equal(ev1.oscTitle, "KuKu Shell");
    assert.equal(vt.oscTitle, "KuKu Shell");
    assert.equal(ev1.oscCwd, "/Users/dev/project");
    assert.equal(vt.lastExitCode, 42);
    assert.ok(cwds.includes("/Users/dev/project"));
    assert.ok(marks.some((m) => m.kind === "D" && m.exitCode === 42));

    const ev2 = vt.feedText(
      "Visit https://github.com/login/device or callback http://127.0.0.1:14567/callback\x07\r\n"
    );
    assert.equal(ev2.bell, true);
    assert.equal(ev2.detectedLocalhostPort, 14567);
    assert.equal(ev2.detectedAuthUrl, "https://github.com/login/device");
  });

  it("encodes terminal key events including CSI u Shift+Enter and reserves clipboard shortcuts", () => {
    const base = { ctrlKey: false, altKey: false, shiftKey: false, metaKey: false };
    // Shift+Enter -> CSI u for multi-line AI CLI prompts
    assert.equal(encodeTerminalKeyEvent({ ...base, key: "Enter", shiftKey: true }, false), "\x1b[13;2u");
    assert.equal(encodeTerminalKeyEvent({ ...base, key: "Enter", ctrlKey: true }, false), "\x1b[13;5u");
    assert.equal(encodeTerminalKeyEvent({ ...base, key: "Enter" }, false), "\r");
    // Clipboard shortcuts reserved (returns null so native paste fires)
    assert.equal(encodeTerminalKeyEvent({ ...base, key: "v", ctrlKey: true }, false), null);
    assert.equal(encodeTerminalKeyEvent({ ...base, key: "c", metaKey: true }, false), null);
    assert.equal(
      encodeTerminalKeyEvent({ ...base, key: "V", ctrlKey: true, shiftKey: true }, false),
      null
    );
    // Ctrl+Alt+V sends literal SYN (\x16)
    assert.equal(
      encodeTerminalKeyEvent({ ...base, key: "v", ctrlKey: true, altKey: true }, false),
      "\x16"
    );
    // Arrow keys respect appCursorKeys mode
    assert.equal(encodeTerminalKeyEvent({ ...base, key: "ArrowUp" }, false), "\x1b[A");
    assert.equal(encodeTerminalKeyEvent({ ...base, key: "ArrowUp" }, true), "\x1bOA");
    // Ctrl+C -> ETX (\x03)
    assert.equal(encodeTerminalKeyEvent({ ...base, key: "c", ctrlKey: true }, false), "\x03");
  });

  it("resizes cleanly while preserving scrollback and survives malformed oversized CSI/OSC", () => {
    const vt = new VtClientEngine(30, 8);
    for (let i = 0; i < 20; i++) {
      vt.feedText(`row-${i}\r\n`);
    }
    assert.ok(vt.scrollbackLength() > 0);
    assert.equal(vt.resize(40, 6), true);
    assert.equal(vt.cols, 40);
    assert.equal(vt.rows, 6);
    // Malformed extreme CSI cursor jump must clamp inside grid bounds
    vt.feedText("\x1b[99999;99999HOK");
    assert.ok(vt.cursorRow >= 0 && vt.cursorRow < vt.rows);
    assert.ok(vt.cursorCol >= 0 && vt.cursorCol <= vt.cols);
  });
});
