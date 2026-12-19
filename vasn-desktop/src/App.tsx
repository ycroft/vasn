import { useCallback, useEffect, useRef, useState } from "react";
import {
  isTauriRuntime,
  parseApiError,
  vasnApi,
  type VasnApiError,
} from "./api/transport";
import type {
  ExampleEntryDto,
  RecentWorkspaceEntry,
  WorkspaceLoadedResponse,
} from "./api/types";
import { AppDialogs, type DialogKind } from "./components/AppDialogs";
import { CompilerTab } from "./components/CompilerTab";
import {
  ManualPathModal,
  type TargetTabKind,
} from "./components/ManualPathModal";
import { MenuBar, type ThemeMode } from "./components/MenuBar";
import { StatusBar } from "./components/StatusBar";
import { TabBar, type TabKind } from "./components/TabBar";
import { type TabStatusReport, TraceTab } from "./components/TraceTab";
import { WelcomeScreen } from "./components/WelcomeScreen";
import { I18nProvider, useI18n } from "./i18n";

const THEME_STORAGE_KEY = "vasn-theme";
const LAST_DIR_STORAGE_KEY = "vasn-last-dir";
const RECENT_WORKSPACES_KEY = "vasn-recent-workspaces";
const MAX_RECENT_WORKSPACES = 8;

interface WorkbenchTab {
  id: string;
  kind: TabKind;
  title: string;
  initialWorkspace: WorkspaceLoadedResponse | null;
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

function loadStoredLastDir(): string | null {
  try {
    const raw = window.localStorage.getItem(LAST_DIR_STORAGE_KEY);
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

function deriveParentDir(fileOrDirPath: string): string {
  const normalized = fileOrDirPath.replace(/[\\/]+$/, "");
  if (/\.(asn|asn1)$/i.test(normalized)) {
    const idx = Math.max(
      normalized.lastIndexOf("/"),
      normalized.lastIndexOf("\\"),
    );
    return idx > 0 ? normalized.slice(0, idx) : normalized;
  }
  return normalized;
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
  const { t } = useI18n();
  const [theme, setTheme] = useState<ThemeMode>(loadInitialTheme);

  // Tab management — starts with one clean Blank Tab!
  const nextTabIdRef = useRef(2);
  const [tabs, setTabs] = useState<WorkbenchTab[]>([
    { id: "tab-1", kind: "blank", title: "", initialWorkspace: null },
  ]);
  const [activeTabId, setActiveTabId] = useState<string>("tab-1");
  const [tabStatuses, setTabStatuses] = useState<
    Record<string, TabStatusReport>
  >({});

  // Examples discovery & persistent directory/recent history
  const [examplesDir, setExamplesDir] = useState<string | null>(null);
  const [examples, setExamples] = useState<ExampleEntryDto[]>([]);
  const [lastDir, setLastDir] = useState<string | null>(loadStoredLastDir);
  const [recentWorkspaces, setRecentWorkspaces] = useState<
    RecentWorkspaceEntry[]
  >(loadStoredRecentWorkspaces);

  const [globalLoading, setGlobalLoading] = useState(false);
  const [globalError, setGlobalError] = useState<VasnApiError | null>(null);
  const [activeDialog, setActiveDialog] = useState<DialogKind>(null);
  const [resetLayoutSeq, setResetLayoutSeq] = useState(0);

  // Manual path fallback modal (HTTP browser mode & File -> Open Path Manually)
  const [manualModal, setManualModal] = useState<{
    open: boolean;
    targetKind: TargetTabKind;
    replaceTabId: string | null;
  }>({ open: false, targetKind: "trace", replaceTabId: null });

  // Sync theme attribute on <html>
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      window.localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch {
      // ignore
    }
  }, [theme]);

  // Discover physical examples/ on cold start (never auto-load a demo!)
  useEffect(() => {
    let cancelled = false;
    async function discoverDefaults() {
      try {
        const info = await vasnApi.getDefaultPaths();
        if (cancelled) return;
        setExamplesDir(info.examplesDir ?? null);
        if (info.examples.length > 0) {
          setExamples(info.examples);
          return;
        }
      } catch {
        // fallback below
      }
      try {
        const fallbackPresets = await vasnApi.listPresets();
        if (cancelled) return;
        setExamples(
          fallbackPresets
            .filter((p) => !p.isLocal3gpp)
            .map((p) => ({
              id: p.id,
              name: p.name,
              path: `examples/${p.id}`,
              description: p.description,
              defaultRule: p.defaultRule,
            })),
        );
      } catch {
        // ignore
      }
    }
    void discoverDefaults();
    return () => {
      cancelled = true;
    };
  }, []);

  const rememberDirectory = useCallback((dir: string | null | undefined) => {
    const clean = dir?.trim();
    if (!clean) return;
    setLastDir(clean);
    try {
      window.localStorage.setItem(LAST_DIR_STORAGE_KEY, clean);
    } catch {
      // ignore
    }
  }, []);

  const recordRecentWorkspace = useCallback((entry: RecentWorkspaceEntry) => {
    setRecentWorkspaces((prev) => {
      const key = entry.paths.join("|");
      const filtered = prev.filter((item) => item.paths.join("|") !== key);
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
    const id = `tab-${nextTabIdRef.current++}`;
    return id;
  }, []);

  // Open or upgrade a tab cleanly
  const openOrUpgradeTab = useCallback(
    (
      kind: TabKind,
      ws: WorkspaceLoadedResponse | null,
      replaceBlankId?: string | null,
    ) => {
      if (replaceBlankId) {
        const newId = allocTabId();
        setTabs((prev) =>
          prev.map((tab) =>
            tab.id === replaceBlankId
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

  const handleNewTraceTab = useCallback(() => {
    openOrUpgradeTab("trace", null);
  }, [openOrUpgradeTab]);

  const handleNewCompilerTab = useCallback(() => {
    openOrUpgradeTab("compiler", null);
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
        // Closing the last tab automatically spawns a fresh Blank Tab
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

  // Core loader: reads local paths (with graceful example preset fallback in locked HTTP bridge)
  const loadWorkspaceFromPaths = useCallback(
    async (
      paths: string[],
      options?: { parentDir?: string | null; presetFallbackId?: string },
    ): Promise<WorkspaceLoadedResponse | null> => {
      if (paths.length === 0) return null;
      setGlobalLoading(true);
      setGlobalError(null);
      try {
        const ws = await vasnApi.loadLocalPaths({ paths });
        const parentDir = options?.parentDir || deriveParentDir(paths[0]);
        rememberDirectory(parentDir);
        recordRecentWorkspace({
          name: ws.name,
          paths,
          parentDir,
          rule: ws.defaultRule,
          openedAt: Date.now(),
          presetFallbackId: options?.presetFallbackId,
        });
        return ws;
      } catch (err) {
        const apiErr = parseApiError(err, "LOAD_LOCAL_ERROR");
        if (
          options?.presetFallbackId &&
          (apiErr.code === "LOCAL_FS_DISABLED" || apiErr.code === "INVALID_PATH")
        ) {
          try {
            const ws = await vasnApi.loadPreset({
              presetId: options.presetFallbackId,
            });
            const parentDir = options.parentDir || deriveParentDir(paths[0]);
            rememberDirectory(parentDir);
            recordRecentWorkspace({
              name: ws.name,
              paths,
              parentDir,
              rule: ws.defaultRule,
              openedAt: Date.now(),
              presetFallbackId: options.presetFallbackId,
            });
            return ws;
          } catch (fallbackErr) {
            setGlobalError(parseApiError(fallbackErr, "LOAD_EXAMPLE_ERROR"));
            return null;
          }
        }
        setGlobalError(apiErr);
        return null;
      } finally {
        setGlobalLoading(false);
      }
    },
    [rememberDirectory, recordRecentWorkspace],
  );

  // Open Files / Folder into a NEW tab (or upgrade a Blank tab if replaceBlankId is given)
  const openDialogIntoTab = useCallback(
    async (
      picker: "files" | "folder",
      targetKind: TargetTabKind,
      replaceBlankId?: string | null,
    ) => {
      if (!isTauriRuntime()) {
        setManualModal({
          open: true,
          targetKind,
          replaceTabId: replaceBlankId ?? null,
        });
        return;
      }
      try {
        const defaultDir = lastDir || examplesDir || undefined;
        const picked =
          picker === "files"
            ? await vasnApi.pickAsnFiles({ defaultDir })
            : await vasnApi.pickAsnFolder({ defaultDir });
        if (picked.paths.length === 0) return;
        const ws = await loadWorkspaceFromPaths(picked.paths, {
          parentDir: picked.parentDir,
        });
        if (ws) {
          openOrUpgradeTab(targetKind, ws, replaceBlankId);
        }
      } catch (err) {
        setGlobalError(parseApiError(err, "DIALOG_ERROR"));
      }
    },
    [lastDir, examplesDir, loadWorkspaceFromPaths, openOrUpgradeTab],
  );

  // In-tab file/folder pickers (reloads schema directly inside the existing TraceTab / CompilerTab)
  const pickIntoExistingTab = useCallback(
    async (
      picker: "files" | "folder",
      tabId: string,
      kind: TargetTabKind,
    ): Promise<WorkspaceLoadedResponse | null> => {
      if (!isTauriRuntime()) {
        setManualModal({
          open: true,
          targetKind: kind,
          replaceTabId: tabId,
        });
        return null;
      }
      try {
        const defaultDir = lastDir || examplesDir || undefined;
        const picked =
          picker === "files"
            ? await vasnApi.pickAsnFiles({ defaultDir })
            : await vasnApi.pickAsnFolder({ defaultDir });
        if (picked.paths.length === 0) return null;
        return await loadWorkspaceFromPaths(picked.paths, {
          parentDir: picked.parentDir,
        });
      } catch (err) {
        setGlobalError(parseApiError(err, "DIALOG_ERROR"));
        return null;
      }
    },
    [lastDir, examplesDir, loadWorkspaceFromPaths],
  );

  const handleOpenExample = useCallback(
    async (
      ex: ExampleEntryDto,
      kind: TargetTabKind,
      replaceBlankId?: string | null,
    ) => {
      const ws = await loadWorkspaceFromPaths([ex.path], {
        parentDir: examplesDir || deriveParentDir(ex.path),
        presetFallbackId: ex.id,
      });
      if (ws) {
        openOrUpgradeTab(kind, ws, replaceBlankId);
      }
    },
    [examplesDir, loadWorkspaceFromPaths, openOrUpgradeTab],
  );

  const handleOpenRecent = useCallback(
    async (
      entry: RecentWorkspaceEntry,
      kind: TargetTabKind,
      replaceBlankId?: string | null,
    ) => {
      const ws = await loadWorkspaceFromPaths(entry.paths, {
        parentDir: entry.parentDir,
        presetFallbackId: entry.presetFallbackId,
      });
      if (ws) {
        openOrUpgradeTab(kind, ws, replaceBlankId);
      }
    },
    [loadWorkspaceFromPaths, openOrUpgradeTab],
  );

  const handleManualSubmit = useCallback(
    async (paths: string[], targetKind: TargetTabKind) => {
      const ws = await loadWorkspaceFromPaths(paths);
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

  // Pure Global Keyboard Shortcuts (Tab lifecycle + File open + Help)
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      const mod = e.ctrlKey || e.metaKey;
      const inInput = isEditableElement(e.target);

      if (e.key === "F1") {
        e.preventDefault();
        setActiveDialog("shortcuts");
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === "t") {
        e.preventDefault();
        handleNewTraceTab();
        return;
      }
      if (mod && e.shiftKey && e.key.toLowerCase() === "t") {
        e.preventDefault();
        handleNewCompilerTab();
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
        void openDialogIntoTab("files", "trace", activeBlankId);
        return;
      }
      if (mod && e.shiftKey && e.key.toLowerCase() === "o") {
        e.preventDefault();
        void openDialogIntoTab("folder", "trace", activeBlankId);
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    activeTabId,
    activeBlankId,
    handleNewTraceTab,
    handleNewCompilerTab,
    handleNewBlankTab,
    handleCloseTab,
    openDialogIntoTab,
  ]);

  const activeStatus = activeTab ? tabStatuses[activeTab.id] : undefined;
  const defaultPathHint = lastDir || examplesDir || "";

  return (
    <div className="app-shell">
      {/* Row 1: Pure Global Menu Bar (File / View / Help — zero pane controls) */}
      <MenuBar
        examples={examples}
        recentWorkspaces={recentWorkspaces}
        tabCount={tabs.length}
        theme={theme}
        loading={globalLoading}
        onNewTraceTab={handleNewTraceTab}
        onNewCompilerTab={handleNewCompilerTab}
        onNewBlankTab={handleNewBlankTab}
        onOpenFilesIntoTab={(kind) =>
          void openDialogIntoTab("files", kind, activeBlankId)
        }
        onOpenFolderIntoTab={(kind) =>
          void openDialogIntoTab("folder", kind, activeBlankId)
        }
        onOpenManualPaths={(kind) =>
          setManualModal({
            open: true,
            targetKind: kind,
            replaceTabId: activeBlankId,
          })
        }
        onOpenRecent={(entry, kind) =>
          void handleOpenRecent(entry, kind, activeBlankId)
        }
        onClearRecent={handleClearRecent}
        onOpenExample={(ex, kind) =>
          void handleOpenExample(ex, kind, activeBlankId)
        }
        onCloseCurrentTab={() => handleCloseTab(activeTabId)}
        onCloseAllTabs={handleCloseAllTabs}
        onResetLayouts={() => setResetLayoutSeq((s) => s + 1)}
        onToggleTheme={handleToggleTheme}
        onOpenShortcuts={() => setActiveDialog("shortcuts")}
        onOpenAbout={() => setActiveDialog("about")}
      />

      {/* Row 2: Classic Document Tab Bar (Blank / Trace / Compiler tabs + '+' menu) */}
      <TabBar
        tabs={tabs}
        activeTabId={activeTabId}
        onSelectTab={setActiveTabId}
        onCloseTab={handleCloseTab}
        onNewBlankTab={handleNewBlankTab}
        onNewTraceTab={handleNewTraceTab}
        onNewCompilerTab={handleNewCompilerTab}
      />

      {globalError && (
        <div className="global-error-banner" role="alert">
          <div className="global-error-body">
            <div className="global-error-headline">
              <span className="error-code-pill">{globalError.code}</span>
              <span>{globalError.message}</span>
            </div>
            {globalError.detail && (
              <pre className="global-error-detail">{globalError.detail}</pre>
            )}
          </div>
          <button
            type="button"
            className="ui-btn xs"
            onClick={() => setGlobalError(null)}
            aria-label={t("common.dismissError")}
          >
            {t("common.dismiss")}
          </button>
        </div>
      )}

      {/* Row 3: Mounted Multi-Tab Workspace (Zero state loss on tab switch!) */}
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
              {tab.kind === "blank" ? (
                <WelcomeScreen
                  examplesDir={examplesDir}
                  lastDir={lastDir}
                  examples={examples}
                  recentWorkspaces={recentWorkspaces}
                  loading={globalLoading}
                  onOpenFiles={(kind) =>
                    void openDialogIntoTab("files", kind, tab.id)
                  }
                  onOpenFolder={(kind) =>
                    void openDialogIntoTab("folder", kind, tab.id)
                  }
                  onCreateEmptyTab={(kind) =>
                    openOrUpgradeTab(kind, null, tab.id)
                  }
                  onOpenRecent={(entry, kind) =>
                    void handleOpenRecent(entry, kind, tab.id)
                  }
                  onClearRecent={handleClearRecent}
                  onOpenExample={(ex, kind) =>
                    void handleOpenExample(ex, kind, tab.id)
                  }
                />
              ) : tab.kind === "trace" ? (
                <TraceTab
                  tabId={tab.id}
                  isActive={isActive}
                  initialWorkspace={tab.initialWorkspace}
                  resetLayoutSeq={resetLayoutSeq}
                  onTitleChange={handleTitleChange}
                  onPickFilesForTab={(id) =>
                    pickIntoExistingTab("files", id, "trace")
                  }
                  onPickFolderForTab={(id) =>
                    pickIntoExistingTab("folder", id, "trace")
                  }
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
                  defaultExportDir={lastDir || examplesDir}
                  resetLayoutSeq={resetLayoutSeq}
                  onTitleChange={handleTitleChange}
                  onPickFilesForTab={(id) =>
                    pickIntoExistingTab("files", id, "compiler")
                  }
                  onPickFolderForTab={(id) =>
                    pickIntoExistingTab("folder", id, "compiler")
                  }
                  onRememberDir={rememberDirectory}
                  onOpenInTraceTab={(ws) => openOrUpgradeTab("trace", ws)}
                  onStatusReport={handleStatusReport}
                />
              )}
            </div>
          );
        })}
      </main>

      {/* Row 4: Full-Width Global Status Bar (follows active tab) */}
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
        defaultPathHint={defaultPathHint}
        examples={examples}
        onClose={() =>
          setManualModal((prev) => ({ ...prev, open: false }))
        }
        onSubmitPaths={(paths, kind) => void handleManualSubmit(paths, kind)}
        onSelectExample={(ex, kind) =>
          void handleOpenExample(ex, kind, manualModal.replaceTabId)
        }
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
