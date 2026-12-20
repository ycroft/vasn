import { useCallback, useEffect, useRef, useState } from "react";
import {
  isTauriRuntime,
  parseApiError,
  vasnApi,
  type VasnApiError,
} from "./api/transport";
import type {
  PaletteId,
  ProtocolEntryDto,
  RecentWorkspaceEntry,
  UserConfigDto,
  WorkspaceLoadedResponse,
} from "./api/types";
import { AppDialogs, type DialogKind } from "./components/AppDialogs";
import { CompilerTab } from "./components/CompilerTab";
import {
  ManualPathModal,
  type TargetTabKind,
} from "./components/ManualPathModal";
import { MenuBar, type ThemeMode } from "./components/MenuBar";
import { SettingsModal, type SettingsSectionId } from "./components/SettingsModal";
import { StatusBar } from "./components/StatusBar";
import { TabBar, type TabKind } from "./components/TabBar";
import { type TabStatusReport, TraceTab } from "./components/TraceTab";
import { WelcomeScreen } from "./components/WelcomeScreen";
import { I18nProvider, useI18n } from "./i18n";

const THEME_STORAGE_KEY = "vasn-theme";
const PALETTE_STORAGE_KEY = "vasn-palette";
const LAST_ASN_DIR_KEY = "vasn-last-asn-dir";
const LAST_HEX_DIR_KEY = "vasn-last-hex-dir";
const RECENT_WORKSPACES_KEY = "vasn-recent-workspaces";
const MAX_RECENT_WORKSPACES = 8;

interface WorkbenchTab {
  id: string;
  kind: TabKind;
  title: string;
  initialWorkspace: WorkspaceLoadedResponse | null;
}

interface PendingMissingRecovery {
  paths: string[];
  targetKind: TargetTabKind;
  replaceTabId: string | null;
}

function loadInitialTheme(): ThemeMode {
  try {
    const saved = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // ignore
  }
  return "light";
}

function loadInitialPalette(): PaletteId {
  try {
    const saved = window.localStorage.getItem(PALETTE_STORAGE_KEY);
    if (saved === "nordic" || saved === "warm" || saved === "swiss") {
      return saved;
    }
  } catch {
    // ignore
  }
  return "nordic";
}

function loadStoredString(key: string): string | null {
  try {
    const raw = window.localStorage.getItem(key);
    return raw && raw.trim() ? raw.trim() : null;
  } catch {
    return null;
  }
}

function loadStoredRecentWorkspaces(): RecentWorkspaceEntry[] {
  try {
    const raw = window.localStorage.getItem(RECENT_WORKSPACES_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter(
        (item): item is RecentWorkspaceEntry =>
          item &&
          typeof item.name === "string" &&
          Array.isArray(item.paths) &&
          typeof item.parentDir === "string",
      )
      .slice(0, MAX_RECENT_WORKSPACES);
  } catch {
    return [];
  }
}

function deriveParentDir(filePath: string): string {
  const normalized = filePath.replace(/[\\/]+$/, "");
  const idx = Math.max(
    normalized.lastIndexOf("/"),
    normalized.lastIndexOf("\\"),
  );
  return idx > 0 ? normalized.slice(0, idx) : normalized;
}

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return (
    tag === "INPUT" ||
    tag === "TEXTAREA" ||
    tag === "SELECT" ||
    target.isContentEditable
  );
}

function AppContent() {
  const { locale, setLocale, t } = useI18n();
  const [theme, setTheme] = useState<ThemeMode>(loadInitialTheme);
  const [palette, setPalette] = useState<PaletteId>(loadInitialPalette);

  // Tab management — starts with one clean Blank Tab!
  const nextTabIdRef = useRef(2);
  const [tabs, setTabs] = useState<WorkbenchTab[]>([
    { id: "tab-1", kind: "blank", title: "", initialWorkspace: null },
  ]);
  const [activeTabId, setActiveTabId] = useState<string>("tab-1");
  const [tabStatuses, setTabStatuses] = useState<
    Record<string, TabStatusReport>
  >({});

  // ~/.vasn/ protocol, streams & profiles store + persisted directories
  const [userDir, setUserDir] = useState<string | null>(null);
  const [protocolsDir, setProtocolsDir] = useState<string | null>(null);
  const [streamsDir, setStreamsDir] = useState<string | null>(null);
  const [defaultStreamsDir, setDefaultStreamsDir] = useState<string | null>(null);
  const [customStreamsDir, setCustomStreamsDir] = useState<string | null>(null);
  const [profilesDir, setProfilesDir] = useState<string | null>(null);
  const [defaultProfilesDir, setDefaultProfilesDir] = useState<string | null>(null);
  const [customProfilesDir, setCustomProfilesDir] = useState<string | null>(null);
  const [profilesVersion, setProfilesVersion] = useState(0);
  const [protocols, setProtocols] = useState<ProtocolEntryDto[]>([]);

  const [lastAsnDir, setLastAsnDir] = useState<string | null>(() =>
    loadStoredString(LAST_ASN_DIR_KEY),
  );
  const [lastHexDir, setLastHexDir] = useState<string | null>(() =>
    loadStoredString(LAST_HEX_DIR_KEY),
  );
  const [recentWorkspaces, setRecentWorkspaces] = useState<
    RecentWorkspaceEntry[]
  >(loadStoredRecentWorkspaces);

  const [globalLoading, setGlobalLoading] = useState(false);
  const [globalError, setGlobalError] = useState<VasnApiError | null>(null);
  const [pendingRecovery, setPendingRecovery] =
    useState<PendingMissingRecovery | null>(null);

  const [activeDialog, setActiveDialog] = useState<DialogKind>(null);
  const [settingsModal, setSettingsModal] = useState<{
    open: boolean;
    section: SettingsSectionId;
  }>({ open: false, section: "appearance" });
  const openSettings = useCallback((section: SettingsSectionId = "appearance") => {
    setSettingsModal({ open: true, section });
  }, []);
  const [resetLayoutSeq, setResetLayoutSeq] = useState(0);

  // Manual path fallback modal (HTTP browser mode & File -> Open Path Manually)
  const [manualModal, setManualModal] = useState<{
    open: boolean;
    targetKind: TargetTabKind;
    replaceTabId: string | null;
    initialPaths?: string[];
  }>({ open: false, targetKind: "trace", replaceTabId: null });

  const configLoadedRef = useRef(false);

  const persistUserConfig = useCallback(
    async (patch: Partial<UserConfigDto>) => {
      const payload: UserConfigDto = {
        locale: patch.locale ?? locale,
        theme: patch.theme ?? theme,
        palette: patch.palette ?? palette,
        streamsDir:
          patch.streamsDir !== undefined ? patch.streamsDir : customStreamsDir,
        profilesDir:
          patch.profilesDir !== undefined ? patch.profilesDir : customProfilesDir,
        lastAsnDir:
          patch.lastAsnDir !== undefined ? patch.lastAsnDir : lastAsnDir,
        lastHexDir:
          patch.lastHexDir !== undefined ? patch.lastHexDir : lastHexDir,
        lastExportDir:
          patch.lastExportDir !== undefined ? patch.lastExportDir : lastAsnDir,
      };
      await vasnApi.saveUserConfig(payload);
    },
    [
      locale,
      theme,
      palette,
      customStreamsDir,
      customProfilesDir,
      lastAsnDir,
      lastHexDir,
    ],
  );

  // Sync theme attribute on <html>
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      window.localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch {
      // ignore
    }
    if (configLoadedRef.current) {
      void persistUserConfig({ theme }).catch(() => {});
    }
  }, [theme, persistUserConfig]);

  // Sync color palette attribute on <html>
  useEffect(() => {
    document.documentElement.dataset.palette = palette;
    try {
      window.localStorage.setItem(PALETTE_STORAGE_KEY, palette);
    } catch {
      // ignore
    }
    if (configLoadedRef.current) {
      void persistUserConfig({ palette }).catch(() => {});
    }
  }, [palette, persistUserConfig]);

  // Sync locale changes back to ~/.vasn/config.json
  useEffect(() => {
    if (configLoadedRef.current) {
      void persistUserConfig({ locale }).catch(() => {});
    }
  }, [locale, persistUserConfig]);

  const refreshProtocols = useCallback(async () => {
    try {
      const info = await vasnApi.listProtocols();
      setUserDir(info.userDir);
      setProtocolsDir(info.protocolsDir);
      setStreamsDir(info.streamsDir);
      setDefaultStreamsDir(info.defaultStreamsDir);
      if (info.profilesDir) setProfilesDir(info.profilesDir);
      if (info.defaultProfilesDir) setDefaultProfilesDir(info.defaultProfilesDir);
      setProtocols(info.protocols);
    } catch {
      // ignore on transient disconnect
    }
  }, []);

  const refreshProfiles = useCallback(async () => {
    try {
      const info = await vasnApi.listProfiles();
      if (info.profilesDir) setProfilesDir(info.profilesDir);
      if (info.defaultProfilesDir) setDefaultProfilesDir(info.defaultProfilesDir);
    } catch {
      // ignore if profiles endpoint unavailable during early boot
    }
  }, []);

  // Load ~/.vasn/ protocols, streams, profiles & persisted user config on startup
  useEffect(() => {
    let cancelled = false;
    async function initStore() {
      await Promise.all([refreshProtocols(), refreshProfiles()]);
      try {
        const cfg = await vasnApi.getUserConfig();
        if (cancelled) return;
        if (cfg.theme === "light" || cfg.theme === "dark") {
          setTheme(cfg.theme);
        }
        if (
          cfg.palette === "nordic" ||
          cfg.palette === "warm" ||
          cfg.palette === "swiss"
        ) {
          setPalette(cfg.palette);
        }
        if (cfg.locale === "zh" || cfg.locale === "en") {
          setLocale(cfg.locale);
        }
        setCustomStreamsDir(cfg.streamsDir ?? null);
        setCustomProfilesDir(cfg.profilesDir ?? null);
        if (cfg.defaultProfilesDir) {
          setDefaultProfilesDir(cfg.defaultProfilesDir);
        }
        if (cfg.profilesDir) {
          setProfilesDir(cfg.profilesDir);
        }
        if (cfg.lastAsnDir) {
          setLastAsnDir(cfg.lastAsnDir);
        }
        if (cfg.lastHexDir) {
          setLastHexDir(cfg.lastHexDir);
        }
      } catch {
        // ignore
      } finally {
        if (!cancelled) {
          configLoadedRef.current = true;
        }
      }
    }
    void initStore();
    return () => {
      cancelled = true;
    };
  }, [refreshProtocols, refreshProfiles, setLocale]);

  const handleUpdateStreamsDir = useCallback(
    async (nextDir: string | null) => {
      const cleaned = nextDir?.trim() || null;
      setCustomStreamsDir(cleaned);
      setStreamsDir(cleaned || defaultStreamsDir);
      await persistUserConfig({ streamsDir: cleaned });
      await refreshProtocols();
    },
    [defaultStreamsDir, persistUserConfig, refreshProtocols],
  );

  const handleUpdateProfilesDir = useCallback(
    async (nextDir: string | null) => {
      const cleaned = nextDir?.trim() || null;
      setCustomProfilesDir(cleaned);
      setProfilesDir(cleaned || defaultProfilesDir);
      await persistUserConfig({ profilesDir: cleaned });
      await refreshProfiles();
      setProfilesVersion((v) => v + 1);
    },
    [defaultProfilesDir, persistUserConfig, refreshProfiles],
  );

  const rememberAsnDir = useCallback(
    (dir: string | null | undefined) => {
      const clean = dir?.trim();
      if (!clean) return;
      setLastAsnDir(clean);
      try {
        window.localStorage.setItem(LAST_ASN_DIR_KEY, clean);
      } catch {
        // ignore
      }
      if (configLoadedRef.current) {
        void persistUserConfig({ lastAsnDir: clean, lastExportDir: clean }).catch(() => {});
      }
    },
    [persistUserConfig],
  );

  const rememberHexDir = useCallback(
    (dir: string | null | undefined) => {
      const clean = dir?.trim();
      if (!clean) return;
      setLastHexDir(clean);
      try {
        window.localStorage.setItem(LAST_HEX_DIR_KEY, clean);
      } catch {
        // ignore
      }
      if (configLoadedRef.current) {
        void persistUserConfig({ lastHexDir: clean }).catch(() => {});
      }
    },
    [persistUserConfig],
  );

  const recordRecentWorkspace = useCallback((entry: RecentWorkspaceEntry) => {
    setRecentWorkspaces((prev) => {
      const key = entry.protocolId
        ? `proto:${entry.protocolId}`
        : `files:${entry.paths.join("|")}`;
      const filtered = prev.filter((item) => {
        const itemKey = item.protocolId
          ? `proto:${item.protocolId}`
          : `files:${item.paths.join("|")}`;
        return itemKey !== key;
      });
      const next = [entry, ...filtered].slice(0, MAX_RECENT_WORKSPACES);
      try {
        window.localStorage.setItem(RECENT_WORKSPACES_KEY, JSON.stringify(next));
      } catch {
        // ignore
      }
      return next;
    });
  }, []);

  const handleClearRecent = useCallback(() => {
    setRecentWorkspaces([]);
    try {
      window.localStorage.removeItem(RECENT_WORKSPACES_KEY);
    } catch {
      // ignore
    }
  }, []);

  const allocTabId = useCallback(() => {
    return `tab-${nextTabIdRef.current++}`;
  }, []);

  const openOrUpgradeTab = useCallback(
    (
      kind: TabKind,
      ws: WorkspaceLoadedResponse | null,
      replaceTabId?: string | null,
    ) => {
      if (replaceTabId) {
        const newId = allocTabId();
        setTabs((prev) =>
          prev.map((tab) =>
            tab.id === replaceTabId
              ? {
                  id: newId,
                  kind,
                  title: ws?.name || "",
                  initialWorkspace: ws,
                }
              : tab,
          ),
        );
        setActiveTabId(newId);
        return;
      }

      const id = allocTabId();
      setTabs((prev) => [
        ...prev,
        { id, kind, title: ws?.name || "", initialWorkspace: ws },
      ]);
      setActiveTabId(id);
    },
    [allocTabId],
  );

  const handleNewBlankTab = useCallback(() => {
    openOrUpgradeTab("blank", null);
  }, [openOrUpgradeTab]);

  const handleCloseTab = useCallback(
    (tabId: string) => {
      setTabStatuses((prev) => {
        if (!(tabId in prev)) return prev;
        const copy = { ...prev };
        delete copy[tabId];
        return copy;
      });
      setTabs((prev) => {
        const idx = prev.findIndex((t) => t.id === tabId);
        if (idx < 0) return prev;
        const remaining = prev.filter((t) => t.id !== tabId);
        if (remaining.length === 0) {
          const freshId = allocTabId();
          setActiveTabId(freshId);
          return [
            { id: freshId, kind: "blank", title: "", initialWorkspace: null },
          ];
        }
        if (activeTabId === tabId) {
          const nextIdx = Math.min(idx, remaining.length - 1);
          setActiveTabId(remaining[nextIdx].id);
        }
        return remaining;
      });
    },
    [activeTabId, allocTabId],
  );

  const handleCloseAllTabs = useCallback(() => {
    const freshId = allocTabId();
    setTabStatuses({});
    setTabs([
      { id: freshId, kind: "blank", title: "", initialWorkspace: null },
    ]);
    setActiveTabId(freshId);
  }, [allocTabId]);

  const handleTitleChange = useCallback((tabId: string, title: string) => {
    setTabs((prev) =>
      prev.map((tab) => (tab.id === tabId ? { ...tab, title } : tab)),
    );
  }, []);

  const handleStatusReport = useCallback(
    (tabId: string, report: TabStatusReport) => {
      setTabStatuses((prev) => ({ ...prev, [tabId]: report }));
    },
    [],
  );

  // Load a built-in or user-custom protocol from ~/.vasn/protocols/
  const loadProtocolWorkspace = useCallback(
    async (protocolId: string): Promise<WorkspaceLoadedResponse | null> => {
      setGlobalLoading(true);
      setGlobalError(null);
      setPendingRecovery(null);
      try {
        const ws = await vasnApi.loadProtocol({ protocolId });
        recordRecentWorkspace({
          name: ws.name,
          paths: [],
          parentDir: protocolsDir || "~/.vasn/protocols",
          rule: ws.defaultRule,
          openedAt: Date.now(),
          protocolId,
        });
        return ws;
      } catch (err) {
        setGlobalError(parseApiError(err, "LOAD_PROTOCOL_ERROR"));
        return null;
      } finally {
        setGlobalLoading(false);
      }
    },
    [protocolsDir, recordRecentWorkspace],
  );

  // Load local multi-file .asn paths (capturing pendingRecovery if modules are missing!)
  const loadWorkspaceFromPaths = useCallback(
    async (
      paths: string[],
      options?: {
        parentDir?: string | null;
        targetKind?: TargetTabKind;
        replaceTabId?: string | null;
      },
    ): Promise<WorkspaceLoadedResponse | null> => {
      const deduped = Array.from(
        new Set(paths.map((p) => p.trim()).filter(Boolean)),
      );
      if (deduped.length === 0) return null;
      setGlobalLoading(true);
      setGlobalError(null);
      setPendingRecovery(null);
      try {
        const ws = await vasnApi.loadLocalPaths({ paths: deduped });
        const parentDir = options?.parentDir || deriveParentDir(deduped[0]);
        rememberAsnDir(parentDir);
        recordRecentWorkspace({
          name: ws.name,
          paths: deduped,
          parentDir,
          rule: ws.defaultRule,
          openedAt: Date.now(),
        });
        return ws;
      } catch (err) {
        const apiErr = parseApiError(err, "LOAD_LOCAL_ERROR");
        setGlobalError(apiErr);
        if (apiErr.missingModules && apiErr.missingModules.length > 0) {
          setPendingRecovery({
            paths: deduped,
            targetKind: options?.targetKind ?? "trace",
            replaceTabId: options?.replaceTabId ?? null,
          });
        }
        return null;
      } finally {
        setGlobalLoading(false);
      }
    },
    [rememberAsnDir, recordRecentWorkspace],
  );

  // Open .asn File(s) into a NEW tab (or upgrade a Blank tab if replaceTabId is given)
  const openFilesIntoTab = useCallback(
    async (targetKind: TargetTabKind, replaceTabId?: string | null) => {
      if (!isTauriRuntime()) {
        setManualModal({
          open: true,
          targetKind,
          replaceTabId: replaceTabId ?? null,
        });
        return;
      }
      try {
        const defaultDir = lastAsnDir || undefined;
        const picked = await vasnApi.pickAsnFiles({ defaultDir });
        if (picked.paths.length === 0) return;
        const ws = await loadWorkspaceFromPaths(picked.paths, {
          parentDir: picked.parentDir,
          targetKind,
          replaceTabId: replaceTabId ?? null,
        });
        if (ws) {
          openOrUpgradeTab(targetKind, ws, replaceTabId);
        }
      } catch (err) {
        setGlobalError(parseApiError(err, "DIALOG_ERROR"));
      }
    },
    [lastAsnDir, loadWorkspaceFromPaths, openOrUpgradeTab],
  );

  // Missing-module recovery: append additional .asn files to the previously attempted set!
  const handleAddMissingAsnFiles = useCallback(async () => {
    if (!pendingRecovery) return;
    if (!isTauriRuntime()) {
      setManualModal({
        open: true,
        targetKind: pendingRecovery.targetKind,
        replaceTabId: pendingRecovery.replaceTabId,
        initialPaths: pendingRecovery.paths,
      });
      return;
    }
    try {
      const defaultDir =
        deriveParentDir(pendingRecovery.paths[0]) || lastAsnDir || undefined;
      const picked = await vasnApi.pickAsnFiles({ defaultDir });
      if (picked.paths.length === 0) return;
      const merged = Array.from(
        new Set([...pendingRecovery.paths, ...picked.paths]),
      );
      const ws = await loadWorkspaceFromPaths(merged, {
        parentDir: picked.parentDir,
        targetKind: pendingRecovery.targetKind,
        replaceTabId: pendingRecovery.replaceTabId,
      });
      if (ws) {
        openOrUpgradeTab(
          pendingRecovery.targetKind,
          ws,
          pendingRecovery.replaceTabId,
        );
      }
    } catch (err) {
      setGlobalError(parseApiError(err, "DIALOG_ERROR"));
    }
  }, [pendingRecovery, lastAsnDir, loadWorkspaceFromPaths, openOrUpgradeTab]);

  const handleOpenProtocol = useCallback(
    async (
      proto: ProtocolEntryDto,
      kind: TargetTabKind,
      replaceTabId?: string | null,
    ) => {
      const ws = await loadProtocolWorkspace(proto.id);
      if (ws) {
        openOrUpgradeTab(kind, ws, replaceTabId);
      }
    },
    [loadProtocolWorkspace, openOrUpgradeTab],
  );

  const handleOpenRecent = useCallback(
    async (
      entry: RecentWorkspaceEntry,
      kind: TargetTabKind,
      replaceTabId?: string | null,
    ) => {
      if (entry.protocolId) {
        const ws = await loadProtocolWorkspace(entry.protocolId);
        if (ws) openOrUpgradeTab(kind, ws, replaceTabId);
        return;
      }
      const ws = await loadWorkspaceFromPaths(entry.paths, {
        parentDir: entry.parentDir,
        targetKind: kind,
        replaceTabId: replaceTabId ?? null,
      });
      if (ws) {
        openOrUpgradeTab(kind, ws, replaceTabId);
      }
    },
    [loadProtocolWorkspace, loadWorkspaceFromPaths, openOrUpgradeTab],
  );

  const handleManualSubmit = useCallback(
    async (paths: string[], targetKind: TargetTabKind) => {
      const ws = await loadWorkspaceFromPaths(paths, {
        targetKind,
        replaceTabId: manualModal.replaceTabId,
      });
      if (ws) {
        openOrUpgradeTab(targetKind, ws, manualModal.replaceTabId);
      }
    },
    [loadWorkspaceFromPaths, openOrUpgradeTab, manualModal.replaceTabId],
  );

  const handleToggleTheme = useCallback(() => {
    setTheme((prev) => (prev === "dark" ? "light" : "dark"));
  }, []);

  const activeTab = tabs.find((t) => t.id === activeTabId) ?? tabs[0];
  const activeBlankId = activeTab?.kind === "blank" ? activeTab.id : null;

  // Global Keyboard Shortcuts
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      const mod = e.ctrlKey || e.metaKey;
      const inInput = isEditableElement(e.target);

      if (e.key === "F1") {
        e.preventDefault();
        setActiveDialog("shortcuts");
        return;
      }
      if (mod && e.key === ",") {
        e.preventDefault();
        openSettings("appearance");
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === "n") {
        e.preventDefault();
        handleNewBlankTab();
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === "w" && !inInput) {
        e.preventDefault();
        handleCloseTab(activeTabId);
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === "o") {
        e.preventDefault();
        void openFilesIntoTab("trace", activeBlankId);
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    activeTabId,
    activeBlankId,
    handleNewBlankTab,
    handleCloseTab,
    openFilesIntoTab,
    openSettings,
  ]);

  const activeStatus = activeTab ? tabStatuses[activeTab.id] : undefined;
  const defaultPathHint = lastAsnDir || "";

  return (
    <div className="app-shell">
      {/* Row 1: Pure Global Menu Bar (File / View / Help) */}
      <MenuBar
        tabCount={tabs.length}
        theme={theme}
        loading={globalLoading}
        onNewBlankTab={handleNewBlankTab}
        onOpenFilesIntoTab={(kind) =>
          void openFilesIntoTab(kind, activeBlankId)
        }
        onOpenManualPaths={(kind) =>
          setManualModal({
            open: true,
            targetKind: kind,
            replaceTabId: activeBlankId,
          })
        }
        onOpenSettings={() => openSettings("appearance")}
        onCloseCurrentTab={() => handleCloseTab(activeTabId)}
        onCloseAllTabs={handleCloseAllTabs}
        onResetLayouts={() => setResetLayoutSeq((s) => s + 1)}
        onToggleTheme={handleToggleTheme}
        onOpenShortcuts={() => setActiveDialog("shortcuts")}
        onOpenAbout={() => setActiveDialog("about")}
      />

      {/* Row 2: Classic Document Tab Bar (+ opens a fresh Blank Tab directly) */}
      <TabBar
        tabs={tabs}
        activeTabId={activeTabId}
        onSelectTab={setActiveTabId}
        onCloseTab={handleCloseTab}
        onNewBlankTab={handleNewBlankTab}
      />

      {globalError && (
        <div className="global-error-banner" role="alert">
          <div className="global-error-body">
            <div className="global-error-headline">
              <span className="error-code-pill">{globalError.code}</span>
              <span>{globalError.message}</span>
            </div>
            {globalError.missingModules &&
              globalError.missingModules.length > 0 && (
                <div className="missing-modules-row">
                  <span>{t("errors.missingModulesLabel")}:</span>
                  {globalError.missingModules.map((mod) => (
                    <code key={mod} className="missing-module-pill">
                      {mod}
                    </code>
                  ))}
                  {pendingRecovery && (
                    <button
                      type="button"
                      className="ui-btn xs primary"
                      onClick={() => void handleAddMissingAsnFiles()}
                    >
                      + {t("errors.addMissingFilesBtn")}
                    </button>
                  )}
                </div>
              )}
            {globalError.detail && (
              <pre className="global-error-detail">{globalError.detail}</pre>
            )}
          </div>
          <button
            type="button"
            className="ui-btn xs"
            onClick={() => {
              setGlobalError(null);
              setPendingRecovery(null);
            }}
            aria-label={t("common.dismissError")}
          >
            {t("common.dismiss")}
          </button>
        </div>
      )}

      {/* Row 3: Mounted Multi-Tab Workspace */}
      <main className="app-main">
        {tabs.map((tab) => {
          const isActive = tab.id === activeTabId;
          return (
            <div
              key={tab.id}
              className="tab-viewport"
              style={{ display: isActive ? "flex" : "none" }}
              role="tabpanel"
              aria-hidden={!isActive}
            >
              {tab.kind === "blank" || !tab.initialWorkspace ? (
                <WelcomeScreen
                  userDir={userDir}
                  streamsDir={streamsDir}
                  protocols={protocols}
                  recentWorkspaces={recentWorkspaces}
                  loading={globalLoading}
                  onOpenFiles={(kind) => void openFilesIntoTab(kind, tab.id)}
                  onOpenProtocol={(proto, kind) =>
                    void handleOpenProtocol(proto, kind, tab.id)
                  }
                  onOpenRecent={(entry, kind) =>
                    void handleOpenRecent(entry, kind, tab.id)
                  }
                  onClearRecent={handleClearRecent}
                  onOpenSettings={openSettings}
                />
              ) : tab.kind === "trace" ? (
                <TraceTab
                  tabId={tab.id}
                  isActive={isActive}
                  initialWorkspace={tab.initialWorkspace}
                  lastHexDir={lastHexDir}
                  streamsDir={streamsDir}
                  resetLayoutSeq={resetLayoutSeq}
                  onRememberHexDir={rememberHexDir}
                  onOpenInCompilerTab={(ws) =>
                    openOrUpgradeTab("compiler", ws)
                  }
                  onStatusReport={handleStatusReport}
                />
              ) : (
                <CompilerTab
                  tabId={tab.id}
                  isActive={isActive}
                  initialWorkspace={tab.initialWorkspace}
                  defaultExportDir={lastAsnDir}
                  profilesVersion={profilesVersion}
                  resetLayoutSeq={resetLayoutSeq}
                  onTitleChange={handleTitleChange}
                  onRememberDir={rememberAsnDir}
                  onOpenInTraceTab={(ws) => openOrUpgradeTab("trace", ws)}
                  onStatusReport={handleStatusReport}
                />
              )}
            </div>
          );
        })}
      </main>

      {/* Row 4: Full-Width Global Status Bar */}
      <StatusBar
        activeTabKind={activeTab?.kind ?? "blank"}
        workspace={activeStatus?.workspace ?? null}
        rule={activeStatus?.rule ?? "aper"}
        selectedRoot={activeStatus?.selectedRoot ?? ""}
        theme={theme}
        trace={activeStatus?.trace ?? null}
        loading={globalLoading || Boolean(activeStatus?.loading)}
        selectionSummary={activeStatus?.selectionSummary ?? null}
        showInspectorDock={Boolean(activeStatus?.showInspectorDock)}
        onClearSelection={activeStatus?.onClearSelection}
        onToggleInspectorDock={activeStatus?.onToggleInspectorDock}
        onToggleTheme={handleToggleTheme}
      />

      <ManualPathModal
        open={manualModal.open}
        targetKind={manualModal.targetKind}
        initialPaths={manualModal.initialPaths}
        defaultPathHint={defaultPathHint}
        protocols={protocols}
        onClose={() =>
          setManualModal((prev) => ({
            ...prev,
            open: false,
            initialPaths: undefined,
          }))
        }
        onSubmitPaths={(paths, kind) => void handleManualSubmit(paths, kind)}
        onSelectProtocol={(proto, kind) =>
          void handleOpenProtocol(proto, kind, manualModal.replaceTabId)
        }
      />

      <SettingsModal
        open={settingsModal.open}
        initialSection={settingsModal.section}
        userDir={userDir}
        protocolsDir={protocolsDir}
        streamsDir={streamsDir}
        defaultStreamsDir={defaultStreamsDir}
        profilesDir={profilesDir}
        defaultProfilesDir={defaultProfilesDir}
        protocols={protocols}
        lastAsnDir={lastAsnDir}
        theme={theme}
        palette={palette}
        onClose={() => setSettingsModal((prev) => ({ ...prev, open: false }))}
        onSetTheme={setTheme}
        onSetPalette={setPalette}
        onUpdateStreamsDir={handleUpdateStreamsDir}
        onUpdateProfilesDir={handleUpdateProfilesDir}
        onProtocolsChanged={refreshProtocols}
        onRememberAsnDir={rememberAsnDir}
      />

      <AppDialogs
        activeDialog={activeDialog}
        onClose={() => setActiveDialog(null)}
      />
    </div>
  );
}

export function App() {
  return (
    <I18nProvider>
      <AppContent />
    </I18nProvider>
  );
}

export default App;
