import {
  CANONICAL_PLUGIN_LOCALES,
  PLUGIN_ICON_WHITELIST,
  resolvePluginLocalizedMultilineText,
  resolvePluginLocalizedText,
  sanitizeLocalizedTextMap,
  sanitizeMultilinePlainText,
  sanitizeSlotPlainText,
} from "./pluginI18n.ts";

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

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

await describe("pluginI18n", async () => {
  await it("matches all 10 canonical locales and deterministic 5-tier fallbacks", () => {
    assert.equal(CANONICAL_PLUGIN_LOCALES.length, 10);
    assert.ok(PLUGIN_ICON_WHITELIST.has("sparkles"));
    assert.ok(PLUGIN_ICON_WHITELIST.has("folder-sync"));
    assert.equal(PLUGIN_ICON_WHITELIST.has("evil-custom"), false);

    const map: Record<string, string> = {
      en: "Folder Sync",
      "zh-CN": "\u6587\u4ef6\u5939\u540c\u6b65",
      "zh-TW": "\u8cc7\u6599\u593e\u540c\u6b65",
      ja: "\u30d5\u30a9\u30eb\u30c0\u540c\u671f",
      "pt-BR": "Sincronizar Pasta",
    };
    assert.equal(resolvePluginLocalizedText(map, "ja"), "\u30d5\u30a9\u30eb\u30c0\u540c\u671f");
    assert.equal(resolvePluginLocalizedText(map, "zh_CN"), "\u6587\u4ef6\u5939\u540c\u6b65");
    assert.equal(resolvePluginLocalizedText(map, "zh-HK"), "\u8cc7\u6599\u593e\u540c\u6b65");
    assert.equal(resolvePluginLocalizedText(map, "pt_PT"), "Sincronizar Pasta");
    assert.equal(resolvePluginLocalizedText(map, "en-US"), "Folder Sync");
    assert.equal(resolvePluginLocalizedText(map, "de"), "Folder Sync");
    assert.equal(resolvePluginLocalizedText({}, "fr", "dev.acme.tool"), "dev.acme.tool");
  });

  await it("strips HTML, newlines, and control chars and enforces length caps", () => {
    assert.equal(sanitizeSlotPlainText("<b>Hello\nWorld</b>", 24), "Hello World");
    assert.equal(sanitizeSlotPlainText("123456789012345", 10), "1234567890");
    const cleaned = sanitizeLocalizedTextMap(
      { en: "<i>OK</i>", bad: "   ", num: 42 },
      24
    );
    assert.deepEqual(cleaned, { en: "OK" });
  });

  await it("preserves newlines in multiline guide text and falls back to English", () => {
    assert.equal(sanitizeMultilinePlainText("<b>Step 1</b>\nStep 2", 200), "Step 1\nStep 2");
    const guide = { en: "Line A\nLine B" };
    assert.equal(resolvePluginLocalizedMultilineText(guide, "ja"), "Line A\nLine B");
  });
});
