import React, { useEffect, useMemo, useState } from 'react';
import { Copy } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { copyTextSafe } from '../api/remote';
import { useI18n } from '../i18n';
import { localizeRemoteError } from '../utils/errorLocalizer';
import { buildQrSvgPath, encodeQrMatrix } from '../utils/qrCodeSvg';

export interface TotpStatusData {
  totp_enabled: boolean;
  pending_setup: boolean;
  recovery_codes_remaining: number;
  piv_key_count: number;
  require_totp_even_with_piv: boolean;
}

export interface TotpSetupData {
  secret_base32: string;
  otpauth_uri: string;
  algorithm?: string;
  digits?: number;
  period?: number;
}

export interface TotpTwoFactorPanelProps {
  status: TotpStatusData | null;
  loading?: boolean;
  locale?: 'zh' | 'en';
  onRefresh: () => Promise<void>;
  onSetup: (password?: string) => Promise<TotpSetupData>;
  onConfirm: (code: string) => Promise<{ totp_enabled: boolean; recovery_codes: string[] }>;
  onDisable: (payload: { password?: string; code?: string; recovery_code?: string }) => Promise<void>;
  onRegenerateRecovery: (code: string) => Promise<{ recovery_codes: string[]; recovery_codes_remaining: number }>;
  onUpdatePolicy: (requireEvenWithPiv: boolean) => Promise<void>;
}

/**
 * Reusable offline-QR Authenticator TOTP 2FA management card (`docs/30` / Issue #39).
 * Uses zero-dependency `qrCodeSvg.ts` so secrets never leave the device as image URLs.
 */
export const TotpTwoFactorPanel: React.FC<TotpTwoFactorPanelProps> = ({
  status,
  loading = false,
  locale = 'zh',
  onRefresh,
  onSetup,
  onConfirm,
  onDisable,
  onRegenerateRecovery,
  onUpdatePolicy,
}) => {
  const { t } = useI18n();
  void locale;
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const [setupPassword, setSetupPassword] = useState('');
  const [setupData, setSetupData] = useState<TotpSetupData | null>(null);
  const [confirmCode, setConfirmCode] = useState('');
  const [recoveryCodes, setRecoveryCodes] = useState<string[] | null>(null);
  const [disablePassword, setDisablePassword] = useState('');
  const [disableCode, setDisableCode] = useState('');
  const [disableUseRecovery, setDisableUseRecovery] = useState(false);
  const [regenCode, setRegenCode] = useState('');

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

  const handleStartSetup = async () => {
    setBusy(true);
    setErr(null);
    setMsg(null);
    try {
      const data = await onSetup(setupPassword.trim() || undefined);
      setSetupData(data);
      setSetupPassword('');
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
      const res = await onConfirm(confirmCode.trim());
      setRecoveryCodes(res.recovery_codes);
      setSetupData(null);
      setConfirmCode('');
      setMsg(t('totp2fa.enabledMsg'));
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
      const payload = disableUseRecovery
        ? { password: disablePassword.trim() || undefined, recovery_code: disableCode.trim() }
        : { password: disablePassword.trim() || undefined, code: disableCode.trim() };
      await onDisable(payload);
      setDisablePassword('');
      setDisableCode('');
      setRecoveryCodes(null);
      setMsg(t('totp2fa.disabledMsg'));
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
      setRegenCode('');
      setMsg(t('totp2fa.regeneratedMsg'));
      await onRefresh();
    } catch (e) {
      setErr(localizeRemoteError(e, t));
    } finally {
      setBusy(false);
    }
  };

  const handleTogglePivPolicy = async (checked: boolean) => {
    setBusy(true);
    setErr(null);
    try {
      await onUpdatePolicy(checked);
      await onRefresh();
    } catch (e) {
      setErr(localizeRemoteError(e, t));
    } finally {
      setBusy(false);
    }
  };

  const handleCopySecret = async () => {
    if (!setupData?.secret_base32) return;
    const ok = await copyTextSafe(setupData.secret_base32);
    if (ok) {
      setErr(null);
      setMsg(t('totp2fa.secretCopiedMsg'));
    } else {
      setErr(t('totp2fa.copyFailErr'));
    }
  };

  const copyRecoveryCodes = async () => {
    if (!recoveryCodes?.length) return;
    const ok = await copyTextSafe(recoveryCodes.join('\n'));
    if (ok) {
      setErr(null);
      setMsg(t('totp2fa.copiedMsg'));
    } else {
      setErr(t('totp2fa.copyFailErr'));
    }
  };

  return (
    <section
      style={{
        border: '1px solid rgba(148,163,184,0.28)',
        borderRadius: 12,
        padding: 16,
        display: 'flex',
        flexDirection: 'column',
        gap: 12,
      }}
    >
      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'flex-start', gap: 12 }}>
        <div style={{ flex: 1, minWidth: 0 }}>
          <h4 style={{ margin: 0, fontSize: 14, fontWeight: 600 }}>
            {t('totp2fa.title')}
          </h4>
          <p style={{ margin: '4px 0 0', fontSize: 12, opacity: 0.72, lineHeight: 1.45 }}>
            {t('totp2fa.subtitle')}
          </p>
        </div>
        <Badge
          variant={status?.totp_enabled ? 'default' : 'secondary'}
          className="shrink-0 whitespace-nowrap"
          style={{ whiteSpace: 'nowrap', flexShrink: 0 }}
        >
          {loading ? t('totp2fa.loading') : status?.totp_enabled ? t('totp2fa.enabled') : t('totp2fa.disabled')}
        </Badge>
      </div>

      {err && (
        <div
          role="alert"
          style={{
            padding: '8px 10px',
            borderRadius: 8,
            background: 'rgba(239,68,68,0.12)',
            border: '1px solid rgba(239,68,68,0.28)',
            color: '#ef4444',
            fontSize: 12,
            lineHeight: 1.45,
            wordBreak: 'break-word',
          }}
        >
          {err}
        </div>
      )}
      {msg && (
        <div
          style={{
            padding: '8px 10px',
            borderRadius: 8,
            background: 'rgba(16,185,129,0.12)',
            border: '1px solid rgba(16,185,129,0.28)',
            color: '#10b981',
            fontSize: 12,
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
            borderRadius: 10,
            border: '1px solid rgba(245,158,11,0.45)',
            background: 'rgba(245,158,11,0.08)',
            display: 'flex',
            flexDirection: 'column',
            gap: 8,
          }}
        >
          <div style={{ fontSize: 12, fontWeight: 600, color: '#d97706' }}>
            {t('totp2fa.recoveryWarning')}
          </div>
          <div style={{ display: 'grid', gridTemplateColumns: 'repeat(2, minmax(0, 1fr))', gap: 6, fontFamily: 'monospace', fontSize: 13 }}>
            {recoveryCodes.map((c) => (
              <code
                key={c}
                className="select-text"
                style={{
                  padding: '4px 8px',
                  borderRadius: 6,
                  background: 'rgba(0,0,0,0.06)',
                  userSelect: 'text',
                  WebkitUserSelect: 'text',
                }}
              >
                {c}
              </code>
            ))}
          </div>
          <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
            <Button type="button" size="sm" variant="outline" onClick={copyRecoveryCodes}>
              {t('totp2fa.copyAllBtn')}
            </Button>
            <Button type="button" size="sm" onClick={() => setRecoveryCodes(null)}>
              {t('totp2fa.savedBtn')}
            </Button>
          </div>
        </div>
      )}

      {!status?.totp_enabled && !setupData && (
        <div
          style={{
            padding: 12,
            borderRadius: 10,
            background: 'var(--bg-elevated, rgba(148,163,184,0.08))',
            border: '1px solid var(--border-subtle, rgba(148,163,184,0.28))',
            display: 'flex',
            flexDirection: 'column',
            gap: 10,
          }}
        >
          <label style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            <span style={{ fontSize: 12, fontWeight: 600 }}>
              {t('totp2fa.currentPasswordReauth')}
            </span>
            <Input
              type="password"
              className="h-10 w-full text-sm"
              value={setupPassword}
              onChange={(e) => setSetupPassword(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !busy) {
                  void handleStartSetup();
                }
              }}
              placeholder={t('totp2fa.currentPasswordReauth')}
              disabled={busy}
              autoComplete="current-password"
              style={{ width: '100%', minHeight: 40 }}
            />
          </label>
          <div style={{ display: 'flex', justifyContent: 'flex-start' }}>
            <Button
              type="button"
              className="h-10 w-full sm:w-auto"
              disabled={busy}
              onClick={handleStartSetup}
            >
              {t('totp2fa.startSetupBtn')}
            </Button>
          </div>
        </div>
      )}

      {setupData && (
        <div style={{ display: 'flex', gap: 16, flexWrap: 'wrap', alignItems: 'flex-start' }}>
          {qrSvg && (
            <svg
              width={168}
              height={168}
              viewBox={`0 0 ${qrSvg.size} ${qrSvg.size}`}
              style={{ background: '#fff', borderRadius: 8, padding: 4, flexShrink: 0 }}
              role="img"
              aria-label={t('totp2fa.qrAriaLabel')}
            >
              <path d={qrSvg.path} fill="#000" />
            </svg>
          )}
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8, flex: 1, minWidth: 200 }}>
            <div style={{ fontSize: 12, opacity: 0.78 }}>
              {t('totp2fa.step1')}
            </div>
            <div style={{ display: 'flex', gap: 6, alignItems: 'center', flexWrap: 'wrap' }}>
              <code
                className="select-text"
                style={{
                  fontFamily: 'monospace',
                  fontSize: 12,
                  wordBreak: 'break-all',
                  padding: '6px 8px',
                  borderRadius: 6,
                  background: 'rgba(148,163,184,0.14)',
                  flex: '1 1 160px',
                  userSelect: 'text',
                  WebkitUserSelect: 'text',
                }}
              >
                {setupData.secret_base32}
              </code>
              <Button type="button" variant="outline" size="sm" onClick={() => void handleCopySecret()}>
                <Copy className="size-3.5" />
                <span>{t('totp2fa.copySecretBtn')}</span>
              </Button>
            </div>
            <div style={{ fontSize: 12, opacity: 0.78 }}>
              {t('totp2fa.step2')}
            </div>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
              <Input
                type="text"
                inputMode="numeric"
                maxLength={6}
                className="h-10 text-sm"
                value={confirmCode}
                onChange={(e) => setConfirmCode(e.target.value.replace(/\D/g, '').slice(0, 6))}
                placeholder="000000"
                style={{ width: 124, minHeight: 40, fontFamily: 'monospace', letterSpacing: 2 }}
              />
              <Button type="button" size="sm" disabled={busy || confirmCode.length !== 6} onClick={handleConfirm}>
                {t('totp2fa.verifyEnableBtn')}
              </Button>
              <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => setSetupData(null)}>
                {t('totp2fa.cancelBtn')}
              </Button>
            </div>
          </div>
        </div>
      )}

      {status?.totp_enabled && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div style={{ fontSize: 12, display: 'flex', gap: 16, flexWrap: 'wrap', opacity: 0.85 }}>
            <span>
              {t('totp2fa.recoveryRemaining', { count: status.recovery_codes_remaining })}
            </span>
            <span>
              {t('totp2fa.pivBoundCount', { count: status.piv_key_count })}
            </span>
          </div>

          <label style={{ display: 'flex', gap: 8, alignItems: 'center', fontSize: 12, cursor: busy ? 'not-allowed' : 'pointer' }}>
            <Switch
              checked={status.require_totp_even_with_piv}
              disabled={busy}
              onCheckedChange={(checked) => void handleTogglePivPolicy(checked)}
            />
            <span>{t('totp2fa.requireWithPiv')}</span>
          </label>

          <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
            <Input
              type="text"
              inputMode="numeric"
              maxLength={6}
              className="h-10 text-sm"
              value={regenCode}
              onChange={(e) => setRegenCode(e.target.value.replace(/\D/g, '').slice(0, 6))}
              placeholder={t('totp2fa.codePlaceholder')}
              style={{ width: 124, minHeight: 40, fontFamily: 'monospace' }}
            />
            <Button type="button" size="sm" variant="outline" disabled={busy || regenCode.length !== 6} onClick={handleRegenerate}>
              {t('totp2fa.regenBtn')}
            </Button>
          </div>

          <div style={{ borderTop: '1px solid rgba(148,163,184,0.2)', paddingTop: 10, display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
            <Input
              type="password"
              className="h-10 text-sm"
              value={disablePassword}
              onChange={(e) => setDisablePassword(e.target.value)}
              placeholder={t('totp2fa.currentPassword')}
              autoComplete="current-password"
              style={{ flex: '1 1 160px', minWidth: 140, minHeight: 40 }}
            />
            <Input
              type="text"
              inputMode={disableUseRecovery ? 'text' : 'numeric'}
              className="h-10 text-sm"
              value={disableCode}
              onChange={(e) => setDisableCode(e.target.value)}
              placeholder={disableUseRecovery ? 'XXXX-XXXX' : t('totp2fa.codePlaceholder')}
              style={{ width: 132, minHeight: 40, fontFamily: 'monospace' }}
            />
            <Button type="button" size="sm" variant="outline" onClick={() => setDisableUseRecovery((v) => !v)}>
              {disableUseRecovery ? t('totp2fa.useTotp') : t('totp2fa.useRecovery')}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="destructive"
              disabled={busy || !disableCode.trim()}
              onClick={handleDisable}
            >
              {t('totp2fa.disableBtn')}
            </Button>
          </div>
        </div>
      )}
    </section>
  );
};

export interface MfaLoginChallengeDialogProps {
  open: boolean;
  emailHint?: string;
  locale?: 'zh' | 'en';
  busy?: boolean;
  error?: string | null;
  onSubmit: (payload: { code?: string; recovery_code?: string }) => Promise<void> | void;
  onCancel: () => void;
}

/**
 * Reusable 6-digit TOTP / recovery-code login challenge modal (`docs/30` §4.2).
 */
export const MfaLoginChallengeDialog: React.FC<MfaLoginChallengeDialogProps> = ({
  open,
  emailHint,
  locale = 'zh',
  busy = false,
  error = null,
  onSubmit,
  onCancel,
}) => {
  const { t } = useI18n();
  void locale;
  const [useRecovery, setUseRecovery] = useState(false);
  const [value, setValue] = useState('');

  useEffect(() => {
    if (open) {
      setUseRecovery(false);
      setValue('');
    }
  }, [open]);

  if (!open) return null;

  const submit = () => {
    const clean = value.trim();
    if (!clean) return;
    if (useRecovery) {
      void onSubmit({ recovery_code: clean });
    } else {
      void onSubmit({ code: clean });
    }
  };

  return (
    <div
      style={{
        position: 'fixed',
        inset: 0,
        zIndex: 1200,
        background: 'rgba(15,23,42,0.58)',
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        padding: 16,
      }}
    >
      <div
        style={{
          width: '100%',
          maxWidth: 380,
          borderRadius: 14,
          background: 'var(--bg-elevated, #111827)',
          color: 'var(--text-primary, #f8fafc)',
          padding: 20,
          display: 'flex',
          flexDirection: 'column',
          gap: 12,
          border: '1px solid rgba(148,163,184,0.28)',
        }}
      >
        <h3 style={{ margin: 0, fontSize: 16 }}>
          {t('totp2fa.challengeTitle')}
        </h3>
        <p style={{ margin: 0, fontSize: 12, opacity: 0.78 }}>
          {t(useRecovery ? 'totp2fa.challengeDescRecovery' : 'totp2fa.challengeDescCode', { email: emailHint || t('totp2fa.currentAccountFallback') })}
        </p>
        {error && (
          <div
            role="alert"
            style={{
              padding: '8px 10px',
              borderRadius: 8,
              background: 'rgba(239,68,68,0.16)',
              border: '1px solid rgba(239,68,68,0.32)',
              color: '#fca5a5',
              fontSize: 12,
              lineHeight: 1.45,
            }}
          >
            {localizeRemoteError(error, t)}
          </div>
        )}
        <Input
          type="text"
          inputMode={useRecovery ? 'text' : 'numeric'}
          value={value}
          onChange={(e) =>
            setValue(
              useRecovery
                ? e.target.value.toUpperCase().slice(0, 12)
                : e.target.value.replace(/\D/g, '').slice(0, 6),
            )
          }
          onKeyDown={(e) => {
            if (e.key === 'Enter') submit();
          }}
          placeholder={useRecovery ? 'XXXX-XXXX' : '000000'}
          autoFocus
          style={{ fontFamily: 'monospace', fontSize: 18, letterSpacing: 3, textAlign: 'center', height: 42 }}
        />
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => {
              setUseRecovery((v) => !v);
              setValue('');
            }}
          >
            {useRecovery ? t('totp2fa.switchToCode') : t('totp2fa.switchToRecovery')}
          </Button>
          <div style={{ display: 'flex', gap: 8 }}>
            <Button type="button" variant="outline" size="sm" disabled={busy} onClick={onCancel}>
              {t('totp2fa.cancelBtn')}
            </Button>
            <Button type="button" size="sm" disabled={busy || !value.trim()} onClick={submit}>
              {busy ? t('totp2fa.verifying') : t('totp2fa.verifyLoginBtn')}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
};
