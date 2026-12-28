import {
  parseComboLabels,
  parseStickFourKeys,
  resolveTouchKeySpec,
} from "./touchKeymapCatalog.ts";
import { detectControlCollisions } from "./touchKeymapRuntime.ts";
import {
  BUILTIN_TOUCH_KEYMAP_PLANS,
  DEFAULT_TOUCH_KEYMAP_STORE,
  TOUCH_KEYMAP_SHARE_PREFIX,
  clonePlanAsCustom,
  createDefaultControl,
  decodeTouchKeymapShareCode,
  deleteCustomPlan,
  encodeTouchKeymapShareCode,
  findLocalPlanByOfficialId,
  isCloudShortShareCode,
  loadTouchKeymapStore,
  localizeOfficialPresetSummary,
  mergeCloudKeymapPlansIntoStore,
  reconcileStoreForCloudAccount,
  resolveEffectivePlan,
  resolveOfficialPresetI18nMeta,
  sanitizeTouchKeymapPlan,
  saveTouchKeymapStore,
  upsertCustomPlan,
} from "./touchKeymapSchema.ts";

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it } = (await import(NODE_TEST_SPEC)) as {
  describe: (name: string, fn: () => void | Promise<void>) => void;
  it: (name: string, fn: () => void | Promise<void>) => void;
};
const assert = ((await import(NODE_ASSERT_SPEC)) as {
  default: {
    equal: (a: unknown, b: unknown, msg?: string) => void;
    deepEqual: (a: unknown, b: unknown, msg?: string) => void;
    ok: (v: unknown, msg?: string) => void;
  };
}).default;

describe("touchKeymapSchema", () => {
  it("ships 10 valid built-in official presets with Default Layout first", () => {
    assert.equal(BUILTIN_TOUCH_KEYMAP_PLANS.length, 10);
    assert.equal(DEFAULT_TOUCH_KEYMAP_STORE.activePlanId, "preset-default-general");
    assert.equal(DEFAULT_TOUCH_KEYMAP_STORE.globalScale, 1.0);
    assert.equal(DEFAULT_TOUCH_KEYMAP_STORE.cameraSens, 1.0);
    assert.equal(DEFAULT_TOUCH_KEYMAP_STORE.pinchZoomEnabled, false);
    assert.equal(DEFAULT_TOUCH_KEYMAP_STORE.hapticEnabled, true);
    const ids = new Set<string>();
    for (const preset of BUILTIN_TOUCH_KEYMAP_PLANS) {
      assert.ok(!ids.has(preset.id));
      ids.add(preset.id);
      assert.equal(preset.builtin, true);
      assert.ok(preset.controls.length >= 8);
      const checked = sanitizeTouchKeymapPlan(preset, { preserveBuiltin: true });
      assert.ok(checked !== null);
      assert.equal(checked?.controls.length, preset.controls.length);
    }
  });

  it("round-trips compact kuku-keymap://v1 share codes with macros and subItems", () => {
    const fps = BUILTIN_TOUCH_KEYMAP_PLANS[1];
    const custom = clonePlanAsCustom(fps, "My FPS Pro");
    const macro = createDefaultControl("macro", 45, 70);
    custom.controls.push(macro);

    const code = encodeTouchKeymapShareCode(custom);
    assert.ok(code.startsWith(TOUCH_KEYMAP_SHARE_PREFIX));

    const decoded = decodeTouchKeymapShareCode(code);
    assert.equal(decoded.ok, true);
    if (!decoded.ok) return;
    assert.equal(decoded.plan.name, "My FPS Pro");
    assert.equal(decoded.plan.builtin, undefined);
    assert.equal(decoded.plan.controls.length, custom.controls.length);
    assert.equal(decoded.plan.viewportControl.enabled, true);
    assert.equal(decoded.plan.viewportControl.zone, "right_half");
    const decodedMacro = decoded.plan.controls.find((c) => c.kind === "macro");
    assert.ok(decodedMacro && decodedMacro.macroSteps && decodedMacro.macroSteps.length === 2);
  });

  it("imports raw JSON plans and clamps out-of-range coordinates/rates", () => {
    const rawJson = JSON.stringify({
      name: "JSON Import",
      category: "custom",
      controls: [
        {
          id: "c1",
          kind: "single_key",
          label: "esc",
          position: { relX: 150, relY: -20 },
          rate: 99,
          alpha: 0.01,
          extra: { deadzonePercent: 99, sensitivity: -5 },
        },
      ],
    });
    const decoded = decodeTouchKeymapShareCode(rawJson);
    assert.equal(decoded.ok, true);
    if (!decoded.ok) return;
    const c = decoded.plan.controls[0];
    assert.equal(c.label, "ESCAPE");
    assert.equal(c.position.relX, 100);
    assert.equal(c.position.relY, 0);
    assert.equal(c.rate, 20);
    assert.equal(c.alpha, 0.15);
    assert.equal(c.extra.deadzonePercent, 45);
    assert.equal(c.extra.sensitivity, 1);
  });

  it("rejects empty or invalid share strings cleanly", () => {
    assert.deepEqual(decodeTouchKeymapShareCode(""), { ok: false, error: "empty" });
    assert.deepEqual(decodeTouchKeymapShareCode("not-a-code"), { ok: false, error: "invalid_format" });
    assert.deepEqual(decodeTouchKeymapShareCode(`${TOUCH_KEYMAP_SHARE_PREFIX}!!!`), {
      ok: false,
      error: "invalid_format",
    });
    assert.deepEqual(decodeTouchKeymapShareCode('{"name":"Empty","controls":[]}'), {
      ok: false,
      error: "empty_controls",
    });
  });

  it("tracks per-host plans and falls back safely on deletion", () => {
    const custom = clonePlanAsCustom(BUILTIN_TOUCH_KEYMAP_PLANS[1], "Arena Host");
    let store = upsertCustomPlan(DEFAULT_TOUCH_KEYMAP_STORE, custom, "host-1");
    assert.equal(resolveEffectivePlan(store, "host-1").id, custom.id);
    assert.equal(resolveEffectivePlan(store, "host-2").id, custom.id);

    store = deleteCustomPlan(store, custom.id);
    assert.equal(store.plans.length, 0);
    assert.equal(resolveEffectivePlan(store, "host-1").id, BUILTIN_TOUCH_KEYMAP_PLANS[0].id);
  });

  it("detects short cloud share codes and merges cloud plans with LWW semantics", () => {
    assert.equal(isCloudShortShareCode("KM7P4X9R"), true);
    assert.equal(isCloudShortShareCode("ab12cd"), true);
    assert.equal(isCloudShortShareCode("short"), false);
    assert.equal(isCloudShortShareCode(`${TOUCH_KEYMAP_SHARE_PREFIX}abc`), false);
    assert.equal(isCloudShortShareCode('{"controls":[]}'), false);

    const localOlder = { ...clonePlanAsCustom(BUILTIN_TOUCH_KEYMAP_PLANS[0], "Old Local"), id: "p-shared", updatedAtMs: 100 };
    const localNewer = { ...clonePlanAsCustom(BUILTIN_TOUCH_KEYMAP_PLANS[1], "New Local"), id: "p-local-win", updatedAtMs: 500 };
    const baseStore = {
      ...DEFAULT_TOUCH_KEYMAP_STORE,
      plans: [localOlder, localNewer],
    };

    const remoteNewer = { ...clonePlanAsCustom(BUILTIN_TOUCH_KEYMAP_PLANS[2], "Cloud Newer"), id: "p-shared", updatedAtMs: 250 };
    const remoteStale = { ...clonePlanAsCustom(BUILTIN_TOUCH_KEYMAP_PLANS[3], "Cloud Stale"), id: "p-local-win", updatedAtMs: 200 };
    const remoteOnly = { ...clonePlanAsCustom(BUILTIN_TOUCH_KEYMAP_PLANS[4], "Cloud Only"), id: "p-cloud-only", updatedAtMs: 300 };

    const merged = mergeCloudKeymapPlansIntoStore(baseStore, [remoteNewer, remoteStale, remoteOnly]);
    assert.equal(merged.plans.length, 3);
    assert.equal(merged.plans.find((p) => p.id === "p-shared")?.name, "Cloud Newer");
    assert.equal(merged.plans.find((p) => p.id === "p-shared")?.cloudSynced, true);
    assert.equal(merged.plans.find((p) => p.id === "p-local-win")?.name, "New Local");
    assert.equal(merged.plans.find((p) => p.id === "p-cloud-only")?.name, "Cloud Only");
  });

  it("isolates synced plans across cloud account switches and deduplicates official clones", () => {
    const syncedA = {
      ...clonePlanAsCustom(BUILTIN_TOUCH_KEYMAP_PLANS[0], "Alpha FPS"),
      id: "alpha-plan",
      cloudSynced: true,
      cloudOwner: "alpha@qq.com",
      sourceOfficialId: "official-fps-standard",
    };
    const localUnsynced = {
      ...clonePlanAsCustom(BUILTIN_TOUCH_KEYMAP_PLANS[1], "Local Unsynced"),
      id: "local-only",
      cloudSynced: false,
    };

    // Claiming anonymous store attaches account key without wiping local plans.
    const claimed = reconcileStoreForCloudAccount(
      {
        ...DEFAULT_TOUCH_KEYMAP_STORE,
        activePlanId: syncedA.id,
        planByHost: { h1: syncedA.id },
        plans: [syncedA, localUnsynced],
      },
      "alpha@qq.com"
    );
    assert.equal(claimed.cloudAccountKey, "alpha@qq.com");
    assert.equal(findLocalPlanByOfficialId(claimed, "official-fps-standard")?.id, "alpha-plan");

    // Same account is a no-op reference check.
    assert.equal(reconcileStoreForCloudAccount(claimed, "ALPHA@QQ.COM"), claimed);

    // Local edit clears cloudSynced flag until cloud confirms upload.
    const edited = upsertCustomPlan(claimed, syncedA, "h1");
    assert.equal(
      Boolean(edited.plans.find((p) => p.id === syncedA.id)?.cloudSynced),
      false
    );

    // Switching to another account removes previous account's synced plans and repairs refs.
    const switched = reconcileStoreForCloudAccount(claimed, "beta@qq.com");
    assert.equal(switched.cloudAccountKey, "beta@qq.com");
    assert.equal(switched.plans.length, 1);
    assert.equal(switched.plans[0].id, "local-only");
    assert.equal(switched.activePlanId, "local-only");
    assert.equal(switched.planByHost.h1, "local-only");
  });

  it("validates every control binding across all 10 built-in presets and round-trips share codes", () => {
    assert.equal(BUILTIN_TOUCH_KEYMAP_PLANS[0].id, "preset-default-general");
    const defaultPlan = BUILTIN_TOUCH_KEYMAP_PLANS[0];
    assert.equal(defaultPlan.controls.length, 17);
    assert.equal(defaultPlan.viewportControl.enabled, false);
    assert.equal(defaultPlan.viewportControl.zone, "off");
    assert.equal(
      detectControlCollisions(defaultPlan.controls, {
        width: 800,
        height: 400,
        safeLeft: 0,
        safeTop: 0,
        safeRight: 0,
        safeBottom: 0,
      }).size,
      0,
      "preset-default-general should have zero collisions at 800x400"
    );
    assert.equal(
      detectControlCollisions(defaultPlan.controls, {
        width: 844,
        height: 390,
        safeLeft: 0,
        safeTop: 0,
        safeRight: 0,
        safeBottom: 0,
      }).size,
      0,
      "preset-default-general should have zero collisions at 844x390"
    );
    for (const preset of BUILTIN_TOUCH_KEYMAP_PLANS) {
      for (const ctl of preset.controls) {
        assert.ok(
          ctl.position.relX >= 0 && ctl.position.relX <= 100,
          `${preset.id}:${ctl.id} relX out of bounds: ${ctl.position.relX}`
        );
        assert.ok(
          ctl.position.relY >= 0 && ctl.position.relY <= 100,
          `${preset.id}:${ctl.id} relY out of bounds: ${ctl.position.relY}`
        );
        assert.ok(
          ctl.rate >= 1 && ctl.rate <= 20,
          `${preset.id}:${ctl.id} rate out of bounds: ${ctl.rate}`
        );

        if (ctl.kind === "single_key") {
          assert.ok(
            resolveTouchKeySpec(ctl.label) !== null,
            `${preset.id}:${ctl.id} unresolved single_key label: ${ctl.label}`
          );
        } else if (ctl.kind === "combo_key") {
          const parsed = parseComboLabels(ctl.label, 4);
          assert.ok(
            parsed.length > 0,
            `${preset.id}:${ctl.id} unresolved combo_key label: ${ctl.label}`
          );
        } else if (ctl.kind === "dpad_stick") {
          const parts = ctl.label.split("+").map((p) => p.trim()).filter(Boolean);
          assert.equal(parts.length, 4, `${preset.id}:${ctl.id} dpad_stick needs 4 keys`);
          for (const part of parts) {
            assert.ok(
              resolveTouchKeySpec(part) !== null,
              `${preset.id}:${ctl.id} unresolved dpad_stick key: ${part}`
            );
          }
          assert.equal(parseStickFourKeys(ctl.label).length, 4);
        } else if (ctl.kind === "radial_menu" || ctl.kind === "grid_menu") {
          for (const item of ctl.subItems ?? []) {
            assert.ok(
              parseComboLabels(item.label, 4).length > 0,
              `${preset.id}:${ctl.id}:${item.id} unresolved subItem label: ${item.label}`
            );
          }
        } else if (ctl.kind === "macro") {
          for (const step of ctl.macroSteps ?? []) {
            if (step.action !== "delay") {
              assert.ok(
                resolveTouchKeySpec(step.label) !== null,
                `${preset.id}:${ctl.id}:${step.id} unresolved macro label: ${step.label}`
              );
            }
          }
        }
      }

      const code = encodeTouchKeymapShareCode(preset);
      assert.ok(code.startsWith(TOUCH_KEYMAP_SHARE_PREFIX), `${preset.id} share prefix`);
      const decoded = decodeTouchKeymapShareCode(code);
      assert.equal(decoded.ok, true, `${preset.id} share decode ok`);
      if (!decoded.ok) continue;
      assert.equal(decoded.plan.controls.length, preset.controls.length, `${preset.id} control count`);
      const sanitized = sanitizeTouchKeymapPlan(decoded.plan, { forceCustom: true });
      assert.ok(sanitized !== null, `${preset.id} sanitized`);
      assert.equal(sanitized?.controls.length, preset.controls.length);
    }
  });

  it("clamps and round-trips Other Settings through store persistence", () => {
    const bag = new Map<string, string>();
    const prevLS = (globalThis as { localStorage?: unknown }).localStorage;
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      value: {
        getItem: (k: string) => bag.get(k) ?? null,
        setItem: (k: string, v: string) => {
          bag.set(k, v);
        },
        removeItem: (k: string) => {
          bag.delete(k);
        },
      },
    });
    try {
      const saved = saveTouchKeymapStore({
        ...DEFAULT_TOUCH_KEYMAP_STORE,
        enabled: true,
        globalOpacity: 0.02, // clamps to 0.15
        globalScale: 2.8, // clamps to 1.5
        cameraSens: 0.05, // clamps to 0.3
        pinchZoomEnabled: true,
        hapticEnabled: false,
        activePlanId: "preset-default-general",
      });
      assert.equal(saved.globalOpacity, 0.15);
      assert.equal(saved.globalScale, 1.5);
      assert.equal(saved.cameraSens, 0.3);
      assert.equal(saved.pinchZoomEnabled, true);
      assert.equal(saved.hapticEnabled, false);

      const loaded = loadTouchKeymapStore();
      assert.equal(loaded.enabled, true);
      assert.equal(loaded.globalOpacity, 0.15);
      assert.equal(loaded.globalScale, 1.5);
      assert.equal(loaded.cameraSens, 0.3);
      assert.equal(loaded.pinchZoomEnabled, true);
      assert.equal(loaded.hapticEnabled, false);
    } finally {
      if (prevLS === undefined) {
        delete (globalThis as { localStorage?: unknown }).localStorage;
      } else {
        Object.defineProperty(globalThis, "localStorage", {
          configurable: true,
          value: prevLS,
        });
      }
    }
  });

  it("localizes all 10 official cloud and built-in presets across all 10 locales", async () => {
    const NODE_FS_SPEC: string = "node:fs";
    const fs = (await import(NODE_FS_SPEC)) as {
      readFileSync: (p: string, enc: string) => string;
    };
    const locales = ["de", "en", "es", "fr", "ja", "ko", "pt-BR", "ru", "zh-CN", "zh-TW"];
    const officialIds = [
      "official-default-general",
      "official-fps-standard",
      "official-moba-arena",
      "official-action-rpg",
      "official-desktop-office",
      "official-office-cad",
      "official-office-docs",
      "official-office-editor",
      "official-office-code",
      "official-gamepad-standard",
    ];

    for (const id of officialIds) {
      assert.ok(resolveOfficialPresetI18nMeta(id) !== null, `missing official i18n meta for ${id}`);
    }
    for (const preset of BUILTIN_TOUCH_KEYMAP_PLANS) {
      assert.ok(
        resolveOfficialPresetI18nMeta(preset.id) !== null,
        `missing preset i18n meta for ${preset.id}`
      );
    }
    assert.equal(resolveOfficialPresetI18nMeta("official-custom-game"), null);

    const customFallback = localizeOfficialPresetSummary(
      "official-custom-game",
      "My Custom CMS Preset",
      "Custom description",
      (k) => `tr:${k}`
    );
    assert.deepEqual(customFallback, {
      name: "My Custom CMS Preset",
      description: "Custom description",
    });

    const localesDir = new URL("../i18n/locales/", import.meta.url);
    for (const locale of locales) {
      const json = JSON.parse(
        fs.readFileSync(new URL(`${locale}.json`, localesDir) as unknown as string, "utf8")
      ) as { touchKeymap: Record<string, string> };
      const t = (key: string) => {
        const sub = key.startsWith("touchKeymap.") ? key.slice("touchKeymap.".length) : key;
        return json.touchKeymap[sub] ?? "";
      };
      for (const id of officialIds) {
        const localized = localizeOfficialPresetSummary(id, "FALLBACK_NAME", "FALLBACK_DESC", t);
        assert.ok(
          localized.name.trim().length > 0 && localized.name !== "FALLBACK_NAME",
          `${locale} missing name for ${id}`
        );
        assert.ok(
          localized.description.trim().length > 0 && localized.description !== "FALLBACK_DESC",
          `${locale} missing description for ${id}`
        );
      }
    }
  });
});
