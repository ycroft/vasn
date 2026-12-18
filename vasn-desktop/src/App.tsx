import { useCallback, useEffect, useRef, useState } from "react";
import { parseApiError, vasnApi, type VasnApiError } from "./api/transport";
import type {
  EncodingRule,
  PayloadFormat,
  PresetSummary,
  TraceResponse,
  WorkspaceLoadedResponse,
} from "./api/types";
import { CompilerStudio } from "./components/CompilerStudio";
import { formatHexPairs, TraceWorkspace } from "./components/TraceWorkspace";
import {
  type AppMode,
  type ThemeMode,
  WorkspaceBar,
} from "./components/WorkspaceBar";

import { I18nProvider, useI18n } from "./i18n";

const THEME_STORAGE_KEY = "vasn-theme";

function loadInitialTheme(): ThemeMode {
  try {
    const saved = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // ignore storage restrictions
  }
  return "light";
}

function AppContent() {
  const { t } = useI18n();
  const [theme, setTheme] = useState<ThemeMode>(loadInitialTheme);
  const [mode, setMode] = useState<AppMode>("trace");

  const [presets, setPresets] = useState<PresetSummary[]>([]);
  const [selectedPresetId, setSelectedPresetId] = useState<string>("");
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
    async (ws: WorkspaceLoadedResponse, presetId: string) => {
      setWorkspace(ws);
      setSelectedPresetId(presetId);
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

  const handleSelectPreset = useCallback(
    async (presetId: string) => {
      if (!presetId || presetId === "__custom__") return;
      const wsSeq = ++workspaceSeqRef.current;
      // Invalidate any in-flight decode for previous workspace
      decodeSeqRef.current++;
      setLoadingWorkspace(true);
      setGlobalError(null);
      try {
        const ws = await vasnApi.loadPreset({ presetId });
        if (wsSeq !== workspaceSeqRef.current) return;
        await applyLoadedWorkspace(ws, presetId);
      } catch (err) {
        if (wsSeq !== workspaceSeqRef.current) return;
        setGlobalError(parseApiError(err, "LOAD_PRESET_ERROR"));
      } finally {
        if (wsSeq === workspaceSeqRef.current) {
          setLoadingWorkspace(false);
        }
      }
    },
    [applyLoadedWorkspace],
  );

  // Bootstrap: list presets and auto-load `s1ap-demo` immediately on first paint
  useEffect(() => {
    let cancelled = false;
    async function bootstrap() {
      const wsSeq = ++workspaceSeqRef.current;
      setLoadingWorkspace(true);
      setGlobalError(null);
      try {
        const list = await vasnApi.listPresets();
        if (cancelled || wsSeq !== workspaceSeqRef.current) return;
        setPresets(list);
        if (list.length > 0) {
          const initial =
            list.find((p) => p.id === "s1ap-demo") ?? list[0];
          const ws = await vasnApi.loadPreset({ presetId: initial.id });
          if (cancelled || wsSeq !== workspaceSeqRef.current) return;
          await applyLoadedWorkspace(ws, initial.id);
        }
      } catch (err) {
        if (!cancelled && wsSeq === workspaceSeqRef.current) {
          setGlobalError(parseApiError(err, "INIT_ERROR"));
        }
      } finally {
        if (!cancelled && wsSeq === workspaceSeqRef.current) {
          setLoadingWorkspace(false);
        }
      }
    }
    void bootstrap();
    return () => {
      cancelled = true;
    };
  }, [applyLoadedWorkspace]);

  const handleLoadLocalPaths = useCallback(
    async (paths: string[]) => {
      const wsSeq = ++workspaceSeqRef.current;
      decodeSeqRef.current++;
      setLoadingWorkspace(true);
      setGlobalError(null);
      try {
        const ws = await vasnApi.loadLocalPaths({ paths });
        if (wsSeq !== workspaceSeqRef.current) return;
        await applyLoadedWorkspace(ws, "__custom__");
      } catch (err) {
        if (wsSeq !== workspaceSeqRef.current) return;
        setGlobalError(parseApiError(err, "LOAD_LOCAL_ERROR"));
      } finally {
        if (wsSeq === workspaceSeqRef.current) {
          setLoadingWorkspace(false);
        }
      }
    },
    [applyLoadedWorkspace],
  );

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
      setSelectedPresetId("__custom__");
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

  return (
    <div className="app-shell">
      <WorkspaceBar
        presets={presets}
        selectedPresetId={selectedPresetId}
        workspaceName={workspace?.name || t("workspace.defaultName")}
        rule={rule}
        rootTypes={workspace?.rootTypes || []}
        selectedRoot={selectedRoot}
        mode={mode}
        theme={theme}
        loading={loadingWorkspace || decoding || encoding}
        onSelectPreset={(id) => void handleSelectPreset(id)}
        onLoadLocalPaths={handleLoadLocalPaths}
        onChangeRule={handleChangeRule}
        onChangeRoot={handleChangeRoot}
        onChangeMode={setMode}
        onToggleTheme={() =>
          setTheme((prev) => (prev === "dark" ? "light" : "dark"))
        }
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

      <main className="app-main">
        {mode === "trace" ? (
          <TraceWorkspace
            hexInput={hexInput}
            trace={trace}
            decoding={decoding}
            encoding={encoding}
            encodeError={encodeError}
            onChangeHexInput={setHexInput}
            onDecodeHex={handleDecodeHex}
            onReEncode={handleReEncode}
            onDismissEncodeError={handleDismissEncodeError}
          />
        ) : (
          <CompilerStudio
            workspace={workspace}
            rule={rule}
            selectedRoot={selectedRoot}
            onWorkspaceCompiled={handleWorkspaceCompiled}
          />
        )}
      </main>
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
