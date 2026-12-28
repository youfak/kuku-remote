/**
 * Builds a WebSocket relay URL from a user-provided host/URL string and fallback port.
 *
 * Rules (`fb_bdbf7b30`):
 * - For `https://` / `wss://` inputs without an explicit port, keep the default TLS port (443)
 *   instead of appending `:${port}`.
 * - For `http://` / `ws://` inputs with an explicit port, preserve it; without an explicit port,
 *   append `:${port}` so direct self-hosted HTTP/WS relays keep working cleanly.
 * - Preserve explicit URL paths (stripping only redundant trailing slashes).
 */
export function buildWsUrlFromHostAndPort(
  rawHost: string,
  port: number,
  defaultScheme: "ws" | "wss" = "ws"
): string {
  const trimmed = rawHost.trim().replace(/\/+$/, "");
  if (!trimmed) return "";

  const schemeMatch = /^(wss?|https?):\/\/(.+)$/i.exec(trimmed);
  if (schemeMatch) {
    const rawScheme = schemeMatch[1].toLowerCase();
    const isTls = rawScheme === "https" || rawScheme === "wss";
    const wsScheme = isTls ? "wss" : "ws";
    const rest = schemeMatch[2].trim();
    if (!rest) return "";
    const slashIdx = rest.indexOf("/");
    const authority = (slashIdx >= 0 ? rest.slice(0, slashIdx) : rest).trim();
    const path = slashIdx >= 0 ? rest.slice(slashIdx).replace(/\/+$/, "") : "";
    if (!authority) return "";
    const hasPort =
      /:[0-9]{1,5}$/.test(authority) &&
      (!authority.includes("[") || /\]:[0-9]{1,5}$/.test(authority));
    if (hasPort || isTls) {
      return `${wsScheme}://${authority}${path}`;
    }
    return `${wsScheme}://${authority}:${port}${path}`;
  }

  const slashIdx = trimmed.indexOf("/");
  const hostOnly = (slashIdx >= 0 ? trimmed.slice(0, slashIdx) : trimmed).trim();
  const path = slashIdx >= 0 ? trimmed.slice(slashIdx).replace(/\/+$/, "") : "";
  if (!hostOnly) return "";
  const colonCount = (hostOnly.match(/:/g) ?? []).length;
  if (colonCount > 1 && !hostOnly.startsWith("[")) {
    return `${defaultScheme}://[${hostOnly}]:${port}${path}`;
  }
  const hasExplicitPort =
    /:[0-9]{1,5}$/.test(hostOnly) &&
    (!hostOnly.startsWith("[") || /\]:[0-9]{1,5}$/.test(hostOnly));
  return hasExplicitPort
    ? `${defaultScheme}://${hostOnly}${path}`
    : `${defaultScheme}://${hostOnly}:${port}${path}`;
}
