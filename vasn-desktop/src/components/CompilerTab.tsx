import { useCallback, useEffect, useState } from "react";
import type { EncodingRule, WorkspaceLoadedResponse } from "../api/types";
import { useI18n } from "../i18n";
import { CompilerStudio } from "./CompilerStudio";
import type { TabStatusReport } from "./TraceTab";

interface CompilerTabProps {
  tabId: string;
  isActive: boolean;
  initialWorkspace: WorkspaceLoadedResponse;
  defaultExportDir: string | null;
  profilesVersion?: number;
  resetLayoutSeq: number;
  onTitleChange: (tabId: string, title: string) => void;
  onRememberDir: (dir: string | null | undefined) => void;
  onOpenInTraceTab: (ws: WorkspaceLoadedResponse) => void;
  onStatusReport: (tabId: string, status: TabStatusReport) => void;
}

export function CompilerTab({
  tabId,
  isActive,
  initialWorkspace,
  defaultExportDir,
  profilesVersion = 0,
  resetLayoutSeq,
  onTitleChange,
  onRememberDir,
  onOpenInTraceTab,
  onStatusReport,
}: CompilerTabProps) {
  const { t } = useI18n();
  const [workspace, setWorkspace] =
    useState<WorkspaceLoadedResponse>(initialWorkspace);
  const [rule, setRule] = useState<EncodingRule>(initialWorkspace.defaultRule);
  const [rootsSummary, setRootsSummary] = useState<string>("");

  // Per-tab local Compiler controls
  const [recompileSeq, setRecompileSeq] = useState(0);
  const [generateRustSeq, setGenerateRustSeq] = useState(0);
  const [addModuleSeq, setAddModuleSeq] = useState(0);
  const [busyState, setBusyState] = useState({
    compiling: false,
    generatingRust: false,
  });

  const handleWorkspaceCompiled = useCallback(
    (ws: WorkspaceLoadedResponse) => {
      setWorkspace(ws);
      onTitleChange(tabId, ws.name);
    },
    [tabId, onTitleChange],
  );

  useEffect(() => {
    if (!isActive) return;
    function onKeyDown(e: KeyboardEvent) {
      const mod = e.ctrlKey || e.metaKey;
      if (mod && e.shiftKey && e.key.toLowerCase() === "b") {
        e.preventDefault();
        setRecompileSeq((s) => s + 1);
      } else if (mod && !e.shiftKey && e.key.toLowerCase() === "g") {
        e.preventDefault();
        setGenerateRustSeq((s) => s + 1);
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isActive]);

  useEffect(() => {
    if (!isActive) return;
    onStatusReport(tabId, {
      kind: "compiler",
      workspace,
      rule,
      selectedRoot: rootsSummary,
      trace: null,
      loading: false,
      selectionSummary: null,
      showInspectorDock: false,
    });
  }, [isActive, tabId, workspace, rule, rootsSummary, onStatusReport]);

  return (
    <div className="tab-pane-container">
      {/* Focused Compiler Tab Toolbar */}
      <div
        className="tab-toolbar"
        role="toolbar"
        aria-label={t("tabs.compilerToolbarAria")}
      >
        <div className="tb-group">
          <span className="ws-label">{t("bar.rule")}</span>
          <select
            className="ui-select rule-select mono"
            aria-label={t("bar.ruleAria")}
            value={rule}
            onChange={(e) => setRule(e.target.value as EncodingRule)}
          >
            <option value="aper">APER</option>
            <option value="uper">UPER</option>
          </select>
        </div>

        <span className="tb-sep" aria-hidden="true" />

        <div className="tb-group">
          <button
            type="button"
            className="ui-btn"
            onClick={() => onOpenInTraceTab(workspace)}
            title={t("tabs.openInTraceTitle")}
          >
            {t("tabs.openInTrace")}
          </button>
        </div>

        <span className="tb-sep" aria-hidden="true" />

        <div className="tb-group">
          <button
            type="button"
            className="ui-btn"
            onClick={() => setAddModuleSeq((s) => s + 1)}
            disabled={busyState.compiling}
          >
            {t("compiler.addModule")}
          </button>
          <button
            type="button"
            className="ui-btn"
            onClick={() => setRecompileSeq((s) => s + 1)}
            disabled={busyState.compiling}
            title={`${t("menu.toolsRecompile")} (Ctrl+Shift+B)`}
          >
            {busyState.compiling
              ? t("compiler.compiling")
              : t("compiler.recompile")}
          </button>
          <button
            type="button"
            className="ui-btn"
            onClick={() => setGenerateRustSeq((s) => s + 1)}
            disabled={busyState.generatingRust || busyState.compiling}
            title={`${t("menu.toolsGenerateRust")} (Ctrl+G)`}
          >
            {busyState.generatingRust
              ? t("compiler.generatingRust")
              : t("compiler.generateRust")}
          </button>
        </div>
      </div>

      <CompilerStudio
        workspace={workspace}
        rule={rule}
        defaultExportDir={defaultExportDir}
        profilesVersion={profilesVersion}
        recompileSeq={recompileSeq}
        generateRustSeq={generateRustSeq}
        addModuleSeq={addModuleSeq}
        resetLayoutSeq={resetLayoutSeq}
        onRememberDir={onRememberDir}
        onBusyChange={setBusyState}
        onRootsSummaryChange={setRootsSummary}
        onWorkspaceCompiled={handleWorkspaceCompiled}
      />
    </div>
  );
}
