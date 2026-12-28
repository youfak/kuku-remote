import { useMemo, useState } from "react";
import { Copy, KeyRound, RefreshCw, ShieldCheck } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { copyTextSafe } from "../api/remote";
import { useI18n } from "../i18n";
import type {
  HostTotpConfirmView,
  HostTotpMode,
  HostTotpRecoveryCodesView,
  HostTotpSetupView,
  HostTotpStatusView,
} from "../types/remote";
import { localizeRemoteError } from "../utils/errorLocalizer";
import { buildQrSvgPath, encodeQrMatrix } from "../utils/qrCodeSvg";

export interface HostConnectionTotpPanelProps {
  status: HostTotpStatusView | null;
  hasStaticPin: boolean;
  loading?: boolean;
  onRefresh: () => Promise<void>;
  onSetup: (currentPassword?: string | null) => Promise<HostTotpSetupView>;
  onConfirm: (code: string, mode?: HostTotpMode | null) => Promise<HostTotpConfirmView>;
  onDisable: (opts: {
    currentPassword?: string | null;
    code?: string | null;
    recoveryCode?: string | null;
  }) => Promise<HostTotpStatusView>;
  onRegenerateRecovery: (code: string) => Promise<HostTotpRecoveryCodesView>;
  onUpdatePolicy: (opts: {
    mode?: HostTotpMode | null;
    requireTotpForTrusted?: boolean | null;
    requireTotpEvenWithPiv?: boolean | null;
    requireTotpForSameAccount?: boolean | null;
  }) => Promise<HostTotpStatusView>;
  onCopySecret?: (secret: string) => Promise<void> | void;
}

/**
 * Per-host 100% offline local Authenticator TOTP management panel (`docs/32`).
 * Renders QR codes strictly in-browser via zero-dependency `qrCodeSvg.ts`.
 */
export function HostConnectionTotpPanel({
  status,
  hasStaticPin,
  loading = false,
  onRefresh,
  onSetup,
  onConfirm,
  onDisable,
  onRegenerateRecovery,
  onUpdatePolicy,
  onCopySecret,
}: HostConnectionTotpPanelProps) {
  const { t } = useI18n();
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const [setupPassword, setSetupPassword] = useState("");
  const [setupData, setSetupData] = useState<HostTotpSetupView | null>(null);
  const [setupMode, setSetupMode] = useState<HostTotpMode>("totp_only");
  const [confirmCode, setConfirmCode] = useState("");
  const [recoveryCodes, setRecoveryCodes] = useState<string[] | null>(null);
  const [regenCode, setRegenCode] = useState("");
  const [disablePassword, setDisablePassword] = useState("");
  const [disableCode, setDisableCode] = useState("");
  const [disableUseRecovery, setDisableUseRecovery] = useState(false);

  const isEnabled = Boolean(status?.enabled);
  const activeMode: HostTotpMode =
    status?.mode && status.mode !== "off" ? status.mode : "totp_only";

  const qrSvg = useMemo(() => {
    if (!setupData?.otpauth_uri) return null;
    try {
      const matrix = encodeQrMatrix(setupData.otpauth_uri);
      const { viewBoxSize, pathData } = buildQrSvgPath(matrix);
      return { size: viewBoxSize, path: pathData };
    } catch {
      return null;
    }
  }, [setupData?.otpauth_uri]);

  const badgeLabel = loading
    ? t("hostTotp.loading")
    : !isEnabled
      ? t("hostTotp.badgeOff")
      : activeMode === "password_and_totp"
        ? t("hostTotp.badgePasswordAndTotp")
        : t("hostTotp.badgeTotpOnly");

  const handleStartSetup = async () => {
    setBusy(true);
    setErr(null);
    setMsg(null);
    try {
      const data = await onSetup(setupPassword.trim() || null);
      setSetupData(data);
      setSetupMode("totp_only");
      setConfirmCode("");
      setSetupPassword("");
    } catch (e) {
      setErr(localizeRemoteError(e, t));
    } finally {
      setBusy(false);
    }
  };

  const handleConfirm = async () => {
    setBusy(true);
    setErr(null);
    setMsg(null);
    try {
      const res = await onConfirm(confirmCode.trim(), setupMode);
      setRecoveryCodes(res.recovery_codes);
      setSetupData(null);
      setConfirmCode("");
      setMsg(t("hostTotp.enabledMsg"));
      await onRefresh();
    } catch (e) {
      setErr(localizeRemoteError(e, t));
    } finally {
      setBusy(false);
    }
  };

  const handleCopySecret = async () => {
    if (!setupData?.secret_base32) return;
    try {
      if (onCopySecret) {
        await onCopySecret(setupData.secret_base32);
      } else {
        const ok = await copyTextSafe(setupData.secret_base32);
        if (!ok) {
          setErr(t("hostTotp.copyFailErr"));
          return;
        }
      }
      setErr(null);
      setMsg(t("hostTotp.secretCopiedMsg"));
    } catch {
      setErr(t("hostTotp.copyFailErr"));
    }
  };

  const handleCopyRecoveryCodes = async () => {
    if (!recoveryCodes?.length) return;
    const ok = await copyTextSafe(recoveryCodes.join("\n"));
    if (ok) {
      setErr(null);
      setMsg(t("hostTotp.copiedMsg"));
    } else {
      setErr(t("hostTotp.copyFailErr"));
    }
  };

  const handlePolicyPatch = async (opts: {
    mode?: HostTotpMode | null;
    requireTotpForTrusted?: boolean | null;
    requireTotpEvenWithPiv?: boolean | null;
    requireTotpForSameAccount?: boolean | null;
  }) => {
    setBusy(true);
    setErr(null);
    setMsg(null);
    try {
      await onUpdatePolicy(opts);
      setMsg(t("hostTotp.policyUpdatedMsg"));
      await onRefresh();
    } catch (e) {
      setErr(localizeRemoteError(e, t));
    } finally {
      setBusy(false);
    }
  };

  const handleRegenerate = async () => {
    setBusy(true);
    setErr(null);
    setMsg(null);
    try {
      const res = await onRegenerateRecovery(regenCode.trim());
      setRecoveryCodes(res.recovery_codes);
      setRegenCode("");
      setMsg(t("hostTotp.regeneratedMsg"));
      await onRefresh();
    } catch (e) {
      setErr(localizeRemoteError(e, t));
    } finally {
      setBusy(false);
    }
  };

  const handleDisable = async () => {
    setBusy(true);
    setErr(null);
    setMsg(null);
    try {
      await onDisable({
        currentPassword: disablePassword.trim() || null,
        code: disableUseRecovery ? null : disableCode.trim() || null,
        recoveryCode: disableUseRecovery ? disableCode.trim() || null : null,
      });
      setDisablePassword("");
      setDisableCode("");
      setDisableUseRecovery(false);
      setRecoveryCodes(null);
      setMsg(t("hostTotp.disabledMsg"));
      await onRefresh();
    } catch (e) {
      setErr(localizeRemoteError(e, t));
    } finally {
      setBusy(false);
    }
  };

  const disableReady =
    disableCode.trim().length > 0 && (!hasStaticPin || disablePassword.trim().length > 0);

  return (
    <div
      style={{
        borderTop: "1px solid var(--border-subtle)",
        paddingTop: 10,
        display: "flex",
        flexDirection: "column",
        gap: 10,
      }}
    >
      <div
        style={{
          display: "flex",
          alignItems: "flex-start",
          justifyContent: "space-between",
          gap: 10,
          flexWrap: "wrap",
        }}
      >
        <div style={{ minWidth: 0, flex: "1 1 220px" }}>
          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: 6,
              fontSize: 12.5,
              fontWeight: 700,
              color: "var(--text-strong)",
            }}
          >
            <ShieldCheck className="size-3.5" style={{ flexShrink: 0 }} />
            <span>{t("hostTotp.title")}</span>
          </div>
          <div
            style={{
              fontSize: 11,
              color: "var(--text-muted)",
              marginTop: 2,
              lineHeight: 1.45,
            }}
          >
            {t("hostTotp.subtitle")}
          </div>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
          <Badge variant={isEnabled ? "default" : "secondary"}>{badgeLabel}</Badge>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={busy || loading}
            onClick={() => void onRefresh()}
            style={{ height: 24, minHeight: 24, width: 24, padding: 0 }}
            aria-label={t("hostTotp.loading")}
          >
            <RefreshCw className="size-3" />
          </Button>
        </div>
      </div>

      {err && (
        <div
          role="alert"
          style={{
            padding: "8px 10px",
            borderRadius: 8,
            background: "rgba(239, 68, 68, 0.12)",
            border: "1px solid rgba(239, 68, 68, 0.32)",
            color: "#ef4444",
            fontSize: 11.5,
            lineHeight: 1.45,
          }}
        >
          {err}
        </div>
      )}

      {msg && (
        <div
          style={{
            padding: "8px 10px",
            borderRadius: 8,
            background: "rgba(16, 185, 129, 0.12)",
            border: "1px solid rgba(16, 185, 129, 0.32)",
            color: "var(--online-text, #10b981)",
            fontSize: 11.5,
            lineHeight: 1.45,
          }}
        >
          {msg}
        </div>
      )}

      {recoveryCodes && recoveryCodes.length > 0 && (
        <div
          style={{
            padding: 12,
            borderRadius: 9,
            border: "1px solid rgba(245, 158, 11, 0.45)",
            background: "rgba(245, 158, 11, 0.08)",
            display: "flex",
            flexDirection: "column",
            gap: 8,
          }}
        >
          <div style={{ fontSize: 11.5, fontWeight: 700, color: "#d97706", lineHeight: 1.4 }}>
            {t("hostTotp.recoveryWarning")}
          </div>
          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
              gap: 6,
              fontFamily: "ui-monospace, SFMono-Regular, monospace",
              fontSize: 12.5,
            }}
          >
            {recoveryCodes.map((code) => (
              <code
                key={code}
                className="select-text"
                style={{
                  padding: "4px 8px",
                  borderRadius: 6,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                  textAlign: "center",
                  userSelect: "text",
                  WebkitUserSelect: "text",
                }}
              >
                {code}
              </code>
            ))}
          </div>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            <Button type="button" variant="outline" size="sm" onClick={() => void handleCopyRecoveryCodes()}>
              <Copy className="size-3.5" />
              <span>{t("hostTotp.copyAllBtn")}</span>
            </Button>
            <Button type="button" size="sm" onClick={() => setRecoveryCodes(null)}>
              {t("hostTotp.savedBtn")}
            </Button>
          </div>
        </div>
      )}

      {!isEnabled && !setupData && (
        <div
          style={{
            padding: "10px 12px",
            borderRadius: 9,
            background: "var(--bg-elevated)",
            border: "1px solid var(--border-subtle)",
            display: "flex",
            flexDirection: "column",
            gap: 8,
          }}
        >
          {hasStaticPin && (
            <label style={{ display: "flex", flexDirection: "column", gap: 4 }}>
              <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                {t("hostTotp.currentPasswordLabel")}
              </span>
              <Input
                type="password"
                value={setupPassword}
                onChange={(e) => setSetupPassword(e.target.value)}
                placeholder={t("hostTotp.currentPasswordPlaceholder")}
                disabled={busy}
                autoComplete="current-password"
              />
            </label>
          )}
          <div style={{ display: "flex", justifyContent: "flex-start" }}>
            <Button
              type="button"
              size="sm"
              disabled={busy || loading || (hasStaticPin && !setupPassword.trim())}
              onClick={() => void handleStartSetup()}
            >
              <KeyRound className="size-3.5" />
              <span>{t("hostTotp.startSetupBtn")}</span>
            </Button>
          </div>
        </div>
      )}

      {setupData && (
        <div
          style={{
            padding: 12,
            borderRadius: 9,
            background: "var(--bg-elevated)",
            border: "1px solid var(--accent-border)",
            display: "flex",
            gap: 14,
            flexWrap: "wrap",
            alignItems: "flex-start",
          }}
        >
          {qrSvg && (
            <svg
              width={156}
              height={156}
              viewBox={`0 0 ${qrSvg.size} ${qrSvg.size}`}
              style={{
                background: "#ffffff",
                borderRadius: 8,
                padding: 4,
                flexShrink: 0,
              }}
              role="img"
              aria-label={t("hostTotp.qrAriaLabel")}
            >
              <path d={qrSvg.path} fill="#000000" />
            </svg>
          )}
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              gap: 8,
              flex: "1 1 220px",
              minWidth: 0,
            }}
          >
            <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
              {t("hostTotp.step1")}
            </div>
            <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
              <code
                className="select-text"
                style={{
                  fontFamily: "ui-monospace, SFMono-Regular, monospace",
                  fontSize: 12,
                  wordBreak: "break-all",
                  padding: "5px 8px",
                  borderRadius: 6,
                  background: "rgba(148, 163, 184, 0.14)",
                  border: "1px solid var(--border-subtle)",
                  flex: "1 1 160px",
                  userSelect: "text",
                  WebkitUserSelect: "text",
                }}
              >
                {setupData.secret_base32}
              </code>
              <Button type="button" variant="outline" size="sm" onClick={() => void handleCopySecret()}>
                <Copy className="size-3.5" />
                <span>{t("hostTotp.copySecretBtn")}</span>
              </Button>
            </div>
            <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
              {t("hostTotp.step2")}
            </div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
              {(["totp_only", "password_and_totp"] as const).map((mode) => (
                <Button
                  key={mode}
                  type="button"
                  size="sm"
                  variant={setupMode === mode ? "default" : "outline"}
                  disabled={busy}
                  onClick={() => setSetupMode(mode)}
                >
                  {mode === "password_and_totp"
                    ? t("hostTotp.badgePasswordAndTotp")
                    : t("hostTotp.badgeTotpOnly")}
                </Button>
              ))}
            </div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
              <Input
                type="text"
                inputMode="numeric"
                maxLength={6}
                value={confirmCode}
                onChange={(e) => setConfirmCode(e.target.value.replace(/\D/g, "").slice(0, 6))}
                placeholder={t("hostTotp.codePlaceholder")}
                disabled={busy}
                style={{
                  width: 132,
                  fontFamily: "ui-monospace, SFMono-Regular, monospace",
                  letterSpacing: "0.14em",
                }}
              />
              <Button
                type="button"
                size="sm"
                disabled={busy || confirmCode.length !== 6}
                onClick={() => void handleConfirm()}
              >
                {t("hostTotp.activateBtn")}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busy}
                onClick={() => {
                  setSetupData(null);
                  setConfirmCode("");
                }}
              >
                {t("hostTotp.cancelBtn")}
              </Button>
            </div>
          </div>
        </div>
      )}

      {isEnabled && (
        <div
          style={{
            padding: "10px 12px",
            borderRadius: 9,
            background: "var(--bg-elevated)",
            border: "1px solid var(--online-border, var(--border-subtle))",
            display: "flex",
            flexDirection: "column",
            gap: 10,
          }}
        >
          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            <div style={{ fontSize: 11.5, fontWeight: 700, color: "var(--text-strong)" }}>
              {t("hostTotp.modeLabel")}
            </div>
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(190px, 1fr))", gap: 6 }}>
              {(
                [
                  {
                    value: "totp_only" as const,
                    title: t("hostTotp.modeTotpOnly"),
                    desc: t("hostTotp.modeTotpOnlyDesc"),
                  },
                  {
                    value: "password_and_totp" as const,
                    title: t("hostTotp.modePasswordAndTotp"),
                    desc: t("hostTotp.modePasswordAndTotpDesc"),
                  },
                ]
              ).map((opt) => {
                const selected = activeMode === opt.value;
                return (
                  <button
                    key={opt.value}
                    type="button"
                    disabled={busy}
                    onClick={() => {
                      if (!selected) {
                        void handlePolicyPatch({ mode: opt.value });
                      }
                    }}
                    style={{
                      textAlign: "left",
                      padding: "8px 10px",
                      borderRadius: 8,
                      border: `1px solid ${selected ? "var(--accent-border)" : "var(--border-subtle)"}`,
                      background: selected ? "rgba(59, 130, 246, 0.10)" : "transparent",
                      cursor: busy ? "not-allowed" : "pointer",
                      display: "flex",
                      flexDirection: "column",
                      gap: 2,
                    }}
                  >
                    <span style={{ fontSize: 12, fontWeight: 700, color: "var(--text-strong)" }}>
                      {opt.title}
                    </span>
                    <span style={{ fontSize: 10.5, color: "var(--text-muted)", lineHeight: 1.4 }}>
                      {opt.desc}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>

          <label
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
              cursor: "pointer",
            }}
          >
            <div style={{ minWidth: 0 }}>
              <div style={{ fontSize: 12, fontWeight: 600, color: "var(--text-strong)" }}>
                {t("hostTotp.requireForSameAccountTitle")}
              </div>
              <div style={{ fontSize: 10.5, color: "var(--text-muted)", marginTop: 1, lineHeight: 1.4 }}>
                {t("hostTotp.requireForSameAccountDesc")}
              </div>
            </div>
            <Switch
              checked={Boolean(status?.require_totp_for_same_account)}
              disabled={busy}
              onCheckedChange={(checked) =>
                void handlePolicyPatch({ requireTotpForSameAccount: checked })
              }
            />
          </label>

          <label
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
              cursor: "pointer",
            }}
          >
            <div style={{ minWidth: 0 }}>
              <div style={{ fontSize: 12, fontWeight: 600, color: "var(--text-strong)" }}>
                {t("hostTotp.requireForTrustedTitle")}
              </div>
              <div style={{ fontSize: 10.5, color: "var(--text-muted)", marginTop: 1, lineHeight: 1.4 }}>
                {t("hostTotp.requireForTrustedDesc")}
              </div>
            </div>
            <Switch
              checked={Boolean(status?.require_totp_for_trusted)}
              disabled={busy}
              onCheckedChange={(checked) =>
                void handlePolicyPatch({ requireTotpForTrusted: checked })
              }
            />
          </label>

          <label
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
              cursor: "pointer",
            }}
          >
            <div style={{ minWidth: 0 }}>
              <div style={{ fontSize: 12, fontWeight: 600, color: "var(--text-strong)" }}>
                {t("hostTotp.requireWithPivTitle")}
              </div>
              <div style={{ fontSize: 10.5, color: "var(--text-muted)", marginTop: 1, lineHeight: 1.4 }}>
                {t("hostTotp.requireWithPivDesc")}
              </div>
            </div>
            <Switch
              checked={Boolean(status?.require_totp_even_with_piv)}
              disabled={busy}
              onCheckedChange={(checked) =>
                void handlePolicyPatch({ requireTotpEvenWithPiv: checked })
              }
            />
          </label>

          <div
            style={{
              borderTop: "1px solid var(--border-subtle)",
              paddingTop: 8,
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
              <span style={{ fontSize: 11.5, fontWeight: 600, color: "var(--text-strong)" }}>
                {t("hostTotp.regenTitle")}
              </span>
              <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                {t("hostTotp.recoveryRemaining", {
                  count: status?.recovery_codes_remaining ?? 0,
                })}
              </span>
            </div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
              <Input
                type="text"
                inputMode="numeric"
                maxLength={6}
                value={regenCode}
                onChange={(e) => setRegenCode(e.target.value.replace(/\D/g, "").slice(0, 6))}
                placeholder={t("hostTotp.codePlaceholder")}
                disabled={busy}
                style={{
                  width: 128,
                  fontFamily: "ui-monospace, SFMono-Regular, monospace",
                  letterSpacing: "0.12em",
                }}
              />
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busy || regenCode.length !== 6}
                onClick={() => void handleRegenerate()}
              >
                {t("hostTotp.regenBtn")}
              </Button>
            </div>
          </div>

          <div
            style={{
              borderTop: "1px solid var(--border-subtle)",
              paddingTop: 8,
              display: "flex",
              flexDirection: "column",
              gap: 6,
            }}
          >
            <div style={{ fontSize: 11.5, fontWeight: 600, color: "var(--text-strong)" }}>
              {t("hostTotp.disableTitle")}
            </div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
              {hasStaticPin && (
                <Input
                  type="password"
                  value={disablePassword}
                  onChange={(e) => setDisablePassword(e.target.value)}
                  placeholder={t("hostTotp.currentPasswordPlaceholder")}
                  disabled={busy}
                  style={{ flex: "1 1 150px", minWidth: 130 }}
                />
              )}
              <Input
                type="text"
                value={disableCode}
                onChange={(e) =>
                  setDisableCode(
                    disableUseRecovery
                      ? e.target.value.toUpperCase().slice(0, 12)
                      : e.target.value.replace(/\D/g, "").slice(0, 6)
                  )
                }
                placeholder={
                  disableUseRecovery
                    ? t("hostTotp.recoveryPlaceholder")
                    : t("hostTotp.codePlaceholder")
                }
                disabled={busy}
                style={{
                  width: 132,
                  fontFamily: "ui-monospace, SFMono-Regular, monospace",
                }}
              />
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busy}
                onClick={() => {
                  setDisableUseRecovery((v) => !v);
                  setDisableCode("");
                }}
              >
                {disableUseRecovery ? t("hostTotp.useTotp") : t("hostTotp.useRecovery")}
              </Button>
              <Button
                type="button"
                variant="destructive"
                size="sm"
                disabled={busy || !disableReady}
                onClick={() => void handleDisable()}
              >
                {t("hostTotp.disableBtn")}
              </Button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
