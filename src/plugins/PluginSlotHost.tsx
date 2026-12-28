import { Component, Suspense, type ErrorInfo, type ReactNode } from "react";
import { pluginRegistry, usePluginEnabled } from "./pluginRegistry";
import type { OfficialPluginId, PluginSlotId } from "./pluginTypes";

interface BoundaryProps {
  pluginId: string;
  fallback?: ReactNode;
  children: ReactNode;
}

interface BoundaryState {
  hasError: boolean;
}

export class PluginSlotErrorBoundary extends Component<BoundaryProps, BoundaryState> {
  constructor(props: BoundaryProps) {
    super(props);
    this.state = { hasError: false };
  }

  static getDerivedStateFromError(): BoundaryState {
    return { hasError: true };
  }

  componentDidCatch(error: Error, _info: ErrorInfo): void {
    pluginRegistry.recordPluginFault(
      this.props.pluginId,
      error?.message || "Unexpected plugin render fault"
    );
  }

  render(): ReactNode {
    if (this.state.hasError) {
      return this.props.fallback ?? null;
    }
    return this.props.children;
  }
}

export function PluginSlotHost({
  pluginId,
  slot: _slot,
  fallback = null,
  loadingFallback = null,
  children,
}: {
  pluginId: OfficialPluginId;
  slot: PluginSlotId;
  fallback?: ReactNode;
  loadingFallback?: ReactNode;
  children: ReactNode;
}): ReactNode {
  const enabled = usePluginEnabled(pluginId);
  if (!enabled) return null;
  return (
    <PluginSlotErrorBoundary pluginId={pluginId} fallback={fallback}>
      <Suspense fallback={loadingFallback}>{children}</Suspense>
    </PluginSlotErrorBoundary>
  );
}
