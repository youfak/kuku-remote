import { buildRelayCompose } from "./relayCompose.ts";

const testModule: string = "node:test";
const assertModule: string = "node:assert/strict";
const { test }: { test(name: string, fn: () => void): void } = await import(testModule);
const assert: { ok(value: unknown, message?: string): void; throws(fn: () => unknown): void } =
  (await import(assertModule)).default;

const ports = { listenPort: 17690, publicPort: 19000 };

test("community Compose keeps the image override, managed volume and runtime keys", () => {
  const text = buildRelayCompose(ports);
  for (const value of [
    "${KUKU_RELAY_IMAGE:-ghcr.io/youfak/kuku-relay:latest}",
    "${KUKU_RELAY_VOLUME:-kuku-relay-state}",
    "${KUKU_RELAY_KEY:?", "${KUKU_ADMIN_KEY:-}", "${KUKU_ADMIN_TOTP_SECRET:-}",
    "19000:17690/tcp", "19000:17690/udp",
  ]) assert.ok(text.includes(value), value);
  assert.ok(!text.includes("kuku_replace_with_your_key"));
  assert.ok(!text.includes("RELAY_TRUST_PROXY"));
  assert.throws(() => buildRelayCompose({ ...ports, publicPort: 65536 }));
});

test("community proxy exposes UDP but keeps backend TCP on loopback", () => {
  const text = buildRelayCompose({ ...ports, publicPort: 443, proxyUrl: "wss://relay.example.com" });
  assert.ok(text.includes('RELAY_PUBLIC_URL: "wss://relay.example.com"'));
  assert.ok(text.includes('RELAY_PROXY_TLS: "true"'));
  assert.ok(text.includes("127.0.0.1:17690:17690/tcp"));
  assert.ok(text.includes("17690:17690/udp"));
  assert.ok(!text.includes("443:17690"));
});
