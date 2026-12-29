/**
 * Regression guard for `BUG-D11-02`: Android virtual keyboard React Error #310
 * ("Rendered fewer hooks than expected") caused by conditional early return before hooks.
 */

interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  ok(value: unknown, message?: string): asserts value;
}

interface NodeFsApi {
  readFileSync(filePath: string, encoding: "utf8"): string;
}

interface NodeUrlApi {
  fileURLToPath(url: URL): string;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";
const NODE_FS_SPEC: string = "node:fs";
const NODE_URL_SPEC: string = "node:url";
const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;
const fs: NodeFsApi = ((await import(NODE_FS_SPEC)) as { default: NodeFsApi }).default;
const { fileURLToPath }: NodeUrlApi = (await import(NODE_URL_SPEC)) as NodeUrlApi;

void describe("MobileKeyboardDock React Rules-of-Hooks invariant (BUG-D11-02)", () => {
  void it("declares every React hook unconditionally before `if (!open) return null;`", () => {
    const filePath = fileURLToPath(new URL("./MobileKeyboardDock.tsx", import.meta.url));
    const src = fs.readFileSync(filePath, "utf8");

    const componentIdx = src.indexOf("export function MobileKeyboardDock");
    assert.ok(componentIdx >= 0, "MobileKeyboardDock component export must exist");

    const body = src.slice(componentIdx);
    const earlyReturnIdx = body.indexOf("if (!open) return null;");
    assert.ok(
      earlyReturnIdx > 0,
      "MobileKeyboardDock must have `if (!open) return null;` guard",
    );

    const afterEarlyReturn = body.slice(earlyReturnIdx);
    const hookPattern = /\buse(?:State|Effect|LayoutEffect|Memo|Callback|Ref|Context|Reducer)\s*\(/;
    const match = hookPattern.exec(afterEarlyReturn);
    assert.ok(
      match === null,
      `BUG-D11-02 regression: React hook \`${match?.[0]}\` found after \`if (!open) return null;\` — violates Rules of Hooks and triggers React #310 on Android`,
    );
  });
});
