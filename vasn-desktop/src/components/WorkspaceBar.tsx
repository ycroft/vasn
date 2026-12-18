import { useEffect, useMemo, useRef, useState } from "react";
import { getRuntimeMode } from "../api/transport";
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
  theme: ThemeMode;
  loading: boolean;
  onSelectPreset: (presetId: string) => void;
  onLoadLocalPaths: (paths: string[]) => Promise<void>;
  onChangeRule: (rule: EncodingRule) => void;
  onChangeRoot: (rootType: string) => void;
  onChangeMode: (mode: AppMode) => void;
  onToggleTheme: () => void;
}

export function WorkspaceBar({
  presets,
  selectedPresetId,
  workspaceName,
  rule,
  rootTypes,
  selectedRoot,
  mode,
  theme,
  loading,
  onSelectPreset,
  onLoadLocalPaths,
  onChangeRule,
  onChangeRoot,
  onChangeMode,
  onToggleTheme,
}: WorkspaceBarProps) {
  const { locale, toggleLocale, t } = useI18n();
  const runtimeMode = getRuntimeMode();

  // Local path popover state
  const [localOpen, setLocalOpen] = useState(false);
  const [localPathsText, setLocalPathsText] = useState("");
  const localPopoverRef = useRef<HTMLDivElement>(null);

  // Searchable Root Type combobox state
  const [rootOpen, setRootOpen] = useState(false);
  const [rootSearch, setRootSearch] = useState("");
  const rootComboRef = useRef<HTMLDivElement>(null);
  const rootSearchInputRef = useRef<HTMLInputElement>(null);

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
    <header className="workspace-bar">
      {/* Brand */}
      <div
        className="brand-badge"
        title={t("bar.brandTitle", { runtime: runtimeMode })}
      >
        <div className="brand-icon" aria-hidden="true">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none">
            <path
              d="M2 15h4l3-9 4 12 3-7 2 4h4"
              stroke="currentColor"
              strokeWidth="2.3"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        </div>
        <span className="brand-title">VASN Studio</span>
        <span className="brand-runtime">{runtimeMode}</span>
      </div>

      {/* Preset Selector */}
      <div className="ws-control-group">
        <span className="ws-label">{t("bar.preset")}</span>
        <select
          className="ui-select"
          value={selectedPresetId}
          onChange={(e) => onSelectPreset(e.target.value)}
          disabled={loading}
          aria-label={t("bar.presetAria")}
          style={{ maxWidth: 168 }}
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

        {/* Load Local Path Popover */}
        <div className="popover-anchor" ref={localPopoverRef}>
          <button
            type="button"
            className="ui-btn"
            onClick={() => setLocalOpen((v) => !v)}
            disabled={loading}
            title={t("bar.loadPathTitle")}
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

      {/* Encoding Rule Toggle */}
      <div className="ws-control-group">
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
      </div>

      {/* Searchable Root Type Selector */}
      <div className="ws-control-group">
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

      <div className="ws-spacer" />

      {loading && <span className="spinner" aria-label={t("common.loading")} />}

      {/* Mode Tabs */}
      <div className="segmented" role="tablist" aria-label={t("bar.modeAria")}>
        <button
          type="button"
          role="tab"
          aria-selected={mode === "trace"}
          className={mode === "trace" ? "active" : ""}
          onClick={() => onChangeMode("trace")}
        >
          {t("bar.modeTrace")}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={mode === "compiler"}
          className={mode === "compiler" ? "active" : ""}
          onClick={() => onChangeMode("compiler")}
        >
          {t("bar.modeCompiler")}
        </button>
      </div>

      {/* Language Switcher */}
      <button
        type="button"
        className="ui-btn lang-toggle-btn"
        onClick={toggleLocale}
        title={t("bar.switchLanguage")}
        aria-label={t("bar.switchLanguageAria")}
      >
        <span className={locale === "en" ? "lang-active" : "lang-inactive"}>
          EN
        </span>
        <span className="lang-sep">/</span>
        <span className={locale === "zh" ? "lang-active" : "lang-inactive"}>
          中
        </span>
      </button>

      {/* Theme Toggle */}
      <button
        type="button"
        className="ui-btn icon-only"
        onClick={onToggleTheme}
        title={
          theme === "dark" ? t("bar.switchToLight") : t("bar.switchToDark")
        }
        aria-label={t("bar.toggleThemeAria")}
      >
        {theme === "dark" ? "☀" : "☾"}
      </button>
    </header>
  );
}
