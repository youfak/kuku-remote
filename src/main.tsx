import React from "react";
import ReactDOM from "react-dom/client";
import {
  confirmAppBootHealthy,
  confirmHotUiHealthy,
  isLegacyIosClient,
  reportHotUiBootFailure,
} from "./api/remote";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { I18nProvider, preloadInitialLocale, useI18n } from "./i18n";
import { initThemeOnBoot } from "./theme/themeEngine";
import { installGlobalFrontendDiagHooks } from "./utils/diagLogger";
import { scheduleHotUiHealthConfirmation } from "./utils/hotUiWatchdog";
import "./ui.css";
import "./styles.css";
import "./workspace.css";
import "./styles/touchKeymap.css";
import { TooltipProvider } from "./components/ui/tooltip";

function GuardViewRoot({
  Component,
}: {
  Component: React.ComponentType<{ t: (key: string, params?: Record<string, string | number>) => string }>;
}) {
  const { t } = useI18n();
  return <Component t={t} />;
}

async function mountApp() {
  const search = typeof window !== "undefined" ? window.location.search : "";
  const isHostGuardView =
    typeof window !== "undefined" &&
    new URLSearchParams(search).get("view") === "host-guard";

  if (
    !isHostGuardView &&
    import.meta.env.VITE_KUKU_DEMO === "1" &&
    typeof window !== "undefined" &&
    new URLSearchParams(search).get("demo") === "1"
  ) {
    const demo = await import("./demo/readmeDemoRuntime");
    demo.seedDemoLocalStorage();
  }

  installGlobalFrontendDiagHooks();
  initThemeOnBoot();
  if (typeof document !== "undefined" && isLegacyIosClient()) {
    document.documentElement.dataset.iosLegacyBackdrop = "1";
  }
  try {
    await Promise.race([
      preloadInitialLocale(),
      new Promise<void>((resolve) => setTimeout(resolve, 3000)),
    ]);
  } catch {
    // Fallback `"en"` catalog is statically bundled, so startup continues safely.
  }

  const rootEl = document.getElementById("root") as HTMLElement;
  if (isHostGuardView) {
    document.documentElement.dataset.guardView = "1";
    const { HostGuardFloatingWindow } = await import("./components/HostGuardBanner");
    ReactDOM.createRoot(rootEl).render(
      <React.StrictMode>
        <ErrorBoundary>
          <I18nProvider>
            <GuardViewRoot Component={HostGuardFloatingWindow} />
          </I18nProvider>
        </ErrorBoundary>
      </React.StrictMode>
    );
  } else {
    const { default: App } = await import("./App");
    ReactDOM.createRoot(rootEl).render(
      <React.StrictMode>
        <ErrorBoundary>
          <I18nProvider>
            <TooltipProvider delayDuration={350}>
              <App />
            </TooltipProvider>
          </I18nProvider>
        </ErrorBoundary>
      </React.StrictMode>
    );
  }

  if (typeof window !== "undefined") {
    const hotVer = window.__KUKU_ACTIVE_HOT_UI_VERSION__;
    scheduleHotUiHealthConfirmation({
      isFatal: () => Boolean(window.__KUKU_HOT_UI_FATAL__),
      hasMountedDom: () => Boolean(rootEl && rootEl.childElementCount > 0),
      onConfirm: () => {
        if (hotVer) {
          window.__KUKU_HOT_UI_CONFIRMED__ = true;
          window.__KUKU_CLEAR_HOT_UI_WATCHDOG__?.();
          void confirmHotUiHealthy(hotVer)
            .then(() => {
              try {
                const pendingHotVer = window.localStorage.getItem("kuku_pending_ui_hot_toast_ver");
                window.localStorage.removeItem("kuku_pending_ui_hot_toast_ver");
                if (
                  pendingHotVer &&
                  pendingHotVer.replace(/^v/i, "") === hotVer.replace(/^v/i, "")
                ) {
                  window.sessionStorage.setItem("kuku_verified_ui_hot_toast_ver", pendingHotVer);
                  window.dispatchEvent(
                    new CustomEvent("kuku:ui-hot-verified", {
                      detail: { version: pendingHotVer },
                    })
                  );
                }
              } catch {
                // ignore storage errors
              }
            })
            .catch(() => {
              try {
                window.localStorage.removeItem("kuku_pending_ui_hot_toast_ver");
              } catch {
                // ignore storage errors
              }
            });
        } else {
          try {
            window.localStorage.removeItem("kuku_pending_ui_hot_toast_ver");
          } catch {
            // ignore storage errors
          }
        }
        void confirmAppBootHealthy().catch(() => {});
      },
    });
  }
}

void mountApp().catch((err) => {
  console.error("[kuku-remote] mountApp failed:", err);
  if (typeof window !== "undefined") {
    window.__KUKU_HOT_UI_FATAL__ = true;
    window.__KUKU_CLEAR_HOT_UI_WATCHDOG__?.();
    const hotVer = window.__KUKU_ACTIVE_HOT_UI_VERSION__;
    if (hotVer) {
      void reportHotUiBootFailure(hotVer, String(err)).finally(() => {
        window.location.reload();
      });
    }
  }
});
