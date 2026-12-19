import { useCallback, useEffect, useRef, useState } from "react";
import {
  isTauriRuntime,
  parseApiError,
  vasnApi,
  type VasnApiError,
} from "./api/transport";
import type {
  EncodingRule,
  ExampleEntryDto,
  PayloadFormat,
  RecentWorkspaceEntry,
  TraceResponse,
  WorkspaceLoadedResponse,
} from "./api/types";
import { AppDialogs, type DialogKind } from "./components/AppDialogs";
import { CompilerStudio } from "./components/CompilerStudio";
import { MenuBar } from "./components/MenuBar";
import { type SelectionSummary, StatusBar } from "./components/StatusBar";
import { formatHexPairs, TraceWorkspace } from "./components/TraceWorkspace";
import { WelcomeScreen } from "./components/WelcomeScreen";
import {
  type AppMode,
  type ThemeMode,
  WorkspaceBar,
} from "./components/WorkspaceBar";
import { I18nProvider, useI18n } from "./i18n";

const THEME_STORAGE_KEY = "vasn-theme";
const LAST_DIR_STORAGE_KEY = "vasn-last-dir";
const RECENT_WORKSPACES_KEY = "vasn-recent-workspaces";
const MAX_RECENT_WORKSPACES = 8;

function loadInitialTheme(): ThemeMode {
  try {
    const saved = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // ignore storage restrictions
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
  const [mode, setMode] = useState<AppMode>("trace");

  // Physical examples/ discovery & persistent directory/recent history
  const [examplesDir, setExamplesDir] = useState<string | null>(null);
  const [examples, setExamples] = useState<ExampleEntryDto[]>([]);
  const [lastDir, setLastDir] = useState<string | null>(loadStoredLastDir);
  const [recentWorkspaces, setRecentWorkspaces] = useState<
    RecentWorkspaceEntry[]
  >(loadStoredRecentWorkspaces);

  // Active workspace (null on clean cold start!)
  const [workspace, setWorkspace] = useState<WorkspaceLoadedResponse | null>(
    null,
  );
  const [rule, setRule] = useState<EncodingRule>("aper");
  const [selectedRoot, setSelectedRoot] = useState<string>("");

  const [hexInput, setHexInput] = useState<string>("");
  const [trace, setTrace] = useState<TraceResponse | null>(null);

  const [loadingWorkspace, setLoadingWorkspace] = useState(false);
  const [decoding, setDecoding] = useState(false);
  const [encoding, setEncoding] = useState(false);

  const [globalError, setGlobalError] = useState<VasnApiError | null>(null);
  const [encodeError, setEncodeError] = useState<VasnApiError | null>(null);

  // Perspective panel visibility & dialogs
  const [showTreePane, setShowTreePane] = useState(true);
  const [showPayloadPane, setShowPayloadPane] = useState(true);
  const [showInspectorDock, setShowInspectorDock] = useState(true);
  const [showBuildConfig, setShowBuildConfig] = useState(true);
  const [selectionSummary, setSelectionSummary] =
    useState<SelectionSummary | null>(null);
  const [activeDialog, setActiveDialog] = useState<DialogKind>(null);

  // Action sequence counters for MenuBar -> child triggers
  const [manualPathOpenSeq, setManualPathOpenSeq] = useState(0);
  const [expandAllSeq, setExpandAllSeq] = useState(0);
  const [collapseAllSeq, setCollapseAllSeq] = useState(0);
  const [clearSelectionSeq, setClearSelectionSeq] = useState(0);
  const [copyPayloadSeq, setCopyPayloadSeq] = useState(0);
  const [resetLayoutSeq, setResetLayoutSeq] = useState(0);
  const [recompileSeq, setRecompileSeq] = useState(0);
  const [generateRustSeq, setGenerateRustSeq] = useState(0);
  const [addModuleSeq, setAddModuleSeq] = useState(0);
  const [compilerTabRequest, setCompilerTabRequest] = useState<{
    tab: "ir" | "rust";
    seq: number;
  } | null>(null);

  // Monotonic sequence counters to discard stale out-of-order async responses
  const decodeSeqRef = useRef(0);
  const workspaceSeqRef = useRef(0);

  // Sync theme attribute on <html>
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      window.localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch {
      // ignore
    }
  }, [theme]);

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

  // Clean cold start: discover physical examples/ directory only — NEVER force-load a demo!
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
        // Fall through to preset metadata discovery if examples/ is outside binary dir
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

  const runDecode = useCallback(
    async (
      workspaceId: string,
      targetRule: EncodingRule,
      targetRoot: string,
      rawHex: string,
    ) => {
      const cleaned = rawHex.replace(/\s+/g, "");
      if (!cleaned || !targetRoot) return;
      const seq = ++decodeSeqRef.current;
      setDecoding(true);
      setGlobalError(null);
      setEncodeError(null);
      try {
        const res = await vasnApi.decodePdu({
          workspaceId,
          rule: targetRule,
          rootType: targetRoot,
          hex: cleaned,
        });
        if (seq !== decodeSeqRef.current) return;
        setTrace(res);
      } catch (err) {
        if (seq !== decodeSeqRef.current) return;
        setGlobalError(parseApiError(err, "DECODE_ERROR"));
      } finally {
        if (seq === decodeSeqRef.current) {
          setDecoding(false);
        }
      }
    },
    [],
  );

  const applyLoadedWorkspace = useCallback(
    async (ws: WorkspaceLoadedResponse) => {
      setWorkspace(ws);
      setRule(ws.defaultRule);
      const nextRoot = ws.defaultRoot || ws.rootTypes[0] || "";
      setSelectedRoot(nextRoot);
      const formattedHex = formatHexPairs(ws.sampleHex || "");
      setHexInput(formattedHex);
      setTrace(null);
      setEncodeError(null);

      if (formattedHex && nextRoot) {
        await runDecode(ws.workspaceId, ws.defaultRule, nextRoot, formattedHex);
      }
    },
    [runDecode],
  );

  const handleLoadLocalPaths = useCallback(
    async (
      paths: string[],
      options?: { parentDir?: string | null; presetFallbackId?: string },
    ) => {
      if (paths.length === 0) return;
      const wsSeq = ++workspaceSeqRef.current;
      decodeSeqRef.current++;
      setLoadingWorkspace(true);
      setGlobalError(null);
      try {
        const ws = await vasnApi.loadLocalPaths({ paths });
        if (wsSeq !== workspaceSeqRef.current) return;
        const parentDir =
          options?.parentDir || deriveParentDir(paths[0]);
        rememberDirectory(parentDir);
        recordRecentWorkspace({
          name: ws.name,
          paths,
          parentDir,
          rule: ws.defaultRule,
          openedAt: Date.now(),
          presetFallbackId: options?.presetFallbackId,
        });
        await applyLoadedWorkspace(ws);
      } catch (err) {
        if (wsSeq !== workspaceSeqRef.current) return;
        const apiErr = parseApiError(err, "LOAD_LOCAL_ERROR");
        // In locked HTTP bridge mode (without --allow-local-fs), gracefully open examples via built-in copy
        if (
          options?.presetFallbackId &&
          (apiErr.code === "LOCAL_FS_DISABLED" || apiErr.code === "INVALID_PATH")
        ) {
          try {
            const ws = await vasnApi.loadPreset({
              presetId: options.presetFallbackId,
            });
            if (wsSeq !== workspaceSeqRef.current) return;
            const parentDir =
              options.parentDir || deriveParentDir(paths[0]);
            rememberDirectory(parentDir);
            recordRecentWorkspace({
              name: ws.name,
              paths,
              parentDir,
              rule: ws.defaultRule,
              openedAt: Date.now(),
              presetFallbackId: options.presetFallbackId,
            });
            await applyLoadedWorkspace(ws);
            return;
          } catch (fallbackErr) {
            setGlobalError(parseApiError(fallbackErr, "LOAD_EXAMPLE_ERROR"));
            return;
          }
        }
        setGlobalError(apiErr);
      } finally {
        if (wsSeq === workspaceSeqRef.current) {
          setLoadingWorkspace(false);
        }
      }
    },
    [applyLoadedWorkspace, recordRecentWorkspace, rememberDirectory],
  );

  const handleOpenFiles = useCallback(async () => {
    if (!isTauriRuntime()) {
      setManualPathOpenSeq((s) => s + 1);
      return;
    }
    try {
      const picked = await vasnApi.pickAsnFiles({
        defaultDir: lastDir || examplesDir || undefined,
      });
      if (picked.paths.length > 0) {
        await handleLoadLocalPaths(picked.paths, {
          parentDir: picked.parentDir,
        });
      }
    } catch (err) {
      setGlobalError(parseApiError(err, "DIALOG_ERROR"));
    }
  }, [lastDir, examplesDir, handleLoadLocalPaths]);

  const handleOpenFolder = useCallback(async () => {
    if (!isTauriRuntime()) {
      setManualPathOpenSeq((s) => s + 1);
      return;
    }
    try {
      const picked = await vasnApi.pickAsnFolder({
        defaultDir: lastDir || examplesDir || undefined,
      });
      if (picked.paths.length > 0) {
        await handleLoadLocalPaths(picked.paths, {
          parentDir: picked.parentDir,
        });
      }
    } catch (err) {
      setGlobalError(parseApiError(err, "DIALOG_ERROR"));
    }
  }, [lastDir, examplesDir, handleLoadLocalPaths]);

  const handleOpenExample = useCallback(
    (ex: ExampleEntryDto) => {
      void handleLoadLocalPaths([ex.path], {
        parentDir: examplesDir || deriveParentDir(ex.path),
        presetFallbackId: ex.id,
      });
    },
    [examplesDir, handleLoadLocalPaths],
  );

  const handleOpenRecent = useCallback(
    (entry: RecentWorkspaceEntry) => {
      void handleLoadLocalPaths(entry.paths, {
        parentDir: entry.parentDir,
        presetFallbackId: entry.presetFallbackId,
      });
    },
    [handleLoadLocalPaths],
  );

  const handleCloseWorkspace = useCallback(() => {
    workspaceSeqRef.current++;
    decodeSeqRef.current++;
    setWorkspace(null);
    setTrace(null);
    setHexInput("");
    setSelectedRoot("");
    setSelectionSummary(null);
    setGlobalError(null);
    setEncodeError(null);
  }, []);

  const handleChangeRule = useCallback(
    (nextRule: EncodingRule) => {
      setRule(nextRule);
      if (workspace && selectedRoot && hexInput.trim()) {
        void runDecode(workspace.workspaceId, nextRule, selectedRoot, hexInput);
      }
    },
    [workspace, selectedRoot, hexInput, runDecode],
  );

  const handleChangeRoot = useCallback(
    (nextRoot: string) => {
      setSelectedRoot(nextRoot);
      if (workspace && nextRoot && hexInput.trim()) {
        void runDecode(workspace.workspaceId, rule, nextRoot, hexInput);
      }
    },
    [workspace, rule, hexInput, runDecode],
  );

  const handleDecodeHex = useCallback(
    async (overrideHex?: string) => {
      if (!workspace || !selectedRoot) return;
      await runDecode(
        workspace.workspaceId,
        rule,
        selectedRoot,
        overrideHex ?? hexInput,
      );
    },
    [workspace, rule, selectedRoot, hexInput, runDecode],
  );

  const handleReEncode = useCallback(
    async (inputFormat: PayloadFormat, payload: string) => {
      if (!workspace || !selectedRoot) return;
      setEncoding(true);
      setEncodeError(null);
      setGlobalError(null);
      try {
        const nextTrace = await vasnApi.encodeAndTrace({
          workspaceId: workspace.workspaceId,
          rule,
          rootType: selectedRoot,
          inputFormat,
          payload,
          prevHex: trace?.hex,
        });
        setTrace(nextTrace);
        setHexInput(formatHexPairs(nextTrace.hex));
      } catch (err) {
        setEncodeError(parseApiError(err, "ENCODE_ERROR"));
      } finally {
        setEncoding(false);
      }
    },
    [workspace, rule, selectedRoot, trace?.hex],
  );

  const handleWorkspaceCompiled = useCallback(
    (ws: WorkspaceLoadedResponse) => {
      setWorkspace(ws);
      const nextRoot = ws.rootTypes.includes(selectedRoot)
        ? selectedRoot
        : ws.defaultRoot || ws.rootTypes[0] || "";
      setSelectedRoot(nextRoot);
      if (hexInput.trim() && nextRoot) {
        void runDecode(ws.workspaceId, rule, nextRoot, hexInput);
      }
    },
    [selectedRoot, hexInput, rule, runDecode],
  );

  const handleDismissEncodeError = useCallback(() => {
    setEncodeError(null);
  }, []);

  const handleFormatHex = useCallback(() => {
    setHexInput((prev) => formatHexPairs(prev));
  }, []);

  const handleCopyHex = useCallback(() => {
    if (!hexInput.trim()) return;
    void navigator.clipboard?.writeText(hexInput).catch(() => undefined);
  }, [hexInput]);

  const handleTriggerRecompile = useCallback(() => {
    if (!workspace) return;
    setMode("compiler");
    setRecompileSeq((s) => s + 1);
  }, [workspace]);

  const handleTriggerGenerateRust = useCallback(() => {
    if (!workspace) return;
    setMode("compiler");
    setGenerateRustSeq((s) => s + 1);
  }, [workspace]);

  const handleTriggerAddModule = useCallback(() => {
    if (!workspace) return;
    setMode("compiler");
    setAddModuleSeq((s) => s + 1);
  }, [workspace]);

  const handleToggleTheme = useCallback(() => {
    setTheme((prev) => (prev === "dark" ? "light" : "dark"));
  }, []);

  // Classic desktop workbench keyboard shortcuts
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      const mod = e.ctrlKey || e.metaKey;
      const inInput = isEditableElement(e.target);

      if (e.key === "F5") {
        e.preventDefault();
        if (workspace && mode === "trace") {
          void handleDecodeHex();
        }
        return;
      }
      if (e.key === "F1") {
        e.preventDefault();
        setActiveDialog("shortcuts");
        return;
      }
      if (mod && e.key === "1") {
        e.preventDefault();
        setMode("trace");
        return;
      }
      if (mod && e.key === "2") {
        e.preventDefault();
        setMode("compiler");
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === "o") {
        e.preventDefault();
        void handleOpenFiles();
        return;
      }
      if (mod && e.shiftKey && e.key.toLowerCase() === "o") {
        e.preventDefault();
        void handleOpenFolder();
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === "w" && workspace && !inInput) {
        e.preventDefault();
        handleCloseWorkspace();
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === "b" && !inInput && mode === "trace") {
        e.preventDefault();
        setShowTreePane((v) => !v);
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === "j") {
        e.preventDefault();
        if (mode === "trace") {
          setShowInspectorDock((v) => !v);
        } else {
          setShowBuildConfig((v) => !v);
        }
        return;
      }
      if (mod && e.shiftKey && e.key.toLowerCase() === "p" && mode === "trace") {
        e.preventDefault();
        setShowPayloadPane((v) => !v);
        return;
      }
      if (mod && e.shiftKey && e.key.toLowerCase() === "f" && mode === "trace") {
        e.preventDefault();
        handleFormatHex();
        return;
      }
      if (mod && e.shiftKey && e.key.toLowerCase() === "b" && workspace) {
        e.preventDefault();
        handleTriggerRecompile();
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === "g" && workspace) {
        e.preventDefault();
        handleTriggerGenerateRust();
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    workspace,
    mode,
    handleDecodeHex,
    handleOpenFiles,
    handleOpenFolder,
    handleCloseWorkspace,
    handleFormatHex,
    handleTriggerRecompile,
    handleTriggerGenerateRust,
  ]);

  const busy = loadingWorkspace || decoding || encoding;
  const hasWorkspace = workspace !== null;
  const defaultPathHint = lastDir || examplesDir || "";

  return (
    <div className="app-shell">
      {/* Row 1: Scheme A Perspective-Aware Desktop Menu Bar */}
      <MenuBar
        workspaceName={workspace?.name ?? null}
        hasWorkspace={hasWorkspace}
        examples={examples}
        recentWorkspaces={recentWorkspaces}
        rule={rule}
        mode={mode}
        theme={theme}
        showTreePane={showTreePane}
        showPayloadPane={showPayloadPane}
        showInspectorDock={showInspectorDock}
        showBuildConfig={showBuildConfig}
        hasTrace={trace !== null}
        hasSelection={Boolean(selectionSummary?.locked)}
        loading={busy}
        onOpenFiles={() => void handleOpenFiles()}
        onOpenFolder={() => void handleOpenFolder()}
        onOpenManualPaths={() => setManualPathOpenSeq((s) => s + 1)}
        onOpenRecent={handleOpenRecent}
        onClearRecent={handleClearRecent}
        onOpenExample={handleOpenExample}
        onCloseWorkspace={handleCloseWorkspace}
        onChangeMode={setMode}
        onChangeRule={handleChangeRule}
        onDecodePdu={() => void handleDecodeHex()}
        onFormatHex={handleFormatHex}
        onCopyHex={handleCopyHex}
        onCopyPayload={() => setCopyPayloadSeq((s) => s + 1)}
        onClearSelection={() => setClearSelectionSeq((s) => s + 1)}
        onExpandAllTree={() => setExpandAllSeq((s) => s + 1)}
        onCollapseAllTree={() => setCollapseAllSeq((s) => s + 1)}
        onToggleTreePane={() => setShowTreePane((v) => !v)}
        onTogglePayloadPane={() => setShowPayloadPane((v) => !v)}
        onToggleInspectorDock={() => setShowInspectorDock((v) => !v)}
        onToggleBuildConfig={() => setShowBuildConfig((v) => !v)}
        onResetLayout={() => {
          setShowTreePane(true);
          setShowPayloadPane(true);
          setShowInspectorDock(true);
          setShowBuildConfig(true);
          setResetLayoutSeq((s) => s + 1);
        }}
        onToggleTheme={handleToggleTheme}
        onTriggerAddModule={handleTriggerAddModule}
        onTriggerRecompile={handleTriggerRecompile}
        onTriggerGenerateRust={handleTriggerGenerateRust}
        onSwitchCompilerTab={(tab) =>
          setCompilerTabRequest((prev) => ({
            tab,
            seq: (prev?.seq ?? 0) + 1,
          }))
        }
        onOpenShortcuts={() => setActiveDialog("shortcuts")}
        onOpenAbout={() => setActiveDialog("about")}
      />

      {/* Row 2: Slim Global Workspace Context Bar (Zero mode-specific actions) */}
      <WorkspaceBar
        workspaceName={workspace?.name ?? null}
        hasWorkspace={hasWorkspace}
        rule={rule}
        rootTypes={workspace?.rootTypes || []}
        selectedRoot={selectedRoot}
        mode={mode}
        loading={busy}
        showTreePane={showTreePane}
        showPayloadPane={showPayloadPane}
        showInspectorDock={showInspectorDock}
        manualPathOpenSeq={manualPathOpenSeq}
        defaultPathHint={defaultPathHint}
        examples={examples}
        onOpenFiles={() => void handleOpenFiles()}
        onOpenFolder={() => void handleOpenFolder()}
        onLoadLocalPaths={(paths) => handleLoadLocalPaths(paths)}
        onOpenExample={handleOpenExample}
        onCloseWorkspace={handleCloseWorkspace}
        onChangeRule={handleChangeRule}
        onChangeRoot={handleChangeRoot}
        onChangeMode={setMode}
        onToggleTreePane={() => setShowTreePane((v) => !v)}
        onTogglePayloadPane={() => setShowPayloadPane((v) => !v)}
        onToggleInspectorDock={() => setShowInspectorDock((v) => !v)}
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

      {/* Row 3: Empty Start Screen OR Active Perspective */}
      <main className="app-main">
        {!hasWorkspace ? (
          <WelcomeScreen
            examplesDir={examplesDir}
            lastDir={lastDir}
            examples={examples}
            recentWorkspaces={recentWorkspaces}
            loading={busy}
            onOpenFiles={() => void handleOpenFiles()}
            onOpenFolder={() => void handleOpenFolder()}
            onOpenRecent={handleOpenRecent}
            onClearRecent={handleClearRecent}
            onOpenExample={handleOpenExample}
          />
        ) : mode === "trace" ? (
          <TraceWorkspace
            hexInput={hexInput}
            trace={trace}
            decoding={decoding}
            encoding={encoding}
            encodeError={encodeError}
            showTreePane={showTreePane}
            showPayloadPane={showPayloadPane}
            showInspectorDock={showInspectorDock}
            expandAllSeq={expandAllSeq}
            collapseAllSeq={collapseAllSeq}
            clearSelectionSeq={clearSelectionSeq}
            copyPayloadSeq={copyPayloadSeq}
            resetLayoutSeq={resetLayoutSeq}
            onChangeHexInput={setHexInput}
            onDecodeHex={handleDecodeHex}
            onReEncode={handleReEncode}
            onDismissEncodeError={handleDismissEncodeError}
            onCollapseInspectorDock={() => setShowInspectorDock(false)}
            onSelectionSummaryChange={setSelectionSummary}
          />
        ) : (
          <CompilerStudio
            workspace={workspace}
            rule={rule}
            selectedRoot={selectedRoot}
            defaultExportDir={lastDir || examplesDir}
            showBuildConfig={showBuildConfig}
            recompileSeq={recompileSeq}
            generateRustSeq={generateRustSeq}
            addModuleSeq={addModuleSeq}
            resetLayoutSeq={resetLayoutSeq}
            tabRequest={compilerTabRequest}
            onToggleBuildConfig={() => setShowBuildConfig((v) => !v)}
            onRememberDir={rememberDirectory}
            onWorkspaceCompiled={handleWorkspaceCompiled}
          />
        )}
      </main>

      {/* Row 4: Full-Width Classic Status Bar */}
      <StatusBar
        workspace={workspace}
        rule={rule}
        selectedRoot={selectedRoot}
        mode={mode}
        theme={theme}
        trace={trace}
        loading={busy}
        selectionSummary={hasWorkspace && mode === "trace" ? selectionSummary : null}
        showInspectorDock={showInspectorDock}
        onClearSelection={() => setClearSelectionSeq((s) => s + 1)}
        onToggleInspectorDock={() => setShowInspectorDock((v) => !v)}
        onToggleTheme={handleToggleTheme}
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
