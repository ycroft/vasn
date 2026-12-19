import { type ChangeEvent, useCallback, useEffect, useRef, useState } from "react";
import {
  isTauriRuntime,
  parseApiError,
  vasnApi,
  type VasnApiError,
} from "../api/transport";
import type {
  EncodingRule,
  PayloadFormat,
  ProtocolEntryDto,
  TraceResponse,
  WorkspaceLoadedResponse,
} from "../api/types";
import { parseBrowserHexFile } from "../engine/hexFile";
import { useI18n } from "../i18n";
import { ProtocolPickerButton } from "./ProtocolPickerButton";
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
  protocols: ProtocolEntryDto[];
  lastHexDir: string | null;
  examplesDir: string | null;
  resetLayoutSeq: number;
  onTitleChange: (tabId: string, title: string) => void;
  onPickFilesForTab: (tabId: string) => Promise<WorkspaceLoadedResponse | null>;
  onLoadProtocolForTab: (protocolId: string) => Promise<WorkspaceLoadedResponse | null>;
  onRememberHexDir: (dir: string | null | undefined) => void;
  onOpenSettings: () => void;
  onOpenInCompilerTab: (ws: WorkspaceLoadedResponse) => void;
  onStatusReport: (tabId: string, status: TabStatusReport) => void;
}

export function TraceTab({
  tabId,
  isActive,
  initialWorkspace,
  protocols,
  lastHexDir,
  examplesDir,
  resetLayoutSeq,
  onTitleChange,
  onPickFilesForTab,
  onLoadProtocolForTab,
  onRememberHexDir,
  onOpenSettings,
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
    initialWorkspace?.defaultRoot ||
      initialWorkspace?.recommendedRoots[0] ||
      initialWorkspace?.rootTypes[0] ||
      "",
  );
  // Always starts blank — never prefill or auto-decode toy sample hex!
  const [hexInput, setHexInput] = useState<string>("");
  const [hexFileName, setHexFileName] = useState<string | null>(null);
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
  const resetSeqRef = useRef(resetLayoutSeq);
  const hexFileInputRef = useRef<HTMLInputElement>(null);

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

  const applyWorkspace = useCallback(
    (ws: WorkspaceLoadedResponse) => {
      setWorkspace(ws);
      setRule(ws.defaultRule);
      const nextRoot =
        ws.defaultRoot || ws.recommendedRoots[0] || ws.rootTypes[0] || "";
      setSelectedRoot(nextRoot);
      setHexInput("");
      setHexFileName(null);
      setTrace(null);
      setTabError(null);
      setEncodeError(null);
      onTitleChange(tabId, ws.name);
    },
    [tabId, onTitleChange],
  );

  const handleLoadFiles = useCallback(async () => {
    setLoadingWs(true);
    try {
      const ws = await onPickFilesForTab(tabId);
      if (ws) applyWorkspace(ws);
    } finally {
      setLoadingWs(false);
    }
  }, [tabId, onPickFilesForTab, applyWorkspace]);

  const handleSelectProtocol = useCallback(
    async (protocolId: string) => {
      setLoadingWs(true);
      try {
        const ws = await onLoadProtocolForTab(protocolId);
        if (ws) applyWorkspace(ws);
      } finally {
        setLoadingWs(false);
      }
    },
    [onLoadProtocolForTab, applyWorkspace],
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

  const applyLoadedHexFile = useCallback(
    async (
      filename: string,
      hex: string,
      hintRule?: EncodingRule | null,
      hintRoot?: string | null,
    ) => {
      if (!workspace) return;
      const formatted = formatHexPairs(hex);
      const nextRule = hintRule ?? rule;
      const nextRoot =
        hintRoot && workspace.rootTypes.includes(hintRoot)
          ? hintRoot
          : selectedRoot;
      setHexInput(formatted);
      setHexFileName(filename);
      if (nextRule !== rule) setRule(nextRule);
      if (nextRoot !== selectedRoot) setSelectedRoot(nextRoot);
      if (formatted && nextRoot) {
        await runDecode(workspace.workspaceId, nextRule, nextRoot, formatted);
      }
    },
    [workspace, rule, selectedRoot, runDecode],
  );

  const handleOpenHexFile = useCallback(async () => {
    if (!workspace) return;
    if (!isTauriRuntime()) {
      // Browser HTTP mode: native file chooser via hidden <input type="file">
      if (hexFileInputRef.current) {
        hexFileInputRef.current.value = "";
        hexFileInputRef.current.click();
      }
      return;
    }
    try {
      const defaultDir = lastHexDir || examplesDir || undefined;
      const picked = await vasnApi.pickHexFile({ defaultDir });
      if (picked.paths.length === 0) return;
      if (picked.parentDir) {
        onRememberHexDir(picked.parentDir);
      }
      const res = await vasnApi.readHexFile({ path: picked.paths[0] });
      await applyLoadedHexFile(
        res.filename,
        res.hex,
        res.hintRule,
        res.hintRoot,
      );
    } catch (err) {
      setTabError(parseApiError(err, "HEX_FILE_ERROR"));
    }
  }, [
    workspace,
    lastHexDir,
    examplesDir,
    onRememberHexDir,
    applyLoadedHexFile,
  ]);

  const handleBrowserHexFileChange = useCallback(
    async (e: ChangeEvent<HTMLInputElement>) => {
      const file = e.target.files?.[0];
      if (!file) return;
      try {
        const parsed = await parseBrowserHexFile(file);
        await applyLoadedHexFile(
          parsed.filename,
          parsed.hex,
          parsed.hintRule,
          parsed.hintRoot,
        );
      } catch (err) {
        setTabError(parseApiError(err, "HEX_FILE_ERROR"));
      }
    },
    [applyLoadedHexFile],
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
        setHexFileName(null);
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
      {/* Hidden browser file picker for .hex / .txt / .bin in HTTP bridge mode */}
      <input
        ref={hexFileInputRef}
        type="file"
        accept=".hex,.txt,.bin,.per"
        style={{ display: "none" }}
        onChange={(e) => void handleBrowserHexFileChange(e)}
      />

      {/* Tab-Internal Trace Toolbar (Belongs strictly inside this Trace Tab!) */}
      <div
        className="tab-toolbar"
        role="toolbar"
        aria-label={t("tabs.traceToolbarAria")}
      >
        <div className="tb-group">
          <ProtocolPickerButton
            protocols={protocols}
            disabled={busy}
            onSelectProtocol={(id) => void handleSelectProtocol(id)}
            onOpenSettings={onOpenSettings}
          />
          <button
            type="button"
            className="ui-btn"
            onClick={() => void handleLoadFiles()}
            disabled={busy}
            title={t("welcome.multiSelectTip")}
          >
            {t("bar.openFiles")}
          </button>
        </div>

        {workspace && (
          <>
            <span className="tb-sep" aria-hidden="true" />

            <div className="tb-group">
              <span className="ws-label">{t("bar.rule")}</span>
              <div
                className="segmented"
                role="group"
                aria-label={t("bar.ruleAria")}
              >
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
                recommendedRoots={workspace.recommendedRoots}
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
              <svg
                width="13"
                height="13"
                viewBox="0 0 16 16"
                fill="none"
                aria-hidden="true"
              >
                <rect
                  x="1.5"
                  y="2"
                  width="13"
                  height="12"
                  rx="1.5"
                  stroke="currentColor"
                  strokeWidth="1.3"
                />
                <rect
                  x="2"
                  y="2.5"
                  width="4.5"
                  height="11"
                  fill="currentColor"
                  fillOpacity={showTreePane ? "0.3" : "0.08"}
                />
                <line
                  x1="6.5"
                  y1="2"
                  x2="6.5"
                  y2="14"
                  stroke="currentColor"
                  strokeWidth="1.3"
                />
              </svg>
            </button>
            <button
              type="button"
              className={`tb-toggle-btn ${showInspectorDock ? "active" : ""}`}
              onClick={() => setShowInspectorDock((v) => !v)}
              title={`${t("menu.viewInspectorDock")} (Ctrl+J)`}
              aria-pressed={showInspectorDock}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 16 16"
                fill="none"
                aria-hidden="true"
              >
                <rect
                  x="1.5"
                  y="2"
                  width="13"
                  height="12"
                  rx="1.5"
                  stroke="currentColor"
                  strokeWidth="1.3"
                />
                <rect
                  x="2"
                  y="9.5"
                  width="12"
                  height="4"
                  fill="currentColor"
                  fillOpacity={showInspectorDock ? "0.3" : "0.08"}
                />
                <line
                  x1="1.5"
                  y1="9.5"
                  x2="14.5"
                  y2="9.5"
                  stroke="currentColor"
                  strokeWidth="1.3"
                />
              </svg>
            </button>
            <button
              type="button"
              className={`tb-toggle-btn ${showPayloadPane ? "active" : ""}`}
              onClick={() => setShowPayloadPane((v) => !v)}
              title={t("menu.viewPayloadPane")}
              aria-pressed={showPayloadPane}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 16 16"
                fill="none"
                aria-hidden="true"
              >
                <rect
                  x="1.5"
                  y="2"
                  width="13"
                  height="12"
                  rx="1.5"
                  stroke="currentColor"
                  strokeWidth="1.3"
                />
                <rect
                  x="9.5"
                  y="2.5"
                  width="4.5"
                  height="11"
                  fill="currentColor"
                  fillOpacity={showPayloadPane ? "0.3" : "0.08"}
                />
                <line
                  x1="9.5"
                  y1="2"
                  x2="9.5"
                  y2="14"
                  stroke="currentColor"
                  strokeWidth="1.3"
                />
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
          <div
            style={{
              display: "flex",
              gap: 8,
              marginTop: 8,
              flexWrap: "wrap",
              justifyContent: "center",
            }}
          >
            <ProtocolPickerButton
              protocols={protocols}
              disabled={busy}
              onSelectProtocol={(id) => void handleSelectProtocol(id)}
              onOpenSettings={onOpenSettings}
            />
            <button
              type="button"
              className="ui-btn primary"
              onClick={() => void handleLoadFiles()}
              disabled={busy}
            >
              {t("welcome.openFiles")}
            </button>
          </div>
        </div>
      ) : (
        <TraceWorkspace
          hexInput={hexInput}
          hexFileName={hexFileName}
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
          onChangeHexInput={(v) => {
            setHexInput(v);
            if (!v.trim()) setHexFileName(null);
          }}
          onDecodeHex={handleDecodeHex}
          onOpenHexFile={() => void handleOpenHexFile()}
          onReEncode={handleReEncode}
          onDismissEncodeError={() => setEncodeError(null)}
          onCollapseInspectorDock={() => setShowInspectorDock(false)}
          onSelectionSummaryChange={setSelectionSummary}
        />
      )}
    </div>
  );
}
