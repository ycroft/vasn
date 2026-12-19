import { useCallback, useEffect, useRef, useState } from "react";
import { parseApiError, vasnApi, type VasnApiError } from "../api/transport";
import type {
  EncodingRule,
  PayloadFormat,
  TraceResponse,
  WorkspaceLoadedResponse,
} from "../api/types";
import { useI18n } from "../i18n";
import { RootCombobox } from "./RootCombobox";
import type { SelectionSummary } from "./StatusBar";
import { formatHexPairs, TraceWorkspace } from "./TraceWorkspace";

export interface TabStatusReport {
  kind: "trace" | "compiler";
  workspace: WorkspaceLoadedResponse | null;
  rule: EncodingRule;
  selectedRoot: string;
  trace: TraceResponse | null;
  loading: boolean;
  selectionSummary: SelectionSummary | null;
  showInspectorDock: boolean;
  onClearSelection?: () => void;
  onToggleInspectorDock?: () => void;
}

interface TraceTabProps {
  tabId: string;
  isActive: boolean;
  initialWorkspace: WorkspaceLoadedResponse | null;
  resetLayoutSeq: number;
  onTitleChange: (tabId: string, title: string) => void;
  onPickFilesForTab: (tabId: string) => Promise<WorkspaceLoadedResponse | null>;
  onPickFolderForTab: (tabId: string) => Promise<WorkspaceLoadedResponse | null>;
  onOpenInCompilerTab: (ws: WorkspaceLoadedResponse) => void;
  onStatusReport: (tabId: string, status: TabStatusReport) => void;
}

export function TraceTab({
  tabId,
  isActive,
  initialWorkspace,
  resetLayoutSeq,
  onTitleChange,
  onPickFilesForTab,
  onPickFolderForTab,
  onOpenInCompilerTab,
  onStatusReport,
}: TraceTabProps) {
  const { t } = useI18n();
  const [workspace, setWorkspace] = useState<WorkspaceLoadedResponse | null>(
    initialWorkspace,
  );
  const [rule, setRule] = useState<EncodingRule>(
    initialWorkspace?.defaultRule ?? "aper",
  );
  const [selectedRoot, setSelectedRoot] = useState<string>(
    initialWorkspace?.defaultRoot || initialWorkspace?.rootTypes[0] || "",
  );
  const [hexInput, setHexInput] = useState<string>(
    formatHexPairs(initialWorkspace?.sampleHex || ""),
  );
  const [trace, setTrace] = useState<TraceResponse | null>(null);

  const [loadingWs, setLoadingWs] = useState(false);
  const [decoding, setDecoding] = useState(false);
  const [encoding, setEncoding] = useState(false);
  const [tabError, setTabError] = useState<VasnApiError | null>(null);
  const [encodeError, setEncodeError] = useState<VasnApiError | null>(null);

  // Per-tab panel visibility & tree commands (strictly local to this tab!)
  const [showTreePane, setShowTreePane] = useState(true);
  const [showPayloadPane, setShowPayloadPane] = useState(true);
  const [showInspectorDock, setShowInspectorDock] = useState(true);
  const [expandAllSeq, setExpandAllSeq] = useState(0);
  const [collapseAllSeq, setCollapseAllSeq] = useState(0);
  const [clearSelectionSeq, setClearSelectionSeq] = useState(0);
  const [selectionSummary, setSelectionSummary] =
    useState<SelectionSummary | null>(null);

  const decodeSeqRef = useRef(0);
  const initialDecodedRef = useRef(false);
  const resetSeqRef = useRef(resetLayoutSeq);

  useEffect(() => {
    if (resetLayoutSeq !== resetSeqRef.current) {
      resetSeqRef.current = resetLayoutSeq;
      setShowTreePane(true);
      setShowPayloadPane(true);
      setShowInspectorDock(true);
    }
  }, [resetLayoutSeq]);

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
      setTabError(null);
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
        setTabError(parseApiError(err, "DECODE_ERROR"));
      } finally {
        if (seq === decodeSeqRef.current) {
          setDecoding(false);
        }
      }
    },
    [],
  );

  // Auto-decode sample.hex once on mount if initialWorkspace came with one
  useEffect(() => {
    if (
      !initialDecodedRef.current &&
      initialWorkspace &&
      initialWorkspace.sampleHex &&
      (initialWorkspace.defaultRoot || initialWorkspace.rootTypes[0])
    ) {
      initialDecodedRef.current = true;
      const root =
        initialWorkspace.defaultRoot || initialWorkspace.rootTypes[0];
      void runDecode(
        initialWorkspace.workspaceId,
        initialWorkspace.defaultRule,
        root,
        initialWorkspace.sampleHex,
      );
    }
  }, [initialWorkspace, runDecode]);

  const applyWorkspace = useCallback(
    async (ws: WorkspaceLoadedResponse) => {
      setWorkspace(ws);
      setRule(ws.defaultRule);
      const nextRoot = ws.defaultRoot || ws.rootTypes[0] || "";
      setSelectedRoot(nextRoot);
      const formatted = formatHexPairs(ws.sampleHex || "");
      setHexInput(formatted);
      setTrace(null);
      setTabError(null);
      setEncodeError(null);
      onTitleChange(tabId, ws.name);
      if (formatted && nextRoot) {
        await runDecode(ws.workspaceId, ws.defaultRule, nextRoot, formatted);
      }
    },
    [tabId, onTitleChange, runDecode],
  );

  const handleLoadFiles = useCallback(async () => {
    setLoadingWs(true);
    try {
      const ws = await onPickFilesForTab(tabId);
      if (ws) await applyWorkspace(ws);
    } finally {
      setLoadingWs(false);
    }
  }, [tabId, onPickFilesForTab, applyWorkspace]);

  const handleLoadFolder = useCallback(async () => {
    setLoadingWs(true);
    try {
      const ws = await onPickFolderForTab(tabId);
      if (ws) await applyWorkspace(ws);
    } finally {
      setLoadingWs(false);
    }
  }, [tabId, onPickFolderForTab, applyWorkspace]);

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
      setTabError(null);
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

  const handleClearSelection = useCallback(() => {
    setClearSelectionSeq((s) => s + 1);
  }, []);

  const handleToggleDock = useCallback(() => {
    setShowInspectorDock((v) => !v);
  }, []);

  // Tab-local keyboard shortcuts (only active when this tab is focused!)
  useEffect(() => {
    if (!isActive) return;
    function onKeyDown(e: KeyboardEvent) {
      const mod = e.ctrlKey || e.metaKey;
      if (e.key === "F5" && workspace) {
        e.preventDefault();
        void handleDecodeHex();
      } else if (mod && !e.shiftKey && e.key.toLowerCase() === "j") {
        e.preventDefault();
        setShowInspectorDock((v) => !v);
      } else if (mod && e.shiftKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        setHexInput((prev) => formatHexPairs(prev));
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isActive, workspace, handleDecodeHex]);

  // Report live status to bottom StatusBar when active
  const busy = loadingWs || decoding || encoding;
  useEffect(() => {
    if (!isActive) return;
    onStatusReport(tabId, {
      kind: "trace",
      workspace,
      rule,
      selectedRoot,
      trace,
      loading: busy,
      selectionSummary,
      showInspectorDock,
      onClearSelection: handleClearSelection,
      onToggleInspectorDock: handleToggleDock,
    });
  }, [
    isActive,
    tabId,
    workspace,
    rule,
    selectedRoot,
    trace,
    busy,
    selectionSummary,
    showInspectorDock,
    handleClearSelection,
    handleToggleDock,
    onStatusReport,
  ]);

  return (
    <div className="tab-pane-container">
      {/* Tab-Internal Trace Toolbar (Belongs strictly inside this Trace Tab!) */}
      <div className="tab-toolbar" role="toolbar" aria-label={t("tabs.traceToolbarAria")}>
        <div className="tb-group">
          <button
            type="button"
            className="ui-btn"
            onClick={() => void handleLoadFiles()}
            disabled={busy}
            title={t("menu.fileOpenFiles")}
          >
            {t("bar.openFiles")}
          </button>
          <button
            type="button"
            className="ui-btn"
            onClick={() => void handleLoadFolder()}
            disabled={busy}
            title={t("menu.fileOpenFolder")}
          >
            {t("bar.openFolder")}
          </button>
        </div>

        {workspace && (
          <>
            <span className="tb-sep" aria-hidden="true" />

            <div className="tb-group">
              <span className="ws-label">{t("bar.rule")}</span>
              <div className="segmented" role="group" aria-label={t("bar.ruleAria")}>
                <button
                  type="button"
                  className={`mono ${rule === "aper" ? "active" : ""}`}
                  onClick={() => handleChangeRule("aper")}
                  disabled={busy}
                >
                  APER
                </button>
                <button
                  type="button"
                  className={`mono ${rule === "uper" ? "active" : ""}`}
                  onClick={() => handleChangeRule("uper")}
                  disabled={busy}
                >
                  UPER
                </button>
              </div>

              <span className="ws-label">{t("bar.root")}</span>
              <RootCombobox
                rootTypes={workspace.rootTypes}
                selectedRoot={selectedRoot}
                disabled={busy}
                onChangeRoot={handleChangeRoot}
              />
            </div>

            <span className="tb-sep" aria-hidden="true" />

            <div className="tb-group">
              <button
                type="button"
                className="ui-btn"
                onClick={() => setExpandAllSeq((s) => s + 1)}
                disabled={!trace}
                title={t("tree.expandTitle")}
              >
                {t("tree.expand")}
              </button>
              <button
                type="button"
                className="ui-btn"
                onClick={() => setCollapseAllSeq((s) => s + 1)}
                disabled={!trace}
                title={t("tree.collapseTitle")}
              >
                {t("tree.collapse")}
              </button>
              <button
                type="button"
                className="ui-btn"
                onClick={() => onOpenInCompilerTab(workspace)}
                title={t("tabs.openInCompilerTitle")}
              >
                {t("tabs.openInCompiler")}
              </button>
            </div>
          </>
        )}

        <div className="ws-spacer" />

        {busy && <span className="spinner" aria-label={t("common.loading")} />}

        {workspace && (
          <div
            className="tb-panel-toggles"
            role="group"
            aria-label={t("toolbar.panelTogglesAria")}
          >
            <button
              type="button"
              className={`tb-toggle-btn ${showTreePane ? "active" : ""}`}
              onClick={() => setShowTreePane((v) => !v)}
              title={t("menu.viewTreePane")}
              aria-pressed={showTreePane}
            >
              <svg width="13" height="13" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                <rect x="1.5" y="2" width="13" height="12" rx="1.5" stroke="currentColor" strokeWidth="1.3" />
                <rect x="2" y="2.5" width="4.5" height="11" fill="currentColor" fillOpacity={showTreePane ? "0.3" : "0.08"} />
                <line x1="6.5" y1="2" x2="6.5" y2="14" stroke="currentColor" strokeWidth="1.3" />
              </svg>
            </button>
            <button
              type="button"
              className={`tb-toggle-btn ${showInspectorDock ? "active" : ""}`}
              onClick={() => setShowInspectorDock((v) => !v)}
              title={`${t("menu.viewInspectorDock")} (Ctrl+J)`}
              aria-pressed={showInspectorDock}
            >
              <svg width="13" height="13" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                <rect x="1.5" y="2" width="13" height="12" rx="1.5" stroke="currentColor" strokeWidth="1.3" />
                <rect x="2" y="9.5" width="12" height="4" fill="currentColor" fillOpacity={showInspectorDock ? "0.3" : "0.08"} />
                <line x1="1.5" y1="9.5" x2="14.5" y2="9.5" stroke="currentColor" strokeWidth="1.3" />
              </svg>
            </button>
            <button
              type="button"
              className={`tb-toggle-btn ${showPayloadPane ? "active" : ""}`}
              onClick={() => setShowPayloadPane((v) => !v)}
              title={t("menu.viewPayloadPane")}
              aria-pressed={showPayloadPane}
            >
              <svg width="13" height="13" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                <rect x="1.5" y="2" width="13" height="12" rx="1.5" stroke="currentColor" strokeWidth="1.3" />
                <rect x="9.5" y="2.5" width="4.5" height="11" fill="currentColor" fillOpacity={showPayloadPane ? "0.3" : "0.08"} />
                <line x1="9.5" y1="2" x2="9.5" y2="14" stroke="currentColor" strokeWidth="1.3" />
              </svg>
            </button>
          </div>
        )}
      </div>

      {tabError && (
        <div className="global-error-banner" role="alert">
          <div className="global-error-body">
            <div className="global-error-headline">
              <span className="error-code-pill">{tabError.code}</span>
              <span>{tabError.message}</span>
            </div>
            {tabError.detail && (
              <pre className="global-error-detail">{tabError.detail}</pre>
            )}
          </div>
          <button
            type="button"
            className="ui-btn xs"
            onClick={() => setTabError(null)}
            aria-label={t("common.dismissError")}
          >
            {t("common.dismiss")}
          </button>
        </div>
      )}

      {!workspace ? (
        <div className="empty-state">
          <div className="empty-state-title">{t("tabs.emptyTraceTitle")}</div>
          <div>{t("tabs.emptyTraceHint")}</div>
          <div style={{ display: "flex", gap: 8, marginTop: 6 }}>
            <button
              type="button"
              className="ui-btn primary"
              onClick={() => void handleLoadFiles()}
            >
              {t("welcome.openFiles")}
            </button>
            <button
              type="button"
              className="ui-btn"
              onClick={() => void handleLoadFolder()}
            >
              {t("welcome.openFolder")}
            </button>
          </div>
        </div>
      ) : (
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
          copyPayloadSeq={0}
          resetLayoutSeq={resetLayoutSeq}
          onChangeHexInput={setHexInput}
          onDecodeHex={handleDecodeHex}
          onReEncode={handleReEncode}
          onDismissEncodeError={() => setEncodeError(null)}
          onCollapseInspectorDock={() => setShowInspectorDock(false)}
          onSelectionSummaryChange={setSelectionSummary}
        />
      )}
    </div>
  );
}
