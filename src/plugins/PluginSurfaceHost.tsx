import { ArrowLeft, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  PluginIframeSandbox,
  type PluginIframeSandboxHostContext,
} from "./PluginIframeSandbox";
import {
  closePluginDrawer,
  closePluginModal,
  closePluginWorkspace,
  useActivePluginDrawer,
  useActivePluginModal,
  useActivePluginWorkspace,
} from "./pluginRuntimeBus";
import { PluginSlotErrorBoundary } from "./PluginSlotHost";

function PluginSurfaceHostInner({
  hostContext,
  isMobile = false,
  closeLabel = "Close",
}: {
  hostContext: PluginIframeSandboxHostContext;
  isMobile?: boolean;
  closeLabel?: string;
}) {
  const drawer = useActivePluginDrawer();
  const modal = useActivePluginModal();
  const workspace = useActivePluginWorkspace();

  return (
    <>
      {drawer && (
        <div
          data-plugin-drawer={drawer.pluginId}
          className={
            isMobile
              ? "fixed inset-x-0 bottom-0 z-[55] flex h-[70dvh] flex-col overflow-hidden rounded-t-2xl border-t border-border bg-background shadow-2xl"
              : "fixed inset-y-0 right-0 z-[55] flex max-w-[92vw] flex-col overflow-hidden border-l border-border bg-background shadow-2xl"
          }
          style={isMobile ? undefined : { width: drawer.width ?? 360 }}
        >
          <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border px-3 py-2">
            <span className="min-w-0 flex-1 truncate text-sm font-semibold">{drawer.title}</span>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={closeLabel}
              onClick={closePluginDrawer}
            >
              <X className="size-4" />
            </Button>
          </div>
          <PluginSlotErrorBoundary pluginId={drawer.pluginId}>
            <PluginIframeSandbox
              pluginId={drawer.pluginId}
              entryPath={drawer.entryPath}
              permissions={drawer.permissions}
              title={drawer.title}
              hostContext={hostContext}
              className="min-h-0 flex-1 w-full border-0 bg-background"
            />
          </PluginSlotErrorBoundary>
        </div>
      )}

      <Dialog
        open={Boolean(modal)}
        onOpenChange={(open) => {
          if (!open) closePluginModal();
        }}
      >
        <DialogContent className="w-[min(calc(100dvw-24px),46rem)] max-h-[85dvh] max-w-2xl sm:max-w-2xl overflow-y-auto">
          <DialogHeader>
            <DialogTitle className="truncate text-sm">{modal?.title ?? ""}</DialogTitle>
          </DialogHeader>
          {modal && (
            <PluginSlotErrorBoundary pluginId={modal.pluginId}>
              <PluginIframeSandbox
                pluginId={modal.pluginId}
                entryPath={modal.entryPath}
                permissions={modal.permissions}
                title={modal.title}
                hostContext={hostContext}
                className="h-[420px] w-full rounded-lg border border-border/70 bg-background"
              />
            </PluginSlotErrorBoundary>
          )}
        </DialogContent>
      </Dialog>

      {workspace && (
        <div
          data-plugin-workspace={workspace.pluginId}
          className="fixed inset-0 z-[58] flex flex-col bg-background"
        >
          <header className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-2">
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={closeLabel}
              onClick={closePluginWorkspace}
            >
              <ArrowLeft className="size-4" />
            </Button>
            <h2 className="min-w-0 flex-1 truncate text-sm font-semibold">{workspace.title}</h2>
          </header>
          <PluginSlotErrorBoundary pluginId={workspace.pluginId}>
            <PluginIframeSandbox
              pluginId={workspace.pluginId}
              entryPath={workspace.entryPath}
              permissions={workspace.permissions}
              title={workspace.title}
              hostContext={hostContext}
              className="min-h-0 flex-1 w-full border-0 bg-background"
            />
          </PluginSlotErrorBoundary>
        </div>
      )}
    </>
  );
}

/**
 * Host container for ABI v1.3 `open_drawer`, `open_modal`, and `open_workspace` plugin actions.
 * Completely omitted from App Store builds (`__KUKU_STORE_CHANNEL__`).
 */
export function PluginSurfaceHost(props: {
  hostContext: PluginIframeSandboxHostContext;
  isMobile?: boolean;
  closeLabel?: string;
}) {
  if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) {
    return null;
  }
  return <PluginSurfaceHostInner {...props} />;
}
