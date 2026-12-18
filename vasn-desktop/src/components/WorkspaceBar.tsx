import { useEffect, useMemo, useRef, useState } from "react";
import { getRuntimeMode } from "../api/transport";
import type { EncodingRule, PresetSummary } from "../api/types";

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
      <div className="brand-badge" title={`VASN Studio (${runtimeMode} transport)`}>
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
        <span className="ws-label">Preset</span>
        <select
          className="ui-select"
          value={selectedPresetId}
          onChange={(e) => onSelectPreset(e.target.value)}
          disabled={loading}
          aria-label="Workspace preset"
          style={{ maxWidth: 190 }}
        >
          {presets.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
              {p.isLocal3gpp ? " [3GPP]" : ""}
            </option>
          ))}
          {selectedPresetId === "__custom__" && (
            <option value="__custom__">Custom: {workspaceName}</option>
          )}
        </select>

        {/* Load Local Path Popover */}
        <div className="popover-anchor" ref={localPopoverRef}>
          <button
            type="button"
            className="ui-btn"
            onClick={() => setLocalOpen((v) => !v)}
            disabled={loading}
            title="Load local .asn files or directory"
          >
            Load Path
          </button>
          {localOpen && (
            <div className="popover-card">
              <div className="popover-title">Load Local ASN.1 Paths</div>
              <div className="popover-hint">
                Enter one or more absolute file (<code>.asn</code>) or directory
                paths (one per line).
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
                  Cancel
                </button>
                <button
                  type="button"
                  className="ui-btn xs primary"
                  onClick={() => void handleSubmitLocalPaths()}
                  disabled={localPathsText.trim().length === 0}
                >
                  Compile &amp; Load
                </button>
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Encoding Rule Toggle */}
      <div className="ws-control-group">
        <span className="ws-label">Rule</span>
        <div className="segmented" role="group" aria-label="Encoding rule">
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
        <span className="ws-label">Root</span>
        <div className="combobox" ref={rootComboRef}>
          <button
            type="button"
            className="combobox-trigger"
            onClick={() => setRootOpen((v) => !v)}
            disabled={loading || rootTypes.length === 0}
            title={selectedRoot || "Select root PDU type"}
          >
            <span className="combobox-value">
              {selectedRoot || "(no root types)"}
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
                  placeholder={`Filter ${rootTypes.length} root types…`}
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
                  <div className="combobox-empty">No matching types</div>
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
                    Showing first 200 of {filteredRoots.length} — refine search
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      </div>

      <div className="ws-spacer" />

      {loading && <span className="spinner" aria-label="Loading" />}

      {/* Mode Tabs */}
      <div className="segmented" role="tablist" aria-label="Workspace mode">
        <button
          type="button"
          role="tab"
          aria-selected={mode === "trace"}
          className={mode === "trace" ? "active" : ""}
          onClick={() => onChangeMode("trace")}
        >
          Trace Inspector
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={mode === "compiler"}
          className={mode === "compiler" ? "active" : ""}
          onClick={() => onChangeMode("compiler")}
        >
          Compiler Studio
        </button>
      </div>

      {/* Theme Toggle */}
      <button
        type="button"
        className="ui-btn icon-only"
        onClick={onToggleTheme}
        title={`Switch to ${theme === "dark" ? "light" : "dark"} theme`}
        aria-label="Toggle color theme"
      >
        {theme === "dark" ? "☀" : "☾"}
      </button>
    </header>
  );
}
