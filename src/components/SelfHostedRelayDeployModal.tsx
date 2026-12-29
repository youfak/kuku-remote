import { ChevronDown } from "lucide-react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Checkbox } from "@/components/ui/checkbox";
import { Textarea } from "@/components/ui/textarea";
import { Card } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useCallback, useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import {
  copyTextSafe,
  isWebControllerRuntime,
  pasteTextSafe,
  remoteApi,
} from "../api/remote";
import { normalizeLocaleCode } from "../i18n/localeUtils";
import type {
  RelayConnectionMode,
  RelayLinkMode,
  SelfHostedRelayNode,
} from "../types/remote";
import {
  decodeRelayBundleCode,
  decodeRelayQuickCodeSync,
  encodeRelayBundleCode,
  encodeRelayQuickCode,
  isEncryptedRelayBundleCode,
  isRelayBundleCode,
} from "../utils/relayNodeCode";
import { buildWsUrlFromHostAndPort as buildRelayWsUrl } from "../utils/relayUrl";

export type RelayDeployMode = "systemd" | "docker" | "upgrade" | "uninstall";
export type RelayDockerFlavor = "script" | "compose";
export type RelayScriptMirror = "cn" | "github";

const DEFAULT_RELAY_PORT = "17690";
const CN_RELAY_SCRIPT_BASE = "https://downloads.kukuvm.com/kuku-relay";
const GITHUB_RELAY_SCRIPT_BASE =
  "https://raw.githubusercontent.com/kukuvm/kuku-relay/main/scripts";

/**
 * Validates an Access Key against `kuku-relay/scripts/install.sh` (`validate_access_key`):
 * 8..=256 ASCII characters matching `^[A-Za-z0-9._:@+=/-]+$`, zero shell metacharacters.
 */
function isValidRelayScriptKey(raw: string): boolean {
  if (raw.length < 8 || raw.length > 256) return false;
  return /^[A-Za-z0-9._:@+=/-]+$/.test(raw);
}

function parseValidPort(raw: string): number | null {
  const trimmed = raw.trim();
  if (!/^[0-9]+$/.test(trimmed)) return null;
  const num = Number(trimmed);
  if (!Number.isInteger(num) || num < 1 || num > 65535) return null;
  return num;
}

function generateRandomRelayKey(): string {
  const bytes = new Uint8Array(16);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `kuku_${hex}`;
}

export function buildWsUrlFromHostAndPort(rawHost: string, port: number): string {
  const defaultScheme =
    isWebControllerRuntime() &&
    typeof window !== "undefined" &&
    window.location.protocol === "https:"
      ? "wss"
      : "ws";
  return buildRelayWsUrl(rawHost, port, defaultScheme);
}

function buildReverseProxyPublicWssUrl(rawHost: string, publicPort: number | null): string {
  const trimmed = rawHost.trim().replace(/\/+$/, "");
  if (!trimmed) return "";
  const stripped = trimmed.replace(/^(wss?|https?):\/\//i, "");
  if (!stripped) return "";
  const slashIdx = stripped.indexOf("/");
  const rawAuthority = (slashIdx >= 0 ? stripped.slice(0, slashIdx) : stripped).trim();
  const path = slashIdx >= 0 ? stripped.slice(slashIdx).replace(/\/+$/, "") : "";
  if (!rawAuthority) return "";
  const hasExplicitPort =
    /:[0-9]{1,5}$/.test(rawAuthority) &&
    (!rawAuthority.includes("[") || /\]:[0-9]{1,5}$/.test(rawAuthority));
  if (hasExplicitPort) {
    return `wss://${rawAuthority.replace(/:443$/, "")}${path}`;
  }
  if (publicPort && publicPort !== 443) {
    return `wss://${rawAuthority}:${publicPort}${path}`;
  }
  return `wss://${rawAuthority}${path}`;
}

function isSafeShellUrl(raw: string): boolean {
  return raw.length > 0 && raw.length <= 256 && /^[A-Za-z0-9._:/@%+-]+$/.test(raw);
}

function looksLikeReverseProxyDomain(rawHost: string): boolean {
  const trimmed = rawHost.trim();
  if (!trimmed) return false;
  return /^(https|wss):\/\//i.test(trimmed);
}

function formatRelayCodeDecodeError(
  err: unknown,
  t: (key: string, params?: Record<string, string | number>) => string
): string {
  const msg = err instanceof Error ? err.message : String(err ?? "");
  if (msg.includes("RELAY_CODE_PASSPHRASE_REQUIRED")) {
    return t("relaySync.errPassphraseRequired");
  }
  if (msg.includes("RELAY_CODE_DECRYPT_FAILED")) {
    return t("relaySync.errDecryptFailed");
  }
  if (msg.includes("RELAY_CODE_EMPTY_NODES")) {
    return t("relaySync.errEmptyNodes");
  }
  return t("relaySync.errInvalidCode");
}

export interface SelfHostedRelayQuickDeployCardProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  language?: string;
  syncedAccessKey?: string;
  onSyncAccessKey?: (nextKey: string) => void;
  onSyncWsUrl?: (wsUrl: string) => void;
  onShowToast?: (msg: string) => void;
  compact?: boolean;
}

/**
 * Reusable one-click deployment command generator for open-source `kuku-relay`
 * (`docs/08-KUKU-REMOTE-ARCHITECTURE.md` & `docs/kuku-self-hosted-relay/maintenance.md`).
 */
export function SelfHostedRelayQuickDeployCard(props: SelfHostedRelayQuickDeployCardProps) {
  const {
    t,
    language = "en",
    syncedAccessKey = "",
    onSyncAccessKey,
    onSyncWsUrl,
    onShowToast,
    compact = false,
  } = props;

  const [deployMode, setDeployMode] = useState<RelayDeployMode>("systemd");
  const [dockerFlavor, setDockerFlavor] = useState<RelayDockerFlavor>("script");
  const [mirror, setMirror] = useState<RelayScriptMirror>(() =>
    normalizeLocaleCode(language) === "zh-CN" ? "cn" : "github"
  );
  const [hostInput, setHostInput] = useState<string>("");
  const [portInput, setPortInput] = useState<string>(DEFAULT_RELAY_PORT);
  const [publicPortInput, setPublicPortInput] = useState<string>("");
  const [reverseProxyTls, setReverseProxyTls] = useState<boolean>(false);
  const [embedKey, setEmbedKey] = useState<boolean>(false);
  const [keepConfigOnUninstall, setKeepConfigOnUninstall] = useState<boolean>(false);
  const [copiedJustNow, setCopiedJustNow] = useState<boolean>(false);
  const [copiedQuickCode, setCopiedQuickCode] = useState<boolean>(false);

  useEffect(() => {
    setMirror(normalizeLocaleCode(language) === "zh-CN" ? "cn" : "github");
  }, [language]);

  const effectivePort = parseValidPort(portInput) ?? 17690;
  const effectivePublicPort = parseValidPort(publicPortInput);
  const dialPort = effectivePublicPort ?? effectivePort;
  const useProxyTls = reverseProxyTls || looksLikeReverseProxyDomain(hostInput);
  const trimmedKey = syncedAccessKey.trim();
  const keyValidForScript = isValidRelayScriptKey(trimmedKey);

  const derivedWsUrl = useMemo(() => {
    if (useProxyTls) {
      return buildReverseProxyPublicWssUrl(hostInput, effectivePublicPort);
    }
    return buildWsUrlFromHostAndPort(hostInput, dialPort);
  }, [useProxyTls, hostInput, effectivePublicPort, dialPort]);

  const proxyPublicUrl = useMemo(() => {
    const derived = buildReverseProxyPublicWssUrl(hostInput, effectivePublicPort);
    if (derived && isSafeShellUrl(derived)) return derived;
    return effectivePublicPort && effectivePublicPort !== 443
      ? `wss://relay.example.com:${effectivePublicPort}`
      : "wss://relay.example.com";
  }, [hostInput, effectivePublicPort]);

  const liveQuickCode = useMemo(() => {
    if (!derivedWsUrl || trimmedKey.length < 8) return "";
    try {
      const cleanLabel = hostInput
        .trim()
        .replace(/^(wss?|https?):\/\//i, "")
        .replace(/\/.*$/, "");
      return encodeRelayQuickCode([
        {
          id: "",
          name: cleanLabel || derivedWsUrl,
          ws_url: derivedWsUrl,
          connection_mode: "auto",
          link_mode: "auto",
          access_token: trimmedKey,
        },
      ]);
    } catch {
      return "";
    }
  }, [derivedWsUrl, hostInput, trimmedKey]);

  const generatedCommand = useMemo(() => {
    const base = mirror === "cn" ? CN_RELAY_SCRIPT_BASE : GITHUB_RELAY_SCRIPT_BASE;
    if (deployMode === "upgrade") {
      return `curl -fsSL ${base}/upgrade.sh | sudo bash`;
    }
    if (deployMode === "uninstall") {
      return keepConfigOnUninstall
        ? `curl -fsSL ${base}/uninstall.sh | sudo bash -s -- --keep-config`
        : `curl -fsSL ${base}/uninstall.sh | sudo bash`;
    }
    if (deployMode === "docker" && dockerFlavor === "compose") {
      const composeKey = embedKey && keyValidForScript ? trimmedKey : "kuku_replace_with_your_key";
      const composeLines = useProxyTls
        ? [
            "services:",
            "  kuku-relay:",
            "    image: ghcr.io/kukuvm/kuku-relay:latest",
            "    container_name: kuku-relay",
            "    restart: unless-stopped",
            "    security_opt:",
            "      - no-new-privileges:true",
            "    cap_drop:",
            "      - ALL",
            "    ports:",
            `      - "127.0.0.1:${effectivePort}:${effectivePort}/tcp"`,
            "    environment:",
            '      RELAY_HOST: "0.0.0.0"',
            `      RELAY_PORT: "${effectivePort}"`,
            `      RELAY_PUBLIC_URL: "${proxyPublicUrl}"`,
            '      RELAY_PROXY_TLS: "true"',
            '      RELAY_TRUST_PROXY: "true"',
            '      RELAY_MODE: "self-hosted"',
            `      KUKU_RELAY_KEY: "${composeKey}"`,
            "    volumes:",
            "      - kuku-relay-state:/data",
            "volumes:",
            "  kuku-relay-state: {}",
          ]
        : [
            "services:",
            "  kuku-relay:",
            "    image: ghcr.io/kukuvm/kuku-relay:latest",
            "    container_name: kuku-relay",
            "    restart: unless-stopped",
            "    security_opt:",
            "      - no-new-privileges:true",
            "    cap_drop:",
            "      - ALL",
            "    ports:",
            `      - "${dialPort}:${effectivePort}/tcp"`,
            `      - "${dialPort}:${effectivePort}/udp"`,
            "    environment:",
            '      RELAY_HOST: "0.0.0.0"',
            `      RELAY_PORT: "${effectivePort}"`,
            `      RELAY_PUBLIC_PORT: "${dialPort}"`,
            '      RELAY_MODE: "self-hosted"',
            `      KUKU_RELAY_KEY: "${composeKey}"`,
            "    volumes:",
            "      - kuku-relay-state:/data",
            "volumes:",
            "  kuku-relay-state: {}",
          ];
      return composeLines.join("\n");
    }
    const args: string[] = ["--port", String(effectivePort)];
    if (useProxyTls) {
      if (deployMode === "docker") {
        args.push("--public-url", proxyPublicUrl, "--proxy-tls", "--trust-proxy");
      } else {
        args.push("--public-port", String(effectivePublicPort ?? 443));
      }
    } else if (effectivePublicPort && effectivePublicPort !== effectivePort) {
      args.push("--public-port", String(effectivePublicPort));
    }
    args.push("--self-hosted");
    if (embedKey && keyValidForScript) {
      args.push("--key", trimmedKey);
    }
    if (deployMode === "systemd") {
      args.push("--systemd");
      return `curl -fsSL ${base}/install.sh | sudo bash -s -- ${args.join(" ")}`;
    }
    args.push("--pull");
    return `curl -fsSL ${base}/docker-start.sh | bash -s -- ${args.join(" ")}`;
  }, [
    deployMode,
    dockerFlavor,
    mirror,
    effectivePort,
    effectivePublicPort,
    dialPort,
    useProxyTls,
    proxyPublicUrl,
    embedKey,
    keyValidForScript,
    trimmedKey,
    keepConfigOnUninstall,
  ]);

  const handleCopyCommand = useCallback(() => {
    void copyTextSafe(generatedCommand).then((ok) => {
      if (ok) {
        setCopiedJustNow(true);
        const toastKey =
          deployMode === "uninstall"
            ? "relayDeploy.uninstallCopiedToast"
            : deployMode === "docker" && dockerFlavor === "compose"
              ? "relayDeploy.composeCopiedToast"
              : "relayDeploy.copiedToast";
        onShowToast?.(t(toastKey));
      }
    });
  }, [deployMode, dockerFlavor, generatedCommand, onShowToast, t]);

  const handleCopyLiveQuickCode = useCallback(() => {
    if (!liveQuickCode) return;
    void copyTextSafe(liveQuickCode).then((ok) => {
      if (ok) {
        setCopiedQuickCode(true);
        onShowToast?.(t("relayDeploy.quickCodeCopiedToast"));
      }
    });
  }, [liveQuickCode, onShowToast, t]);

  useEffect(() => {
    if (!copiedJustNow) return;
    const timer = window.setTimeout(() => setCopiedJustNow(false), 2000);
    return () => window.clearTimeout(timer);
  }, [copiedJustNow]);

  useEffect(() => {
    if (!copiedQuickCode) return;
    const timer = window.setTimeout(() => setCopiedQuickCode(false), 2000);
    return () => window.clearTimeout(timer);
  }, [copiedQuickCode]);

  const handleGenerateAndSyncKey = useCallback(() => {
    const nextKey = generateRandomRelayKey();
    setEmbedKey(true);
    onSyncAccessKey?.(nextKey);
    onShowToast?.(t("relayDeploy.keyGeneratedToast"));
  }, [onShowToast, onSyncAccessKey, t]);

  return (
    <Collapsible className="ku-node-advanced">
      <CollapsibleTrigger asChild>
        <Button type="button" variant="outline" size={compact ? "sm" : "default"}
          className="group h-auto min-h-9 w-full justify-between gap-2 whitespace-normal py-2 text-left">
          {t("relayDeploy.cardTitle")}
          <ChevronDown className="group-data-[state=open]:rotate-180" />
        </Button>
      </CollapsibleTrigger>
      <CollapsibleContent forceMount className="ku-node-tools">
        <div className="flex min-w-0 flex-wrap items-center justify-between">
        <button
          type="button"
          onClick={() => void remoteApi.openExternalUrl("https://github.com/kukuvm/kuku-relay")}
          style={{
            fontSize: 11,
            fontWeight: 600,
            color: "var(--accent)",
            background: "transparent",
            border: "none",
            padding: 0,
            cursor: "pointer",
            textDecoration: "none",
            fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
          }}
        >
          github.com/kukuvm/kuku-relay ↗
        </button>
      </div>

      <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
        {t("relayDeploy.cardDesc")}
      </div>

      {/* Mode Tabs: systemd | Docker | Manual Upgrade | Uninstall */}
      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))", gap: 6 }}>
        {(
          [
            ["systemd", "relayDeploy.modeSystemd"],
            ["docker", "relayDeploy.modeDocker"],
            ["upgrade", "relayDeploy.modeUpgrade"],
            ["uninstall", "relayDeploy.modeUninstall"],
          ] as const
        ).map(([mKey, labelKey]) => (
          <Button variant={deployMode === mKey ? "default" : "outline"} size="sm"
            key={mKey}
            type="button"
            aria-pressed={deployMode === mKey}
            style={{ fontSize: 11.5, padding: "0 6px", height: 30, minHeight: 30 }}
            onClick={() => setDeployMode(mKey)}
          >
            {t(labelKey)}
          </Button>
        ))}
      </div>

      {/* Docker Flavor Toggle: docker-start.sh vs docker-compose.yml */}
      {deployMode === "docker" && (
        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
          <Button variant={dockerFlavor === "script" ? "default" : "outline"} size="sm"
            type="button"
            aria-pressed={dockerFlavor === "script"}
            style={{ fontSize: 11.5, height: 28, minHeight: 28 }}
            onClick={() => setDockerFlavor("script")}
          >
            {t("relayDeploy.dockerFlavorScript")}
          </Button>
          <Button variant={dockerFlavor === "compose" ? "default" : "outline"} size="sm"
            type="button"
            aria-pressed={dockerFlavor === "compose"}
            style={{ fontSize: 11.5, height: 28, minHeight: 28 }}
            onClick={() => setDockerFlavor("compose")}
          >
            {t("relayDeploy.dockerFlavorCompose")}
          </Button>
        </div>
      )}

      {/* Script Mirror Toggle */}
      {!(deployMode === "docker" && dockerFlavor === "compose") && (
        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
          <Button variant={mirror === "cn" ? "default" : "outline"} size="sm"
            type="button"
            aria-pressed={mirror === "cn"}
            style={{ fontSize: 11.5, height: 28, minHeight: 28 }}
            onClick={() => setMirror("cn")}
          >
            {t("relayDeploy.mirrorCn")}
          </Button>
          <Button variant={mirror === "github" ? "default" : "outline"} size="sm"
            type="button"
            aria-pressed={mirror === "github"}
            style={{ fontSize: 11.5, height: 28, minHeight: 28 }}
            onClick={() => setMirror("github")}
          >
            {t("relayDeploy.mirrorGithub")}
          </Button>
        </div>
      )}

      {deployMode === "uninstall" && (
        <label
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 6,
            fontSize: 11.5,
            color: "var(--text-secondary)",
            cursor: "pointer",
            userSelect: "none",
          }}
        >
          <Checkbox
            checked={keepConfigOnUninstall}
            onCheckedChange={(checked) => setKeepConfigOnUninstall(checked === true)}
          />
          <span>{t("relayDeploy.keepConfigToggle")}</span>
        </label>
      )}

      {deployMode !== "upgrade" && deployMode !== "uninstall" && (
        <>
          <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
            <span style={{ fontSize: 11, fontWeight: 600, color: "var(--text-secondary)" }}>
              {t("relayDeploy.serverHostLabel")}
            </span>
            <Input
              style={{ height: 32, minHeight: 32, fontSize: 12.5 }}
              value={hostInput}
              onChange={(e) => {
                const nextHost = e.target.value;
                setHostInput(nextHost);
                const nextProxyTls = reverseProxyTls || looksLikeReverseProxyDomain(nextHost);
                if (looksLikeReverseProxyDomain(nextHost) && !reverseProxyTls) {
                  setReverseProxyTls(true);
                }
                const nextWs = nextProxyTls
                  ? buildReverseProxyPublicWssUrl(nextHost, effectivePublicPort)
                  : buildWsUrlFromHostAndPort(nextHost, dialPort);
                if (nextWs) {
                  onSyncWsUrl?.(nextWs);
                }
              }}
              placeholder={t("relayDeploy.serverHostPlaceholder")}
            />
          </div>

          <label
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: 6,
              fontSize: 11.5,
              color: "var(--text-secondary)",
              cursor: "pointer",
              userSelect: "none",
            }}
          >
            <Checkbox
              checked={useProxyTls}
              onCheckedChange={(checked) => {
                const next = checked === true;
                setReverseProxyTls(next);
                if (hostInput.trim()) {
                  const nextWs = next
                    ? buildReverseProxyPublicWssUrl(hostInput, effectivePublicPort)
                    : buildWsUrlFromHostAndPort(hostInput, dialPort);
                  if (nextWs) onSyncWsUrl?.(nextWs);
                }
              }}
            />
            <span>{t("relayDeploy.reverseProxyTlsToggle")}</span>
          </label>

          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
              <span style={{ fontSize: 11, fontWeight: 600, color: "var(--text-secondary)" }}>
                {t("relayDeploy.portLabel")}
              </span>
              <Input
                style={{ height: 32, minHeight: 32, fontSize: 12.5 }}
                inputMode="numeric"
                value={portInput}
                onChange={(e) => {
                  const nextPortRaw = e.target.value.replace(/[^0-9]/g, "").slice(0, 5);
                  setPortInput(nextPortRaw);
                  if (hostInput.trim()) {
                    const p = effectivePublicPort ?? parseValidPort(nextPortRaw) ?? 17690;
                    const nextWs = buildWsUrlFromHostAndPort(hostInput, p);
                    if (nextWs) onSyncWsUrl?.(nextWs);
                  }
                }}
                placeholder="17690"
              />
            </div>
            <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
              <span style={{ fontSize: 11, fontWeight: 600, color: "var(--text-secondary)" }}>
                {t("relayDeploy.publicPortLabel")}
              </span>
              <Input
                style={{ height: 32, minHeight: 32, fontSize: 12.5 }}
                inputMode="numeric"
                value={publicPortInput}
                onChange={(e) => {
                  const nextPubRaw = e.target.value.replace(/[^0-9]/g, "").slice(0, 5);
                  setPublicPortInput(nextPubRaw);
                  if (hostInput.trim()) {
                    const parsedPub = parseValidPort(nextPubRaw);
                    const nextWs = useProxyTls
                      ? buildReverseProxyPublicWssUrl(hostInput, parsedPub)
                      : buildWsUrlFromHostAndPort(hostInput, parsedPub ?? effectivePort);
                    if (nextWs) onSyncWsUrl?.(nextWs);
                  }
                }}
                placeholder={t("relayDeploy.publicPortPlaceholder")}
              />
            </div>
          </div>

          {onSyncAccessKey && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                flexWrap: "wrap",
              }}
            >
              <label
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 6,
                  fontSize: 11.5,
                  color: "var(--text-secondary)",
                  cursor: "pointer",
                  userSelect: "none",
                }}
              >
                <Checkbox
                  checked={embedKey && keyValidForScript}
                  onCheckedChange={checked => {
                    const want = checked === true;
                    if (want && !keyValidForScript) {
                      handleGenerateAndSyncKey();
                    } else {
                      setEmbedKey(want);
                    }
                  }}
                />
                <span>{t("relayDeploy.embedKeyToggle")}</span>
              </label>
              <Button
                type="button"
                variant="outline" size="sm"
                style={{ height: 26, minHeight: 26, padding: "0 9px", fontSize: 11 }}
                onClick={handleGenerateAndSyncKey}
              >
                {t("relayDeploy.generateKeyBtn")}
              </Button>
            </div>
          )}

          {embedKey && trimmedKey.length > 0 && !keyValidForScript && (
            <div style={{ fontSize: 11, color: "var(--danger, #ef4444)" }}>
              {t("relayDeploy.invalidKeyHint")}
            </div>
          )}
        </>
      )}

      {/* Command Terminal Box */}
      <div
        style={{
          padding: "10px 11px",
          borderRadius: 9,
          background: "#0f172a",
          border: "1px solid var(--accent-border)",
          color: "#e2e8f0",
          fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
          fontSize: 11.5,
          lineHeight: 1.55,
          whiteSpace: "pre-wrap",
          wordBreak: "break-all",
          userSelect: "all",
        }}
      >
        {generatedCommand}
      </div>

      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
        <span style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.4, flex: 1, minWidth: 180 }}>
          {deployMode === "upgrade"
            ? t("relayDeploy.upgradeHint")
            : deployMode === "uninstall"
              ? t("relayDeploy.uninstallHint")
              : useProxyTls
                ? t("relayDeploy.reverseProxyHint", { port: effectivePort })
                : deployMode === "docker" && dockerFlavor === "compose"
                  ? t("relayDeploy.composeHint", { port: dialPort })
                  : t("relayDeploy.firewallHint", { port: dialPort })}
        </span>
        <Button
          type="button"
          size="sm"
          style={{ flexShrink: 0 }}
          onClick={handleCopyCommand}
        >
          {copiedJustNow
            ? `✓ ${t("relayDeploy.copiedBtn")}`
            : deployMode === "uninstall"
              ? t("relayDeploy.copyUninstallCmdBtn")
              : deployMode === "docker" && dockerFlavor === "compose"
                ? t("relayDeploy.copyComposeBtn")
                : t("relayDeploy.copyCmdBtn")}
        </Button>
      </div>

      {deployMode !== "upgrade" && deployMode !== "uninstall" && liveQuickCode && (
        <div
          style={{
            marginTop: 2,
            padding: "9px 10px",
            borderRadius: 9,
            background: "var(--accent-soft)",
            border: "1px solid var(--accent-border)",
            display: "flex",
            flexDirection: "column",
            gap: 6,
          }}
        >
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 8,
              flexWrap: "wrap",
            }}
          >
            <span style={{ fontSize: 11.5, fontWeight: 700, color: "var(--text-strong)" }}>
              {t("relayDeploy.liveQuickCodeTitle")}
            </span>
            <Button
              type="button"
              size="sm"
              style={{ height: 26, minHeight: 26, padding: "0 10px", fontSize: 11.5 }}
              onClick={handleCopyLiveQuickCode}
            >
              {copiedQuickCode
                ? `✓ ${t("relayDeploy.copiedBtn")}`
                : t("relayDeploy.copyQuickCodeBtn")}
            </Button>
          </div>
          <div
            style={{
              fontSize: 11,
              fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
              color: "var(--text-secondary)",
              wordBreak: "break-all",
              maxHeight: 54,
              overflowY: "auto",
              userSelect: "all",
            }}
          >
            {liveQuickCode}
          </div>
        </div>
      )}
      </CollapsibleContent>
    </Collapsible>
  );
}

export interface AddSelfHostedRelayModalProps {
  open: boolean;
  onClose: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
  language?: string;
  onSubmit: (params: {
    name: string;
    wsUrl: string;
    accessToken: string;
    serverPubkeyHex: string;
    linkMode: RelayLinkMode;
    connectionMode: RelayConnectionMode;
  }) => Promise<SelfHostedRelayNode | void>;
  onImportCode?: (
    code: string,
    passphrase?: string | null
  ) => Promise<SelfHostedRelayNode[]>;
  onShowToast?: (msg: string) => void;
}

/**
 * Dedicated modal opened by `+ Add Self-Hosted Node` in `SettingsCenterView`, combining
 * quick-code paste import, 1-click `kuku-relay` deployment commands, node creation form,
 * and post-creation 1-click import-code copy state.
 */
export function AddSelfHostedRelayModal(props: AddSelfHostedRelayModalProps) {
  const {
    open,
    onClose,
    t,
    language = "en",
    onSubmit,
    onImportCode,
    onShowToast,
  } = props;

  const [nameInput, setNameInput] = useState("");
  const [urlInput, setUrlInput] = useState("");
  const [keyInput, setKeyInput] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [pubkeyInput, setPubkeyInput] = useState("");
  const [connectionModeInput, setConnectionModeInput] =
    useState<RelayConnectionMode>("auto");
  const [linkModeInput, setLinkModeInput] = useState<RelayLinkMode>("auto");
  const [submitting, setSubmitting] = useState(false);

  const [quickCodeInput, setQuickCodeInput] = useState("");
  const [quickCodePassphrase, setQuickCodePassphrase] = useState("");
  const [quickCodeBusy, setQuickCodeBusy] = useState(false);

  const [createdNode, setCreatedNode] = useState<SelfHostedRelayNode | null>(null);
  const [postCreatePassphrase, setPostCreatePassphrase] = useState("");
  const [postCopiedKind, setPostCopiedKind] = useState<"v1" | "enc1" | null>(null);

  const resetFormState = useCallback(() => {
    setNameInput("");
    setUrlInput("");
    setKeyInput("");
    setShowKey(false);
    setPubkeyInput("");
    setConnectionModeInput("auto");
    setLinkModeInput("auto");
    setQuickCodeInput("");
    setQuickCodePassphrase("");
    setCreatedNode(null);
    setPostCreatePassphrase("");
    setPostCopiedKind(null);
  }, []);

  useEffect(() => {
    if (open) {
      resetFormState();
    }
  }, [open, resetFormState]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !submitting && !quickCodeBusy) {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose, submitting, quickCodeBusy]);

  useEffect(() => {
    if (!postCopiedKind) return;
    const timer = window.setTimeout(() => setPostCopiedKind(null), 2000);
    return () => window.clearTimeout(timer);
  }, [postCopiedKind]);

  if (!open) return null;

  const populateFormFromNode = (node: SelfHostedRelayNode) => {
    setNameInput(node.name || "");
    setUrlInput(node.ws_url || "");
    setKeyInput(node.access_token || "");
    setPubkeyInput(node.server_pubkey_hex || "");
    setConnectionModeInput(node.connection_mode === "relay_only" ? "relay_only" : "auto");
    setLinkModeInput(
      node.link_mode === "https_stream" || node.link_mode === "https_poll"
        ? node.link_mode
        : "auto"
    );
  };

  const isQuickEncrypted = isEncryptedRelayBundleCode(quickCodeInput);

  const handleParseOrImportQuickBar = async (directSave: boolean) => {
    const raw = quickCodeInput.trim();
    if (!raw || quickCodeBusy) return;
    setQuickCodeBusy(true);
    try {
      const decoded = await decodeRelayBundleCode(
        raw,
        isQuickEncrypted ? quickCodePassphrase : undefined
      );
      if (directSave && onImportCode) {
        const saved = await onImportCode(
          raw,
          isQuickEncrypted ? quickCodePassphrase : null
        );
        onShowToast?.(
          t("relaySync.importedCountToast", { count: decoded.length || saved.length })
        );
        onClose();
        return;
      }
      if (decoded.length > 0) {
        populateFormFromNode(decoded[0]);
        setQuickCodeInput("");
        setQuickCodePassphrase("");
        onShowToast?.(t("relayDeploy.codeParsedToast"));
      }
    } catch (err) {
      onShowToast?.(formatRelayCodeDecodeError(err, t));
    } finally {
      setQuickCodeBusy(false);
    }
  };

  const handleSave = async () => {
    const trimmedUrl = urlInput.trim();
    const trimmedKey = keyInput.trim();
    if (!trimmedUrl || submitting) return;
    if (trimmedKey.length < 8) {
      onShowToast?.(t("hosts.selfHostedKeyTooShort"));
      return;
    }
    setSubmitting(true);
    try {
      const created = await onSubmit({
        name: nameInput.trim(),
        wsUrl: trimmedUrl,
        accessToken: trimmedKey,
        serverPubkeyHex: pubkeyInput.trim(),
        linkMode: linkModeInput,
        connectionMode: connectionModeInput,
      });
      const resolvedCreated: SelfHostedRelayNode = created ?? {
        id: "",
        name: nameInput.trim() || trimmedUrl,
        ws_url: trimmedUrl,
        connection_mode: connectionModeInput,
        link_mode: linkModeInput,
        access_token: keyInput.trim() || null,
        server_pubkey_hex: pubkeyInput.trim() || null,
        updated_at_ms: Date.now(),
      };
      setCreatedNode(resolvedCreated);
    } catch (err) {
      onShowToast?.(String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const createdQuickCode = createdNode ? encodeRelayQuickCode([createdNode]) : "";

  const modalNode = (
    <div
      className="kr-modal-backdrop"
      onClick={() => {
        if (!submitting && !quickCodeBusy) onClose();
      }}
    >
      <Card
        className="ku-node-modal p-5" role="dialog" aria-modal="true" aria-label={createdNode ? t("relayDeploy.createdSuccessTitle") : t("relayDeploy.modalTitle")}
        style={{
          width: "100%",
          maxWidth: 540,
          maxHeight: "90vh",
          overflowY: "auto",
          padding: 18,
          display: "flex",
          flexDirection: "column",
          gap: 12,
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
          }}
        >
          <div style={{ fontSize: 15.5, fontWeight: 700 }}>
            {createdNode
              ? t("relayDeploy.createdSuccessTitle")
              : t("relayDeploy.modalTitle")}
          </div>
          <Button
            type="button"
            variant="outline" size="sm"
            disabled={submitting || quickCodeBusy}
            onClick={onClose}
          >
            {createdNode ? t("relayDeploy.doneBtn") : t("app.cancel")}
          </Button>
        </div>

        {createdNode ? (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div
              style={{
                padding: "11px 12px",
                borderRadius: 10,
                background: "rgba(16, 185, 129, 0.10)",
                border: "1px solid rgba(16, 185, 129, 0.35)",
                display: "flex",
                flexDirection: "column",
                gap: 4,
              }}
            >
              <div style={{ fontSize: 13.5, fontWeight: 700, color: "var(--online-text)" }}>
                ✓ {createdNode.name}
              </div>
              <div
                style={{
                  fontSize: 11.5,
                  color: "var(--text-secondary)",
                  fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                  wordBreak: "break-all",
                }}
              >
                {createdNode.ws_url}
              </div>
              <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 2 }}>
                {t("relayDeploy.createdSuccessDesc")}
              </div>
            </div>

            {/* Option A: 1-Click Quick Import Code (`kuku-relay://v1/...`) */}
            <div
              style={{
                padding: "11px 12px",
                borderRadius: 10,
                background: "var(--bg-elevated)",
                border: "1px solid var(--border-subtle)",
                display: "flex",
                flexDirection: "column",
                gap: 8,
              }}
            >
              <div style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                {t("relayDeploy.postQuickCodeLabel")}
              </div>
              <div
                style={{
                  padding: "8px 10px",
                  borderRadius: 8,
                  background: "var(--bg-surface)",
                  border: "1px solid var(--border-subtle)",
                  fontSize: 11,
                  fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                  color: "var(--text-secondary)",
                  wordBreak: "break-all",
                  maxHeight: 68,
                  overflowY: "auto",
                  userSelect: "all",
                }}
              >
                {createdQuickCode}
              </div>
              <Button
                type="button"
                size="sm"
                onClick={() => {
                  void copyTextSafe(createdQuickCode).then((ok) => {
                    if (ok) {
                      setPostCopiedKind("v1");
                      onShowToast?.(t("relayDeploy.quickCodeCopiedToast"));
                    }
                  });
                }}
              >
                {postCopiedKind === "v1"
                  ? `✓ ${t("relayDeploy.copiedBtn")}`
                  : t("relayDeploy.copyQuickV1Btn")}
              </Button>
            </div>

            {/* Option B: Passphrase-Protected Encrypted Import Code (`kuku-relay://enc1/...`) */}
            <div
              style={{
                padding: "11px 12px",
                borderRadius: 10,
                background: "var(--bg-elevated)",
                border: "1px solid var(--border-subtle)",
                display: "flex",
                flexDirection: "column",
                gap: 8,
              }}
            >
              <div style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                {t("relayDeploy.postEncCodeLabel")}
              </div>
              <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                {t("relayDeploy.postEncCodeHint")}
              </div>
              <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                <Input
                  type="password"
                  style={{ flex: 1, minWidth: 180 }}
                  value={postCreatePassphrase}
                  onChange={(e) => setPostCreatePassphrase(e.target.value)}
                  placeholder={t("relaySync.passphrasePlaceholder")}
                />
                <Button
                  type="button"
                  variant="outline" size="sm"
                  disabled={!postCreatePassphrase.trim()}
                  onClick={() => {
                    const pass = postCreatePassphrase.trim();
                    if (!pass || !createdNode) return;
                    void encodeRelayBundleCode([createdNode], pass)
                      .then((encCode) => copyTextSafe(encCode))
                      .then((ok) => {
                        if (ok) {
                          setPostCopiedKind("enc1");
                          onShowToast?.(t("relaySync.encryptedCodeCopiedToast"));
                        }
                      })
                      .catch((err) => onShowToast?.(String(err)));
                  }}
                >
                  {postCopiedKind === "enc1"
                    ? `✓ ${t("relayDeploy.copiedBtn")}`
                    : t("relayDeploy.copyEncryptedEnc1Btn")}
                </Button>
              </div>
            </div>

        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <Button
                type="button"
                variant="outline" size="sm"
                onClick={resetFormState}
              >
                + {t("relayDeploy.addAnotherBtn")}
              </Button>
              <Button
                type="button"
                size="sm"
                onClick={onClose}
              >
                {t("relayDeploy.doneBtn")}
              </Button>
            </div>
          </div>
        ) : (
          <>
            {/* Quick Paste Import Bar (`kuku-relay://v1|enc1/...`) */}
            <div
              style={{
                padding: "10px 12px",
                borderRadius: 10,
                background: "var(--accent-soft)",
                border: "1px solid var(--accent-border)",
                display: "flex",
                flexDirection: "column",
                gap: 8,
              }}
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                }}
              >
                <span style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                  {t("relayDeploy.quickImportBarTitle")}
                </span>
                <Button
                  type="button"
                  variant="outline" size="sm"
                  style={{ height: 25, minHeight: 25, padding: "0 8px", fontSize: 11 }}
                  onClick={() => {
                    void pasteTextSafe().then((clip) => {
                      if (clip && clip.trim()) {
                        setQuickCodeInput(clip.trim());
                      }
                    });
                  }}
                >
                  {t("relaySync.pasteClipboardBtn")}
                </Button>
              </div>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                <Input
                  style={{
                    flex: 1,
                    minWidth: 200,
                    fontSize: 12,
                    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                  }}
                  value={quickCodeInput}
                  onChange={(e) => setQuickCodeInput(e.target.value)}
                  placeholder={t("relayDeploy.quickImportBarPlaceholder")}
                />
                <Button
                  type="button"
                  variant="outline" size="sm"
                  disabled={
                    quickCodeBusy ||
                    !isRelayBundleCode(quickCodeInput) ||
                    (isQuickEncrypted && !quickCodePassphrase.trim())
                  }
                  onClick={() => void handleParseOrImportQuickBar(false)}
                >
                  {t("relayDeploy.quickImportFillBtn")}
                </Button>
                {onImportCode && (
                  <Button
                    type="button"
                    size="sm"
                    disabled={
                      quickCodeBusy ||
                      !isRelayBundleCode(quickCodeInput) ||
                      (isQuickEncrypted && !quickCodePassphrase.trim())
                    }
                    onClick={() => void handleParseOrImportQuickBar(true)}
                  >
                    {t("relayDeploy.quickImportDirectBtn")}
                  </Button>
                )}
              </div>
              {isQuickEncrypted && (
                <Input
                  type="password"
                  value={quickCodePassphrase}
                  onChange={(e) => setQuickCodePassphrase(e.target.value)}
                  placeholder={t("relaySync.passphraseUnlockPlaceholder")}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && quickCodePassphrase.trim()) {
                      void handleParseOrImportQuickBar(Boolean(onImportCode));
                    }
                  }}
                />
              )}
            </div>

            {/* Step 1: One-Click Server Deployment Command */}
            <SelfHostedRelayQuickDeployCard
              t={t}
              language={language}
              syncedAccessKey={keyInput}
              onSyncAccessKey={(nextKey) => {
                setKeyInput(nextKey);
                setShowKey(true);
              }}
              onSyncWsUrl={(nextWsUrl) => {
                setUrlInput(nextWsUrl);
              }}
              onShowToast={onShowToast}
            />

            {/* Step 2: Add Deployed Node to Client */}
            <div
              style={{
                display: "flex",
                flexDirection: "column",
                gap: 8,
                paddingTop: 4,
                borderTop: "1px solid var(--border-subtle)",
              }}
            >
              <div style={{ fontSize: 13, fontWeight: 700, color: "var(--text-strong)" }}>
                {t("relayDeploy.addFormTitle")}
              </div>

              <Input
                value={nameInput}
                onChange={(e) => setNameInput(e.target.value)}
                placeholder={t("hosts.selfHostedNamePlaceholder")}
              />

              <Input
                value={urlInput}
                onChange={(e) => {
                  const nextVal = e.target.value;
                  if (isEncryptedRelayBundleCode(nextVal)) {
                    setQuickCodeInput(nextVal.trim());
                    setUrlInput("");
                    onShowToast?.(t("relaySync.errPassphraseRequired"));
                    return;
                  }
                  const parsedV1 = decodeRelayQuickCodeSync(nextVal);
                  if (parsedV1 && parsedV1.length > 0) {
                    populateFormFromNode(parsedV1[0]);
                    onShowToast?.(t("relayDeploy.codeParsedToast"));
                    return;
                  }
                  setUrlInput(nextVal);
                  if (
                    isWebControllerRuntime() &&
                    nextVal.trim().toLowerCase().startsWith("https://") &&
                    linkModeInput === "auto"
                  ) {
                    setLinkModeInput("https_stream");
                  }
                }}
                placeholder={t("hosts.selfHostedUrlPlaceholder")}
              />

              <Select value={connectionModeInput} onValueChange={value => setConnectionModeInput(value as RelayConnectionMode)}>
                <SelectTrigger className="w-full" aria-label={t("desk.routePreference")}><SelectValue /></SelectTrigger>
                <SelectContent className="z-[104]">
                  <SelectItem value="auto">{t("hosts.relayConnModeAuto")}</SelectItem>
                  <SelectItem value="relay_only">{t("hosts.relayConnModeRelayOnly")}</SelectItem>
                </SelectContent>
              </Select>

              {isWebControllerRuntime() && (
                <Select value={linkModeInput} onValueChange={value => setLinkModeInput(value as RelayLinkMode)}>
                  <SelectTrigger className="w-full" aria-label={t("hosts.relayLinkModeLabel")}><SelectValue /></SelectTrigger>
                  <SelectContent className="z-[104]">
                    <SelectItem value="auto">{t("hosts.relayLinkModeAuto")}</SelectItem>
                    <SelectItem value="https_stream">{t("hosts.relayLinkModeHttpsStream")}</SelectItem>
                    <SelectItem value="https_poll">{t("hosts.relayLinkModeHttpsPoll")}</SelectItem>
                  </SelectContent>
                </Select>
              )}

              <div style={{ display: "flex", gap: 6 }}>
                <Input
                  style={{ flex: 1 }}
                  type={showKey ? "text" : "password"}
                  value={keyInput}
                  onChange={(e) => setKeyInput(e.target.value)}
                  placeholder={t("relayDeploy.accessKeyPlaceholder")}
                />
                <Button
                  type="button"
                  variant="outline" size="sm"
                  style={{ flexShrink: 0, padding: "0 10px", fontSize: 12 }}
                  onClick={() => setShowKey((prev) => !prev)}
                >
                  {showKey ? t("relayDeploy.hideKeyBtn") : t("relayDeploy.showKeyBtn")}
                </Button>
              </div>

              <Input
                value={pubkeyInput}
                onChange={(e) => setPubkeyInput(e.target.value)}
                placeholder={t("hosts.selfHostedPubkeyPlaceholder")}
              />

              <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45 }}>
                {t("hosts.selfHostedPrivacyHint")}
              </div>

              <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 2 }}>
                <Button
                  type="button"
                  variant="outline" size="sm"
                  disabled={submitting}
                  onClick={onClose}
                >
                  {t("app.cancel")}
                </Button>
                <Button
                  type="button"
                  size="sm"
                  disabled={submitting || !urlInput.trim()}
                  onClick={() => void handleSave()}
                >
                  + {t("hosts.addSelfHostedBtn")}
                </Button>
              </div>
            </div>
          </>
        )}
      </Card>
    </div>
  );

  if (typeof document !== "undefined" && document.body) {
    return createPortal(modalNode, document.body);
  }
  return modalNode;
}

export interface RelayBundleImportModalProps {
  open: boolean;
  onClose: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
  onImport: (
    code: string,
    passphrase?: string | null
  ) => Promise<SelfHostedRelayNode[]>;
  onShowToast?: (msg: string) => void;
}

export function RelayBundleImportModal(props: RelayBundleImportModalProps) {
  const { open, onClose, t, onImport, onShowToast } = props;
  const [codeInput, setCodeInput] = useState("");
  const [passphrase, setPassphrase] = useState("");
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setCodeInput("");
      setPassphrase("");
      setErrorMsg(null);
      setBusy(false);
    }
  }, [open]);

  if (!open) return null;

  const isEncrypted = isEncryptedRelayBundleCode(codeInput);

  const handleImport = async () => {
    if (!isRelayBundleCode(codeInput) || busy) return;
    setBusy(true);
    setErrorMsg(null);
    try {
      const decodedPreview = await decodeRelayBundleCode(
        codeInput,
        isEncrypted ? passphrase : undefined
      );
      await onImport(
        codeInput,
        isEncrypted ? passphrase : null
      );
      onShowToast?.(
        t("relaySync.importedCountToast", { count: decodedPreview.length })
      );
      onClose();
    } catch (err) {
      setErrorMsg(formatRelayCodeDecodeError(err, t));
    } finally {
      setBusy(false);
    }
  };

  const modal = (
    <div
      className="kr-modal-backdrop"
      onClick={() => {
        if (!busy) onClose();
      }}
    >
      <Card
        className="ku-node-modal p-5" role="dialog" aria-modal="true" aria-label={t("relaySync.importModalTitle")}
        style={{
          width: "100%",
          maxWidth: 480,
          padding: 18,
          display: "flex",
          flexDirection: "column",
          gap: 11,
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
          }}
        >
          <div style={{ fontSize: 15, fontWeight: 700 }}>
            {t("relaySync.importModalTitle")}
          </div>
          <Button
            type="button"
            variant="outline" size="sm"
            style={{ height: 27, minHeight: 27, padding: "0 9px", fontSize: 11.5 }}
            disabled={busy}
            onClick={() => {
              void pasteTextSafe().then((clip) => {
                if (clip && clip.trim()) {
                  setCodeInput(clip.trim());
                  setErrorMsg(null);
                }
              });
            }}
          >
            {t("relaySync.pasteClipboardBtn")}
          </Button>
        </div>

        <div style={{ fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.5 }}>
          {t("relaySync.importModalDesc")}
        </div>

        <Textarea
          rows={4}
          style={{
            height: "auto",
            minHeight: 88,
            padding: "8px 10px",
            fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
            fontSize: 11.5,
            lineHeight: 1.5,
            resize: "vertical",
          }}
          value={codeInput}
          onChange={(e) => {
            setCodeInput(e.target.value);
            if (errorMsg) setErrorMsg(null);
          }}
          placeholder={t("relayDeploy.quickImportBarPlaceholder")}
        />

        {isEncrypted && (
          <Input
            type="password"
            autoFocus
            value={passphrase}
            onChange={(e) => {
              setPassphrase(e.target.value);
              if (errorMsg) setErrorMsg(null);
            }}
            placeholder={t("relaySync.passphraseUnlockPlaceholder")}
            onKeyDown={(e) => {
              if (e.key === "Enter" && passphrase.trim() && !busy) {
                void handleImport();
              }
            }}
          />
        )}

        {errorMsg && (
          <div
            style={{
              padding: "7px 10px",
              borderRadius: 8,
              background: "var(--danger-soft, rgba(239, 68, 68, 0.12))",
              border: "1px solid var(--danger-border, rgba(239, 68, 68, 0.35))",
              color: "var(--danger-text, #ef4444)",
              fontSize: 12,
            }}
          >
            {errorMsg}
          </div>
        )}

        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
          <Button
            type="button"
            variant="outline" size="sm"
            disabled={busy}
            onClick={onClose}
          >
            {t("app.cancel")}
          </Button>
          <Button
            type="button"
            size="sm"
            disabled={
              busy ||
              !isRelayBundleCode(codeInput) ||
              (isEncrypted && !passphrase.trim())
            }
            onClick={() => void handleImport()}
          >
            {t("relaySync.importConfirmBtn")}
          </Button>
        </div>
      </Card>
    </div>
  );

  if (typeof document !== "undefined" && document.body) {
    return createPortal(modal, document.body);
  }
  return modal;
}

export interface RelayBundleExportModalProps {
  open: boolean;
  onClose: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
  nodes: SelfHostedRelayNode[];
  initialSelectedIds?: string[] | null;
  onExportCode: (
    ids: string[],
    passphrase?: string | null
  ) => Promise<string>;
  onShowToast?: (msg: string) => void;
}

export function RelayBundleExportModal(props: RelayBundleExportModalProps) {
  const {
    open,
    onClose,
    t,
    nodes,
    initialSelectedIds,
    onExportCode,
    onShowToast,
  } = props;

  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [passphrase, setPassphrase] = useState("");
  const [busy, setBusy] = useState(false);
  const [generatedCode, setGeneratedCode] = useState("");

  useEffect(() => {
    if (!open) return;
    const init =
      initialSelectedIds && initialSelectedIds.length > 0
        ? initialSelectedIds
        : nodes.map((n) => n.id);
    setSelectedIds(init);
    setPassphrase("");
    setGeneratedCode("");
    setBusy(false);
  }, [open, initialSelectedIds, nodes]);

  if (!open) return null;

  const toggleId = (id: string) => {
    setSelectedIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
    setGeneratedCode("");
  };

  const handleCopyExport = async (encrypted: boolean) => {
    if (selectedIds.length === 0 || busy) return;
    if (encrypted && !passphrase.trim()) return;
    setBusy(true);
    try {
      const code = await onExportCode(
        selectedIds,
        encrypted ? passphrase.trim() : null
      );
      setGeneratedCode(code);
      const copied = await copyTextSafe(code);
      if (copied) {
        onShowToast?.(
          t(
            encrypted
              ? "relaySync.encryptedCodeCopiedToast"
              : "relayDeploy.quickCodeCopiedToast"
          )
        );
      }
    } catch (err) {
      onShowToast?.(String(err));
    } finally {
      setBusy(false);
    }
  };

  const modal = (
    <div
      className="kr-modal-backdrop"
      onClick={() => {
        if (!busy) onClose();
      }}
    >
      <Card
        className="ku-node-modal p-5" role="dialog" aria-modal="true" aria-label={t("relaySync.exportModalTitle")}
        style={{
          width: "100%",
          maxWidth: 490,
          maxHeight: "90vh",
          overflowY: "auto",
          padding: 18,
          display: "flex",
          flexDirection: "column",
          gap: 11,
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
          }}
        >
          <div style={{ fontSize: 15, fontWeight: 700 }}>
            {t("relaySync.exportModalTitle")}
          </div>
          <Button
            type="button"
            variant="outline" size="sm"
            disabled={busy}
            onClick={onClose}
          >
            {t("relayDeploy.doneBtn")}
          </Button>
        </div>

        <div style={{ fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.5 }}>
          {t("relaySync.exportModalDesc")}
        </div>

        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: 6,
            maxHeight: 160,
            overflowY: "auto",
            padding: "8px 10px",
            borderRadius: 9,
            background: "var(--bg-elevated)",
            border: "1px solid var(--border-subtle)",
          }}
        >
          {nodes.map((node) => (
            <label
              key={node.id}
              style={{
                display: "flex",
                alignItems: "center",
                gap: 8,
                fontSize: 12,
                cursor: "pointer",
                userSelect: "none",
              }}
            >
              <Checkbox
                checked={selectedIds.includes(node.id)}
                onCheckedChange={() => toggleId(node.id)}
              />
              <span style={{ fontWeight: 600, color: "var(--text-strong)" }}>
                {node.name}
              </span>
              <span
                style={{
                  fontSize: 11,
                  color: "var(--text-muted)",
                  fontFamily: "ui-monospace, SFMono-Regular, monospace",
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
              >
                {node.ws_url}
              </span>
            </label>
          ))}
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
          <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-strong)" }}>
            {t("relaySync.exportPassphraseLabel")}
          </span>
          <Input
            type="password"
            value={passphrase}
            onChange={(e) => {
              setPassphrase(e.target.value);
              setGeneratedCode("");
            }}
            placeholder={t("relaySync.passphrasePlaceholder")}
          />
        </div>

        {generatedCode && (
          <div
            style={{
              padding: "8px 10px",
              borderRadius: 8,
              background: "var(--bg-elevated)",
              border: "1px solid var(--accent-border)",
              fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
              fontSize: 11,
              color: "var(--text-secondary)",
              wordBreak: "break-all",
              maxHeight: 84,
              overflowY: "auto",
              userSelect: "all",
            }}
          >
            {generatedCode}
          </div>
        )}

        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          <Button
            type="button"
            size="sm"
            disabled={busy || selectedIds.length === 0 || !passphrase.trim()}
            onClick={() => void handleCopyExport(true)}
          >
            {t("relayDeploy.copyEncryptedEnc1Btn")}
          </Button>
          <Button
            type="button"
            variant="outline" size="sm"
            disabled={busy || selectedIds.length === 0}
            onClick={() => void handleCopyExport(false)}
          >
            {t("relayDeploy.copyQuickV1Btn")}
          </Button>
        </div>
      </Card>
    </div>
  );

  if (typeof document !== "undefined" && document.body) {
    return createPortal(modal, document.body);
  }
  return modal;
}
