import type { RemoteTargetSummary } from "../types/remote.ts";
import { pluginRegistry, usePluginsSnapshot } from "./pluginRegistry.ts";
import type { PluginsStateDocument } from "./pluginTypes.ts";

export type EmulatorEngineId =
  | "kukuvm"
  | "mumu"
  | "ldplayer"
  | "bluestacks"
  | "android_avd"
  | "waydroid"
  | "redroid"
  | (string & {});

export interface EmulatorProviderCapabilities {
  supportsStartStop: boolean;
  supportsClone: boolean;
  supportsMultiInstance: boolean;
  supportsHeadlessBoot: boolean;
  supportsAdbBridge: boolean;
}

export interface EmulatorHostMatchInput {
  targets: readonly RemoteTargetSummary[];
  osPlatform: string;
  nodeKind?: string | null;
  hostName?: string;
}

export interface EmulatorProviderDescriptor {
  pluginId: string;
  engineId: EmulatorEngineId;
  displayName: string;
  capabilities: EmulatorProviderCapabilities;
  matchHost: (input: EmulatorHostMatchInput) => boolean;
}

const DESKTOP_NODE_KINDS = new Set([
  "windows_desktop",
  "macos_desktop",
  "linux_desktop",
  "linux_server",
  "harmony_os_desktop",
]);

function isExplicitDesktopHost(
  targets: readonly RemoteTargetSummary[],
  nodeKind?: string | null
): boolean {
  if (nodeKind && DESKTOP_NODE_KINDS.has(nodeKind)) {
    return true;
  }
  return targets.some((tg) => DESKTOP_NODE_KINDS.has(tg.capabilities.node_kind));
}

export function isKuKuVmHostMatch(input: EmulatorHostMatchInput): boolean {
  if (isExplicitDesktopHost(input.targets, input.nodeKind)) {
    return false;
  }
  if (input.nodeKind === "kuku_vm_instance") {
    return true;
  }
  if (
    input.targets.some(
      (tg) =>
        tg.capabilities.node_kind === "kuku_vm_instance" ||
        Boolean(tg.capabilities.android?.supports_vm_lifecycle)
    )
  ) {
    return true;
  }
  if (
    !input.nodeKind &&
    input.targets.length === 0 &&
    input.osPlatform.toLowerCase().includes("mac")
  ) {
    return true;
  }
  return false;
}

export const KUKUVM_EMULATOR_PROVIDER: EmulatorProviderDescriptor = {
  pluginId: "kuku.vm-kukuvm",
  engineId: "kukuvm",
  displayName: "KuKuVM",
  capabilities: {
    supportsStartStop: true,
    supportsClone: true,
    supportsMultiInstance: true,
    supportsHeadlessBoot: true,
    supportsAdbBridge: true,
  },
  matchHost: isKuKuVmHostMatch,
};

const REGISTERED_PROVIDERS: EmulatorProviderDescriptor[] = [
  KUKUVM_EMULATOR_PROVIDER,
];

export function registerEmulatorProvider(
  provider: EmulatorProviderDescriptor
): () => void {
  const existingIdx = REGISTERED_PROVIDERS.findIndex(
    (p) => p.pluginId === provider.pluginId && p.engineId === provider.engineId
  );
  if (existingIdx >= 0) {
    REGISTERED_PROVIDERS[existingIdx] = provider;
  } else {
    REGISTERED_PROVIDERS.push(provider);
  }
  return () => {
    const idx = REGISTERED_PROVIDERS.findIndex(
      (p) => p.pluginId === provider.pluginId && p.engineId === provider.engineId
    );
    if (idx >= 0) {
      REGISTERED_PROVIDERS.splice(idx, 1);
    }
  };
}

export function listRegisteredEmulatorProviders(): readonly EmulatorProviderDescriptor[] {
  return [...REGISTERED_PROVIDERS];
}

function isProviderPluginEnabled(
  pluginId: string,
  snapshot?: PluginsStateDocument
): boolean {
  const state = snapshot ? snapshot.plugins[pluginId] : pluginRegistry.getPluginState(pluginId);
  return Boolean(state && state.installed && state.enabled && !state.quarantined);
}

export function findKnownEmulatorProvider(
  input: EmulatorHostMatchInput
): EmulatorProviderDescriptor | undefined {
  return REGISTERED_PROVIDERS.find((p) => {
    try {
      return p.matchHost(input);
    } catch {
      return false;
    }
  });
}

export function findEnabledEmulatorProvider(
  input: EmulatorHostMatchInput,
  snapshot?: PluginsStateDocument
): EmulatorProviderDescriptor | undefined {
  return REGISTERED_PROVIDERS.find((p) => {
    if (!isProviderPluginEnabled(p.pluginId, snapshot)) return false;
    try {
      return p.matchHost(input);
    } catch {
      return false;
    }
  });
}

export function isKnownEmulatorHost(input: EmulatorHostMatchInput): boolean {
  return Boolean(findKnownEmulatorProvider(input));
}

export function isEmulatorHostEnabled(
  input: EmulatorHostMatchInput,
  snapshot?: PluginsStateDocument
): boolean {
  return Boolean(findEnabledEmulatorProvider(input, snapshot));
}

export function useEnabledEmulatorProviders(): EmulatorProviderDescriptor[] {
  const snapshot = usePluginsSnapshot();
  return REGISTERED_PROVIDERS.filter((p) =>
    isProviderPluginEnabled(p.pluginId, snapshot)
  );
}

export function useEmulatorSupportEnabled(): boolean {
  return useEnabledEmulatorProviders().length > 0;
}
