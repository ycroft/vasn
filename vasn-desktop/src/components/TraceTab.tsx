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
  TraceResponse,
  WorkspaceLoadedResponse,
} from "../api/types";
import { formatHexFileContent, parseBrowserHexFile } from "../engine/hexFile";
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
  initialWorkspace: WorkspaceLoadedResponse;
  lastHexDir: string | null;
  streamsDir: string | null;
  resetLayoutSeq: number;
  onRememberHexDir: (dir: string | null | undefined) => void;
  onOpenInCompilerTab: (ws: WorkspaceLoadedResponse) => void;
  onStatusReport: (tabId: string, status: TabStatusReport) => void;
}

function suggestStreamFilename(
  workspaceName: string,
  rootType: string,
): string {
  const slug = `${workspaceName}_${rootType || "pdu"}`
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .slice(0, 48);
  return `${slug || "signaling_stream"}.hex`;
}

export function TraceTab({
  tabId,
  isActive,
  initialWorkspace,
  lastHexDir,
  streamsDir,
  resetLayoutSeq,
  onRememberHexDir,
  onOpenInCompilerTab,
  onStatusReport,
}: TraceTabProps) {
  const { t } = useI18n();
  const workspace = initialWorkspace;
  const [rule, setRule] = useState<EncodingRule>(workspace.defaultRule);
  const [tolerant, setTolerant] = useState<boolean>(false);
  const [selectedRoot, setSelectedRoot] = useState<string>(
    workspace.defaultRoot ||
      workspace.recommendedRoots[0] ||
      workspace.rootTypes[0] ||
      "",
  );
  // Always starts blank — never prefill or auto-decode sample hex!
  const [hexInput, setHexInput] = useState<string>("");
  const [hexFileName, setHexFileName] = useState<string | null>(null);
  const [saveNotice, setSaveNotice] = useState<string | null>(null);
  const [trace, setTrace] = useState<TraceResponse | null>(null);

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

  const showTimedSaveNotice = useCallback((msg: string) => {
    setSaveNotice(msg);
    setTimeout(() => {
      setSaveNotice((cur) => (cur === msg ? null : cur));
    }, 3200);
  }, []);

  const runDecode = useCallback(
    async (
      workspaceId: string,
      targetRule: EncodingRule,
      targetRoot: string,
      rawHex: string,
      targetTolerant: boolean,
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
          tolerant: targetTolerant,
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

  const handleChangeRule = useCallback(
    (nextRule: EncodingRule) => {
      setRule(nextRule);
      if (selectedRoot && hexInput.trim()) {
        void runDecode(
          workspace.workspaceId,
          nextRule,
          selectedRoot,
          hexInput,
          tolerant,
        );
      }
    },
    [workspace.workspaceId, selectedRoot, hexInput, tolerant, runDecode],
  );

  const handleChangeTolerant = useCallback(
    (nextTolerant: boolean) => {
      setTolerant(nextTolerant);
      if (selectedRoot && hexInput.trim()) {
        void runDecode(
          workspace.workspaceId,
          rule,
          selectedRoot,
          hexInput,
          nextTolerant,
        );
      }
    },
    [workspace.workspaceId, rule, selectedRoot, hexInput, runDecode],
  );

  const handleChangeRoot = useCallback(
    (nextRoot: string) => {
      setSelectedRoot(nextRoot);
      if (nextRoot && hexInput.trim()) {
        void runDecode(
          workspace.workspaceId,
          rule,
          nextRoot,
          hexInput,
          tolerant,
        );
      }
    },
    [workspace.workspaceId, rule, hexInput, tolerant, runDecode],
  );

  const handleDecodeHex = useCallback(
    async (overrideHex?: string) => {
      if (!selectedRoot) return;
      await runDecode(
        workspace.workspaceId,
        rule,
        selectedRoot,
        overrideHex ?? hexInput,
        tolerant,
      );
    },
    [workspace.workspaceId, rule, selectedRoot, hexInput, tolerant, runDecode],
  );

  const applyLoadedHexFile = useCallback(
    async (
      filename: string,
      hex: string,
      hintRule?: EncodingRule | null,
      hintRoot?: string | null,
    ) => {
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
        await runDecode(
          workspace.workspaceId,
          nextRule,
          nextRoot,
          formatted,
          tolerant,
        );
      }
    },
    [
      workspace.workspaceId,
      workspace.rootTypes,
      rule,
      selectedRoot,
      tolerant,
      runDecode,
    ],
  );

  const handleOpenHexFile = useCallback(async () => {
    if (!isTauriRuntime()) {
      if (hexFileInputRef.current) {
        hexFileInputRef.current.value = "";
        hexFileInputRef.current.click();
      }
      return;
    }
    try {
      const defaultDir = lastHexDir || streamsDir || undefined;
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
  }, [lastHexDir, streamsDir, onRememberHexDir, applyLoadedHexFile]);

  const handleSaveHexFile = useCallback(async () => {
    if (!hexInput.trim()) return;
    const defaultName =
      hexFileName || suggestStreamFilename(workspace.name, selectedRoot);
    setTabError(null);

    if (!isTauriRuntime()) {
      try {
        const content = formatHexFileContent({
          hex: hexInput,
          protocol: workspace.name,
          rule,
          rootType: selectedRoot,
        });
        const blob = new Blob([content], { type: "text/plain;charset=utf-8" });
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = defaultName;
        document.body.appendChild(a);
        a.click();
        a.remove();
        URL.revokeObjectURL(url);
        setHexFileName(defaultName);
        showTimedSaveNotice(t("trace.savedStreamNotice", { name: defaultName }));
      } catch (err) {
        setTabError(parseApiError(err, "SAVE_HEX_ERROR"));
      }
      return;
    }

    try {
      const defaultDir = streamsDir || lastHexDir || undefined;
      const picked = await vasnApi.pickSaveHexPath({
        defaultDir,
        defaultName,
      });
      if (picked.paths.length === 0) return;
      const saved = await vasnApi.saveHexFile({
        path: picked.paths[0],
        hex: hexInput,
        protocol: workspace.name,
        rule,
        rootType: selectedRoot,
      });
      if (picked.parentDir) {
        onRememberHexDir(picked.parentDir);
      }
      const baseName =
        saved.savedPath.replace(/\\/g, "/").split("/").pop() || defaultName;
      setHexFileName(baseName);
      showTimedSaveNotice(t("trace.savedStreamNotice", { name: baseName }));
    } catch (err) {
      setTabError(parseApiError(err, "SAVE_HEX_ERROR"));
    }
  }, [
    hexInput,
    hexFileName,
    workspace.name,
    selectedRoot,
    rule,
    streamsDir,
    lastHexDir,
    onRememberHexDir,
    showTimedSaveNotice,
    t,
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
      if (!selectedRoot) return;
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
    [workspace.workspaceId, rule, selectedRoot, trace?.hex],
  );

  const handleClearSelection = useCallback(() => {
    setClearSelectionSeq((s) => s + 1);
  }, []);

  const handleToggleDock = useCallback(() => {
    setShowInspectorDock((v) => !v);
  }, []);

  useEffect(() => {
    if (!isActive) return;
    function onKeyDown(e: KeyboardEvent) {
      const mod = e.ctrlKey || e.metaKey;
      if (e.key === "F5") {
        e.preventDefault();
        void handleDecodeHex();
      } else if (mod && !e.shiftKey && e.key.toLowerCase() === "s") {
        if (hexInput.trim()) {
          e.preventDefault();
          void handleSaveHexFile();
        }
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
  }, [isActive, hexInput, handleDecodeHex, handleSaveHexFile]);

  const busy = decoding || encoding;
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

      {/* Focused Trace Tab Toolbar (Strictly current-tab decode & view controls — no schema/file switcher!) */}
      <div
        className="tab-toolbar"
        role="toolbar"
        aria-label={t("tabs.traceToolbarAria")}
      >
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

          <span className="ws-label">{t("diag.modeLabel")}</span>
          <div
            className="segmented"
            role="group"
            aria-label={t("diag.modeAria")}
            title={
              tolerant
                ? t("diag.modeTolerantTooltip")
                : t("diag.modeStrictTooltip")
            }
          >
            <button
              type="button"
              className={!tolerant ? "active" : ""}
              onClick={() => handleChangeTolerant(false)}
              disabled={busy}
              title={t("diag.modeStrictTooltip")}
            >
              {t("diag.modeStrict")}
            </button>
            <button
              type="button"
              className={tolerant ? "active is-tolerant-active" : ""}
              onClick={() => handleChangeTolerant(true)}
              disabled={busy}
              title={t("diag.modeTolerantTooltip")}
            >
              {t("diag.modeTolerant")}
            </button>
          </div>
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

        <div className="ws-spacer" />

        {busy && <span className="spinner" aria-label={t("common.loading")} />}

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

      <TraceWorkspace
        hexInput={hexInput}
        hexFileName={hexFileName}
        saveNotice={saveNotice}
        trace={trace}
        tolerant={tolerant}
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
        onSetTolerant={handleChangeTolerant}
        onDecodeHex={handleDecodeHex}
        onOpenHexFile={() => void handleOpenHexFile()}
        onSaveHexFile={() => void handleSaveHexFile()}
        onReEncode={handleReEncode}
        onDismissEncodeError={() => setEncodeError(null)}
        onCollapseInspectorDock={() => setShowInspectorDock(false)}
        onSelectionSummaryChange={setSelectionSummary}
      />
    </div>
  );
}
