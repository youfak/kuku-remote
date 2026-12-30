/** 只生成基础 Compose；独立管理入口还需要仓库的网络叠加文件和部署脚本。 */
export function buildRelayCompose(options: {
  listenPort: number;
  publicPort: number;
  proxyUrl?: string;
  embeddedKey?: string;
}): string {
  const { listenPort, publicPort, proxyUrl, embeddedKey } = options;
  for (const port of [listenPort, publicPort]) {
    if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error("Invalid relay port");
  }
  const tcp = proxyUrl ? `127.0.0.1:${listenPort}` : publicPort;
  const udp = proxyUrl ? listenPort : publicPort;
  const key = embeddedKey ?? "${KUKU_RELAY_KEY:?Set KUKU_RELAY_KEY in .env}";
  return [
    "# https://github.com/youfak/kuku-relay/blob/main/docs/docker.md",
    "services:",
    "  kuku-relay:",
    '    image: "${KUKU_RELAY_IMAGE:-ghcr.io/youfak/kuku-relay:latest}"',
    '    container_name: "${KUKU_RELAY_CONTAINER:-kuku-relay}"',
    "    restart: unless-stopped",
    "    security_opt: [no-new-privileges:true]",
    "    cap_drop: [ALL]",
    "    ports:",
    `      - "${tcp}:${listenPort}/tcp"`,
    `      - "${udp}:${listenPort}/udp"`,
    "    environment:",
    '      RELAY_HOST: "0.0.0.0"',
    `      RELAY_PORT: "${listenPort}"`,
    ...(proxyUrl ? [
      `      RELAY_PUBLIC_URL: ${JSON.stringify(proxyUrl)}`,
      '      RELAY_PROXY_TLS: "true"',
      '      RELAY_TRUST_PROXY: "true"',
    ] : [`      RELAY_PUBLIC_PORT: "${publicPort}"`]),
    '      RELAY_MODE: "self-hosted"',
    `      KUKU_RELAY_KEY: ${JSON.stringify(key)}`,
    '      KUKU_ADMIN_KEY: "${KUKU_ADMIN_KEY:-}"',
    '      KUKU_ADMIN_TOTP_SECRET: "${KUKU_ADMIN_TOTP_SECRET:-}"',
    '      KUKU_ADMIN_SESSION_SECONDS: "${KUKU_ADMIN_SESSION_SECONDS:-900}"',
    '      KUKU_ADMIN_STATE_FILE: "/data/admin.json"',
    "    volumes:",
    "      - kuku-relay-state:/data",
    "volumes:",
    "  kuku-relay-state:",
    '    name: "${KUKU_RELAY_VOLUME:-kuku-relay-state}"',
  ].join("\n");
}
