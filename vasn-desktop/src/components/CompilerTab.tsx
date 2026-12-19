import { useCallback, useEffect, useRef, useState } from "react";
import type {
  EncodingRule,
  ProtocolEntryDto,
  WorkspaceLoadedResponse,
} from "../api/types";
import { useI18n } from "../i18n";
import { CompilerStudio } from "./CompilerStudio";
import { ProtocolPickerButton } from "./ProtocolPickerButton";
import { RootCombobox } from "./RootCombobox";
import type { TabStatusReport } from "./TraceTab";

interface CompilerTabProps {
  tabId: string;
  isActive: boolean;
  initialWorkspace: WorkspaceLoadedResponse | null;
  protocols: ProtocolEntryDto[];
  defaultExportDir: string | null;
  resetLayoutSeq: number;
  onTitleChange: (tabId: string, title: string) => void;
  onPickFilesForTab: (tabId: string) => Promise<WorkspaceLoadedResponse | null>;
  onLoadProtocolForTab: (protocolId: string) => Promise<WorkspaceLoadedResponse | null>;
  onOpenSettings: () => void;
  onRememberDir: (dir: string | null | undefined) => void;
  onOpenInTraceTab: (ws: WorkspaceLoadedResponse) => void;
  onStatusReport: (tabId: string, status: TabStatusReport) => void;
}

export function CompilerTab({
  tabId,
  isActive,
  initialWorkspace,
  protocols,
  defaultExportDir,
  resetLayoutSeq,
  onTitleChange,
  onPickFilesForTab,
  onLoadProtocolForTab,
  onOpenSettings,
  onRememberDir,
  onOpenInTraceTab,
  onStatusReport,
}: CompilerTabProps) {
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
  const [loadingWs, setLoadingWs] = useState(false);

  // Per-tab local Compiler controls (strictly inside this Compiler Tab!)
  const [showBuildConfig, setShowBuildConfig] = useState(true);
  const [recompileSeq, setRecompileSeq] = useState(0);
  const [generateRustSeq, setGenerateRustSeq] = useState(0);
  const [addModuleSeq, setAddModuleSeq] = useState(0);
  const resetSeqRef = useRef(resetLayoutSeq);

  useEffect(() => {
    if (resetLayoutSeq !== resetSeqRef.current) {
      resetSeqRef.current = resetLayoutSeq;
      setShowBuildConfig(true);
    }
  }, [resetLayoutSeq]);

  const applyWorkspace = useCallback(
    (ws: WorkspaceLoadedResponse) => {
      setWorkspace(ws);
      setRule(ws.defaultRule);
      const nextRoot =
        ws.defaultRoot || ws.recommendedRoots[0] || ws.rootTypes[0] || "";
      setSelectedRoot(nextRoot);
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
    if (!isActive || !workspace) return;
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
  }, [isActive, workspace]);

  useEffect(() => {
    if (!isActive) return;
    onStatusReport(tabId, {
      kind: "compiler",
      workspace,
      rule,
      selectedRoot,
      trace: null,
      loading: loadingWs,
      selectionSummary: null,
      showInspectorDock: false,
    });
  }, [isActive, tabId, workspace, rule, selectedRoot, loadingWs, onStatusReport]);

  return (
    <div className="tab-pane-container">
      {/* Tab-Internal Compiler Toolbar (Belongs strictly inside this Compiler Tab!) */}
      <div
        className="tab-toolbar"
        role="toolbar"
        aria-label={t("tabs.compilerToolbarAria")}
      >
        <div className="tb-group">
          <ProtocolPickerButton
            protocols={protocols}
            disabled={loadingWs}
            onSelectProtocol={(id) => void handleSelectProtocol(id)}
            onOpenSettings={onOpenSettings}
          />
          <button
            type="button"
            className="ui-btn"
            onClick={() => void handleLoadFiles()}
            disabled={loadingWs}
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
                  onClick={() => setRule("aper")}
                >
                  APER
                </button>
                <button
                  type="button"
                  className={`mono ${rule === "uper" ? "active" : ""}`}
                  onClick={() => setRule("uper")}
                >
                  UPER
                </button>
              </div>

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
                onClick={() => setAddModuleSeq((s) => s + 1)}
              >
                {t("compiler.addModule")}
              </button>
              <button
                type="button"
                className="ui-btn primary"
                onClick={() => setRecompileSeq((s) => s + 1)}
                title={`${t("menu.toolsRecompile")} (Ctrl+Shift+B)`}
              >
                {t("compiler.recompile")}
              </button>
              <button
                type="button"
                className="ui-btn success"
                onClick={() => setGenerateRustSeq((s) => s + 1)}
                title={`${t("menu.toolsGenerateRust")} (Ctrl+G)`}
              >
                {t("compiler.generateRust")}
              </button>
              <button
                type="button"
                className="ui-btn"
                onClick={() => onOpenInTraceTab(workspace)}
                title={t("tabs.openInTraceTitle")}
              >
                {t("tabs.openInTrace")}
              </button>
            </div>
          </>
        )}

        <div className="ws-spacer" />

        {loadingWs && <span className="spinner" aria-label={t("common.loading")} />}

        {workspace && (
          <button
            type="button"
            className={`ui-btn xs ${showBuildConfig ? "active" : ""}`}
            onClick={() => setShowBuildConfig((v) => !v)}
            title={`${t("menu.viewBuildConfig")} (Ctrl+J)`}
          >
            {t("compiler.configDrawerTitle")} {showBuildConfig ? "▾" : "▴"}
          </button>
        )}
      </div>

      {!workspace ? (
        <div className="empty-state">
          <div className="empty-state-title">{t("tabs.emptyCompilerTitle")}</div>
          <div>{t("tabs.emptyCompilerHint")}</div>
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
              disabled={loadingWs}
              onSelectProtocol={(id) => void handleSelectProtocol(id)}
              onOpenSettings={onOpenSettings}
            />
            <button
              type="button"
              className="ui-btn primary"
              onClick={() => void handleLoadFiles()}
              disabled={loadingWs}
            >
              {t("welcome.openFiles")}
            </button>
          </div>
        </div>
      ) : (
        <CompilerStudio
          workspace={workspace}
          rule={rule}
          selectedRoot={selectedRoot}
          defaultExportDir={defaultExportDir}
          showBuildConfig={showBuildConfig}
          recompileSeq={recompileSeq}
          generateRustSeq={generateRustSeq}
          addModuleSeq={addModuleSeq}
          resetLayoutSeq={resetLayoutSeq}
          onToggleBuildConfig={() => setShowBuildConfig((v) => !v)}
          onRememberDir={onRememberDir}
          onWorkspaceCompiled={handleWorkspaceCompiled}
        />
      )}
    </div>
  );
}
