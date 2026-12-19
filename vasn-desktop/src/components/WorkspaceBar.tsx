import { useEffect, useMemo, useRef, useState } from "react";
import type { EncodingRule, PresetSummary } from "../api/types";
import { useI18n } from "../i18n";

export type AppMode = "trace" | "compiler";
export type ThemeMode = "dark" | "light";

interface WorkspaceBarProps {
  presets: PresetSummary[];
  selectedPresetId: string;
  workspaceName: string;
  rule: EncodingRule;
  rootTypes: string[];
  selectedRoot: string;
  mode: AppMode;
  loading: boolean;
  hasTrace: boolean;
  canDecode: boolean;
  showTreePane: boolean;
  showPayloadPane: boolean;
  showInspectorDock: boolean;
  openLocalPathsSeq: number;
  onSelectPreset: (presetId: string) => void;
  onLoadLocalPaths: (paths: string[]) => Promise<void>;
  onChangeRule: (rule: EncodingRule) => void;
  onChangeRoot: (rootType: string) => void;
  onChangeMode: (mode: AppMode) => void;
  onDecodePdu: () => void;
  onExpandAllTree: () => void;
  onCollapseAllTree: () => void;
  onToggleTreePane: () => void;
  onTogglePayloadPane: () => void;
  onToggleInspectorDock: () => void;
  onTriggerRecompile: () => void;
  onTriggerGenerateRust: () => void;
  onTriggerAddModule: () => void;
}

export function WorkspaceBar({
  presets,
  selectedPresetId,
  workspaceName,
  rule,
  rootTypes,
  selectedRoot,
  mode,
  loading,
  hasTrace,
  canDecode,
  showTreePane,
  showPayloadPane,
  showInspectorDock,
  openLocalPathsSeq,
  onSelectPreset,
  onLoadLocalPaths,
  onChangeRule,
  onChangeRoot,
  onChangeMode,
  onDecodePdu,
  onExpandAllTree,
  onCollapseAllTree,
  onToggleTreePane,
  onTogglePayloadPane,
  onToggleInspectorDock,
  onTriggerRecompile,
  onTriggerGenerateRust,
  onTriggerAddModule,
}: WorkspaceBarProps) {
  const { t } = useI18n();

  // Local path popover state
  const [localOpen, setLocalOpen] = useState(false);
  const [localPathsText, setLocalPathsText] = useState("");
  const localPopoverRef = useRef<HTMLDivElement>(null);
  const localSeqRef = useRef(openLocalPathsSeq);

  // Searchable Root Type combobox state
  const [rootOpen, setRootOpen] = useState(false);
  const [rootSearch, setRootSearch] = useState("");
  const rootComboRef = useRef<HTMLDivElement>(null);
  const rootSearchInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (openLocalPathsSeq !== localSeqRef.current) {
      localSeqRef.current = openLocalPathsSeq;
      setLocalOpen(true);
    }
  }, [openLocalPathsSeq]);

  useEffect(() => {
    function handleOutsideClick(e: MouseEvent) {
      const target = e.target as Node;
      if (localPopoverRef.current && !localPopoverRef.current.contains(target)) {
        setLocalOpen(false);
      }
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
    setLocalOpen(false);
    await onLoadLocalPaths(paths);
  }

  return (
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

      {/* Group 2: Schema / Preset & Open Local Path */}
      <div className="tb-group">
        <span className="ws-label">{t("bar.preset")}</span>
        <select
          className="ui-select"
          value={selectedPresetId}
          onChange={(e) => onSelectPreset(e.target.value)}
          disabled={loading}
          aria-label={t("bar.presetAria")}
          style={{ maxWidth: 164 }}
        >
          {presets.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
              {p.isLocal3gpp ? " [3GPP]" : ""}
            </option>
          ))}
          {selectedPresetId === "__custom__" && (
            <option value="__custom__">
              {t("bar.customWorkspace", { name: workspaceName })}
            </option>
          )}
        </select>

        <div className="popover-anchor" ref={localPopoverRef}>
          <button
            type="button"
            className="ui-btn"
            onClick={() => setLocalOpen((v) => !v)}
            disabled={loading}
            title={`${t("bar.loadPathTitle")} (Ctrl+O)`}
          >
            {t("bar.loadPath")}
          </button>
          {localOpen && (
            <div className="popover-card">
              <div className="popover-title">{t("bar.loadPopoverTitle")}</div>
              <div className="popover-hint">
                {t("bar.loadPopoverHintPrefix")}
                <code>.asn</code>
                {t("bar.loadPopoverHintSuffix")}
              </div>
              <textarea
                className="popover-textarea"
                placeholder="/path/to/S1AP-PDU-Descriptions.asn&#10;/path/to/3gpp-specs-dir/"
                value={localPathsText}
                onChange={(e) => setLocalPathsText(e.target.value)}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                    e.preventDefault();
                    void handleSubmitLocalPaths();
                  } else if (e.key === "Escape") {
                    setLocalOpen(false);
                  }
                }}
                autoFocus
              />
              <div className="popover-actions">
                <button
                  type="button"
                  className="ui-btn xs"
                  onClick={() => setLocalOpen(false)}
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
          )}
        </div>
      </div>

      <span className="tb-sep" aria-hidden="true" />

      {/* Group 3: Codec Rule & Searchable Root Type */}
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

      <span className="tb-sep" aria-hidden="true" />

      {/* Group 4: Mode-Specific Primary Actions */}
      <div className="tb-group">
        {mode === "trace" ? (
          <>
            <button
              type="button"
              className="ui-btn primary"
              onClick={onDecodePdu}
              disabled={loading || !canDecode}
              title={`${t("menu.toolsDecode")} (F5)`}
            >
              {t("trace.decode")}
            </button>
            <button
              type="button"
              className="ui-btn"
              onClick={onExpandAllTree}
              disabled={!hasTrace}
              title={t("tree.expandTitle")}
            >
              {t("tree.expand")}
            </button>
            <button
              type="button"
              className="ui-btn"
              onClick={onCollapseAllTree}
              disabled={!hasTrace}
              title={t("tree.collapseTitle")}
            >
              {t("tree.collapse")}
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="ui-btn primary"
              onClick={onTriggerRecompile}
              disabled={loading}
              title={`${t("menu.toolsRecompile")} (Ctrl+Shift+B)`}
            >
              {t("compiler.recompile")}
            </button>
            <button
              type="button"
              className="ui-btn success"
              onClick={onTriggerGenerateRust}
              disabled={loading}
              title={`${t("menu.toolsGenerateRust")} (Ctrl+G)`}
            >
              {t("compiler.generateRustPlain")}
            </button>
            <button
              type="button"
              className="ui-btn"
              onClick={onTriggerAddModule}
              disabled={loading}
            >
              {t("compiler.addModule")}
            </button>
          </>
        )}
      </div>

      <div className="ws-spacer" />

      {loading && <span className="spinner" aria-label={t("common.loading")} />}

      {/* Right Group: Panel Visibility Toggles (Trace Mode) */}
      {mode === "trace" && (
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
  );
}
