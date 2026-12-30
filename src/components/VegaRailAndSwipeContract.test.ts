/**
 * Contract & Rules-of-Hooks regression tests for Direction A UI Evolution:
 * 1. Desktop 64px clickable collapsed Vega icon rail (never 0px/inert outside wall fullscreen)
 * 2. Mobile full-height recessed Vega left-swipe tray (`传文件 | 管理 | 断开/删除`, zero half-height `<Button size="sm">`)
 * 3. React Rules-of-Hooks safety (`BUG-D11-02`) across `SettingsCenterView` and `MobileControlCenter`
 */

interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  ok(value: unknown, message?: string): asserts value;
  equal<T>(actual: T, expected: T, message?: string): void;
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

void describe("Direction A Vega Rail, Swipe Tray & Mobile Motion Contracts", () => {
  void it("keeps collapsed rail at 64px in workspace.css and reserves 0px/display:none for wall fullscreen", () => {
    const cssPath = fileURLToPath(new URL("../workspace.css", import.meta.url));
    const css = fs.readFileSync(cssPath, "utf8");

    assert.ok(
      css.includes("grid-template-columns: 64px minmax(0, 1fr);"),
      "Collapsed desktop rail must retain 64px clickable icon column"
    );
    assert.ok(
      !css.includes("grid-template-columns: 0px minmax(0, 1fr);"),
      "Collapsed desktop rail must never collapse to 0px"
    );
    assert.ok(
      css.includes('.ku-rail-nav[data-pill-ready="true"] .ku-rail-pill'),
      "Vertical sliding Vega rail capsule rule must exist"
    );
    assert.ok(
      css.includes('.ku-mobile-tabs[data-indicator-ready="true"]::before'),
      "Mobile 5-slot bottom tab sliding Vega capsule rule must exist"
    );
    assert.ok(
      css.includes("@media (prefers-reduced-motion: reduce)"),
      "Reduced-motion accessibility fallback must remain active"
    );
  });

  void it("renders full-height recessed Vega tiles in SwipeableDeviceRow with unswiped lock & disabled/focus states", () => {
    const swipePath = fileURLToPath(new URL("./SwipeableDeviceRow.tsx", import.meta.url));
    const src = fs.readFileSync(swipePath, "utf8");

    assert.ok(
      !src.includes('size="sm"'),
      "SwipeableDeviceRow must not nest fixed h-8 `<Button size=\"sm\">` inside full-height `.kr-swipe-actions`"
    );
    assert.ok(
      src.includes("kr-swipe-action-tile is-transfer") &&
        src.includes("kr-swipe-action-tile is-manage") &&
        src.includes("kr-swipe-action-tile is-delete"),
      "SwipeableDeviceRow must render all three Vega semantic tiles (transfer, manage, delete/disconnect)"
    );
    assert.ok(
      src.includes('visibility: revealProgress > 0 ? "visible" : "hidden"') &&
        src.includes('pointerEvents: isOpen ? "auto" : "none"'),
      "Unswiped action tray must stay hidden and non-interactive (ui-spec §4)"
    );
    assert.ok(
      src.includes("tabIndex={isOpen"),
      "Hidden unswiped action buttons must not trap keyboard Tab focus"
    );
  });

  void it("renders Remote Assist as uniform peer tab on even/asymmetric mobile tab bars and FAB only when odd-centered", () => {
    const chromePath = fileURLToPath(new URL("./WorkspaceChrome.tsx", import.meta.url));
    const src = fs.readFileSync(chromePath, "utf8");
    assert.ok(
      src.includes("shouldUseCenteredMobileAssistFab") &&
        src.includes('data-assist-mode="fab"') &&
        src.includes('data-assist-mode="tab"') &&
        src.includes("<VegaConnectIcon size={19} />"),
      "MobileWorkspaceTabBar must adapt Remote Assist between centered odd-count FAB and even-count uniform Vega tab"
    );
  });

  void it("preserves React Rules-of-Hooks invariant (BUG-D11-02) in SettingsCenterView and MobileControlCenter", () => {
    const hookPattern = /\buse(?:State|Effect|LayoutEffect|Memo|Callback|Ref|Context|Reducer)\s*\(/;

    const ccPath = fileURLToPath(new URL("./MobileControlCenter.tsx", import.meta.url));
    const ccSrc = fs.readFileSync(ccPath, "utf8");
    const ccIdx = ccSrc.indexOf("export function MobileControlCenter");
    assert.ok(ccIdx >= 0);
    const ccBody = ccSrc.slice(ccIdx);
    const ccEarlyIdx = ccBody.indexOf("if (!open) return null;");
    assert.ok(ccEarlyIdx > 0);
    const ccHookAfter = hookPattern.exec(ccBody.slice(ccEarlyIdx));
    assert.equal(
      ccHookAfter,
      null,
      `Hook ${ccHookAfter?.[0]} found after early return in MobileControlCenter`
    );

    const scPath = fileURLToPath(new URL("./SettingsCenterView.tsx", import.meta.url));
    const scSrc = fs.readFileSync(scPath, "utf8");
    const scIdx = scSrc.indexOf("export function SettingsCenterView");
    assert.ok(scIdx >= 0);
    const scBody = scSrc.slice(scIdx);
    const scEarlyIdx = scBody.indexOf("if (isMobile && !showMobileSubLayer)");
    assert.ok(scEarlyIdx > 0);
    const scHookAfter = hookPattern.exec(scBody.slice(scEarlyIdx));
    assert.equal(
      scHookAfter,
      null,
      `Hook ${scHookAfter?.[0]} found after mobile hub return in SettingsCenterView`
    );
  });

  void it("maintains a single stable .ku-me-parallax-stage root with fixed child keys across mobile Me Push/Pop", () => {
    const scPath = fileURLToPath(new URL("./SettingsCenterView.tsx", import.meta.url));
    const scSrc = fs.readFileSync(scPath, "utf8");

    assert.ok(
      !scSrc.includes("if (isMobile && !showMobileSubLayer) {\n    return mobileHubLayerNode;\n  }"),
      "Mobile Me hub must not return bare <section.kr-me-hub> without .ku-me-parallax-stage wrapper"
    );
    assert.ok(
      !scSrc.includes("if (isMobile && meNavMotion !== \"idle\")"),
      "Mobile Me subpage must not unwrap .ku-me-parallax-stage when meNavMotion returns to idle"
    );
    assert.ok(
      scSrc.includes('key="me-hub-layer"') &&
        scSrc.includes('key={isMobile ? "me-sub-layer" : undefined}') &&
        scSrc.includes('data-me-stage="hub"') &&
        scSrc.includes('data-me-stage={meNavMotion !== "idle" ? "dual" : "sub"}'),
      "SettingsCenterView must keep stable .ku-me-parallax-stage root and keyed hub/sub child slots across hub, dual, and sub states"
    );
  });

  void it("shares RailNavButton across core rail and plugin slots with collapsed-only aria-label and semantic tokens", () => {
    const railBtnPath = fileURLToPath(new URL("./RailNavButton.tsx", import.meta.url));
    const railBtnSrc = fs.readFileSync(railBtnPath, "utf8");
    assert.ok(
      railBtnSrc.includes("aria-label={collapsed ? tipLabel : undefined}"),
      "RailNavButton must only override aria-label when collapsed so expanded visible label remains canonical"
    );

    const actionSlotSrc = fs.readFileSync(
      fileURLToPath(new URL("../plugins/PluginActionSlot.tsx", import.meta.url)),
      "utf8"
    );
    const slotMountSrc = fs.readFileSync(
      fileURLToPath(new URL("../plugins/PluginSlotMount.tsx", import.meta.url)),
      "utf8"
    );
    assert.ok(actionSlotSrc.includes("<RailNavButton"), "PluginActionSlot must reuse RailNavButton");
    assert.ok(slotMountSrc.includes("<RailNavButton"), "PluginSlotMount must reuse RailNavButton");
    assert.ok(
      !slotMountSrc.includes("aria-label={tipText}"),
      "PluginSlotMount must not unconditionally override expanded button label with aria-label"
    );

    const splitHomeSrc = fs.readFileSync(
      fileURLToPath(new URL("./DesktopSplitHome.tsx", import.meta.url)),
      "utf8"
    );
    assert.ok(
      splitHomeSrc.includes("shouldToggleWorkspaceRailOnKeydown") &&
        splitHomeSrc.includes('className="ku-mini-fav-dot"'),
      "DesktopSplitHome must wire Cmd/Ctrl+B rail shortcut and render collapsed favorite star badge"
    );
  });

  void it("renders official green-chevron KukuVmLogo (not KuKu Remote lightning KukuLogo) for KuKuVM devices", () => {
    const iconsSrc = fs.readFileSync(
      fileURLToPath(new URL("./Icons.tsx", import.meta.url)),
      "utf8"
    );
    const glyphSrc = fs.readFileSync(
      fileURLToPath(new URL("./DeviceGlyph.tsx", import.meta.url)),
      "utf8"
    );
    const dashboardSrc = fs.readFileSync(
      fileURLToPath(new URL("./DeviceDashboard.tsx", import.meta.url)),
      "utf8"
    );

    assert.ok(
      iconsSrc.includes("export function KukuVmLogo") &&
        iconsSrc.includes('stopColor="#4ADE80"') &&
        iconsSrc.includes('stopColor="#16A34A"') &&
        iconsSrc.includes('cx="356" cy="256" r="22"'),
      "Icons.tsx must export official green-chevron KukuVmLogo"
    );
    assert.ok(
      glyphSrc.includes("KukuVmLogo") && !glyphSrc.includes("KukuLogo"),
      "DeviceGlyph and DeviceBadge must render KukuVmLogo for marker === 'vm', never KukuLogo"
    );
    assert.ok(
      dashboardSrc.includes("<KukuVmLogo") && !dashboardSrc.includes("<KukuLogo"),
      "DeviceDashboard VM groups and VM instance rows must render KukuVmLogo"
    );
  });
});
