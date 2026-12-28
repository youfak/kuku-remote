interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  ok(value: unknown, message?: string): void;
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  rejects(fn: () => Promise<unknown>): Promise<void>;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import type { ConnectedHostView, MeshNodeSummary } from "../types/remote.ts";
import {
  DEVICE_POWER_WEBHOOK_STORAGE_KEY,
  buildSyncedPowerWebhooksEnvelope,
  collectPowerWebhookTargets,
  countActiveDevicePowerWebhooks,
  decryptSyncedPowerWebhooksEnvelope,
  getDevicePowerWebhook,
  hasActiveDevicePowerWebhook,
  listAllDevicePowerWebhooks,
  mergeDevicePowerWebhooksFromCloud,
  parsePowerWebhookHeaders,
  sanitizeSyncedPowerWebhooksEnvelope,
  setDevicePowerWebhook,
  validateDevicePowerWebhook,
  type DevicePowerWebhookConfig,
} from "./devicePowerWebhook.ts";
import { encodeSessionPrefsEncryptedBundle } from "./relayNodeCode.ts";

function makeNode(
  overrides: Partial<MeshNodeSummary> &
    Pick<MeshNodeSummary, "device_id" | "display_name" | "os_platform" | "node_kind" | "online">
): MeshNodeSummary {
  return {
    user_id: "u1",
    krp_port: 17589,
    requires_pin: false,
    last_seen_ms: 0,
    targets: [],
    lan_addrs: [],
    ...overrides,
  };
}

function makeHost(
  overrides: Partial<ConnectedHostView> &
    Pick<ConnectedHostView, "host_id" | "host_name" | "host_platform">
): ConnectedHostView {
  return {
    addr: "192.168.1.99:17589",
    connected: true,
    transport_kind: "direct_p2p",
    rtt_ms: 2,
    policy: {
      plan_id: "pro",
      badge_label: "Pro",
      max_bound_nodes: 20,
      max_concurrent_streams: 8,
      max_lan_fps: 144,
      max_wan_height_px: 2160,
      max_wan_fps: 60,
      max_stream_bitrate_kbps: 50000,
      relay_rate_limit_kbps: 20000,
      max_desktop_shortcuts: null,
      max_apk_upload_mb: 500,
      allow_cross_device_sync: true,
    },
    targets: [],
    ...overrides,
  };
}

function installMockLocalStorage() {
  const store = new Map<string, string>();
  const mock = {
    getItem(k: string) {
      return store.has(k) ? store.get(k)! : null;
    },
    setItem(k: string, v: string) {
      store.set(k, String(v));
    },
    removeItem(k: string) {
      store.delete(k);
    },
  };
  Object.defineProperty(globalThis, "localStorage", {
    value: mock,
    configurable: true,
    writable: true,
  });
  return store;
}

await describe("devicePowerWebhook", async () => {
  await it("persists and clears per-device power webhook config in localStorage", () => {
    const backing = installMockLocalStorage();
    assert.equal(getDevicePowerWebhook("dev-1"), null);
    assert.equal(hasActiveDevicePowerWebhook("dev-1"), false);

    setDevicePowerWebhook("dev-1", {
      enabled: true,
      url: "http://192.168.1.50:8123/api/webhook/turn_on_pc",
      method: "POST",
      headersText: "Authorization: Bearer secret-token\n# comment line",
      body: '{"entity_id":"switch.pc_plug"}',
      triggerMode: "wol_and_webhook",
    });

    assert.ok(backing.has(DEVICE_POWER_WEBHOOK_STORAGE_KEY));
    const loaded = getDevicePowerWebhook("dev-1");
    assert.equal(loaded?.enabled, true);
    assert.equal(loaded?.method, "POST");
    assert.equal(loaded?.triggerMode, "wol_and_webhook");
    assert.equal(hasActiveDevicePowerWebhook("dev-1"), true);

    setDevicePowerWebhook("dev-1", null);
    assert.equal(getDevicePowerWebhook("dev-1"), null);
    assert.equal(hasActiveDevicePowerWebhook("dev-1"), false);
    assert.equal(backing.has(DEVICE_POWER_WEBHOOK_STORAGE_KEY), false);
  });

  await it("rejects unsupported URL schemes and malformed or excessive headers", () => {
    assert.equal(
      validateDevicePowerWebhook({
        url: "file:///etc/passwd",
        method: "POST",
        headersText: "",
        body: "",
        triggerMode: "wol_and_webhook",
      }).ok,
      false
    );
    assert.equal(
      validateDevicePowerWebhook({
        url: "javascript:alert(1)",
        method: "GET",
        headersText: "",
        body: "",
        triggerMode: "webhook_only",
      }).ok,
      false
    );

    assert.equal(parsePowerWebhookHeaders("MissingColonHeader").ok, false);
    assert.equal(parsePowerWebhookHeaders("Bad Header: val").ok, false);
    const seventeenHeaders = Array.from({ length: 17 }, (_, i) => `X-H-${i}: 1`).join("\n");
    assert.equal(parsePowerWebhookHeaders(seventeenHeaders).ok, false);
  });

  await it("auto-adds Content-Type JSON when body looks like JSON and omits body on GET", () => {
    const postRes = validateDevicePowerWebhook({
      url: "https://ha.example.com/api/services/switch/turn_on",
      method: "POST",
      headersText: "Authorization: Bearer abc",
      body: '{"entity_id": "switch.desk"}',
      triggerMode: "webhook_only",
    });
    assert.equal(postRes.ok, true);
    if (postRes.ok) {
      assert.deepEqual(postRes.payload.headers, [
        { key: "Authorization", value: "Bearer abc" },
        { key: "Content-Type", value: "application/json" },
      ]);
      assert.equal(postRes.payload.body, '{"entity_id": "switch.desk"}');
    }

    const getRes = validateDevicePowerWebhook({
      url: "http://192.168.1.10/relay/0?turn=on",
      method: "GET",
      headersText: "",
      body: '{"ignored":true}',
      triggerMode: "wol_and_webhook",
    });
    assert.equal(getRes.ok, true);
    if (getRes.ok) {
      assert.equal(getRes.payload.body, null);
      assert.deepEqual(getRes.payload.headers, []);
    }
  });

  await it("lists and counts active webhooks across devices", () => {
    installMockLocalStorage();
    assert.equal(countActiveDevicePowerWebhooks(), 0);
    assert.deepEqual(listAllDevicePowerWebhooks(), {});

    setDevicePowerWebhook("dev-active", {
      enabled: true,
      url: "https://plug.example.com/on",
      method: "POST",
      headersText: "",
      body: "",
      triggerMode: "wol_and_webhook",
    });
    setDevicePowerWebhook("dev-disabled", {
      enabled: false,
      url: "https://plug.example.com/off",
      method: "GET",
      headersText: "",
      body: "",
      triggerMode: "webhook_only",
    });

    assert.equal(countActiveDevicePowerWebhooks(), 1);
    const all = listAllDevicePowerWebhooks();
    assert.equal(Object.keys(all).length, 2);
    assert.equal(all["dev-active"]?.enabled, true);
    assert.equal(all["dev-disabled"]?.enabled, false);
  });

  await it("collectPowerWebhookTargets filters non-desktop nodes, keeps saved orphans, applies remarks and sorts", () => {
    installMockLocalStorage();
    setDevicePowerWebhook("dev-orphan", {
      enabled: false,
      url: "http://192.168.1.20/cm?cmnd=Power%20On",
      method: "GET",
      headersText: "",
      body: "",
      triggerMode: "webhook_only",
    });
    setDevicePowerWebhook("dev-win-offline", {
      enabled: true,
      url: "https://apis.bemfa.com/va/postJsonMsg",
      method: "POST",
      headersText: "",
      body: '{"uid":"k","topic":"t","type":1,"msg":"on"}',
      triggerMode: "wol_and_webhook",
    });

    const targets = collectPowerWebhookTargets({
      selfDeviceId: "dev-self",
      remarksByDeviceId: {
        "dev-win-offline": "Workstation Remark",
      },
      cloudNodes: [
        makeNode({
          device_id: "dev-self",
          display_name: "My Mac",
          os_platform: "macos",
          node_kind: "mac_os_desktop",
          online: true,
        }),
        makeNode({
          device_id: "dev-win-offline",
          display_name: "DESKTOP-1",
          os_platform: "windows",
          node_kind: "windows_desktop",
          online: false,
          wol_enabled: true,
          wol_macs: ["AA:BB:CC:DD:EE:01"],
        }),
        makeNode({
          device_id: "dev-linux-online",
          display_name: "Alpha Server",
          os_platform: "linux",
          node_kind: "linux_server",
          online: true,
        }),
        makeNode({
          device_id: "dev-android",
          display_name: "Pixel 9",
          os_platform: "android",
          node_kind: "android_device",
          online: true,
        }),
        makeNode({
          device_id: "dev-vm",
          display_name: "KuKu VM 1",
          os_platform: "android",
          node_kind: "kuku_vm_instance",
          online: true,
        }),
        makeNode({
          device_id: "dev-web",
          display_name: "KuKu Web (Chrome · macOS)",
          os_platform: "web",
          node_kind: "mac_os_desktop",
          online: true,
        }),
      ],
      hosts: [
        makeHost({
          host_id: "host-lan-only",
          host_name: "LAN Studio",
          host_platform: "macos",
        }),
      ],
    });

    assert.deepEqual(
      targets.map((x) => x.deviceId),
      ["dev-win-offline", "dev-orphan", "dev-linux-online", "host-lan-only"]
    );
    assert.equal(targets[0]?.displayName, "Workstation Remark");
    assert.equal(targets[0]?.webhookActive, true);
    assert.equal(targets[0]?.wolReady, true);
    assert.deepEqual(targets[0]?.wolMacs, ["AA:BB:CC:DD:EE:01"]);
    assert.equal(targets[1]?.webhookActive, false);
    assert.equal(targets[2]?.online, true);
    assert.equal(targets[3]?.online, true);
  });

  void it("round-trips E2EE power webhook sync bundle and rejects cross-domain AAD", async () => {
    const webhook: DevicePowerWebhookConfig = {
      enabled: true,
      url: "https://ha.example.com/api/webhook/pc_on",
      method: "POST",
      headersText: "Authorization: Bearer secret-token-123",
      body: '{"entity_id":"switch.pc"}',
      triggerMode: "wol_and_webhook",
      updatedAtMs: 2000,
    };
    const env = await buildSyncedPowerWebhooksEnvelope({
      enabled: true,
      passphrase: "strong-passphrase-1",
      webhooks: { "dev-a": webhook },
      deletedIds: { "dev-old": 1500 },
    });
    assert.ok(env?.encryptedBundle?.startsWith("kuku-webhook://enc1/"));
    assert.equal(env?.mode, "e2ee");
    assert.equal(env?.encryptedBundle?.includes("secret-token-123"), false);

    assert.equal(
      sanitizeSyncedPowerWebhooksEnvelope({
        enabled: true,
        mode: "plaintext",
        updatedAtMs: 2000,
        webhooks: { "dev-a": webhook },
      }),
      undefined
    );

    const decoded = await decryptSyncedPowerWebhooksEnvelope(env!, "strong-passphrase-1");
    assert.equal(decoded.webhooks["dev-a"]?.url, webhook.url);
    assert.equal(decoded.webhooks["dev-a"]?.headersText, webhook.headersText);
    assert.equal(decoded.deletedIds["dev-old"], 1500);

    const prefsCode = await encodeSessionPrefsEncryptedBundle(
      JSON.stringify({ version: 1, updatedAtMs: 1, webhooks: {}, deletedIds: {} }),
      "strong-passphrase-1"
    );
    const forgedCode = prefsCode.replace("kuku-prefs://enc1/", "kuku-webhook://enc1/");
    await assert.rejects(() =>
      decryptSyncedPowerWebhooksEnvelope(
        { enabled: true, mode: "e2ee", updatedAtMs: 1, encryptedBundle: forgedCode },
        "strong-passphrase-1"
      )
    );
  });

  void it("merges cloud webhooks using LWW timestamps and deletion tombstones", () => {
    setDevicePowerWebhook("dev-keep-local", {
      enabled: true,
      url: "https://local.example.com/hook",
      method: "POST",
      headersText: "",
      body: "",
      triggerMode: "wol_and_webhook",
    });
    const localTs = getDevicePowerWebhook("dev-keep-local")?.updatedAtMs ?? 0;

    const { changed } = mergeDevicePowerWebhooksFromCloud({
      version: 1,
      updatedAtMs: localTs + 1000,
      webhooks: {
        "dev-keep-local": {
          enabled: true,
          url: "https://stale-remote.example.com/hook",
          method: "POST",
          headersText: "",
          body: "",
          triggerMode: "wol_and_webhook",
          updatedAtMs: Math.max(1, localTs - 5000),
        },
        "dev-from-remote": {
          enabled: true,
          url: "https://remote.example.com/hook",
          method: "GET",
          headersText: "",
          body: "",
          triggerMode: "webhook_only",
          updatedAtMs: localTs + 500,
        },
      },
      deletedIds: {},
    });
    assert.equal(changed, true);
    assert.equal(getDevicePowerWebhook("dev-keep-local")?.url, "https://local.example.com/hook");
    assert.equal(getDevicePowerWebhook("dev-from-remote")?.url, "https://remote.example.com/hook");

    const delRes = mergeDevicePowerWebhooksFromCloud({
      version: 1,
      updatedAtMs: localTs + 2000,
      webhooks: {},
      deletedIds: { "dev-from-remote": localTs + 2000 },
    });
    assert.equal(delRes.changed, true);
    assert.equal(getDevicePowerWebhook("dev-from-remote"), null);
  });
});
