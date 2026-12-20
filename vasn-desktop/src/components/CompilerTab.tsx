import { useCallback, useEffect, useRef, useState } from "react";
import type { EncodingRule, WorkspaceLoadedResponse } from "../api/types";
import { useI18n } from "../i18n";
import { CompilerStudio } from "./CompilerStudio";
import { RootCombobox } from "./RootCombobox";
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
  const [selectedRoot, setSelectedRoot] = useState<string>(
    initialWorkspace.defaultRoot ||
      initialWorkspace.recommendedRoots[0] ||
      initialWorkspace.rootTypes[0] ||
      "",
  );

  // Per-tab local Compiler controls (strictly inside this Compiler Tab!)
  const [showBuildConfig, setShowBuildConfig] = useState(true);
  const [recompileSeq, setRecompileSeq] = useState(0);
  const [generateRustSeq, setGenerateRustSeq] = useState(0);
  const [addModuleSeq, setAddModuleSeq] = useState(0);
  const [busyState, setBusyState] = useState({
    compiling: false,
    generatingRust: false,
  });
  const resetSeqRef = useRef(resetLayoutSeq);

  useEffect(() => {
    if (resetLayoutSeq !== resetSeqRef.current) {
      resetSeqRef.current = resetLayoutSeq;
      setShowBuildConfig(true);
    }
  }, [resetLayoutSeq]);

  const handleWorkspaceCompiled = useCallback(
    (ws: WorkspaceLoadedResponse) => {
      setWorkspace(ws);
      const nextRoot = ws.rootTypes.includes(selectedRoot)
        ? selectedRoot
        : ws.defaultRoot || ws.recommendedRoots[0] || ws.rootTypes[0] || "";
      setSelectedRoot(nextRoot);
      onTitleChange(tabId, ws.name);
    },
    [selectedRoot, tabId, onTitleChange],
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
      } else if (mod && !e.shiftKey && e.key.toLowerCase() === "j") {
        e.preventDefault();
        setShowBuildConfig((v) => !v);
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
      selectedRoot,
      trace: null,
      loading: false,
      selectionSummary: null,
      showInspectorDock: false,
    });
  }, [isActive, tabId, workspace, rule, selectedRoot, onStatusReport]);

  return (
    <div className="tab-pane-container">
      {/* Focused Compiler Tab Toolbar (Strictly current-tab compile/codegen controls — no schema/file switcher!) */}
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

          <span className="ws-label">{t("bar.root")}</span>
          <RootCombobox
            rootTypes={workspace.rootTypes}
            recommendedRoots={workspace.recommendedRoots}
            selectedRoot={selectedRoot}
            onChangeRoot={setSelectedRoot}
          />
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

        <div className="ws-spacer" />

        <button
          type="button"
          className={`ui-btn xs ${showBuildConfig ? "active" : ""}`}
          onClick={() => setShowBuildConfig((v) => !v)}
          title={`${t("menu.viewBuildConfig")} (Ctrl+J)`}
        >
          {t("compiler.configDrawerTitle")} {showBuildConfig ? "▾" : "▴"}
        </button>
      </div>

      <CompilerStudio
        workspace={workspace}
        rule={rule}
        selectedRoot={selectedRoot}
        defaultExportDir={defaultExportDir}
        showBuildConfig={showBuildConfig}
        profilesVersion={profilesVersion}
        recompileSeq={recompileSeq}
        generateRustSeq={generateRustSeq}
        addModuleSeq={addModuleSeq}
        resetLayoutSeq={resetLayoutSeq}
        onToggleBuildConfig={() => setShowBuildConfig((v) => !v)}
        onRememberDir={onRememberDir}
        onBusyChange={setBusyState}
        onWorkspaceCompiled={handleWorkspaceCompiled}
      />
    </div>
  );
}
