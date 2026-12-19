import { useEffect, useMemo, useRef, useState } from "react";
import type { EncodingRule, ExampleEntryDto } from "../api/types";
import { useI18n } from "../i18n";

export type AppMode = "trace" | "compiler";
export type ThemeMode = "dark" | "light";

interface WorkspaceBarProps {
  workspaceName: string | null;
  hasWorkspace: boolean;
  rule: EncodingRule;
  rootTypes: string[];
  selectedRoot: string;
  mode: AppMode;
  loading: boolean;
  showTreePane: boolean;
  showPayloadPane: boolean;
  showInspectorDock: boolean;
  manualPathOpenSeq: number;
  defaultPathHint: string;
  examples: ExampleEntryDto[];
  onOpenFiles: () => void;
  onOpenFolder: () => void;
  onLoadLocalPaths: (paths: string[]) => Promise<void>;
  onOpenExample: (example: ExampleEntryDto) => void;
  onCloseWorkspace: () => void;
  onChangeRule: (rule: EncodingRule) => void;
  onChangeRoot: (rootType: string) => void;
  onChangeMode: (mode: AppMode) => void;
  onToggleTreePane: () => void;
  onTogglePayloadPane: () => void;
  onToggleInspectorDock: () => void;
}

/**
 * Scheme A — Slim Global Workspace Context Bar:
 * Holds ONLY global workspace state (Perspective Switch, Open File/Folder,
 * Active Workspace badge, Encoding Rule, Root Type, and Trace panel toggles).
 * Mode-specific actions (Decode, Expand/Collapse, Recompile, Generate Rust)
 * live exclusively inside their respective perspectives.
 */
export function WorkspaceBar({
  workspaceName,
  hasWorkspace,
  rule,
  rootTypes,
  selectedRoot,
  mode,
  loading,
  showTreePane,
  showPayloadPane,
  showInspectorDock,
  manualPathOpenSeq,
  defaultPathHint,
  examples,
  onOpenFiles,
  onOpenFolder,
  onLoadLocalPaths,
  onOpenExample,
  onCloseWorkspace,
  onChangeRule,
  onChangeRoot,
  onChangeMode,
  onToggleTreePane,
  onTogglePayloadPane,
  onToggleInspectorDock,
}: WorkspaceBarProps) {
  const { t } = useI18n();

  // Manual path dialog (used as fallback in HTTP browser mode or via File -> Open Path Manually)
  const [manualOpen, setManualOpen] = useState(false);
  const [localPathsText, setLocalPathsText] = useState("");
  const manualSeqRef = useRef(manualPathOpenSeq);

  // Searchable Root Type combobox state
  const [rootOpen, setRootOpen] = useState(false);
  const [rootSearch, setRootSearch] = useState("");
  const rootComboRef = useRef<HTMLDivElement>(null);
  const rootSearchInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (manualPathOpenSeq !== manualSeqRef.current) {
      manualSeqRef.current = manualPathOpenSeq;
      if (!localPathsText.trim() && defaultPathHint) {
        setLocalPathsText(defaultPathHint);
      }
      setManualOpen(true);
    }
  }, [manualPathOpenSeq, defaultPathHint, localPathsText]);

  useEffect(() => {
    function handleOutsideClick(e: MouseEvent) {
      const target = e.target as Node;
      if (rootComboRef.current && !rootComboRef.current.contains(target)) {
        setRootOpen(false);
      }
    }
    document.addEventListener("mousedown", handleOutsideClick);
    return () => document.removeEventListener("mousedown", handleOutsideClick);
  }, []);

  useEffect(() => {
    if (rootOpen) {
      setTimeout(() => rootSearchInputRef.current?.focus(), 0);
    } else {
      setRootSearch("");
    }
  }, [rootOpen]);

  const filteredRoots = useMemo(() => {
    const q = rootSearch.trim().toLowerCase();
    if (!q) return rootTypes;
    return rootTypes.filter((rt) => rt.toLowerCase().includes(q));
  }, [rootTypes, rootSearch]);

  async function handleSubmitLocalPaths() {
    const paths = localPathsText
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0);
    if (paths.length === 0) return;
    setManualOpen(false);
    await onLoadLocalPaths(paths);
  }

  return (
    <>
      <header className="workbench-toolbar" role="toolbar" aria-label={t("toolbar.aria")}>
        {/* Group 1: Perspective Switch */}
        <div className="tb-group">
          <div className="segmented" role="tablist" aria-label={t("bar.modeAria")}>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "trace"}
              className={mode === "trace" ? "active" : ""}
              onClick={() => onChangeMode("trace")}
              title={`${t("bar.modeTrace")} (Ctrl+1)`}
            >
              {t("bar.modeTrace")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "compiler"}
              className={mode === "compiler" ? "active" : ""}
              onClick={() => onChangeMode("compiler")}
              title={`${t("bar.modeCompiler")} (Ctrl+2)`}
            >
              {t("bar.modeCompiler")}
            </button>
          </div>
        </div>

        <span className="tb-sep" aria-hidden="true" />

        {/* Group 2: Workspace Open & Active Indicator */}
        <div className="tb-group">
          <button
            type="button"
            className="ui-btn"
            onClick={onOpenFiles}
            disabled={loading}
            title={`${t("menu.fileOpenFiles")} (Ctrl+O)`}
          >
            {t("bar.openFiles")}
          </button>
          <button
            type="button"
            className="ui-btn"
            onClick={onOpenFolder}
            disabled={loading}
            title={`${t("menu.fileOpenFolder")} (Ctrl+Shift+O)`}
          >
            {t("bar.openFolder")}
          </button>

          {hasWorkspace && workspaceName ? (
            <span className="ws-active-pill" title={workspaceName}>
              <span className="ws-active-name">{workspaceName}</span>
              <button
                type="button"
                className="ws-close-btn"
                onClick={onCloseWorkspace}
                title={`${t("menu.fileCloseWorkspace")} (Ctrl+W)`}
                aria-label={t("menu.fileCloseWorkspace")}
              >
                ×
              </button>
            </span>
          ) : (
            <span className="ws-empty-pill">{t("bar.noWorkspace")}</span>
          )}
        </div>

        {/* Group 3: Global Codec Context (only active when a workspace is open) */}
        {hasWorkspace && (
          <>
            <span className="tb-sep" aria-hidden="true" />
            <div className="tb-group">
              <span className="ws-label">{t("bar.rule")}</span>
              <div className="segmented" role="group" aria-label={t("bar.ruleAria")}>
                <button
                  type="button"
                  className={`mono ${rule === "aper" ? "active" : ""}`}
                  onClick={() => onChangeRule("aper")}
                  disabled={loading}
                >
                  APER
                </button>
                <button
                  type="button"
                  className={`mono ${rule === "uper" ? "active" : ""}`}
                  onClick={() => onChangeRule("uper")}
                  disabled={loading}
                >
                  UPER
                </button>
              </div>

              <span className="ws-label">{t("bar.root")}</span>
              <div className="combobox" ref={rootComboRef}>
                <button
                  type="button"
                  className="combobox-trigger"
                  onClick={() => setRootOpen((v) => !v)}
                  disabled={loading || rootTypes.length === 0}
                  title={selectedRoot || t("bar.selectRootTitle")}
                >
                  <span className="combobox-value">
                    {selectedRoot || t("bar.noRootTypes")}
                  </span>
                  <span style={{ opacity: 0.6, fontSize: 9 }}>▾</span>
                </button>

                {rootOpen && (
                  <div className="combobox-menu">
                    <div className="combobox-search">
                      <input
                        ref={rootSearchInputRef}
                        type="text"
                        className="ui-input mono"
                        placeholder={t("bar.filterRootTypes", {
                          count: rootTypes.length,
                        })}
                        value={rootSearch}
                        onChange={(e) => setRootSearch(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Escape") {
                            setRootOpen(false);
                          } else if (e.key === "Enter" && filteredRoots.length > 0) {
                            onChangeRoot(filteredRoots[0]);
                            setRootOpen(false);
                          }
                        }}
                      />
                    </div>
                    <div className="combobox-list">
                      {filteredRoots.length === 0 ? (
                        <div className="combobox-empty">
                          {t("bar.noMatchingTypes")}
                        </div>
                      ) : (
                        filteredRoots.slice(0, 200).map((rt) => (
                          <button
                            key={rt}
                            type="button"
                            className={`combobox-item ${rt === selectedRoot ? "selected" : ""}`}
                            onClick={() => {
                              onChangeRoot(rt);
                              setRootOpen(false);
                            }}
                          >
                            <span>{rt}</span>
                            {rt === selectedRoot && <span>✓</span>}
                          </button>
                        ))
                      )}
                      {filteredRoots.length > 200 && (
                        <div className="combobox-empty">
                          {t("bar.showingFirstRoots", {
                            shown: 200,
                            total: filteredRoots.length,
                          })}
                        </div>
                      )}
                    </div>
                  </div>
                )}
              </div>
            </div>
          </>
        )}

        <div className="ws-spacer" />

        {loading && <span className="spinner" aria-label={t("common.loading")} />}

        {/* Panel Visibility Toggles (only when Trace workspace is open) */}
        {hasWorkspace && mode === "trace" && (
          <div
            className="tb-panel-toggles"
            role="group"
            aria-label={t("toolbar.panelTogglesAria")}
          >
            <button
              type="button"
              className={`tb-toggle-btn ${showTreePane ? "active" : ""}`}
              onClick={onToggleTreePane}
              title={`${t("menu.viewTreePane")} (Ctrl+B)`}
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
              onClick={onToggleInspectorDock}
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
              onClick={onTogglePayloadPane}
              title={`${t("menu.viewPayloadPane")} (Ctrl+Shift+P)`}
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
      </header>

      {/* Manual Local Path Modal (Browser Fallback & Advanced Entry) */}
      {manualOpen && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          onMouseDown={(e) => {
            if (e.target === e.currentTarget) setManualOpen(false);
          }}
        >
          <div className="modal-card">
            <div className="modal-header">
              <span className="modal-title">{t("bar.loadPopoverTitle")}</span>
              <button
                type="button"
                className="ui-btn xs"
                onClick={() => setManualOpen(false)}
                aria-label={t("common.cancel")}
              >
                ×
              </button>
            </div>
            <div className="modal-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <div className="popover-hint" style={{ margin: 0 }}>
                {t("bar.loadPopoverHintPrefix")}
                <code>.asn</code>
                {t("bar.loadPopoverHintSuffix")}
              </div>
              <textarea
                className="popover-textarea"
                placeholder={defaultPathHint || "/path/to/S1AP-PDU-Descriptions.asn"}
                value={localPathsText}
                onChange={(e) => setLocalPathsText(e.target.value)}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                    e.preventDefault();
                    void handleSubmitLocalPaths();
                  } else if (e.key === "Escape") {
                    setManualOpen(false);
                  }
                }}
                autoFocus
              />
              {examples.length > 0 && (
                <div className="manual-examples-row">
                  <span className="ws-label">{t("welcome.examplesTitle")}:</span>
                  {examples.map((ex) => (
                    <button
                      key={ex.id}
                      type="button"
                      className="ui-btn xs"
                      onClick={() => {
                        setManualOpen(false);
                        onOpenExample(ex);
                      }}
                    >
                      {ex.name}
                    </button>
                  ))}
                </div>
              )}
              <div className="popover-actions" style={{ marginTop: 2 }}>
                <button
                  type="button"
                  className="ui-btn xs"
                  onClick={() => setManualOpen(false)}
                >
                  {t("common.cancel")}
                </button>
                <button
                  type="button"
                  className="ui-btn xs primary"
                  onClick={() => void handleSubmitLocalPaths()}
                  disabled={localPathsText.trim().length === 0}
                >
                  {t("bar.compileAndLoad")}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
