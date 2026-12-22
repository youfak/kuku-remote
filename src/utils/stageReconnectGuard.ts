export type AppMainSection =
  | "devices"
  | "wall"
  | "stage"
  | "apps"
  | "transfer"
  | "settings"
  | "terminal"
  | "assist";

export function nextSectionAfterHostCleared<T extends string>(sec: T): T | "devices" {
  return sec === "stage" || sec === "terminal" ? "devices" : sec;
}

export type ReconnectCompletionAction = "disconnect_stale" | "abort_retry" | "continue";

export interface ReconnectCompletionParams {
  cancelled: boolean;
  manuallyDisconnected: boolean;
  reconnectedConnected: boolean;
}

/**
 * Decides how an auto-reconnect loop should react after an async connect attempt resolves.
 *
 * Crucially, effect cleanup (`cancelled = true`) is NOT a signal to disconnect a freshly
 * established session: on Tauri/mobile, `install_connected_client` emits
 * `remote-hosts-transport-updated` before `connectRemoteHost` resolves, which triggers
 * `refreshHosts()` -> `needsStageAutoReconnect = false` -> cleanup.
 */
export function resolveReconnectCompletionAction(
  params: ReconnectCompletionParams
): ReconnectCompletionAction {
  if (params.manuallyDisconnected) {
    return params.reconnectedConnected ? "disconnect_stale" : "abort_retry";
  }
  if (params.cancelled) {
    return params.reconnectedConnected ? "continue" : "abort_retry";
  }
  return "continue";
}

export interface OrphanStageParams {
  isMainWindow: boolean;
  isStandalone: boolean;
  activeSection: string;
  hasActiveHost: boolean;
  hasActiveTarget: boolean;
  hasPendingStageConnect: boolean;
  hasHandoffHold: boolean;
}

/**
 * Belt-and-suspenders guard: main window must never remain stranded on the empty `"stage"`
 * card when there is no active host/target, pending connect, or handoff hold.
 */
export function shouldAutoExitOrphanStage(params: OrphanStageParams): boolean {
  return (
    params.isMainWindow &&
    !params.isStandalone &&
    params.activeSection === "stage" &&
    (!params.hasActiveHost || !params.hasActiveTarget) &&
    !params.hasPendingStageConnect &&
    !params.hasHandoffHold
  );
}
