import { ExternalLink } from "lucide-react";
import { Button } from "@/components/ui/button";
import { forwardRef, useCallback, useEffect, useImperativeHandle, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { listenHostEvent, remoteApi } from "../api/remote";
import type {
  AccountSessionView,
  AppSsoChallengeView,
  PublicOAuthProviderBrief,
} from "../types/remote";
import { OAuthProviderIcon } from "./OAuthProviderIcon";

export interface ControlCenterSsoSectionHandle {
  startBrowserLogin: (providerHint?: string, authScope?: string) => void;
}

interface ControlCenterSsoSectionProps {
  t: (key: string, vars?: Record<string, string | number>) => string;
  cloudUrl?: string | null;
  showDivider?: boolean;
  onShowToast: (msg: string) => void;
  onSuccess: (session: AccountSessionView, trustMode: string, ticketId?: string) => void;
}

async function copyTextSafe(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall back to execCommand below for restricted mobile WebViews.
    }
  }
  if (typeof document !== "undefined") {
    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.setAttribute("readonly", "true");
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      ta.style.pointerEvents = "none";
      document.body.appendChild(ta);
      ta.focus();
      ta.select();
      const ok = document.execCommand("copy");
      document.body.removeChild(ta);
      return ok;
    } catch {
      return false;
    }
  }
  return false;
}

export const ControlCenterSsoSection = forwardRef<
  ControlCenterSsoSectionHandle,
  ControlCenterSsoSectionProps
>(function ControlCenterSsoSection(
  { t, cloudUrl, showDivider = true, onShowToast, onSuccess },
  ref
) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [providers, setProviders] = useState<PublicOAuthProviderBrief[]>([]);
  const [challenge, setChallenge] = useState<AppSsoChallengeView | null>(null);
  const [startingCode, setStartingCode] = useState<string | null>(null);
  const [copyConfirmOpen, setCopyConfirmOpen] = useState(false);

  const onSuccessRef = useRef(onSuccess);
  onSuccessRef.current = onSuccess;
  const onShowToastRef = useRef(onShowToast);
  onShowToastRef.current = onShowToast;
  const pollInFlightRef = useRef(false);
  const completedTicketRef = useRef<string>("");

  useEffect(() => {
    let cancelled = false;
    void remoteApi
      .listControlOAuthProviders(cloudUrl)
      .then((list) => {
        if (!cancelled) {
          setProviders(Array.isArray(list) ? list : []);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [cloudUrl]);

  useEffect(() => {
    return () => {
      if (!completedTicketRef.current) {
        void remoteApi.cancelControlAppSsoLogin().catch(() => {});
      }
    };
  }, []);

  const ticketId = challenge?.ticket_id ?? "";
  const ticketStatus = challenge?.status ?? "";

  useEffect(() => {
    if (!ticketId || ticketStatus !== "pending") return;
    let cancelled = false;
    pollInFlightRef.current = false;

    const finishApproved = (res: AppSsoChallengeView) => {
      if (!res.session || completedTicketRef.current === res.ticket_id) return;
      completedTicketRef.current = res.ticket_id;
      setCopyConfirmOpen(false);
      setChallenge(null);
      onSuccessRef.current(res.session, res.trust_mode, res.ticket_id);
    };

    const pollNow = () => {
      if (cancelled || pollInFlightRef.current || completedTicketRef.current === ticketId) {
        return;
      }
      pollInFlightRef.current = true;
      void remoteApi
        .pollControlAppSsoLogin(ticketId)
        .then((res) => {
          if (cancelled) return;
          if (res.status === "approved" && res.session) {
            finishApproved(res);
          } else if (res.status === "expired" || res.status === "cancelled") {
            setCopyConfirmOpen(false);
            setChallenge(res);
          }
        })
        .catch(() => {})
        .finally(() => {
          pollInFlightRef.current = false;
        });
    };

    const onVisibilityChange = () => {
      if (typeof document === "undefined" || document.visibilityState === "visible") {
        pollNow();
      }
    };

    const timer = window.setInterval(pollNow, 1100);
    window.addEventListener("focus", pollNow);
    window.addEventListener("pageshow", pollNow);
    document.addEventListener("visibilitychange", onVisibilityChange);

    let unlistenWakeup: (() => void) | undefined;
    let unlistenApproved: (() => void) | undefined;
    void listenHostEvent("app-sso-wakeup", () => {
      pollNow();
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenWakeup = fn;
      })
      .catch(() => {});
    void listenHostEvent<AppSsoChallengeView>("account-sso-approved", (ev) => {
      if (cancelled) return;
      const res = ev.payload;
      if (res && res.ticket_id === ticketId && res.status === "approved" && res.session) {
        finishApproved(res);
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenApproved = fn;
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      window.clearInterval(timer);
      window.removeEventListener("focus", pollNow);
      window.removeEventListener("pageshow", pollNow);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      unlistenWakeup?.();
      unlistenApproved?.();
    };
  }, [ticketId, ticketStatus]);

  const handleStart = useCallback(
    (providerHint?: string, authScope?: string) => {
      const tag = authScope
        ? `${authScope}:${providerHint || "__control__"}`
        : providerHint || "__control__";
      completedTicketRef.current = "";
      setCopyConfirmOpen(false);
      setStartingCode(tag);
      containerRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
      void remoteApi
        .startControlAppSsoLogin(providerHint ?? null, cloudUrl, authScope ?? null)
        .then((res) => {
          setChallenge(res);
          if (res.oauth_providers && res.oauth_providers.length > 0 && !authScope) {
            setProviders(res.oauth_providers);
          }
        })
        .catch((err) => {
          onShowToastRef.current(String(err));
        })
        .finally(() => {
          setStartingCode(null);
        });
    },
    [cloudUrl]
  );

  useImperativeHandle(
    ref,
    () => ({
      startBrowserLogin: (providerHint?: string, authScope?: string) => {
        handleStart(providerHint, authScope);
      },
    }),
    [handleStart]
  );

  if (challenge && challenge.status === "pending") {
    return (
      <>
        <div
          ref={containerRef}
          style={{
            padding: "12px",
            borderRadius: 10,
            background: "var(--bg-elevated)",
            border: "1px solid var(--accent-border, var(--border-subtle))",
            display: "flex",
            flexDirection: "column",
            gap: 8,
          }}
        >
          <div style={{ fontSize: 11.5, color: "var(--text-secondary)", textAlign: "center" }}>
            {t("app.ssoPairCodeHint")}
          </div>
          <div
            style={{
              fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
              fontSize: 22,
              fontWeight: 800,
              letterSpacing: "0.14em",
              textAlign: "center",
              color: "var(--text-primary)",
              padding: "4px 0",
            }}
          >
            {challenge.verification_code}
          </div>
          <div style={{ fontSize: 11.5, color: "var(--text-muted)", textAlign: "center", lineHeight: 1.5 }}>
            {t("app.ssoWaitingBrowserDesc")}
          </div>
          <div
            style={{
              padding: "7px 10px",
              borderRadius: 8,
              background: "rgba(239, 68, 68, 0.14)",
              border: "1px solid rgba(239, 68, 68, 0.48)",
              color: "var(--danger-text, #dc2626)",
              fontSize: 11.5,
              fontWeight: 700,
              textAlign: "center",
              lineHeight: 1.45,
            }}
          >
            {t("app.ssoCopyLinkRiskHint")}
          </div>
          <div style={{ display: "flex", gap: 6, marginTop: 2 }}>
            <Button
              type="button"
              size="sm"
              style={{ flex: 1, fontSize: 12 }}
              onClick={() => {
                void remoteApi
                  .openExternalUrl(challenge.authorize_url)
                  .catch((e) => onShowToast(String(e)));
              }}
            >
              {t("app.ssoReopenBrowserBtn")}
            </Button>
            <Button
              type="button"
              variant="outline" size="sm"
              style={{ fontSize: 12 }}
              onClick={() => {
                setCopyConfirmOpen(true);
              }}
            >
              {t("app.ssoCopyLinkBtn")}
            </Button>
            <Button
              type="button"
              variant="outline" size="sm"
              style={{ fontSize: 12 }}
              onClick={() => {
                setCopyConfirmOpen(false);
                setChallenge(null);
                void remoteApi.cancelControlAppSsoLogin().catch(() => {});
              }}
            >
              {t("app.cancel")}
            </Button>
          </div>
        </div>

        {copyConfirmOpen &&
          typeof document !== "undefined" &&
          createPortal(
            <div
              className="kr-modal-backdrop"
              style={{ zIndex: 92 }}
              onClick={() => setCopyConfirmOpen(false)}
            >
              <div
                className="kr-modal"
                role="alertdialog"
                aria-modal="true"
                onClick={(e) => e.stopPropagation()}
                style={{
                  width: "min(390px, 100%)",
                  border: "1.5px solid rgba(239, 68, 68, 0.65)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 12,
                }}
              >
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    gap: 8,
                    fontSize: 15,
                    fontWeight: 800,
                    color: "var(--danger-text, #dc2626)",
                  }}
                >
                  <span aria-hidden="true">⚠️</span>
                  <span>{t("app.ssoCopyLinkConfirmTitle")}</span>
                </div>
                <div
                  style={{
                    padding: "11px 12px",
                    borderRadius: 10,
                    background: "rgba(239, 68, 68, 0.14)",
                    border: "1px solid rgba(239, 68, 68, 0.5)",
                    color: "var(--danger-text, #dc2626)",
                    fontSize: 13,
                    fontWeight: 700,
                    lineHeight: 1.55,
                  }}
                >
                  {t("app.ssoCopyLinkConfirmDesc")}
                </div>
                <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 2 }}>
                  <Button
                    type="button"
                    variant="outline" size="sm"
                    onClick={() => setCopyConfirmOpen(false)}
                  >
                    {t("app.cancel")}
                  </Button>
                  <Button
                    type="button"
                    variant="outline" size="sm" className="text-destructive hover:text-destructive"
                    style={{ fontWeight: 700 }}
                    onClick={() => {
                      const url = challenge.authorize_url;
                      setCopyConfirmOpen(false);
                      void copyTextSafe(url).then((ok) => {
                        if (ok) {
                          onShowToast(t("app.ssoLinkCopiedToast"));
                        }
                      });
                    }}
                  >
                    {t("app.ssoCopyLinkConfirmBtn")}
                  </Button>
                </div>
              </div>
            </div>,
            document.body
          )}
      </>
    );
  }

  return (
    <div ref={containerRef} className="ku-sso-options">
      <div
        style={{
          fontSize: 11.5,
          fontWeight: 600,
          color: "var(--text-secondary)",
          lineHeight: 1.35,
        }}
      >
        {t("desk.accountSSOTitle")}
      </div>
      <div className="flex flex-wrap items-center gap-2" role="group" aria-label={t("desk.accountSSOTitle")}>
        <Button
          type="button"
          variant="outline" size="sm" className="h-auto min-h-9 flex-1 whitespace-normal"
          disabled={startingCode !== null}
          title={t("app.ssoControlCenterBtn")}
          onClick={() => handleStart(undefined)}
        >
          {startingCode === "__control__"
            ? t("app.ssoOpeningBrowser")
            : <>{t("app.ssoBrowserLoginBtn")}<ExternalLink aria-hidden="true" /></>}
        </Button>

        <Button
          type="button"
          variant="outline" size="sm" className="h-auto min-h-9 flex-1 whitespace-normal"
          disabled={startingCode !== null}
          title={t("app.ssoVmControlCenterBtn")}
          onClick={() => handleStart(undefined, "kukuvm")}
        >
          {startingCode === "kukuvm:__control__"
            ? t("app.ssoOpeningBrowser")
            : <>{t("desk.accountVm")}<ExternalLink aria-hidden="true" /></>}
        </Button>
      </div>
      {providers.length > 0 && (
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fit, minmax(112px, 1fr))",
            gap: 6,
          }}
        >
          {providers.map((p) => (
            <Button
              key={p.provider_code}
              type="button"
              variant="outline" size="sm"
              style={{
                justifyContent: "center",
                gap: 6,
                fontSize: 12,
                minHeight: 32,
              }}
              disabled={startingCode !== null}
              onClick={() => handleStart(p.provider_code)}
            >
              <OAuthProviderIcon
                providerCode={p.provider_code}
                displayName={p.display_name}
                iconUrl={p.icon_url}
                size={15}
              />
              <span>{p.display_name}</span>
            </Button>
          ))}
        </div>
      )}

      {showDivider && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            margin: "2px 0",
            fontSize: 11,
            color: "var(--text-muted)",
          }}
        >
          <span style={{ flex: 1, height: 1, background: "var(--border-subtle)" }} />
          <span>{t("app.ssoOrEmailDivider")}</span>
          <span style={{ flex: 1, height: 1, background: "var(--border-subtle)" }} />
        </div>
      )}
    </div>
  );
});
