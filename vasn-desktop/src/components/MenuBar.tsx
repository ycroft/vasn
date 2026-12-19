import { useEffect, useRef, useState } from "react";
import type {
  EncodingRule,
  ExampleEntryDto,
  RecentWorkspaceEntry,
} from "../api/types";
import { useI18n } from "../i18n";
import type { AppMode, ThemeMode } from "./WorkspaceBar";

export interface MenuBarProps {
  workspaceName: string | null;
  hasWorkspace: boolean;
  examples: ExampleEntryDto[];
  recentWorkspaces: RecentWorkspaceEntry[];
  rule: EncodingRule;
  mode: AppMode;
  theme: ThemeMode;
  showTreePane: boolean;
  showPayloadPane: boolean;
  showInspectorDock: boolean;
  showBuildConfig: boolean;
  hasTrace: boolean;
  hasSelection: boolean;
  loading: boolean;
  onOpenFiles: () => void;
  onOpenFolder: () => void;
  onOpenManualPaths: () => void;
  onOpenRecent: (entry: RecentWorkspaceEntry) => void;
  onClearRecent: () => void;
  onOpenExample: (example: ExampleEntryDto) => void;
  onCloseWorkspace: () => void;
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
  onToggleBuildConfig: () => void;
  onResetLayout: () => void;
  onToggleTheme: () => void;
  onTriggerAddModule: () => void;
  onTriggerRecompile: () => void;
  onTriggerGenerateRust: () => void;
  onSwitchCompilerTab: (tab: "ir" | "rust") => void;
  onOpenShortcuts: () => void;
  onOpenAbout: () => void;
}

type MenuId = "file" | "mode" | "view" | "help";

/**
 * Scheme A — Perspective-Aware Desktop Menu Bar:
 *   Always-global: File, View (scoped strictly to current perspective), Help
 *   Context menu:  "Trace" in Trace perspective | "Build" in Compiler perspective
 * Zero disabled ghost menu items leaked from the inactive perspective.
 */
export function MenuBar({
  workspaceName,
  hasWorkspace,
  examples,
  recentWorkspaces,
  rule,
  mode,
  theme,
  showTreePane,
  showPayloadPane,
  showInspectorDock,
  showBuildConfig,
  hasTrace,
  hasSelection,
  loading,
  onOpenFiles,
  onOpenFolder,
  onOpenManualPaths,
  onOpenRecent,
  onClearRecent,
  onOpenExample,
  onCloseWorkspace,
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
  onToggleBuildConfig,
  onResetLayout,
  onToggleTheme,
  onTriggerAddModule,
  onTriggerRecompile,
  onTriggerGenerateRust,
  onSwitchCompilerTab,
  onOpenShortcuts,
  onOpenAbout,
}: MenuBarProps) {
  const { locale, toggleLocale, t } = useI18n();
  const [openMenu, setOpenMenu] = useState<MenuId | null>(null);
  const barRef = useRef<HTMLElement>(null);

  useEffect(() => {
    setOpenMenu(null);
  }, [mode]);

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

      {/* 1. File (Always Global) */}
      <div className="menubar-item">
        {renderTrigger("file", t("menu.file"))}
        {openMenu === "file" && (
          <div className="menu-dropdown" role="menu">
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(onOpenFiles)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.fileOpenFiles")}</span>
              <span className="menu-shortcut">Ctrl+O</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(onOpenFolder)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.fileOpenFolder")}</span>
              <span className="menu-shortcut">Ctrl+Shift+O</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(onOpenManualPaths)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.fileOpenManual")}</span>
            </button>

            {recentWorkspaces.length > 0 && (
              <>
                <div className="menu-sep" />
                <div className="menu-section-label">{t("menu.fileRecent")}</div>
                {recentWorkspaces.slice(0, 6).map((entry) => (
                  <button
                    key={`${entry.name}:${entry.paths.join("|")}`}
                    type="button"
                    role="menuitem"
                    className="menu-entry"
                    disabled={loading}
                    onClick={() => runAndClose(() => onOpenRecent(entry))}
                    title={entry.paths.join("\n")}
                  >
                    <span className="menu-check" />
                    <span className="menu-label">{entry.name}</span>
                    <span className="menu-shortcut">
                      {entry.rule.toUpperCase()}
                    </span>
                  </button>
                ))}
                <button
                  type="button"
                  role="menuitem"
                  className="menu-entry"
                  onClick={() => runAndClose(onClearRecent)}
                >
                  <span className="menu-check" />
                  <span className="menu-label">{t("welcome.clearRecent")}</span>
                </button>
              </>
            )}

            {examples.length > 0 && (
              <>
                <div className="menu-sep" />
                <div className="menu-section-label">{t("menu.fileExamples")}</div>
                {examples.map((ex) => (
                  <button
                    key={ex.id}
                    type="button"
                    role="menuitem"
                    className="menu-entry"
                    disabled={loading}
                    onClick={() => runAndClose(() => onOpenExample(ex))}
                  >
                    <span className="menu-check" />
                    <span className="menu-label">{ex.name}</span>
                    <span className="menu-shortcut">
                      {ex.defaultRule.toUpperCase()}
                    </span>
                  </button>
                ))}
              </>
            )}

            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace || loading}
              onClick={() => runAndClose(onCloseWorkspace)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.fileCloseWorkspace")}</span>
              <span className="menu-shortcut">Ctrl+W</span>
            </button>
          </div>
        )}
      </div>

      {/* 2. Perspective-Exclusive Menu ("Trace" OR "Build") */}
      <div className="menubar-item">
        {renderTrigger(
          "mode",
          mode === "trace" ? t("menu.trace") : t("menu.build"),
        )}
        {openMenu === "mode" && mode === "trace" && (
          <div className="menu-dropdown" role="menu">
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace || loading}
              onClick={() => runAndClose(onDecodePdu)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.toolsDecode")}</span>
              <span className="menu-shortcut">F5</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace}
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
              disabled={!hasWorkspace}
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
              disabled={!hasWorkspace || loading}
              onClick={() => runAndClose(() => onChangeRule("aper"))}
            >
              <span className="menu-check">{rule === "aper" ? "✓" : ""}</span>
              <span className="menu-label">{t("menu.toolsRuleAper")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace || loading}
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
              disabled={!hasTrace}
              onClick={() => runAndClose(onExpandAllTree)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.viewExpandAll")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasTrace}
              onClick={() => runAndClose(onCollapseAllTree)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.viewCollapseAll")}</span>
            </button>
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

        {openMenu === "mode" && mode === "compiler" && (
          <div className="menu-dropdown" role="menu">
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace || loading}
              onClick={() => runAndClose(onTriggerAddModule)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.buildAddModule")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace || loading}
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
              disabled={!hasWorkspace || loading}
              onClick={() => runAndClose(onTriggerGenerateRust)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.toolsGenerateRust")}</span>
              <span className="menu-shortcut">Ctrl+G</span>
            </button>
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace || loading}
              onClick={() => runAndClose(() => onChangeRule("aper"))}
            >
              <span className="menu-check">{rule === "aper" ? "✓" : ""}</span>
              <span className="menu-label">{t("menu.toolsRuleAper")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace || loading}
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
              disabled={!hasWorkspace}
              onClick={() => runAndClose(() => onSwitchCompilerTab("ir"))}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("compiler.tabIr")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace}
              onClick={() => runAndClose(() => onSwitchCompilerTab("rust"))}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("compiler.tabRust")}</span>
            </button>
          </div>
        )}
      </div>

      {/* 3. View (Only panels relevant to active perspective) */}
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

            {mode === "trace" ? (
              <>
                <button
                  type="button"
                  role="menuitem"
                  className="menu-entry"
                  disabled={!hasWorkspace}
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
                  disabled={!hasWorkspace}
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
                  disabled={!hasWorkspace}
                  onClick={() => runAndClose(onToggleInspectorDock)}
                >
                  <span className="menu-check">
                    {showInspectorDock ? "✓" : ""}
                  </span>
                  <span className="menu-label">{t("menu.viewInspectorDock")}</span>
                  <span className="menu-shortcut">Ctrl+J</span>
                </button>
              </>
            ) : (
              <button
                type="button"
                role="menuitem"
                className="menu-entry"
                disabled={!hasWorkspace}
                onClick={() => runAndClose(onToggleBuildConfig)}
              >
                <span className="menu-check">{showBuildConfig ? "✓" : ""}</span>
                <span className="menu-label">{t("menu.viewBuildConfig")}</span>
                <span className="menu-shortcut">Ctrl+J</span>
              </button>
            )}

            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={!hasWorkspace}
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

      {/* 4. Help (Always Global) */}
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

      <span
        className="menubar-context"
        title={workspaceName || t("bar.noWorkspace")}
      >
        {hasWorkspace && workspaceName
          ? `${workspaceName} · ${rule.toUpperCase()}`
          : t("bar.noWorkspace")}
      </span>
    </nav>
  );
}
