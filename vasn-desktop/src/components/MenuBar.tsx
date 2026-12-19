import { useEffect, useRef, useState } from "react";
import type { EncodingRule, PresetSummary } from "../api/types";
import { useI18n } from "../i18n";
import type { AppMode, ThemeMode } from "./WorkspaceBar";

export interface MenuBarProps {
  presets: PresetSummary[];
  selectedPresetId: string;
  workspaceName: string;
  rule: EncodingRule;
  mode: AppMode;
  theme: ThemeMode;
  showTreePane: boolean;
  showPayloadPane: boolean;
  showInspectorDock: boolean;
  hasTrace: boolean;
  hasSelection: boolean;
  loading: boolean;
  onSelectPreset: (presetId: string) => void;
  onOpenLocalPaths: () => void;
  onChangeMode: (mode: AppMode) => void;
  onChangeRule: (rule: EncodingRule) => void;
  onDecodePdu: () => void;
  onFormatHex: () => void;
  onCopyHex: () => void;
  onCopyPayload: () => void;
  onClearSelection: () => void;
  onExpandAllTree: () => void;
  onCollapseAllTree: () => void;
  onToggleTreePane: () => void;
  onTogglePayloadPane: () => void;
  onToggleInspectorDock: () => void;
  onResetLayout: () => void;
  onToggleTheme: () => void;
  onTriggerRecompile: () => void;
  onTriggerGenerateRust: () => void;
  onOpenShortcuts: () => void;
  onOpenAbout: () => void;
}

type MenuId = "file" | "edit" | "view" | "tools" | "help";

export function MenuBar({
  presets,
  selectedPresetId,
  workspaceName,
  rule,
  mode,
  theme,
  showTreePane,
  showPayloadPane,
  showInspectorDock,
  hasTrace,
  hasSelection,
  loading,
  onSelectPreset,
  onOpenLocalPaths,
  onChangeMode,
  onChangeRule,
  onDecodePdu,
  onFormatHex,
  onCopyHex,
  onCopyPayload,
  onClearSelection,
  onExpandAllTree,
  onCollapseAllTree,
  onToggleTreePane,
  onTogglePayloadPane,
  onToggleInspectorDock,
  onResetLayout,
  onToggleTheme,
  onTriggerRecompile,
  onTriggerGenerateRust,
  onOpenShortcuts,
  onOpenAbout,
}: MenuBarProps) {
  const { locale, toggleLocale, t } = useI18n();
  const [openMenu, setOpenMenu] = useState<MenuId | null>(null);
  const barRef = useRef<HTMLElement>(null);

  useEffect(() => {
    if (!openMenu) return;
    function onMouseDown(e: MouseEvent) {
      if (barRef.current && !barRef.current.contains(e.target as Node)) {
        setOpenMenu(null);
      }
    }
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        setOpenMenu(null);
      }
    }
    document.addEventListener("mousedown", onMouseDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [openMenu]);

  function runAndClose(fn: () => void) {
    setOpenMenu(null);
    fn();
  }

  function renderTrigger(id: MenuId, label: string) {
    const isOpen = openMenu === id;
    return (
      <button
        type="button"
        role="menuitem"
        aria-haspopup="menu"
        aria-expanded={isOpen}
        className={`menubar-trigger ${isOpen ? "open" : ""}`}
        onClick={() => setOpenMenu((cur) => (cur === id ? null : id))}
        onMouseEnter={() => {
          if (openMenu !== null && openMenu !== id) {
            setOpenMenu(id);
          }
        }}
      >
        {label}
      </button>
    );
  }

  return (
    <nav ref={barRef} className="menubar" role="menubar" aria-label={t("menu.aria")}>
      {/* Brand Mark */}
      <div className="menubar-brand">
        <span className="menubar-brand-icon" aria-hidden="true">
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none">
            <path
              d="M2 15h4l3-9 4 12 3-7 2 4h4"
              stroke="currentColor"
              strokeWidth="2.4"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        </span>
        <span className="menubar-brand-name">VASN Studio</span>
      </div>

      {/* File */}
      <div className="menubar-item">
        {renderTrigger("file", t("menu.file"))}
        {openMenu === "file" && (
          <div className="menu-dropdown" role="menu">
            <div className="menu-section-label">{t("menu.filePresets")}</div>
            {presets.map((p) => (
              <button
                key={p.id}
                type="button"
                role="menuitem"
                className="menu-entry"
                disabled={loading}
                onClick={() => runAndClose(() => onSelectPreset(p.id))}
              >
                <span className="menu-check">
                  {selectedPresetId === p.id ? "✓" : ""}
                </span>
                <span className="menu-label">
                  {p.name}
                  {p.isLocal3gpp ? " [3GPP]" : ""}
                </span>
              </button>
            ))}
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(onOpenLocalPaths)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.fileOpenLocal")}</span>
              <span className="menu-shortcut">Ctrl+O</span>
            </button>
          </div>
        )}
      </div>

      {/* Edit */}
      <div className="menubar-item">
        {renderTrigger("edit", t("menu.edit"))}
        {openMenu === "edit" && (
          <div className="menu-dropdown" role="menu">
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onFormatHex)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.editFormatHex")}</span>
              <span className="menu-shortcut">Ctrl+Shift+F</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onCopyHex)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.editCopyHex")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasTrace}
              onClick={() => runAndClose(onCopyPayload)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.editCopyPayload")}</span>
            </button>
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasSelection}
              onClick={() => runAndClose(onClearSelection)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.editClearSelection")}</span>
              <span className="menu-shortcut">Esc</span>
            </button>
          </div>
        )}
      </div>

      {/* View */}
      <div className="menubar-item">
        {renderTrigger("view", t("menu.view"))}
        {openMenu === "view" && (
          <div className="menu-dropdown" role="menu">
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(() => onChangeMode("trace"))}
            >
              <span className="menu-check">{mode === "trace" ? "✓" : ""}</span>
              <span className="menu-label">{t("bar.modeTrace")}</span>
              <span className="menu-shortcut">Ctrl+1</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(() => onChangeMode("compiler"))}
            >
              <span className="menu-check">
                {mode === "compiler" ? "✓" : ""}
              </span>
              <span className="menu-label">{t("bar.modeCompiler")}</span>
              <span className="menu-shortcut">Ctrl+2</span>
            </button>
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={mode !== "trace"}
              onClick={() => runAndClose(onToggleTreePane)}
            >
              <span className="menu-check">{showTreePane ? "✓" : ""}</span>
              <span className="menu-label">{t("menu.viewTreePane")}</span>
              <span className="menu-shortcut">Ctrl+B</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={mode !== "trace"}
              onClick={() => runAndClose(onTogglePayloadPane)}
            >
              <span className="menu-check">{showPayloadPane ? "✓" : ""}</span>
              <span className="menu-label">{t("menu.viewPayloadPane")}</span>
              <span className="menu-shortcut">Ctrl+Shift+P</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={mode !== "trace"}
              onClick={() => runAndClose(onToggleInspectorDock)}
            >
              <span className="menu-check">{showInspectorDock ? "✓" : ""}</span>
              <span className="menu-label">{t("menu.viewInspectorDock")}</span>
              <span className="menu-shortcut">Ctrl+J</span>
            </button>
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={mode !== "trace" || !hasTrace}
              onClick={() => runAndClose(onExpandAllTree)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.viewExpandAll")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={mode !== "trace" || !hasTrace}
              onClick={() => runAndClose(onCollapseAllTree)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.viewCollapseAll")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onResetLayout)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.viewResetLayout")}</span>
            </button>
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onToggleTheme)}
            >
              <span className="menu-check" />
              <span className="menu-label">
                {theme === "dark"
                  ? t("bar.switchToLight")
                  : t("bar.switchToDark")}
              </span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(toggleLocale)}
            >
              <span className="menu-check" />
              <span className="menu-label">
                {locale === "en"
                  ? "Switch Language → 中文"
                  : "切换语言 → English"}
              </span>
            </button>
          </div>
        )}
      </div>

      {/* Tools */}
      <div className="menubar-item">
        {renderTrigger("tools", t("menu.tools"))}
        {openMenu === "tools" && (
          <div className="menu-dropdown" role="menu">
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(onDecodePdu)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.toolsDecode")}</span>
              <span className="menu-shortcut">F5</span>
            </button>
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(() => onChangeRule("aper"))}
            >
              <span className="menu-check">{rule === "aper" ? "✓" : ""}</span>
              <span className="menu-label">{t("menu.toolsRuleAper")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(() => onChangeRule("uper"))}
            >
              <span className="menu-check">{rule === "uper" ? "✓" : ""}</span>
              <span className="menu-label">{t("menu.toolsRuleUper")}</span>
            </button>
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(onTriggerRecompile)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.toolsRecompile")}</span>
              <span className="menu-shortcut">Ctrl+Shift+B</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(onTriggerGenerateRust)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.toolsGenerateRust")}</span>
              <span className="menu-shortcut">Ctrl+G</span>
            </button>
          </div>
        )}
      </div>

      {/* Help */}
      <div className="menubar-item">
        {renderTrigger("help", t("menu.help"))}
        {openMenu === "help" && (
          <div className="menu-dropdown" role="menu">
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onOpenShortcuts)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.helpShortcuts")}</span>
              <span className="menu-shortcut">F1</span>
            </button>
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onOpenAbout)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.helpAbout")}</span>
            </button>
          </div>
        )}
      </div>

      <div className="menubar-spacer" />

      <span className="menubar-context" title={workspaceName}>
        {workspaceName} · {rule.toUpperCase()}
      </span>
    </nav>
  );
}
