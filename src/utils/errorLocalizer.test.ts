interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  FORCE_OFFICIAL_UPDATE_EVENT,
  isForceOfficialUpdateError,
  localizeAccountSubmitError,
  localizeRemoteError,
  localizeSelfHostedFallbackDetail,
} from "./errorLocalizer.ts";

const mockT = (key: string, params?: Record<string, string | number>): string =>
  params ? `${key}:${JSON.stringify(params)}` : key;

describe("errorLocalizer HiDPI & display topology codes", () => {
  it("maps HIDPI_UNSUPPORTED_RDP ahead of generic HIDPI_UNSUPPORTED", () => {
    assert.equal(
      localizeRemoteError(
        "HIDPI_UNSUPPORTED_RDP: dynamic DPI scaling is blocked inside an active RDP session",
        mockT
      ),
      "stage.errHiDpiUnsupportedRdp"
    );
  });

  it("maps host SCOPE_DENIED desktop_control errors to stage.errHostDiagExportDenied", () => {
    assert.equal(
      localizeRemoteError(
        "SCOPE_DENIED: controller lacks [desktop_control] scope",
        mockT
      ),
      "stage.errHostDiagExportDenied"
    );
    assert.equal(
      localizeRemoteError("scope_denied: desktop_control required", mockT),
      "stage.errHostDiagExportDenied"
    );
    assert.equal(
      localizeRemoteError("PERM_DIAG_EXPORT_DENIED", mockT),
      "stage.errHostDiagExportDenied"
    );
  });

  it("maps HIDPI_UNSUPPORTED and HIDPI_MODE_UNSUPPORTED to stage.errHiDpiUnsupported", () => {
    assert.equal(
      localizeRemoteError(
        "HIDPI_UNSUPPORTED: display has no native 2x HiDPI mode",
        mockT
      ),
      "stage.errHiDpiUnsupported"
    );
    assert.equal(
      localizeRemoteError("HIDPI_MODE_UNSUPPORTED: no 2x mode", mockT),
      "stage.errHiDpiUnsupported"
    );
  });

  it("maps HIDPI_MODE_UNAVAILABLE and COMBINED_DESKTOP_FIXED_TOPOLOGY cleanly", () => {
    assert.equal(
      localizeRemoteError(
        "HIDPI_MODE_UNAVAILABLE: HiDPI mode unavailable at 1920x1080",
        mockT
      ),
      "stage.errHiDpiModeUnavailable"
    );
    assert.equal(
      localizeRemoteError(
        "COMBINED_DESKTOP_FIXED_TOPOLOGY: display resolution cannot be changed on combined All Displays view",
        mockT
      ),
      "stage.errCombinedDesktopFixedTopology"
    );
    assert.equal(
      localizeRemoteError(
        "DISPLAY_SCALE_UNSUPPORTED: display does not support OS scaling",
        mockT
      ),
      "stage.errSystemScaleUnsupported"
    );
    assert.equal(
      localizeRemoteError(
        "DISPLAY_SCALE_UNAVAILABLE: requested OS scale unavailable",
        mockT
      ),
      "stage.errSystemScaleUnavailable"
    );
  });
});

describe("errorLocalizer E2EE & relay/KRP handshake timeouts", () => {
  it("maps relay host join & handshake timeouts to errors.rpcTimedOut", () => {
    assert.equal(
      localizeRemoteError(
        "REMOTE_RPC_TIMED_OUT: waiting for remote host relay handshake timed out",
        mockT
      ),
      "errors.rpcTimedOut"
    );
    assert.equal(
      localizeRemoteError("remote host did not respond to E2EE handshake", mockT),
      "errors.rpcTimedOut"
    );
    assert.equal(
      localizeRemoteError("relay_host_join_timeout", mockT),
      "errors.rpcTimedOut"
    );
    assert.equal(
      localizeRemoteError("KRP handshake timed out", mockT),
      "errors.rpcTimedOut"
    );
  });

  it("maps legacy E2EE handshake timed out (without E2EE_REQUIRED prefix) to errors.rpcTimedOut", () => {
    assert.equal(
      localizeRemoteError(
        "E2EE handshake timed out (plaintext KRP fallback is strictly forbidden)",
        mockT
      ),
      "errors.rpcTimedOut"
    );
  });

  it("keeps E2EE_REQUIRED and unencrypted plaintext frame rejections mapped to errors.e2eeOrIdentityMismatch", () => {
    assert.equal(
      localizeRemoteError(
        "E2EE_REQUIRED: rejected unencrypted plaintext frame during E2EE handshake",
        mockT
      ),
      "errors.e2eeOrIdentityMismatch"
    );
    assert.equal(
      localizeRemoteError("rejected unencrypted plaintext frame", mockT),
      "errors.e2eeOrIdentityMismatch"
    );
  });
});

describe("errorLocalizer RPC connection closed & virtual display failure details", () => {
  it("maps 'remote connection closed while awaiting RPC' to errors.rpcConnectionClosed ahead of peerDisconnected", () => {
    assert.equal(
      localizeRemoteError("remote connection closed while awaiting RPC", mockT),
      "errors.rpcConnectionClosed"
    );
    assert.equal(
      localizeRemoteError(
        "create_virtual_display_failed: remote connection closed while awaiting RPC",
        mockT
      ),
      "errors.rpcConnectionClosed"
    );
    assert.equal(
      localizeRemoteError("remote connection closed", mockT),
      "errors.peerDisconnected"
    );
  });

  it("maps VIRTUAL_DISPLAY_WIN10_ADAPTER_INIT_FAILED to stage.errVirtualDisplayWin10AdapterInitFailed", () => {
    assert.equal(
      localizeRemoteError(
        "VIRTUAL_DISPLAY_WIN10_ADAPTER_INIT_FAILED: compatible driver loaded but Windows exposed no virtual output",
        mockT
      ),
      "stage.errVirtualDisplayWin10AdapterInitFailed"
    );
  });

  it("preserves non-empty descriptive detail on create_virtual_display_failed while hiding bare codes", () => {
    assert.equal(
      localizeRemoteError(
        "create_virtual_display_failed: Windows IDD driver install exited with code 1603",
        mockT
      ),
      "Windows IDD driver install exited with code 1603"
    );
    assert.equal(
      localizeRemoteError("create_virtual_display_failed", mockT),
      "stage.errVirtualDisplayFailed"
    );
    assert.equal(
      localizeRemoteError("create_virtual_display_failed:   ", mockT),
      "stage.errVirtualDisplayFailed"
    );
  });
});

describe("errorLocalizer peer connect & Error prefix normalization", () => {
  it("maps unauthenticated Web Peer ID errors and legacy Private WSS errors cleanly", () => {
    assert.equal(
      localizeRemoteError(new Error("PEER_CONNECT_LOGIN_OR_RELAY_REQUIRED"), mockT),
      "errors.peerConnectLoginOrRelayRequired"
    );
    assert.equal(
      localizeRemoteError(new Error("Private WSS relay URL is not configured"), mockT),
      "errors.peerConnectLoginOrRelayRequired"
    );
    assert.equal(
      localizeRemoteError("Error: Private WSS relay URL is not configured", mockT),
      "errors.peerConnectLoginOrRelayRequired"
    );
    assert.equal(
      localizeRemoteError(new Error("PEER_CODE_NOT_FOUND"), mockT),
      "errors.peerCodeNotFound"
    );
    assert.equal(
      localizeRemoteError(new Error("PEER_ID_REQUIRED"), mockT),
      "errors.peerIdRequired"
    );
  });
});

describe("errorLocalizer WoL host configuration errors", () => {
  it("maps wol_* backend errors to localized error keys", () => {
    assert.equal(
      localizeRemoteError("wol_verification_required: run check first", mockT),
      "errors.wolVerificationRequired"
    );
    assert.equal(
      localizeRemoteError("wol_bios_confirm_required: confirm BIOS", mockT),
      "errors.wolBiosConfirmRequired"
    );
    assert.equal(
      localizeRemoteError("wol_mac_required: select MAC", mockT),
      "errors.wolMacRequired"
    );
    assert.equal(
      localizeRemoteError("wol_not_configured", mockT),
      "errors.wolNotConfigured"
    );
    assert.equal(
      localizeRemoteError("wol_unsupported_os", mockT),
      "errors.wolUnsupportedOs"
    );
  });
});

describe("errorLocalizer PIN vs non-PIN unauthorized errors", () => {
  it("maps invalid_pin_or_token to errors.invalidPinOrToken while excluding non-PIN unauthorized errors", () => {
    assert.equal(
      localizeRemoteError("invalid_pin_or_token: invalid security code", mockT),
      "errors.invalidPinOrToken"
    );
    assert.equal(
      localizeRemoteError("unauthorized: no pending authentication handshake", mockT) !==
        "errors.invalidPinOrToken",
      true
    );
    assert.equal(
      localizeRemoteError("HTTP 401 unauthorized: sign in to KuKu account first", mockT) !==
        "errors.invalidPinOrToken",
      true
    );
  });
});

describe("errorLocalizer Agent-Only Mode errors", () => {
  it("maps AGENT_ONLY_MODE_LOCKED, AGENT_ONLY_UNLOCK_PIN_REQUIRED, and AGENT_ONLY_UNLOCK_PIN_INVALID cleanly", () => {
    assert.equal(
      localizeRemoteError(
        "AGENT_ONLY_MODE_LOCKED: outbound remote control is locked on this host",
        mockT
      ),
      "errors.agentOnlyModeLocked"
    );
    assert.equal(
      localizeRemoteError("agent_only_mode_locked", mockT),
      "errors.agentOnlyModeLocked"
    );
    assert.equal(
      localizeRemoteError(
        "AGENT_ONLY_UNLOCK_PIN_REQUIRED: custom connection password is required",
        mockT
      ),
      "errors.agentOnlyUnlockPinRequired"
    );
    assert.equal(
      localizeRemoteError(
        "AGENT_ONLY_UNLOCK_PIN_INVALID: invalid custom connection password",
        mockT
      ),
      "errors.agentOnlyUnlockPinInvalid"
    );
  });
});

describe("errorLocalizer native IPC command mismatch", () => {
  it("maps Tauri missing-command errors to errors.nativeCoreUpgradeRequired", () => {
    assert.equal(
      localizeRemoteError("Command begin_mobile_host_antifraud_challenge not found", mockT),
      "errors.nativeCoreUpgradeRequired"
    );
    assert.equal(
      localizeRemoteError("Error: Command some_new_ipc_cmd not found", mockT),
      "errors.nativeCoreUpgradeRequired"
    );
  });

  it("maps mobile anti-fraud quiz, step, and declaration errors", () => {
    assert.equal(
      localizeRemoteError("MOBILE_ANTIFRAUD_QUIZ_WRONG: wrong answer", mockT),
      "errors.mobileAntiFraudQuizWrong"
    );
    assert.equal(
      localizeRemoteError("MOBILE_ANTIFRAUD_STEP_INVALID: bad step", mockT),
      "errors.mobileAntiFraudStepInvalid"
    );
    assert.equal(
      localizeRemoteError("MOBILE_ANTIFRAUD_DECLARATION_MISMATCH: mismatch", mockT),
      "errors.mobileAntiFraudDeclarationMismatch"
    );
  });
});

describe("errorLocalizer filesystem scope errors", () => {
  it("maps FILESYSTEM_SCOPE_DENIED and @drives scope errors to errors.filesystemScopeDenied", () => {
    assert.equal(
      localizeRemoteError(
        "FILESYSTEM_SCOPE_DENIED: @drives requires full_filesystem scope",
        mockT
      ),
      "errors.filesystemScopeDenied"
    );
    assert.equal(
      localizeRemoteError("@drives requires full_filesystem scope", mockT),
      "errors.filesystemScopeDenied"
    );
    assert.equal(
      localizeRemoteError(
        "FILESYSTEM_SCOPE_DENIED: path is outside user_home allowed directories",
        mockT
      ),
      "errors.filesystemScopeDenied"
    );
  });
});

describe("errorLocalizer LAN-Only Mode local vs remote host separation", () => {
  it("maps local_lan_only_mode to errors.localLanOnlyBlocked ahead of hostLanOnlyRejected", () => {
    assert.equal(
      localizeRemoteError(
        "local_lan_only_mode: non-LAN connection blocked while local LAN-Only Mode is active",
        mockT
      ),
      "errors.localLanOnlyBlocked"
    );
    assert.equal(
      localizeRemoteError("Error: LOCAL_LAN_ONLY_MODE: outbound WAN blocked", mockT),
      "errors.localLanOnlyBlocked"
    );
  });

  it("keeps remote lan_only_mode and Host is in LAN-Only Mode mapped to errors.hostLanOnlyRejected", () => {
    assert.equal(
      localizeRemoteError(
        "lan_only_mode: Host is in LAN-Only Mode (only local LAN connections allowed)",
        mockT
      ),
      "errors.hostLanOnlyRejected"
    );
    assert.equal(
      localizeRemoteError("Host is in LAN-Only Mode", mockT),
      "errors.hostLanOnlyRejected"
    );
  });
});

describe("errorLocalizer CN relay target-host vs local-client official update", () => {
  it("does not treat target-host CN relay rejections as local forced update errors", () => {
    const targetHostSamples = [
      "OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY: \u76ee\u6807\u88ab\u63a7\u7aef\u7248\u672c\u8fc7\u4f4e\u6216\u672a\u901a\u8fc7\u5b98\u65b9\u6784\u5efa\u6821\u9a8c",
      "OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY: host_tier_below_cn_threshold",
      "OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY: host_oracle_flagged",
    ];
    for (const sample of targetHostSamples) {
      assert.equal(isForceOfficialUpdateError(sample), false);
      assert.equal(localizeRemoteError(sample, mockT), "errors.targetHostOfficialUpdateRequired");
    }
  });

  it("still treats local controller CN relay rejections as forced official update errors", () => {
    const localControllerSamples = [
      "OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY: controller_tier_below_cn_threshold",
      "OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY",
    ];
    for (const sample of localControllerSamples) {
      assert.equal(isForceOfficialUpdateError(sample), true);
      assert.equal(
        localizeRemoteError(sample, mockT),
        "errors.controllerOfficialUpdateRequiredForCnRelay"
      );
    }
    assert.equal(typeof FORCE_OFFICIAL_UPDATE_EVENT, "string");
  });
});

describe("errorLocalizer self-hosted community pool conflict errors", () => {
  it("maps all three self-hosted pool conflict errors in both helpers", () => {
    const unverified =
      "self-hosted signal bridge failed (SELF_HOSTED_COMMUNITY_NODE_UNVERIFIED: not yet verified); skipping empty ephemeral room";
    const conflict =
      "self-hosted signal bridge failed (SELF_HOSTED_COMMUNITY_NODE_CONFLICT: already active)";
    const pool =
      "self-hosted signal bridge failed (official or community pool relay nodes cannot be bridged as self-hosted relays); skipping empty ephemeral room";

    assert.equal(
      localizeRemoteError(unverified, mockT),
      "errors.selfHostedCommunityNodeUnverified"
    );
    assert.equal(
      localizeSelfHostedFallbackDetail(unverified, mockT),
      "errors.selfHostedCommunityNodeUnverified"
    );
    assert.equal(
      localizeRemoteError(conflict, mockT),
      "errors.selfHostedCommunityNodeConflict"
    );
    assert.equal(
      localizeSelfHostedFallbackDetail(conflict, mockT),
      "errors.selfHostedCommunityNodeConflict"
    );
    assert.equal(localizeRemoteError(pool, mockT), "errors.selfHostedPoolNodeConflict");
    assert.equal(
      localizeSelfHostedFallbackDetail(pool, mockT),
      "errors.selfHostedPoolNodeConflict"
    );
  });

  it("passes generic transport details through unchanged in fallback modal helper", () => {
    assert.equal(
      localizeSelfHostedFallbackDetail("  dial tcp 203.0.113.10:17690: i/o timeout  ", mockT),
      "dial tcp 203.0.113.10:17690: i/o timeout"
    );
    assert.equal(localizeSelfHostedFallbackDetail("   ", mockT), "");
  });
});

describe("errorLocalizer MCP authorization errors", () => {
  it("maps PERM_MCP_DISABLED and MCP_SCOPE_DENIED to errors.mcpDisabled", () => {
    assert.equal(
      localizeRemoteError("PERM_MCP_DISABLED", mockT),
      "errors.mcpDisabled"
    );
    assert.equal(
      localizeRemoteError(
        "MCP_SCOPE_DENIED: AI MCP control is disabled in Security Center on the controlled host",
        mockT
      ),
      "errors.mcpDisabled"
    );
    assert.equal(
      localizeRemoteError(
        "MCP_SCOPE_DENIED: scope 'file_write' is not granted on the controlled host",
        mockT
      ),
      "errors.mcpDisabled"
    );
  });
});

describe("errorLocalizer OTA storage errors", () => {
  it("maps ENOSPC / os error 28 / INSUFFICIENT_STORAGE to errors.insufficientStorageOta", () => {
    assert.equal(
      localizeRemoteError("INSUFFICIENT_STORAGE: disk full", mockT),
      "errors.insufficientStorageOta"
    );
    assert.equal(
      localizeRemoteError("No space left on device (os error 28)", mockT),
      "errors.insufficientStorageOta"
    );
    assert.equal(
      localizeRemoteError("write error: os error 112", mockT),
      "errors.insufficientStorageOta"
    );
  });
});

describe("errorLocalizer E2EE sync vault crypto & lock errors", () => {
  it("maps E2EE_SYNC_UNLOCK_REQUIRED and E2EE_SYNC_INIT_REQUIRED", () => {
    assert.equal(
      localizeRemoteError("E2EE_SYNC_UNLOCK_REQUIRED: enter passphrase", mockT),
      "sshFallback.errSyncUnlockRequired"
    );
    assert.equal(
      localizeRemoteError("E2EE_SYNC_INIT_REQUIRED: initialize vault", mockT),
      "sshFallback.errSyncInitRequired"
    );
  });

  it("maps sync vault AEAD decryption, integrity, and encryption errors ahead of generic OTA checksum rules", () => {
    assert.equal(
      localizeRemoteError("sync vault AEAD decryption failed: bad tag", mockT),
      "sshFallback.errSyncVaultDecryptFailed"
    );
    assert.equal(
      localizeRemoteError("sync vault SHA-256 checksum mismatch", mockT),
      "sshFallback.errSyncVaultCorrupted"
    );
    assert.equal(
      localizeRemoteError("sync vault ciphertext truncated (len=12)", mockT),
      "sshFallback.errSyncVaultCorrupted"
    );
    assert.equal(
      localizeRemoteError("decompress sync vault failed: corrupt gzip stream", mockT),
      "sshFallback.errSyncVaultCorrupted"
    );
    assert.equal(
      localizeRemoteError("parse VaultSyncDocument failed: unexpected EOF", mockT),
      "sshFallback.errSyncVaultCorrupted"
    );
    assert.equal(
      localizeRemoteError("sync vault AEAD seal failed", mockT),
      "sshFallback.errSyncVaultEncryptFailed"
    );
    assert.equal(
      localizeRemoteError("invalid sync_dek length", mockT),
      "sshFallback.errSyncVaultEncryptFailed"
    );
  });
});

describe("account form feedback", () => {
  it("distinguishes credentials, mailbox codes and Turnstile", () => {
    assert.equal(localizeAccountSubmitError(new Error("invalid_credentials"), mockT), "errors.invalidCredentials");
    assert.equal(localizeAccountSubmitError("invalid_email_code", mockT), "errors.invalidOrExpiredCode");
    assert.equal(localizeAccountSubmitError("TURNSTILE_REQUIRED", mockT), "app.turnstileRequired");
    assert.equal(
      localizeAccountSubmitError("turnstile_failed: private details", mockT),
      'app.turnstileWidgetError:{"code":"Turnstile"}'
    );
  });
  it("keeps actionable status without exposing response bodies or challenge data", () => {
    assert.equal(localizeAccountSubmitError("HTTP 403: private details", mockT), "errors.forbidden (HTTP 403)");
    assert.equal(localizeAccountSubmitError("HTTP 502: <html>...</html>", mockT), "errors.genericOperationFailed (HTTP 502)");
    assert.equal(localizeAccountSubmitError("MFA_REQUIRED:{broken", mockT), "errors.genericOperationFailed");
    assert.equal(localizeAccountSubmitError("unknown: private details", mockT), "errors.genericOperationFailed");
  });
  it("distinguishes network errors, cooldown and mobile policy", () => {
    assert.equal(localizeAccountSubmitError("request timed out", mockT), "errors.operationTimedOut");
    assert.equal(localizeAccountSubmitError("TLS certificate error", mockT), "errors.networkError");
    assert.equal(localizeAccountSubmitError("AUTH_COOLDOWN retry_after_s=45", mockT), 'errors.authCooldown:{"sec":45}');
    assert.equal(
      localizeAccountSubmitError("UNOFFICIAL_MOBILE_BLOCKED: private details", mockT),
      "errors.unofficialMobileBlocked (UNOFFICIAL_MOBILE_BLOCKED)"
    );
  });
});
