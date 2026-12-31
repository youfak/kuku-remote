import { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Eye,
  EyeOff,
  KeyRound,
  LoaderCircle,
  LockKeyhole,
  Play,
  RefreshCw,
  ShieldCheck,
  Terminal,
  Trash2,
  Upload,
} from "lucide-react";
import { remoteApi } from "../api/remote";
import type {
  DeviceSshFallbackSummary,
  E2eeSyncVaultStatus,
  SshFallbackAuthKind,
} from "../types/remote";
import { localizeRemoteError } from "../utils/errorLocalizer";
import {
  parseSshHostKeyError,
  parseSshQuickTarget,
  type ParsedSshHostKeyPrompt,
} from "../utils/sshFallbackError";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";

export interface SshFallbackConfigModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  t: (key: string, params?: Record<string, string | number>) => string;
  deviceId: string;
  deviceName: string;
  defaultHostHint?: string;
  onShowToast?: (msg: string) => void;
  onSaved?: (summary: DeviceSshFallbackSummary | null) => void;
  onOpenSshTerminal?: (deviceId: string) => void;
}

const SYNC_VAULT_RECOVERY_RE =
  /E2EE_SYNC_UNLOCK_REQUIRED|E2EE_SYNC_INIT_REQUIRED|sync vault AEAD decryption failed|sync vault SHA-256/i;

export function SshFallbackConfigModal({
  open,
  onOpenChange,
  t,
  deviceId,
  deviceName,
  defaultHostHint = "",
  onShowToast,
  onSaved,
  onOpenSshTerminal,
}: SshFallbackConfigModalProps) {
  const [loading, setLoading] = useState(false);
  const [vaultStatus, setVaultStatus] = useState<E2eeSyncVaultStatus | null>(null);
  const [syncPassphrase, setSyncPassphrase] = useState("");
  const [syncPassphraseConfirm, setSyncPassphraseConfirm] = useState("");
  const [unlockBusy, setUnlockBusy] = useState(false);
  const [unlockError, setUnlockError] = useState<string | null>(null);

  const [existing, setExisting] = useState<DeviceSshFallbackSummary | null>(null);
  const [enabled, setEnabled] = useState(false);
  const [autoFallback, setAutoFallback] = useState(false);
  const [host, setHost] = useState("");
  const [port, setPort] = useState("22");
  const [username, setUsername] = useState("");
  const [authKind, setAuthKind] = useState<SshFallbackAuthKind>("password");
  const [password, setPassword] = useState("");
  const [clearPassword, setClearPassword] = useState(false);
  const [privateKeyPem, setPrivateKeyPem] = useState("");
  const [clearPrivateKey, setClearPrivateKey] = useState(false);
  const [privateKeyPassphrase, setPrivateKeyPassphrase] = useState("");
  const [clearKeyPassphrase, setClearKeyPassphrase] = useState(false);
  const [pinnedFingerprint, setPinnedFingerprint] = useState<string | null>(null);
  const [clearFingerprint, setClearFingerprint] = useState(false);
  const [hostOrPortChanged, setHostOrPortChanged] = useState(false);
  const [startupCommand, setStartupCommand] = useState("");
  const [showPassword, setShowPassword] = useState(false);
  const [showKeyPassphrase, setShowKeyPassphrase] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const keyFileInputRef = useRef<HTMLInputElement | null>(null);

  const [formError, setFormError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [hostKeyPrompt, setHostKeyPrompt] = useState<ParsedSshHostKeyPrompt | null>(null);

  const defaultHostHintRef = useRef(defaultHostHint);
  defaultHostHintRef.current = defaultHostHint;
  const tRef = useRef(t);
  tRef.current = t;
  const deviceIdRef = useRef(deviceId);
  deviceIdRef.current = deviceId;
  const openRef = useRef(open);
  openRef.current = open;

  const hydrateFromSummary = (
    cfg: DeviceSshFallbackSummary | null,
    hint: string
  ) => {
    setExisting(cfg);
    setEnabled(cfg?.enabled ?? false);
    setAutoFallback(cfg?.auto_fallback ?? false);
    setHost(cfg?.host || hint || "");
    setPort(String(cfg?.port || 22));
    setUsername(cfg?.username ?? "");
    setAuthKind(cfg?.auth_kind ?? "password");
    setPassword("");
    setClearPassword(false);
    setPrivateKeyPem("");
    setClearPrivateKey(false);
    setPrivateKeyPassphrase("");
    setClearKeyPassphrase(false);
    setPinnedFingerprint(cfg?.host_key_fingerprint_sha256 ?? null);
    setClearFingerprint(false);
    setHostOrPortChanged(false);
    setStartupCommand(cfg?.startup_command ?? "");
    setShowPassword(false);
    setShowKeyPassphrase(false);
    setConfirmDelete(false);
    setFormError(null);
    setTestResult(null);
    setHostKeyPrompt(null);
  };

  const tryRecoverVaultLockState = async (
    err: unknown,
    localizedMsg: string,
    targetDeviceId: string
  ): Promise<boolean> => {
    const raw =
      err instanceof Error ? err.message : typeof err === "string" ? err : String(err ?? "");
    if (!SYNC_VAULT_RECOVERY_RE.test(raw)) {
      return false;
    }
    try {
      const refreshed = await remoteApi.getE2eeSyncVaultStatus();
      if (!openRef.current || deviceIdRef.current !== targetDeviceId) {
        return true;
      }
      setVaultStatus(refreshed);
      if (refreshed.signed_in && !refreshed.unlocked) {
        setUnlockError(localizedMsg);
        setFormError(null);
        setTestResult(null);
        setHostKeyPrompt(null);
        setConfirmDelete(false);
        return true;
      }
    } catch {
      // Fall back to showing the localized error on the current form.
    }
    return false;
  };

  useEffect(() => {
    if (!open || !deviceId) return;
    let cancelled = false;
    const hint = defaultHostHintRef.current;
    setLoading(true);
    setVaultStatus(null);
    setUnlockError(null);
    setSyncPassphrase("");
    setSyncPassphraseConfirm("");
    hydrateFromSummary(null, hint);

    void (async () => {
      try {
        const status = await remoteApi.getE2eeSyncVaultStatus();
        if (cancelled) return;
        setVaultStatus(status);
        if (!status.signed_in || status.unlocked) {
          const cfg = await remoteApi.getDeviceSshFallback(deviceId);
          if (cancelled) return;
          hydrateFromSummary(cfg, defaultHostHintRef.current);
        } else {
          hydrateFromSummary(null, defaultHostHintRef.current);
        }
      } catch (err) {
        if (!cancelled) {
          const localized = localizeRemoteError(err, tRef.current);
          const recovered = await tryRecoverVaultLockState(err, localized, deviceId);
          if (!cancelled && !recovered) {
            setFormError(localized);
          }
        }
      } finally {
        if (!cancelled) {
          setLoading(false);
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [open, deviceId]);

  const handleUnlockOrInitVault = async () => {
    if (unlockBusy || !vaultStatus) return;
    const pw = syncPassphrase.trim();
    if (pw.length < 6) {
      setUnlockError(t("sshFallback.syncPassphraseTooShort"));
      return;
    }
    if (!vaultStatus.has_remote_keyring && pw !== syncPassphraseConfirm.trim()) {
      setUnlockError(t("sshFallback.syncPassphraseMismatch"));
      return;
    }
    const targetDeviceId = deviceId;
    const hadRemoteKeyring = vaultStatus.has_remote_keyring;
    setUnlockBusy(true);
    setUnlockError(null);
    try {
      const nextStatus = await remoteApi.unlockOrInitE2eeSyncVault(pw);
      if (!openRef.current || deviceIdRef.current !== targetDeviceId) return;
      setVaultStatus(nextStatus);
      setSyncPassphrase("");
      setSyncPassphraseConfirm("");
      if (!nextStatus.signed_in || nextStatus.unlocked) {
        const cfg = await remoteApi.getDeviceSshFallback(targetDeviceId);
        if (!openRef.current || deviceIdRef.current !== targetDeviceId) return;
        hydrateFromSummary(cfg, defaultHostHintRef.current);
      } else {
        hydrateFromSummary(null, defaultHostHintRef.current);
      }
      onShowToast?.(
        hadRemoteKeyring
          ? t("sshFallback.vaultUnlockedToast")
          : t("sshFallback.vaultInitializedToast")
      );
    } catch (err) {
      if (openRef.current && deviceIdRef.current === targetDeviceId) {
        setUnlockError(localizeRemoteError(err, t));
      }
    } finally {
      setUnlockBusy(false);
    }
  };

  const handleEndpointChange = (nextHost: string, nextPortStr: string) => {
    if (!existing?.host_key_fingerprint_sha256) return;
    const parsedPort = Number(nextPortStr.trim() || "22");
    const changed =
      nextHost.trim() !== existing.host.trim() ||
      (Number.isInteger(parsedPort) && parsedPort !== existing.port);
    if (changed) {
      setClearFingerprint(true);
      setHostOrPortChanged(true);
      setHostKeyPrompt(null);
    } else if (hostOrPortChanged) {
      setClearFingerprint(false);
      setHostOrPortChanged(false);
    }
  };

  const applyQuickTargetIfParsed = (raw: string): boolean => {
    const parsed = parseSshQuickTarget(raw);
    if (!parsed) return false;
    const nextPortStr = parsed.port !== undefined ? String(parsed.port) : port;
    setHost(parsed.host);
    if (parsed.port !== undefined) setPort(nextPortStr);
    if (parsed.username !== undefined) setUsername(parsed.username);
    handleEndpointChange(parsed.host, nextPortStr);
    return true;
  };

  const handleImportKeyFile = (file: File | null | undefined) => {
    if (!file) return;
    if (file.size > 64 * 1024) {
      setFormError(t("sshFallback.errKeyFileTooLarge"));
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const content = typeof reader.result === "string" ? reader.result : "";
      if (content.trim()) {
        setPrivateKeyPem(content.trim());
        setClearPrivateKey(false);
        setFormError(null);
      }
    };
    reader.readAsText(file);
  };

  const buildPayload = (overrideFingerprint?: string | null, requireCredentials?: boolean) => {
    const parsedPort = Number(port.trim() || "22");
    if (!Number.isInteger(parsedPort) || parsedPort < 1 || parsedPort > 65535) {
      setFormError(t("sshFallback.errInvalidPort"));
      return null;
    }
    if (!host.trim()) {
      setFormError(t("sshFallback.errHostRequired"));
      return null;
    }
    if (!username.trim()) {
      setFormError(t("sshFallback.errUsernameRequired"));
      return null;
    }
    if (enabled || requireCredentials) {
      if (
        authKind === "password" &&
        !password &&
        !(existing?.has_password && !clearPassword)
      ) {
        setFormError(t("sshFallback.errPasswordRequired"));
        return null;
      }
      if (
        authKind === "private_key" &&
        !privateKeyPem.trim() &&
        !(existing?.has_private_key && !clearPrivateKey)
      ) {
        setFormError(t("sshFallback.errPrivateKeyRequired"));
        return null;
      }
    }
    setFormError(null);
    return {
      device_id: deviceId,
      enabled,
      auto_fallback: autoFallback,
      host: host.trim(),
      port: parsedPort,
      username: username.trim(),
      auth_kind: authKind,
      password: password || null,
      clear_password: clearPassword,
      private_key_pem: privateKeyPem.trim() || null,
      clear_private_key: clearPrivateKey,
      private_key_passphrase: privateKeyPassphrase || null,
      clear_private_key_passphrase: clearKeyPassphrase,
      host_key_fingerprint_sha256:
        overrideFingerprint !== undefined
          ? overrideFingerprint
          : clearFingerprint
          ? null
          : pinnedFingerprint,
      clear_host_key_fingerprint: overrideFingerprint === undefined && clearFingerprint,
      startup_command: startupCommand.trim() || null,
      sync_passphrase: null,
    };
  };

  const handleTest = async (acceptFp?: string | null) => {
    if (testing) return;
    setFormError(null);
    const payload = buildPayload(undefined, true);
    if (!payload) return;
    const targetDeviceId = deviceId;
    setTesting(true);
    setTestResult(null);
    if (acceptFp) setHostKeyPrompt(null);
    try {
      const res = await remoteApi.testDeviceSshFallback(payload, acceptFp ?? null);
      if (!openRef.current || deviceIdRef.current !== targetDeviceId) return;
      if (res.host_key_fingerprint_sha256) {
        setPinnedFingerprint(res.host_key_fingerprint_sha256);
        setClearFingerprint(false);
        setHostOrPortChanged(false);
      }
      setHostKeyPrompt(null);
      setTestResult({
        ok: true,
        text: t("sshFallback.testOkMsg", {
          rtt: res.rtt_ms,
          fp: res.host_key_fingerprint_sha256,
        }),
      });
    } catch (err) {
      if (!openRef.current || deviceIdRef.current !== targetDeviceId) return;
      const tofu = parseSshHostKeyError(err);
      if (tofu) {
        setHostKeyPrompt(tofu);
        return;
      }
      const localized = localizeRemoteError(err, t);
      const recovered = await tryRecoverVaultLockState(err, localized, targetDeviceId);
      if (!recovered && openRef.current && deviceIdRef.current === targetDeviceId) {
        setTestResult({
          ok: false,
          text: localized,
        });
      }
    } finally {
      setTesting(false);
    }
  };

  const handleSave = async () => {
    if (saving) return;
    setFormError(null);
    setTestResult(null);
    const payload = buildPayload();
    if (!payload) return;
    const targetDeviceId = deviceId;
    setSaving(true);
    try {
      const saved = await remoteApi.saveDeviceSshFallback(payload);
      if (!openRef.current || deviceIdRef.current !== targetDeviceId) return;
      hydrateFromSummary(saved, defaultHostHintRef.current);
      onSaved?.(saved);
      onShowToast?.(
        saved.storage_scope === "cloud_e2ee"
          ? t("sshFallback.savedCloudToast")
          : t("sshFallback.savedLocalToast")
      );
      onOpenChange(false);
    } catch (err) {
      if (!openRef.current || deviceIdRef.current !== targetDeviceId) return;
      const localized = localizeRemoteError(err, t);
      const recovered = await tryRecoverVaultLockState(err, localized, targetDeviceId);
      if (!recovered && openRef.current && deviceIdRef.current === targetDeviceId) {
        setFormError(localized);
      }
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async () => {
    if (deleting || !existing) return;
    const targetDeviceId = deviceId;
    setFormError(null);
    setTestResult(null);
    setDeleting(true);
    try {
      await remoteApi.deleteDeviceSshFallback(targetDeviceId);
      if (!openRef.current || deviceIdRef.current !== targetDeviceId) return;
      hydrateFromSummary(null, defaultHostHintRef.current);
      onSaved?.(null);
      onShowToast?.(t("sshFallback.deletedToast"));
      onOpenChange(false);
    } catch (err) {
      if (!openRef.current || deviceIdRef.current !== targetDeviceId) return;
      const localized = localizeRemoteError(err, t);
      const recovered = await tryRecoverVaultLockState(err, localized, targetDeviceId);
      if (!recovered && openRef.current && deviceIdRef.current === targetDeviceId) {
        setFormError(localized);
      }
    } finally {
      setDeleting(false);
    }
  };

  const needsVaultUnlock = Boolean(vaultStatus?.signed_in && !vaultStatus.unlocked);
  const isHardwareOnlyLocked =
    needsVaultUnlock && vaultStatus?.sync_policy === "hardware_only";

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[90vh] grid-cols-1 min-w-0 overflow-x-hidden overflow-y-auto sm:max-w-[540px]">
        <DialogHeader className="min-w-0">
          <DialogTitle className="flex min-w-0 items-center gap-2 pr-8">
            <Terminal className="size-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words leading-snug">
              {t("sshFallback.modalTitle", { name: deviceName || deviceId })}
            </span>
          </DialogTitle>
          <DialogDescription className="min-w-0 break-words">
            {t("sshFallback.modalDesc")}
          </DialogDescription>
        </DialogHeader>

        {loading ? (
          <div className="flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground">
            <LoaderCircle className="size-4 animate-spin" aria-hidden="true" />
            <span>{t("sshFallback.loading")}</span>
          </div>
        ) : (
          <div className="grid min-w-0 grid-cols-1 gap-4 py-1">
            {/* Storage Scope Indicator */}
            {vaultStatus?.signed_in ? (
              <Alert className="min-w-0">
                <ShieldCheck className="size-4" aria-hidden="true" />
                <AlertDescription className="min-w-0 break-words text-xs leading-relaxed">
                  {vaultStatus.unlocked
                    ? t("sshFallback.storageCloudUnlockedDesc")
                    : vaultStatus.has_remote_keyring
                    ? t("sshFallback.storageCloudLockedDesc")
                    : t("sshFallback.storageCloudInitDesc")}
                </AlertDescription>
              </Alert>
            ) : (
              <Alert className="min-w-0">
                <LockKeyhole className="size-4" aria-hidden="true" />
                <AlertDescription className="min-w-0 break-words text-xs leading-relaxed">
                  {t("sshFallback.storageLocalDesc")}
                </AlertDescription>
              </Alert>
            )}

            {needsVaultUnlock ? (
              isHardwareOnlyLocked ? (
                <Alert className="min-w-0">
                  <KeyRound className="size-4" aria-hidden="true" />
                  <AlertDescription className="min-w-0 break-words text-xs leading-relaxed">
                    {t("sshFallback.hardwareOnlyVaultDesc")}
                  </AlertDescription>
                </Alert>
              ) : (
                <div className="grid min-w-0 grid-cols-1 gap-3 rounded-lg border bg-muted/30 p-3.5">
                <div className="flex min-w-0 items-center gap-2 text-sm font-medium">
                  <KeyRound className="size-4 shrink-0" aria-hidden="true" />
                  <span className="min-w-0 break-words">
                    {vaultStatus?.has_remote_keyring
                      ? t("sshFallback.unlockVaultTitle")
                      : t("sshFallback.initVaultTitle")}
                  </span>
                </div>
                <div className="grid min-w-0 gap-1.5">
                  <Label htmlFor="ssh-sync-passphrase">
                    {t("sshFallback.syncPassphraseLabel")}
                  </Label>
                  <Input
                    id="ssh-sync-passphrase"
                    type="password"
                    className="min-w-0"
                    value={syncPassphrase}
                    onChange={(e) => setSyncPassphrase(e.target.value)}
                    placeholder={t("sshFallback.syncPassphrasePlaceholder")}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && vaultStatus?.has_remote_keyring) {
                        void handleUnlockOrInitVault();
                      }
                    }}
                  />
                </div>
                {!vaultStatus?.has_remote_keyring && (
                  <div className="grid min-w-0 gap-1.5">
                    <Label htmlFor="ssh-sync-passphrase-confirm">
                      {t("sshFallback.syncPassphraseConfirmLabel")}
                    </Label>
                    <Input
                      id="ssh-sync-passphrase-confirm"
                      type="password"
                      className="min-w-0"
                      value={syncPassphraseConfirm}
                      onChange={(e) => setSyncPassphraseConfirm(e.target.value)}
                      placeholder={t("sshFallback.syncPassphraseConfirmPlaceholder")}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          void handleUnlockOrInitVault();
                        }
                      }}
                    />
                  </div>
                )}
                {unlockError && (
                  <p role="alert" className="min-w-0 break-words text-xs text-destructive">
                    {unlockError}
                  </p>
                )}
                <div className="flex justify-end">
                  <Button
                    type="button"
                    size="sm"
                    className="shrink-0"
                    disabled={unlockBusy}
                    onClick={() => void handleUnlockOrInitVault()}
                  >
                    {unlockBusy && <LoaderCircle className="size-3.5 animate-spin" />}
                    {vaultStatus?.has_remote_keyring
                      ? t("sshFallback.unlockVaultBtn")
                      : t("sshFallback.initVaultBtn")}
                  </Button>
                </div>
              </div>
              )
            ) : (
              <>
                <div className="flex min-w-0 items-center justify-between gap-3 rounded-lg border px-3 py-2.5">
                  <div className="min-w-0 flex-1">
                    <Label htmlFor="ssh-enabled-switch" className="text-sm font-medium">
                      {t("sshFallback.enableLabel")}
                    </Label>
                    <p className="break-words text-xs text-muted-foreground">
                      {t("sshFallback.enableHint")}
                    </p>
                  </div>
                  <Switch
                    id="ssh-enabled-switch"
                    className="shrink-0"
                    checked={enabled}
                    onCheckedChange={setEnabled}
                  />
                </div>

                <div className="flex min-w-0 items-center justify-between gap-3 rounded-lg border px-3 py-2.5">
                  <div className="min-w-0 flex-1">
                    <Label htmlFor="ssh-auto-switch" className="text-sm font-medium">
                      {t("sshFallback.autoFallbackLabel")}
                    </Label>
                    <p className="break-words text-xs text-muted-foreground">
                      {t("sshFallback.autoFallbackHint")}
                    </p>
                  </div>
                  <Switch
                    id="ssh-auto-switch"
                    className="shrink-0"
                    checked={autoFallback}
                    onCheckedChange={setAutoFallback}
                    disabled={!enabled}
                  />
                </div>

                <div className="grid min-w-0 grid-cols-[minmax(0,1fr)_96px] gap-3">
                  <div className="grid min-w-0 gap-1.5">
                    <Label htmlFor="ssh-host">{t("sshFallback.hostLabel")}</Label>
                    <Input
                      id="ssh-host"
                      className="min-w-0"
                      value={host}
                      onChange={(e) => {
                        const val = e.target.value;
                        if (applyQuickTargetIfParsed(val)) return;
                        setHost(val);
                        handleEndpointChange(val, port);
                      }}
                      onPaste={(e) => {
                        const pasted = e.clipboardData.getData("text");
                        if (applyQuickTargetIfParsed(pasted)) {
                          e.preventDefault();
                        }
                      }}
                      placeholder="192.168.1.20"
                    />
                  </div>
                  <div className="grid min-w-0 gap-1.5">
                    <Label htmlFor="ssh-port">{t("sshFallback.portLabel")}</Label>
                    <Input
                      id="ssh-port"
                      type="number"
                      className="min-w-0"
                      min={1}
                      max={65535}
                      value={port}
                      onChange={(e) => {
                        setPort(e.target.value);
                        handleEndpointChange(host, e.target.value);
                      }}
                    />
                  </div>
                </div>

                <div className="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
                  <div className="grid min-w-0 gap-1.5">
                    <Label htmlFor="ssh-username">{t("sshFallback.usernameLabel")}</Label>
                    <Input
                      id="ssh-username"
                      className="min-w-0"
                      value={username}
                      onChange={(e) => setUsername(e.target.value)}
                      placeholder="root"
                    />
                  </div>
                  <div className="grid min-w-0 gap-1.5">
                    <Label htmlFor="ssh-auth-kind">{t("sshFallback.authKindLabel")}</Label>
                    <Select
                      value={authKind}
                      onValueChange={(v) => setAuthKind(v as SshFallbackAuthKind)}
                    >
                      <SelectTrigger id="ssh-auth-kind" className="w-full min-w-0">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="password">
                          {t("sshFallback.authPassword")}
                        </SelectItem>
                        <SelectItem value="private_key">
                          {t("sshFallback.authPrivateKey")}
                        </SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                </div>

                {authKind === "password" ? (
                  <div className="grid min-w-0 gap-1.5">
                    <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
                      <Label htmlFor="ssh-password">{t("sshFallback.passwordLabel")}</Label>
                      {existing?.has_password && !clearPassword && (
                        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                          <Badge variant="secondary" className="shrink-0 text-[10px]">
                            {t("sshFallback.secretSavedBadge")}
                          </Badge>
                          <Button
                            type="button"
                            size="xs"
                            variant="ghost"
                            className="h-5 shrink-0 px-1.5 text-[11px] text-destructive"
                            onClick={() => setClearPassword(true)}
                          >
                            {t("sshFallback.clearSecretBtn")}
                          </Button>
                        </div>
                      )}
                    </div>
                    <div className="relative flex min-w-0 items-center">
                      <Input
                        id="ssh-password"
                        type={showPassword ? "text" : "password"}
                        className="min-w-0 pr-9"
                        value={password}
                        onChange={(e) => {
                          setPassword(e.target.value);
                          if (clearPassword) setClearPassword(false);
                        }}
                        placeholder={
                          existing?.has_password && !clearPassword
                            ? t("sshFallback.secretKeepPlaceholder")
                            : t("sshFallback.passwordPlaceholder")
                        }
                      />
                      <Button
                        type="button"
                        size="icon-xs"
                        variant="ghost"
                        className="absolute right-1.5 text-muted-foreground"
                        aria-label={
                          showPassword
                            ? t("sshFallback.hideSecretLabel")
                            : t("sshFallback.showSecretLabel")
                        }
                        onClick={() => setShowPassword((v) => !v)}
                      >
                        {showPassword ? (
                          <EyeOff className="size-3.5" aria-hidden="true" />
                        ) : (
                          <Eye className="size-3.5" aria-hidden="true" />
                        )}
                      </Button>
                    </div>
                  </div>
                ) : (
                  <>
                    <div className="grid min-w-0 gap-1.5">
                      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
                        <Label htmlFor="ssh-key-pem">
                          {t("sshFallback.privateKeyLabel")}
                        </Label>
                        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                          <input
                            ref={keyFileInputRef}
                            type="file"
                            className="hidden"
                            onChange={(e) => {
                              handleImportKeyFile(e.target.files?.[0]);
                              e.target.value = "";
                            }}
                          />
                          <Button
                            type="button"
                            size="xs"
                            variant="outline"
                            className="h-6 shrink-0 px-2 text-[11px]"
                            onClick={() => keyFileInputRef.current?.click()}
                          >
                            <Upload className="size-3" aria-hidden="true" />
                            {t("sshFallback.importKeyFileBtn")}
                          </Button>
                          {existing?.has_private_key && !clearPrivateKey && (
                            <>
                              <Badge variant="secondary" className="shrink-0 text-[10px]">
                                {t("sshFallback.secretSavedBadge")}
                              </Badge>
                              <Button
                                type="button"
                                size="xs"
                                variant="ghost"
                                className="h-5 shrink-0 px-1.5 text-[11px] text-destructive"
                                onClick={() => setClearPrivateKey(true)}
                              >
                                {t("sshFallback.clearSecretBtn")}
                              </Button>
                            </>
                          )}
                        </div>
                      </div>
                      <Textarea
                        id="ssh-key-pem"
                        rows={4}
                        className="min-w-0 font-mono text-xs"
                        value={privateKeyPem}
                        onChange={(e) => {
                          setPrivateKeyPem(e.target.value);
                          if (clearPrivateKey) setClearPrivateKey(false);
                        }}
                        placeholder={
                          existing?.has_private_key && !clearPrivateKey
                            ? t("sshFallback.secretKeepPlaceholder")
                            : `${"-----BEGIN OPENSSH "}PRIVATE KEY-----`
                        }
                      />
                    </div>
                    <div className="grid min-w-0 gap-1.5">
                      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
                        <Label htmlFor="ssh-key-pass">
                          {t("sshFallback.keyPassphraseLabel")}
                        </Label>
                        {existing?.has_private_key_passphrase && !clearKeyPassphrase && (
                          <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                            <Badge variant="secondary" className="shrink-0 text-[10px]">
                              {t("sshFallback.secretSavedBadge")}
                            </Badge>
                            <Button
                              type="button"
                              size="xs"
                              variant="ghost"
                              className="h-5 shrink-0 px-1.5 text-[11px] text-destructive"
                              onClick={() => setClearKeyPassphrase(true)}
                            >
                              {t("sshFallback.clearSecretBtn")}
                            </Button>
                          </div>
                        )}
                      </div>
                      <div className="relative flex min-w-0 items-center">
                        <Input
                          id="ssh-key-pass"
                          type={showKeyPassphrase ? "text" : "password"}
                          className="min-w-0 pr-9"
                          value={privateKeyPassphrase}
                          onChange={(e) => {
                            setPrivateKeyPassphrase(e.target.value);
                            if (clearKeyPassphrase) setClearKeyPassphrase(false);
                          }}
                          placeholder={t("sshFallback.keyPassphrasePlaceholder")}
                        />
                        <Button
                          type="button"
                          size="icon-xs"
                          variant="ghost"
                          className="absolute right-1.5 text-muted-foreground"
                          aria-label={
                            showKeyPassphrase
                              ? t("sshFallback.hideSecretLabel")
                              : t("sshFallback.showSecretLabel")
                          }
                          onClick={() => setShowKeyPassphrase((v) => !v)}
                        >
                          {showKeyPassphrase ? (
                            <EyeOff className="size-3.5" aria-hidden="true" />
                          ) : (
                            <Eye className="size-3.5" aria-hidden="true" />
                          )}
                        </Button>
                      </div>
                    </div>
                  </>
                )}

                <div className="grid min-w-0 gap-1.5">
                  <Label htmlFor="ssh-startup-cmd">
                    {t("sshFallback.startupCmdLabel")}
                  </Label>
                  <Input
                    id="ssh-startup-cmd"
                    value={startupCommand}
                    onChange={(e) => setStartupCommand(e.target.value)}
                    placeholder="tmux attach || tmux"
                    className="min-w-0 font-mono text-xs"
                  />
                </div>

                {hostOrPortChanged && (
                  <p className="min-w-0 break-words text-xs text-amber-600 dark:text-amber-400">
                    {t("sshFallback.hostOrPortChangedResetHint")}
                  </p>
                )}

                {pinnedFingerprint && !clearFingerprint && (
                  <div className="flex min-w-0 items-center justify-between gap-2 rounded-md border bg-muted/40 px-3 py-2 text-xs">
                    <div className="min-w-0 flex-1">
                      <div className="font-medium text-foreground">
                        {t("sshFallback.pinnedFingerprintLabel")}
                      </div>
                      <code
                        className="block min-w-0 truncate text-[11px] text-muted-foreground"
                        title={pinnedFingerprint}
                      >
                        {pinnedFingerprint}
                      </code>
                    </div>
                    <Button
                      type="button"
                      size="xs"
                      variant="ghost"
                      className="shrink-0"
                      onClick={() => setClearFingerprint(true)}
                    >
                      <RefreshCw className="size-3" aria-hidden="true" />
                      {t("sshFallback.resetFingerprintBtn")}
                    </Button>
                  </div>
                )}

                {hostKeyPrompt && (
                  <Alert
                    className="min-w-0"
                    variant={hostKeyPrompt.kind === "changed" ? "destructive" : "default"}
                  >
                    <AlertTriangle className="size-4" aria-hidden="true" />
                    <AlertDescription className="grid min-w-0 gap-2 text-xs">
                      <div className="font-semibold">
                        {hostKeyPrompt.kind === "changed"
                          ? t("sshFallback.hostKeyChangedTitle")
                          : t("sshFallback.hostKeyUntrustedTitle")}
                      </div>
                      <div className="min-w-0 break-all">
                        {hostKeyPrompt.kind === "changed"
                          ? t("sshFallback.hostKeyChangedDesc", {
                              algo: hostKeyPrompt.algo,
                              expected: hostKeyPrompt.expected,
                              actual: hostKeyPrompt.actual,
                            })
                          : t("sshFallback.hostKeyUntrustedDesc", {
                              algo: hostKeyPrompt.algo,
                              fingerprint: hostKeyPrompt.fingerprint,
                            })}
                      </div>
                      <div className="flex flex-wrap justify-end gap-2">
                        <Button
                          type="button"
                          size="xs"
                          variant="outline"
                          className="shrink-0"
                          onClick={() => setHostKeyPrompt(null)}
                        >
                          {t("sshFallback.cancelBtn")}
                        </Button>
                        <Button
                          type="button"
                          size="xs"
                          className="shrink-0"
                          variant={hostKeyPrompt.kind === "changed" ? "destructive" : "default"}
                          onClick={() =>
                            void handleTest(
                              hostKeyPrompt.kind === "changed"
                                ? hostKeyPrompt.actual
                                : hostKeyPrompt.fingerprint
                            )
                          }
                        >
                          {t("sshFallback.trustAndTestBtn")}
                        </Button>
                      </div>
                    </AlertDescription>
                  </Alert>
                )}

                {testResult && (
                  <Alert className="min-w-0" variant={testResult.ok ? "default" : "destructive"}>
                    <AlertDescription className="min-w-0 break-all text-xs">
                      {testResult.text}
                    </AlertDescription>
                  </Alert>
                )}

                {formError && (
                  <p role="alert" className="min-w-0 break-words text-xs text-destructive">
                    {formError}
                  </p>
                )}
              </>
            )}
          </div>
        )}

        <DialogFooter className="min-w-0 flex-row flex-wrap items-center justify-between gap-2 sm:justify-between">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            {existing && !needsVaultUnlock && (
              confirmDelete ? (
                <div className="flex flex-wrap items-center gap-1.5">
                  <Button
                    type="button"
                    size="sm"
                    variant="destructive"
                    className="shrink-0"
                    disabled={deleting || saving}
                    onClick={() => void handleDelete()}
                  >
                    {deleting && (
                      <LoaderCircle className="size-3.5 animate-spin" aria-hidden="true" />
                    )}
                    {t("sshFallback.deleteConfirmBtn")}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    className="shrink-0"
                    disabled={deleting}
                    onClick={() => setConfirmDelete(false)}
                  >
                    {t("sshFallback.cancelBtn")}
                  </Button>
                </div>
              ) : (
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="shrink-0 text-destructive hover:text-destructive"
                  disabled={deleting || saving}
                  onClick={() => setConfirmDelete(true)}
                >
                  <Trash2 className="size-3.5" aria-hidden="true" />
                  {t("sshFallback.deleteBtn")}
                </Button>
              )
            )}
            {existing?.enabled && !needsVaultUnlock && onOpenSshTerminal && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="shrink-0"
                onClick={() => {
                  onOpenChange(false);
                  onOpenSshTerminal(deviceId);
                }}
              >
                <Terminal className="size-3.5" aria-hidden="true" />
                {t("sshFallback.openTerminalBtn")}
              </Button>
            )}
          </div>
          <div className="ml-auto flex min-w-0 flex-wrap items-center justify-end gap-2">
            {!needsVaultUnlock && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="shrink-0"
                disabled={testing || saving || loading}
                onClick={() => void handleTest(null)}
              >
                {testing ? (
                  <LoaderCircle className="size-3.5 animate-spin" aria-hidden="true" />
                ) : (
                  <Play className="size-3.5" aria-hidden="true" />
                )}
                {t("sshFallback.testBtn")}
              </Button>
            )}
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="shrink-0"
              onClick={() => onOpenChange(false)}
            >
              {t("sshFallback.cancelBtn")}
            </Button>
            {!needsVaultUnlock && (
              <Button
                type="button"
                size="sm"
                className="shrink-0"
                disabled={saving || loading}
                onClick={() => void handleSave()}
              >
                {saving && (
                  <LoaderCircle className="size-3.5 animate-spin" aria-hidden="true" />
                )}
                {t("sshFallback.saveBtn")}
              </Button>
            )}
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
