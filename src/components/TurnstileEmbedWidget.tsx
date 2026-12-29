import { Button } from "@/components/ui/button";
import { ExternalLink, RefreshCw } from "lucide-react";
import { forwardRef, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { normalizeLocaleCode } from "../i18n/localeUtils";

const TURNSTILE_LANG_MAP: Record<string, string> = {
  en: "en",
  "zh-CN": "zh-cn",
  ja: "ja",
  es: "es",
  de: "de",
  "pt-BR": "pt-br",
  ru: "ru",
  ko: "ko",
  "zh-TW": "zh-tw",
  fr: "fr",
};

export type TurnstileEmbedAction = "login" | "login_code" | "register" | "email_code" | "auth";

export interface TurnstileEmbedWidgetHandle {
  reset: () => void;
}

interface TurnstileEmbedWidgetProps {
  embedUrl: string;
  action: TurnstileEmbedAction;
  theme: "dark" | "light";
  language: string;
  token: string;
  disabled?: boolean;
  t: (key: string, params?: Record<string, string | number>) => string;
  onTokenChange: (token: string) => void;
  onFallbackBrowserLogin?: () => void;
  fallbackBrowserLoginLabel?: string;
}

function parseSafeEmbedOrigin(rawUrl: string): string | null {
  try {
    const parsed = new URL(rawUrl.trim());
    if (parsed.protocol === "https:") {
      return parsed.origin;
    }
    if (
      parsed.protocol === "http:" &&
      (parsed.hostname === "127.0.0.1" ||
        parsed.hostname === "localhost" ||
        parsed.hostname === "::1" ||
        parsed.hostname === "[::1]")
    ) {
      return parsed.origin;
    }
    return null;
  } catch {
    return null;
  }
}

export const TurnstileEmbedWidget = forwardRef<
  TurnstileEmbedWidgetHandle,
  TurnstileEmbedWidgetProps
>(function TurnstileEmbedWidget(
  {
    embedUrl,
    action,
    theme,
    language,
    token,
    disabled = false,
    t,
    onTokenChange,
    onFallbackBrowserLogin,
    fallbackBrowserLoginLabel,
  },
  ref
) {
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const onTokenChangeRef = useRef(onTokenChange);
  onTokenChangeRef.current = onTokenChange;
  const tRef = useRef(t);
  tRef.current = t;

  const [mountNonce, setMountNonce] = useState(0);
  const [frameHeight, setFrameHeight] = useState(72);
  const [loading, setLoading] = useState(true);
  const [errorMsg, setErrorMsg] = useState("");
  const [hintKind, setHintKind] = useState<"" | "stalled" | "expired">("");
  const [iframeReady, setIframeReady] = useState(false);

  const instanceId = useMemo(
    () => `ts_${Math.random().toString(36).slice(2, 10)}_${mountNonce}`,
    [mountNonce]
  );

  const expectedOrigin = useMemo(() => parseSafeEmbedOrigin(embedUrl), [embedUrl]);

  const turnstileLang = TURNSTILE_LANG_MAP[normalizeLocaleCode(language)] ?? "en";

  const iframeSrc = useMemo(() => {
    if (!expectedOrigin) return "";
    try {
      const url = new URL(embedUrl.trim());
      url.searchParams.set("action", action);
      url.searchParams.set("theme", theme);
      url.searchParams.set("lang", turnstileLang);
      url.searchParams.set("instance", instanceId);
      url.searchParams.set("_r", String(mountNonce));
      return url.toString();
    } catch {
      return "";
    }
  }, [embedUrl, expectedOrigin, action, theme, turnstileLang, instanceId, mountNonce]);

  const remount = () => {
    onTokenChangeRef.current("");
    setErrorMsg("");
    setHintKind("");
    setLoading(true);
    setIframeReady(false);
    setFrameHeight(72);
    setMountNonce((n) => n + 1);
  };

  useImperativeHandle(ref, () => ({
    reset: () => {
      onTokenChangeRef.current("");
      if (!iframeReady || errorMsg || !expectedOrigin || !iframeRef.current?.contentWindow) {
        remount();
        return;
      }
      setErrorMsg("");
      setHintKind("");
      try {
        iframeRef.current.contentWindow.postMessage(
          { type: "kuku-turnstile-cmd", instance: instanceId, cmd: "reset" },
          expectedOrigin
        );
      } catch {
        remount();
      }
    },
  }));

  useEffect(() => {
    onTokenChangeRef.current("");
    setErrorMsg("");
    setHintKind("");
    setLoading(Boolean(iframeSrc));
    setIframeReady(false);
    setFrameHeight(72);
  }, [iframeSrc]);

  useEffect(() => {
    if (!iframeSrc || !expectedOrigin) {
      setLoading(false);
      if (embedUrl.trim()) {
        setErrorMsg(tRef.current("app.turnstileLoadFailed"));
      }
      return;
    }

    let settled = false;
    let verified = false;
    let stallTimerId: number | null = null;
    const clearStallTimer = () => {
      if (stallTimerId !== null) {
        window.clearTimeout(stallTimerId);
        stallTimerId = null;
      }
    };
    const timeoutId = window.setTimeout(() => {
      if (!settled) {
        setLoading(false);
        setErrorMsg(tRef.current("app.turnstileLoadFailed"));
      }
    }, 15_000);

    const onMessage = (ev: MessageEvent) => {
      if (ev.origin !== expectedOrigin) return;
      if (!iframeRef.current || ev.source !== iframeRef.current.contentWindow) return;
      const data = ev.data as {
        type?: string;
        instance?: string;
        event?: string;
        token?: string;
        code?: string;
        height?: number;
      } | null;
      if (!data || data.type !== "kuku-turnstile" || data.instance !== instanceId) return;

      switch (data.event) {
        case "ready":
          settled = true;
          window.clearTimeout(timeoutId);
          setLoading(false);
          setErrorMsg("");
          setIframeReady(true);
          if (!verified) {
            clearStallTimer();
            stallTimerId = window.setTimeout(() => {
              if (!verified) {
                setHintKind((prev) => (prev === "expired" ? prev : "stalled"));
              }
            }, 10_000);
          }
          break;
        case "resize":
          if (typeof data.height === "number" && Number.isFinite(data.height)) {
            setFrameHeight(Math.max(68, Math.min(420, Math.ceil(data.height))));
          }
          break;
        case "verified":
          settled = true;
          verified = true;
          window.clearTimeout(timeoutId);
          clearStallTimer();
          setLoading(false);
          setErrorMsg("");
          setHintKind("");
          setIframeReady(true);
          onTokenChangeRef.current(typeof data.token === "string" ? data.token.trim() : "");
          break;
        case "expired":
          verified = false;
          clearStallTimer();
          onTokenChangeRef.current("");
          setHintKind("expired");
          break;
        case "error": {
          settled = true;
          verified = false;
          window.clearTimeout(timeoutId);
          clearStallTimer();
          setLoading(false);
          setHintKind("");
          onTokenChangeRef.current("");
          const errCode = typeof data.code === "string" && data.code.trim() ? data.code.trim() : "turnstile_error";
          setErrorMsg(
            errCode === "script_load_failed" || errCode === "script_unavailable"
              ? tRef.current("app.turnstileLoadFailed")
              : tRef.current("app.turnstileWidgetError", { code: errCode })
          );
          break;
        }
        default:
          break;
      }
    };

    window.addEventListener("message", onMessage);
    return () => {
      window.clearTimeout(timeoutId);
      clearStallTimer();
      window.removeEventListener("message", onMessage);
    };
  }, [iframeSrc, expectedOrigin, instanceId, embedUrl]);

  if (!embedUrl.trim()) {
    return null;
  }

  return (
    <div
      style={{
        width: "100%",
        opacity: disabled ? 0.65 : 1,
        pointerEvents: disabled ? "none" : "auto",
      }}
    >
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
          marginBottom: 6,
          flexWrap: "wrap",
        }}
      >
        <span style={{ fontSize: 13, fontWeight: 500 }}>{t("app.turnstileLabel")}</span>
        <div style={{ display: "inline-flex", alignItems: "center", gap: 8, marginLeft: "auto" }}>
          {token ? (
            <span style={{ fontSize: 12, fontWeight: 600, color: "#10b981" }}>
              {t("app.turnstileVerified")}
            </span>
          ) : loading ? (
            <span style={{ fontSize: 12, color: "var(--muted-foreground)" }}>
              {t("app.turnstileLoading")}
            </span>
          ) : null}
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-6 px-2 text-xs gap-1"
            disabled={disabled}
            onClick={remount}
            aria-label={t("app.turnstileRefresh")}
          >
            <RefreshCw className="size-3" />
            <span>{t("app.turnstileRefresh")}</span>
          </Button>
        </div>
      </div>

      {!errorMsg && !token && hintKind && (
        <div
          role="status"
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            flexWrap: "wrap",
            gap: 8,
            marginBottom: 8,
            padding: "8px 10px",
            borderRadius: 8,
            border: "1px solid color-mix(in srgb, #f59e0b 35%, var(--border))",
            background: "color-mix(in srgb, #f59e0b 8%, var(--background))",
            fontSize: 12,
            color: "var(--muted-foreground)",
          }}
        >
          <span style={{ flex: "1 1 180px", lineHeight: 1.45 }}>
            {hintKind === "expired"
              ? t("app.turnstileExpiredHint")
              : t("app.turnstileStalledHint")}
          </span>
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexShrink: 0, flexWrap: "wrap" }}>
            {onFallbackBrowserLogin && (
              <Button
                type="button"
                size="sm"
                className="h-7 px-2.5 text-xs gap-1.5"
                disabled={disabled}
                onClick={onFallbackBrowserLogin}
              >
                <ExternalLink className="size-3.5" aria-hidden="true" />
                <span>{fallbackBrowserLoginLabel || t("app.turnstileFallbackBrowserLoginBtn")}</span>
              </Button>
            )}
            <Button
              type="button"
              variant="link"
              size="sm"
              className="h-auto px-0 text-xs shrink-0"
              disabled={disabled}
              onClick={remount}
            >
              {t("app.turnstileRefresh")}
            </Button>
          </div>
        </div>
      )}

      {errorMsg && (
        <div
          role="alert"
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            flexWrap: "wrap",
            gap: 8,
            marginBottom: 8,
            padding: "8px 10px",
            borderRadius: 8,
            border: "1px solid color-mix(in srgb, #ef4444 35%, var(--border))",
            background: "color-mix(in srgb, #ef4444 8%, var(--background))",
            fontSize: 12,
            color: "#ef4444",
          }}
        >
          <span style={{ flex: "1 1 180px", lineHeight: 1.45 }}>{errorMsg}</span>
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexShrink: 0, flexWrap: "wrap" }}>
            {onFallbackBrowserLogin && (
              <Button
                type="button"
                size="sm"
                className="h-7 px-2.5 text-xs gap-1.5"
                disabled={disabled}
                onClick={onFallbackBrowserLogin}
              >
                <ExternalLink className="size-3.5" aria-hidden="true" />
                <span>{fallbackBrowserLoginLabel || t("app.turnstileFallbackBrowserLoginBtn")}</span>
              </Button>
            )}
            <Button type="button" variant="link" size="sm" className="h-auto px-0 text-xs" onClick={remount}>
              {t("app.turnstileRetry")}
            </Button>
          </div>
        </div>
      )}

      {iframeSrc && (
        <iframe
          key={`${instanceId}:${action}:${theme}:${turnstileLang}`}
          ref={iframeRef}
          src={iframeSrc}
          title={t("app.turnstileLabel")}
          referrerPolicy="strict-origin-when-cross-origin"
          onError={() => {
            setLoading(false);
            setHintKind("");
            setErrorMsg(tRef.current("app.turnstileLoadFailed"));
          }}
          style={{
            width: "100%",
            height: `${frameHeight}px`,
            border: 0,
            background: "transparent",
            display: "block",
            colorScheme: theme,
          }}
        />
      )}
    </div>
  );
});
