import {
  Check,
  Cloud,
  Copy,
  Download,
  Gamepad2,
  Keyboard,
  Loader2,
  LogIn,
  MoreVertical,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  Share2,
  Trash2,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { remoteApi } from "../api/remote";
import type { CloudKeymapPlanSummary, TargetCapabilities } from "../types/remote";
import {
  BUILTIN_TOUCH_KEYMAP_PLANS,
  clonePlanAsCustom,
  createBlankCustomPlan,
  decodeTouchKeymapShareCode,
  encodeTouchKeymapShareCode,
  findLocalPlanByOfficialId,
  isCloudShortShareCode,
  localizeOfficialPresetSummary,
  resolveOfficialPresetI18nMeta,
  sanitizeTouchKeymapPlan,
  type TouchKeymapPlan,
  type TouchKeymapStoreState,
} from "../utils/touchKeymapSchema";
import { panelNavigation } from "./stagePanelKeys";

export interface TouchKeymapPlanDrawerProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  open: boolean;
  store: TouchKeymapStoreState;
  activePlan: TouchKeymapPlan;
  capabilities?: TargetCapabilities["input"];
  cloudEnabled?: boolean;
  isSignedIn?: boolean;
  onOpenAuthModal?: () => void;
  onClose: () => void;
  onApplyPlan: (planId: string) => void;
  onCreateOrClonePlan: (plan: TouchKeymapPlan, openEditor: boolean) => void;
  onEditPlan: (plan: TouchKeymapPlan) => void;
  onDeletePlan: (planId: string) => void;
  onImportPlan: (plan: TouchKeymapPlan) => void;
  onMergeCloudPlans?: (plans: TouchKeymapPlan[]) => void;
}

type DrawerTab = "official" | "mine";
type OfficialFilter = "all" | "desktop" | "fps" | "moba" | "rpg" | "gamepad";

const OFFICIAL_FILTERS: readonly OfficialFilter[] = [
  "all",
  "desktop",
  "fps",
  "moba",
  "rpg",
  "gamepad",
];

type ShareModalState =
  | null
  | { mode: "import" }
  | { mode: "share"; plan: TouchKeymapPlan };

interface OfficialDisplayEntry {
  id: string;
  name: string;
  description: string;
  category: string;
  isRecommended: boolean;
  controlCount: number;
  cloudSummary?: CloudKeymapPlanSummary;
  localPreset?: TouchKeymapPlan;
}

export function TouchKeymapPlanDrawer({
  t,
  open,
  store,
  activePlan,
  capabilities,
  cloudEnabled = false,
  isSignedIn = false,
  onOpenAuthModal,
  onClose,
  onApplyPlan,
  onCreateOrClonePlan,
  onEditPlan,
  onDeletePlan,
  onImportPlan,
  onMergeCloudPlans,
}: TouchKeymapPlanDrawerProps) {
  const [tab, setTab] = useState<DrawerTab>("mine");
  const [officialFilter, setOfficialFilter] = useState<OfficialFilter>("all");
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchText, setSearchText] = useState("");
  const [debouncedSearch, setDebouncedSearch] = useState("");

  const [cloudOfficial, setCloudOfficial] = useState<CloudKeymapPlanSummary[]>([]);
  const [loadingOfficial, setLoadingOfficial] = useState(false);
  const [officialOfflineFallback, setOfficialOfflineFallback] = useState(false);
  const [applyingId, setApplyingId] = useState<string | null>(null);

  const [syncingMine, setSyncingMine] = useState(false);
  const [syncStatusMsg, setSyncStatusMsg] = useState<string | null>(null);
  const syncInFlightRef = useRef(false);
  const didAutoSyncForOpenRef = useRef(false);
  const storePlansRef = useRef(store.plans);
  storePlansRef.current = store.plans;
  const onMergeCloudPlansRef = useRef(onMergeCloudPlans);
  onMergeCloudPlansRef.current = onMergeCloudPlans;

  const [menuOpenId, setMenuOpenId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  const [shareModal, setShareModal] = useState<ShareModalState>(null);
  const [shortCode, setShortCode] = useState<string | null>(null);
  const [creatingShortCode, setCreatingShortCode] = useState(false);
  const [shortCodeError, setShortCodeError] = useState<string | null>(null);

  const [importText, setImportText] = useState("");
  const [importBusy, setImportBusy] = useState(false);
  const [importError, setImportError] = useState<string | null>(null);
  const [copiedMode, setCopiedMode] = useState<"code" | "short" | "json" | null>(null);

  useEffect(() => {
    const timer = setTimeout(() => {
      setDebouncedSearch(searchText.trim());
    }, 250);
    return () => clearTimeout(timer);
  }, [searchText]);

  const loadCloudOfficial = useCallback(async () => {
    if (!cloudEnabled) return;
    setLoadingOfficial(true);
    setOfficialOfflineFallback(false);
    try {
      const items = await remoteApi.listCloudOfficialKeymapPlans(null, null, null);
      setCloudOfficial(Array.isArray(items) ? items : []);
    } catch {
      setCloudOfficial([]);
      setOfficialOfflineFallback(true);
    } finally {
      setLoadingOfficial(false);
    }
  }, [cloudEnabled]);

  const handleSyncMyCloudPlans = useCallback(async () => {
    if (!cloudEnabled || !isSignedIn || !onMergeCloudPlansRef.current) return;
    if (syncInFlightRef.current) return;
    syncInFlightRef.current = true;
    setSyncingMine(true);
    setSyncStatusMsg(null);
    let pushed = 0;
    try {
      const pendingUploads = storePlansRef.current.filter(
        (p) => !p.builtin && !p.cloudSynced && p.controls.length > 0
      );
      const uploadedLocal: TouchKeymapPlan[] = [];
      for (let i = 0; i < pendingUploads.length; i += 1) {
        const p = pendingUploads[i];
        try {
          await remoteApi.upsertCloudUserKeymapPlan({
            id: p.id,
            name: p.name,
            description: "",
            category: p.category,
            game_tag: "",
            target_os: "all",
            control_count: p.controls.length,
            plan_json: JSON.stringify(p),
          });
          uploadedLocal.push({ ...p, cloudSynced: true });
          pushed += 1;
        } catch {
          // Continue remaining uploads.
        }
      }

      const summaries = await remoteApi.listCloudUserKeymapPlans();
      const loaded: TouchKeymapPlan[] = [...uploadedLocal];
      const BATCH_SIZE = 4;
      for (let i = 0; i < summaries.length; i += BATCH_SIZE) {
        const chunk = summaries.slice(i, i + BATCH_SIZE);
        const results = await Promise.allSettled(
          chunk.map((s) => remoteApi.getCloudKeymapPlanContent(s.id))
        );
        for (let j = 0; j < results.length; j += 1) {
          const r = results[j];
          if (r.status !== "fulfilled") continue;
          const detail = r.value;
          try {
            const parsed = JSON.parse(detail.plan_json) as unknown;
            const sanitized = sanitizeTouchKeymapPlan(
              {
                ...(parsed && typeof parsed === "object" ? parsed : {}),
                id: detail.id,
                name: detail.name,
                category: detail.category,
                updatedAtMs: detail.updated_at_ms,
                cloudSynced: true,
              },
              { preserveBuiltin: false }
            );
            if (sanitized) loaded.push({ ...sanitized, cloudSynced: true });
          } catch {
            // Skip malformed entry.
          }
        }
      }
      if (loaded.length > 0) {
        onMergeCloudPlansRef.current?.(loaded);
      }
      setSyncStatusMsg(
        t("touchKeymap.cloudSyncBidirectionalDone", {
          pushed,
          pulled: summaries.length,
        })
      );
    } catch {
      setSyncStatusMsg(t("touchKeymap.cloudSyncFailed"));
    } finally {
      syncInFlightRef.current = false;
      setSyncingMine(false);
    }
  }, [cloudEnabled, isSignedIn, t]);

  useEffect(() => {
    if (!open || tab !== "mine") {
      didAutoSyncForOpenRef.current = false;
    }
    if (!open) return;
    if (tab === "official" && cloudEnabled) {
      void loadCloudOfficial();
    }
    if (tab === "mine" && cloudEnabled && isSignedIn && !didAutoSyncForOpenRef.current) {
      didAutoSyncForOpenRef.current = true;
      void handleSyncMyCloudPlans();
    }
  }, [open, tab, cloudEnabled, isSignedIn, loadCloudOfficial, handleSyncMyCloudPlans]);

  useEffect(() => {
    if (!open) {
      setMenuOpenId(null);
      setConfirmDeleteId(null);
      setShareModal(null);
    }
  }, [open]);

  const modalSharePlan = shareModal && shareModal.mode === "share" ? shareModal.plan : null;
  const activeShareCode = useMemo(
    () => (modalSharePlan ? encodeTouchKeymapShareCode(modalSharePlan) : ""),
    [modalSharePlan]
  );
  const activeJsonText = useMemo(
    () => (modalSharePlan ? JSON.stringify(modalSharePlan, null, 2) : ""),
    [modalSharePlan]
  );

  const importIsShortCode = useMemo(
    () => isCloudShortShareCode(importText),
    [importText]
  );
  const importPreview = useMemo(() => {
    if (!importText.trim() || importIsShortCode) return null;
    return decodeTouchKeymapShareCode(importText);
  }, [importText, importIsShortCode]);

  if (!open) return null;

  const getPlanTitle = (p: TouchKeymapPlan) => {
    if (p.nameKey) return t(p.nameKey);
    if (p.sourceOfficialId) {
      const meta = resolveOfficialPresetI18nMeta(p.sourceOfficialId);
      if (meta && p.name.trim().toLowerCase() === meta.rawEnglishName.toLowerCase()) {
        return t(meta.nameKey);
      }
    }
    return p.name;
  };
  const gamepadUnsupported = capabilities && !capabilities.gamepad;

  const copyText = (text: string, mode: "code" | "short" | "json") => {
    const finish = () => {
      setCopiedMode(mode);
      setTimeout(() => setCopiedMode(null), 1800);
    };
    const fallbackExecCopy = () => {
      if (typeof document === "undefined") return;
      try {
        const ta = document.createElement("textarea");
        ta.value = text;
        ta.style.position = "fixed";
        ta.style.opacity = "0";
        document.body.appendChild(ta);
        ta.select();
        document.execCommand("copy");
        document.body.removeChild(ta);
        finish();
      } catch {
        // Ignore clipboard errors.
      }
    };
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(text).then(finish).catch(fallbackExecCopy);
      return;
    }
    fallbackExecCopy();
  };

  const handleApplyOfficialEntry = async (
    entry: OfficialDisplayEntry,
    cloneForEdit: boolean
  ) => {
    setMenuOpenId(null);
    if (entry.localPreset && !entry.cloudSummary) {
      if (cloneForEdit) {
        onCreateOrClonePlan(
          clonePlanAsCustom(
            entry.localPreset,
            `${entry.name} (${t("touchKeymap.catCustom")})`
          ),
          true
        );
      } else {
        onApplyPlan(entry.localPreset.id);
        onClose();
      }
      return;
    }
    if (!entry.cloudSummary) return;
    const summary = entry.cloudSummary;
    if (!cloneForEdit && summary.id === "official-default-general") {
      onApplyPlan(defaultBuiltin.id);
      onClose();
      return;
    }
    setApplyingId(summary.id);
    try {
      const existingLocal = !cloneForEdit
        ? findLocalPlanByOfficialId(store, summary.id)
        : null;
      const detail = await remoteApi.getCloudKeymapPlanContent(summary.id);
      const parsed = JSON.parse(detail.plan_json) as unknown;
      const localizedName = entry.name || detail.name;
      const sanitized = sanitizeTouchKeymapPlan(
        {
          ...(parsed && typeof parsed === "object" ? parsed : {}),
          name: localizedName,
          category: detail.category,
        },
        { forceCustom: true }
      );
      if (sanitized) {
        if (existingLocal) {
          onImportPlan({
            ...sanitized,
            id: existingLocal.id,
            sourceOfficialId: summary.id,
            updatedAtMs: Date.now(),
          });
        } else {
          const cloned: TouchKeymapPlan = {
            ...clonePlanAsCustom(
              sanitized,
              cloneForEdit
                ? `${localizedName} (${t("touchKeymap.catCustom")})`
                : localizedName
            ),
            ...(cloneForEdit ? {} : { sourceOfficialId: summary.id }),
          };
          if (cloneForEdit) {
            onCreateOrClonePlan(cloned, true);
          } else {
            onImportPlan(cloned);
          }
        }
      }
    } catch {
      const localFallback = BUILTIN_TOUCH_KEYMAP_PLANS.find(
        (p) => p.category === summary.category
      );
      if (localFallback) {
        if (cloneForEdit) {
          onCreateOrClonePlan(
            clonePlanAsCustom(
              localFallback,
              `${getPlanTitle(localFallback)} (${t("touchKeymap.catCustom")})`
            ),
            true
          );
        } else {
          onApplyPlan(localFallback.id);
          onClose();
        }
      }
    } finally {
      setApplyingId(null);
    }
  };

  const handleShareOfficialEntry = async (entry: OfficialDisplayEntry) => {
    setMenuOpenId(null);
    setShortCode(null);
    setShortCodeError(null);
    if (entry.localPreset) {
      setShareModal({ mode: "share", plan: entry.localPreset });
      return;
    }
    if (!entry.cloudSummary) return;
    try {
      const detail = await remoteApi.getCloudKeymapPlanContent(entry.cloudSummary.id);
      const parsed = JSON.parse(detail.plan_json) as unknown;
      const sanitized = sanitizeTouchKeymapPlan(
        {
          ...(parsed && typeof parsed === "object" ? parsed : {}),
          name: entry.name || detail.name,
          category: detail.category,
        },
        { forceCustom: true }
      );
      if (sanitized) {
        setShareModal({ mode: "share", plan: sanitized });
      }
    } catch {
      // ignore offline share lookup error
    }
  };

  const handleGenerateShortCode = async () => {
    if (!cloudEnabled || !isSignedIn || !modalSharePlan) return;
    setCreatingShortCode(true);
    setShortCodeError(null);
    try {
      const resp = await remoteApi.createCloudKeymapShareCode({
        plan_id: modalSharePlan.builtin ? null : modalSharePlan.id,
        plan_json: JSON.stringify(modalSharePlan),
        name: getPlanTitle(modalSharePlan),
        category: modalSharePlan.category,
        description: "",
      });
      setShortCode(resp.share_code);
    } catch {
      setShortCodeError(t("touchKeymap.shortCodeFailed"));
    } finally {
      setCreatingShortCode(false);
    }
  };

  const handleImportSubmit = async () => {
    const raw = importText.trim();
    if (!raw) {
      setImportError(t("touchKeymap.importErrEmpty"));
      return;
    }
    if (isCloudShortShareCode(raw)) {
      if (!cloudEnabled) {
        setImportError(t("touchKeymap.importErrCloudDisabled"));
        return;
      }
      setImportBusy(true);
      setImportError(null);
      try {
        const res = await remoteApi.importCloudKeymapShareCode(raw.toUpperCase());
        const parsed = JSON.parse(res.plan_json) as unknown;
        const sanitized = sanitizeTouchKeymapPlan(
          {
            ...(parsed && typeof parsed === "object" ? parsed : {}),
            name: res.name,
            category: res.category,
          },
          { forceCustom: true }
        );
        if (!sanitized || sanitized.controls.length === 0) {
          setImportError(t("touchKeymap.importErrNoControls"));
          return;
        }
        setImportText("");
        setShareModal(null);
        onImportPlan(sanitized);
      } catch {
        setImportError(t("touchKeymap.importErrShortNotFound"));
      } finally {
        setImportBusy(false);
      }
      return;
    }
    const res = decodeTouchKeymapShareCode(raw);
    if (!res.ok) {
      const msgKey =
        res.error === "empty"
          ? "touchKeymap.importErrEmpty"
          : res.error === "empty_controls"
            ? "touchKeymap.importErrNoControls"
            : "touchKeymap.importErrInvalid";
      setImportError(t(msgKey));
      return;
    }
    setImportError(null);
    setImportText("");
    setShareModal(null);
    onImportPlan(res.plan);
  };

  // Build My Plans list (always includes Default Layout first + custom plans, filtered by search).
  const defaultBuiltin = BUILTIN_TOUCH_KEYMAP_PLANS[0];
  const queryLower = debouncedSearch.toLowerCase();
  const myPlansList: TouchKeymapPlan[] = [defaultBuiltin, ...store.plans].filter((p) => {
    if (!queryLower) return true;
    return getPlanTitle(p).toLowerCase().includes(queryLower);
  });

  // Build Official Library entries grouped into Keyboard/Mouse vs Gamepad (Image 6).
  const officialEntries: OfficialDisplayEntry[] =
    cloudEnabled && cloudOfficial.length > 0
      ? cloudOfficial
          .map((c) => {
            const loc = localizeOfficialPresetSummary(c.id, c.name, c.description, t);
            return {
              id: c.id,
              name: loc.name,
              description: loc.description,
              category: c.category,
              isRecommended: c.is_recommended,
              controlCount: c.control_count,
              cloudSummary: c,
            };
          })
          .filter((entry) => {
            if (!queryLower) return true;
            const c = entry.cloudSummary;
            return (
              entry.name.toLowerCase().includes(queryLower) ||
              entry.description.toLowerCase().includes(queryLower) ||
              c.name.toLowerCase().includes(queryLower) ||
              c.description.toLowerCase().includes(queryLower) ||
              c.game_tag.toLowerCase().includes(queryLower) ||
              c.category.toLowerCase().includes(queryLower)
            );
          })
      : BUILTIN_TOUCH_KEYMAP_PLANS.filter((p) => {
          if (!queryLower) return true;
          const title = getPlanTitle(p).toLowerCase();
          const desc = (p.descKey ? t(p.descKey) : "").toLowerCase();
          return title.includes(queryLower) || desc.includes(queryLower) || p.category.includes(queryLower);
        }).map((p) => ({
          id: p.id,
          name: getPlanTitle(p),
          description: p.descKey ? t(p.descKey) : "",
          category: p.category,
          isRecommended: p.id === defaultBuiltin.id,
          controlCount: p.controls.length,
          localPreset: p,
        }));

  const kbMouseEntries = officialEntries.filter((e) => {
    if (e.category === "gamepad") return false;
    return officialFilter === "all" || e.category === officialFilter;
  });
  const gamepadEntries = officialEntries.filter((e) => {
    if (e.category !== "gamepad") return false;
    return officialFilter === "all" || officialFilter === "gamepad";
  });

  const filterLabel = (f: OfficialFilter) => {
    switch (f) {
      case "desktop":
        return t("touchKeymap.filterDesktop");
      case "fps":
        return "FPS";
      case "moba":
        return "MOBA";
      case "rpg":
        return "RPG";
      case "gamepad":
        return t("touchKeymap.catGamepad");
      default:
        return t("touchKeymap.filterAll");
    }
  };

  const renderPlanTileMenu = (
    tileKey: string,
    isBuiltin: boolean,
    onApply: () => void,
    onEditOrClone: () => void,
    onDup: (() => void) | null,
    onShare: () => void,
    onDelete: (() => void) | null
  ) => {
    if (menuOpenId !== tileKey) return null;
    const confirming = confirmDeleteId === tileKey;
    return (
      <div
        className="kr-tkm-tile-popover"
        onClick={(e) => e.stopPropagation()}
        onPointerDown={(e) => e.stopPropagation()}
      >
        <button
          type="button"
          className="kr-tkm-tile-popover-item"
          onClick={() => {
            setMenuOpenId(null);
            onApply();
          }}
        >
          <Check size={13} />
          <span>{t("touchKeymap.menuApply")}</span>
        </button>
        <button
          type="button"
          className="kr-tkm-tile-popover-item"
          onClick={() => {
            setMenuOpenId(null);
            onEditOrClone();
          }}
        >
          <Pencil size={13} />
          <span>{isBuiltin ? t("touchKeymap.menuEditCopy") : t("touchKeymap.menuEdit")}</span>
        </button>
        {onDup && (
          <button
            type="button"
            className="kr-tkm-tile-popover-item"
            onClick={() => {
              setMenuOpenId(null);
              onDup();
            }}
          >
            <Copy size={13} />
            <span>{t("touchKeymap.menuDuplicate")}</span>
          </button>
        )}
        <button
          type="button"
          className="kr-tkm-tile-popover-item"
          onClick={onShare}
        >
          <Share2 size={13} />
          <span>{t("touchKeymap.menuShare")}</span>
        </button>
        {onDelete && (
          <button
            type="button"
            className="kr-tkm-tile-popover-item danger"
            onClick={() => {
              if (!confirming) {
                setConfirmDeleteId(tileKey);
                return;
              }
              setConfirmDeleteId(null);
              setMenuOpenId(null);
              onDelete();
            }}
          >
            <Trash2 size={13} />
            <span>{confirming ? t("touchKeymap.confirmDelete") : t("touchKeymap.menuDelete")}</span>
          </button>
        )}
      </div>
    );
  };

  return (
    <div
      className="kr-tkm-plans-sheet kr-kuku-floating-ctl"
      role="dialog"
      aria-label={t("touchKeymap.plansSheetTitle")}
      {...panelNavigation}
      onPointerDown={(e) => {
        e.stopPropagation();
        setMenuOpenId(null);
        setConfirmDeleteId(null);
      }}
      onWheel={(e) => e.stopPropagation()}
    >
      {/* Centered Header Bar */}
      <div className="kr-tkm-plans-header">
        <button
          type="button"
          className="kr-tkm-plans-close"
          onClick={onClose}
          aria-label={t("touchKeymap.close")}
        >
          <X size={20} />
        </button>
        <span className="kr-tkm-plans-title">{t("touchKeymap.plansSheetTitle")}</span>
      </div>

      {/* Sub-header Tabs & Pill Buttons (Image 5 & Image 6) */}
      <div className="kr-tkm-plans-toolbar">
        <div className="kr-tkm-plans-tabs">
          <button
            type="button"
            className={`kr-tkm-plans-tab${tab === "official" ? " active" : ""}`}
            onClick={() => {
              setTab("official");
              setMenuOpenId(null);
            }}
          >
            <span>{t("touchKeymap.tabOfficial")}</span>
            <span className="kr-tkm-plans-tab-count">{officialEntries.length}</span>
          </button>
          <button
            type="button"
            className={`kr-tkm-plans-tab${tab === "mine" ? " active" : ""}`}
            onClick={() => {
              setTab("mine");
              setMenuOpenId(null);
            }}
          >
            <span>{t("touchKeymap.tabMine")}</span>
            <span className="kr-tkm-plans-tab-count">{myPlansList.length}</span>
          </button>
        </div>

        <div className="kr-tkm-plans-actions">
          <button
            type="button"
            className="kr-tkm-pill-btn"
            onClick={() => setSearchOpen((v) => !v)}
          >
            <Search size={14} />
            <span>{t("touchKeymap.searchBtn")}</span>
          </button>
          <button
            type="button"
            className="kr-tkm-pill-btn primary"
            onClick={() => {
              setImportError(null);
              setShareModal({ mode: "import" });
            }}
          >
            <Download size={14} />
            <span>{t("touchKeymap.importBtn")}</span>
          </button>
          <button
            type="button"
            className="kr-tkm-pill-btn primary"
            onClick={() =>
              onEditPlan(createBlankCustomPlan(t("touchKeymap.newBlankName")))
            }
          >
            <Plus size={14} />
            <span>{t("touchKeymap.createBtn")}</span>
          </button>
        </div>
      </div>

      {/* Expandable Search Input */}
      {searchOpen && (
        <div className="kr-tkm-search-bar">
          <Search size={14} style={{ color: "var(--text-muted)" }} />
          <input
            type="text"
            autoFocus
            value={searchText}
            placeholder={t("touchKeymap.searchOfficialPlaceholder")}
            style={{
              flex: 1,
              height: 30,
              border: "none",
              background: "transparent",
              color: "inherit",
              fontSize: 13,
              outline: "none",
            }}
            onChange={(e) => setSearchText(e.target.value)}
          />
          {searchText && (
            <button
              type="button"
              className="kr-tkm-tile-menu-btn"
              onClick={() => setSearchText("")}
            >
              <X size={14} />
            </button>
          )}
        </div>
      )}

      {/* Main Scrollable Grid Area */}
      <div className="kr-tkm-plans-body">
        {tab === "mine" && (
          <>
            {cloudEnabled && (
              <div style={{ display: "flex", alignItems: "center", justifyContent: "flex-end", gap: 8, flexWrap: "wrap" }}>
                {syncStatusMsg && (
                  <span style={{ fontSize: 11.5, opacity: 0.72 }}>{syncStatusMsg}</span>
                )}
                {isSignedIn ? (
                  <button
                    type="button"
                    className="kr-tkm-pill-btn"
                    style={{ height: 28, fontSize: 12 }}
                    disabled={syncingMine}
                    onClick={() => void handleSyncMyCloudPlans()}
                  >
                    <RefreshCw size={12} className={syncingMine ? "animate-spin" : ""} />
                    <span>{t("touchKeymap.syncCloud")}</span>
                  </button>
                ) : (
                  onOpenAuthModal && (
                    <button
                      type="button"
                      className="kr-tkm-pill-btn"
                      style={{ height: 28, fontSize: 12 }}
                      onClick={() => {
                        onClose();
                        onOpenAuthModal();
                      }}
                    >
                      <LogIn size={12} />
                      <span>{t("touchKeymap.signInBtn")}</span>
                    </button>
                  )
                )}
              </div>
            )}

            <div className="kr-tkm-plan-grid">
              {myPlansList.map((p) => {
                const isActive = activePlan.id === p.id;
                const isBuiltin = Boolean(p.builtin);
                return (
                  <div
                    key={p.id}
                    className={`kr-tkm-plan-tile${isActive ? " active" : ""}${menuOpenId === p.id ? " menu-open" : ""}`}
                    onClick={() => {
                      onApplyPlan(p.id);
                      onClose();
                    }}
                  >
                    <div className="kr-tkm-plan-tile-left">
                      <span className="kr-tkm-plan-icon-box">
                        {p.category === "gamepad" ? (
                          <Gamepad2 size={18} />
                        ) : (
                          <Keyboard size={18} />
                        )}
                      </span>
                      <div className="kr-tkm-plan-tile-text">
                        <div className="kr-tkm-plan-tile-title-row">
                          <span className="kr-tkm-plan-tile-title">{getPlanTitle(p)}</span>
                          {!isBuiltin && p.cloudSynced && (
                            <Cloud size={12} style={{ color: "var(--online-text, #22c55e)", flexShrink: 0 }} />
                          )}
                          {!isBuiltin && !p.cloudSynced && cloudEnabled && isSignedIn && (
                            <span style={{ fontSize: 10, color: "var(--text-muted)", flexShrink: 0 }}>
                              {t("touchKeymap.pendingSyncBadge")}
                            </span>
                          )}
                        </div>
                        <span className="kr-tkm-plan-tile-meta">
                          {t("touchKeymap.controlCount", { count: p.controls.length })}
                        </span>
                      </div>
                    </div>
                    <button
                      type="button"
                      className="kr-tkm-tile-menu-btn"
                      aria-label={t("touchKeymap.moreTools")}
                      onPointerDown={(e) => e.stopPropagation()}
                      onClick={(e) => {
                        e.stopPropagation();
                        setConfirmDeleteId(null);
                        setMenuOpenId((cur) => (cur === p.id ? null : p.id));
                      }}
                    >
                      <MoreVertical size={16} />
                    </button>

                    {renderPlanTileMenu(
                      p.id,
                      isBuiltin,
                      () => {
                        onApplyPlan(p.id);
                        onClose();
                      },
                      () => {
                        if (isBuiltin) {
                          onCreateOrClonePlan(
                            clonePlanAsCustom(
                              p,
                              `${getPlanTitle(p)} (${t("touchKeymap.catCustom")})`
                            ),
                            true
                          );
                        } else {
                          onEditPlan(p);
                        }
                      },
                      isBuiltin
                        ? null
                        : () => onCreateOrClonePlan(clonePlanAsCustom(p), false),
                      () => {
                        setMenuOpenId(null);
                        setShortCode(null);
                        setShortCodeError(null);
                        setShareModal({ mode: "share", plan: p });
                      },
                      isBuiltin ? null : () => onDeletePlan(p.id)
                    )}
                  </div>
                );
              })}
            </div>
          </>
        )}

        {tab === "official" && (
          <>
            <div className="kr-tkm-filter-row">
              {OFFICIAL_FILTERS.map((f) => (
                <button
                  key={f}
                  type="button"
                  className={`kr-tkm-filter-chip${officialFilter === f ? " active" : ""}`}
                  onClick={() => setOfficialFilter(f)}
                >
                  {filterLabel(f)}
                </button>
              ))}
            </div>

            {officialOfflineFallback && (
              <div className="kr-tkm-warning-banner">
                {t("touchKeymap.officialOfflineNotice")}
              </div>
            )}
            {loadingOfficial && (
              <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12.5, opacity: 0.72 }}>
                <Loader2 size={14} className="animate-spin" />
                <span>{t("touchKeymap.loadingCloudLibrary")}</span>
              </div>
            )}

            {kbMouseEntries.length > 0 && (
              <div>
                <div className="kr-tkm-group-label">{t("touchKeymap.groupKbMouse")}</div>
                <div className="kr-tkm-plan-grid">
                  {kbMouseEntries.map((entry) => {
                    const isActive =
                      activePlan.id === entry.id ||
                      activePlan.sourceOfficialId === entry.id;
                    const busy = applyingId === entry.id;
                    return (
                      <div
                        key={entry.id}
                        className={`kr-tkm-plan-tile${isActive ? " active" : ""}${menuOpenId === entry.id ? " menu-open" : ""}`}
                        onClick={() => void handleApplyOfficialEntry(entry, false)}
                      >
                        <div className="kr-tkm-plan-tile-left">
                          <span className="kr-tkm-plan-icon-box">
                            {busy ? (
                              <Loader2 size={17} className="animate-spin" />
                            ) : (
                              <Keyboard size={18} />
                            )}
                          </span>
                          <div className="kr-tkm-plan-tile-text">
                            <span className="kr-tkm-plan-tile-title">{entry.name}</span>
                            <span className="kr-tkm-plan-tile-meta">
                              {t("touchKeymap.controlCount", { count: entry.controlCount })}
                              {entry.description ? ` · ${entry.description}` : ""}
                            </span>
                          </div>
                        </div>
                        <button
                          type="button"
                          className="kr-tkm-tile-menu-btn"
                          aria-label={t("touchKeymap.moreTools")}
                          onPointerDown={(e) => e.stopPropagation()}
                          onClick={(e) => {
                            e.stopPropagation();
                            setMenuOpenId((cur) => (cur === entry.id ? null : entry.id));
                          }}
                        >
                          <MoreVertical size={16} />
                        </button>
                        {renderPlanTileMenu(
                          entry.id,
                          true,
                          () => void handleApplyOfficialEntry(entry, false),
                          () => void handleApplyOfficialEntry(entry, true),
                          null,
                          () => void handleShareOfficialEntry(entry),
                          null
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}

            {gamepadEntries.length > 0 && (
              <div>
                <div className="kr-tkm-group-label">{t("touchKeymap.groupGamepad")}</div>
                {gamepadUnsupported && (
                  <div className="kr-tkm-warning-banner" style={{ marginBottom: 8 }}>
                    {t("touchKeymap.gamepadHostWarning")}
                  </div>
                )}
                <div className="kr-tkm-plan-grid">
                  {gamepadEntries.map((entry) => {
                    const isActive =
                      activePlan.id === entry.id ||
                      activePlan.sourceOfficialId === entry.id;
                    const busy = applyingId === entry.id;
                    return (
                      <div
                        key={entry.id}
                        className={`kr-tkm-plan-tile${isActive ? " active" : ""}${menuOpenId === entry.id ? " menu-open" : ""}`}
                        onClick={() => void handleApplyOfficialEntry(entry, false)}
                      >
                        <div className="kr-tkm-plan-tile-left">
                          <span className="kr-tkm-plan-icon-box">
                            {busy ? (
                              <Loader2 size={17} className="animate-spin" />
                            ) : (
                              <Gamepad2 size={18} />
                            )}
                          </span>
                          <div className="kr-tkm-plan-tile-text">
                            <span className="kr-tkm-plan-tile-title">{entry.name}</span>
                            <span className="kr-tkm-plan-tile-meta">
                              {t("touchKeymap.controlCount", { count: entry.controlCount })}
                              {entry.description ? ` · ${entry.description}` : ""}
                            </span>
                          </div>
                        </div>
                        <button
                          type="button"
                          className="kr-tkm-tile-menu-btn"
                          aria-label={t("touchKeymap.moreTools")}
                          onPointerDown={(e) => e.stopPropagation()}
                          onClick={(e) => {
                            e.stopPropagation();
                            setMenuOpenId((cur) => (cur === entry.id ? null : entry.id));
                          }}
                        >
                          <MoreVertical size={16} />
                        </button>
                        {renderPlanTileMenu(
                          entry.id,
                          true,
                          () => void handleApplyOfficialEntry(entry, false),
                          () => void handleApplyOfficialEntry(entry, true),
                          null,
                          () => void handleShareOfficialEntry(entry),
                          null
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </>
        )}
      </div>

      {/* Unified Import / Share Sub-Modal */}
      {shareModal && (
        <div
          className="kr-tkm-drawer-backdrop"
          style={{ zIndex: 90 }}
          onPointerDown={(e) => {
            e.stopPropagation();
            if (e.target === e.currentTarget) setShareModal(null);
          }}
        >
          <div className="kr-tkm-drawer-card" onPointerDown={(e) => e.stopPropagation()}>
            <div className="kr-tkm-drawer-header">
              <strong style={{ fontSize: 15 }}>
                {shareModal.mode === "import"
                  ? t("touchKeymap.importTitle")
                  : t("touchKeymap.exportTitle", { name: getPlanTitle(shareModal.plan) })}
              </strong>
              <button
                type="button"
                className="kr-tkm-tile-menu-btn"
                onClick={() => setShareModal(null)}
                aria-label={t("touchKeymap.close")}
              >
                <X size={16} />
              </button>
            </div>

            <div className="kr-tkm-drawer-body">
              {shareModal.mode === "import" ? (
                <>
                  <textarea
                    className="kr-tkm-textarea"
                    value={importText}
                    placeholder={t("touchKeymap.importPlaceholder")}
                    onChange={(e) => {
                      setImportText(e.target.value);
                      setImportError(null);
                    }}
                  />
                  {importIsShortCode && (
                    <div style={{ fontSize: 12, color: "var(--accent-text)" }}>
                      {t("touchKeymap.shortCodeDetected", {
                        code: importText.trim().toUpperCase(),
                      })}
                    </div>
                  )}
                  {importPreview && importPreview.ok && (
                    <div style={{ fontSize: 12, color: "var(--accent-text)" }}>
                      {t("touchKeymap.importPreview", {
                        name: importPreview.plan.name,
                        count: importPreview.plan.controls.length,
                      })}
                    </div>
                  )}
                  {importError && (
                    <div className="kr-tkm-warning-banner">{importError}</div>
                  )}
                  <button
                    type="button"
                    disabled={importBusy}
                    className="kr-tkm-pill-btn primary"
                    style={{ alignSelf: "flex-start" }}
                    onClick={() => void handleImportSubmit()}
                  >
                    {importBusy ? (
                      <Loader2 size={14} className="animate-spin" />
                    ) : (
                      <Download size={14} />
                    )}
                    <span>{t("touchKeymap.importAndApply")}</span>
                  </button>
                </>
              ) : (
                <>
                  {cloudEnabled && isSignedIn && (
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                      <button
                        type="button"
                        className="kr-tkm-pill-btn primary"
                        disabled={creatingShortCode}
                        onClick={() => void handleGenerateShortCode()}
                      >
                        {creatingShortCode ? (
                          <Loader2 size={13} className="animate-spin" />
                        ) : (
                          <Cloud size={13} />
                        )}
                        <span>{t("touchKeymap.generateShortCode")}</span>
                      </button>
                      {shortCode && (
                        <>
                          <code
                            style={{
                              padding: "4px 10px",
                              borderRadius: 8,
                              background: "var(--accent-soft)",
                              border: "1px solid var(--accent-border)",
                              color: "var(--accent-text)",
                              fontWeight: 700,
                              fontSize: 14,
                              letterSpacing: "0.08em",
                            }}
                          >
                            {shortCode}
                          </code>
                          <button
                            type="button"
                            className="kr-tkm-pill-btn"
                            onClick={() => copyText(shortCode, "short")}
                          >
                            {copiedMode === "short" ? <Check size={12} /> : <Copy size={12} />}
                            <span>
                              {copiedMode === "short"
                                ? t("touchKeymap.copied")
                                : t("touchKeymap.copyShortCode")}
                            </span>
                          </button>
                        </>
                      )}
                      {shortCodeError && (
                        <div className="kr-tkm-warning-banner">{shortCodeError}</div>
                      )}
                    </div>
                  )}

                  <textarea
                    readOnly
                    className="kr-tkm-textarea"
                    value={activeShareCode}
                    onFocus={(e) => e.currentTarget.select()}
                  />
                  <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                    <button
                      type="button"
                      className="kr-tkm-pill-btn primary"
                      onClick={() => copyText(activeShareCode, "code")}
                    >
                      {copiedMode === "code" ? <Check size={13} /> : <Copy size={13} />}
                      <span>
                        {copiedMode === "code"
                          ? t("touchKeymap.copied")
                          : t("touchKeymap.copyShareCode")}
                      </span>
                    </button>
                    <button
                      type="button"
                      className="kr-tkm-pill-btn"
                      onClick={() => copyText(activeJsonText, "json")}
                    >
                      {copiedMode === "json" ? <Check size={13} /> : <Download size={13} />}
                      <span>
                        {copiedMode === "json"
                          ? t("touchKeymap.copied")
                          : t("touchKeymap.copyJson")}
                      </span>
                    </button>
                  </div>
                </>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
