import { useEffect, useRef, useState } from "react";
import type { ExampleEntryDto, RecentWorkspaceEntry } from "../api/types";
import { useI18n } from "../i18n";
import type { TargetTabKind } from "./ManualPathModal";

export type ThemeMode = "dark" | "light";

export interface MenuBarProps {
  examples: ExampleEntryDto[];
  recentWorkspaces: RecentWorkspaceEntry[];
  tabCount: number;
  theme: ThemeMode;
  loading: boolean;
  onNewTraceTab: () => void;
  onNewCompilerTab: () => void;
  onNewBlankTab: () => void;
  onOpenFilesIntoTab: (kind: TargetTabKind) => void;
  onOpenFolderIntoTab: (kind: TargetTabKind) => void;
  onOpenManualPaths: (kind: TargetTabKind) => void;
  onOpenRecent: (entry: RecentWorkspaceEntry, kind: TargetTabKind) => void;
  onClearRecent: () => void;
  onOpenExample: (example: ExampleEntryDto, kind: TargetTabKind) => void;
  onCloseCurrentTab: () => void;
  onCloseAllTabs: () => void;
  onResetLayouts: () => void;
  onToggleTheme: () => void;
  onOpenShortcuts: () => void;
  onOpenAbout: () => void;
}

type MenuId = "file" | "view" | "help";

/**
 * Pure Global Desktop Menu Bar (File / View / Help):
 * Strictly application-level actions (tab creation/opening, recent files,
 * examples, global theme/language/layout reset, help).
 * Contains ZERO pane-internal or mode-specific controls.
 */
export function MenuBar({
  examples,
  recentWorkspaces,
  tabCount,
  theme,
  loading,
  onNewTraceTab,
  onNewCompilerTab,
  onNewBlankTab,
  onOpenFilesIntoTab,
  onOpenFolderIntoTab,
  onOpenManualPaths,
  onOpenRecent,
  onClearRecent,
  onOpenExample,
  onCloseCurrentTab,
  onCloseAllTabs,
  onResetLayouts,
  onToggleTheme,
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

      {/* 1. File */}
      <div className="menubar-item">
        {renderTrigger("file", t("menu.file"))}
        {openMenu === "file" && (
          <div className="menu-dropdown" role="menu">
            <div className="menu-section-label">{t("menu.newTabSection")}</div>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onNewTraceTab)}
            >
              <span className="doc-tab-kind-dot kind-trace">
                {t("tabs.badgeTrace")}
              </span>
              <span className="menu-label">{t("menu.newTraceTab")}</span>
              <span className="menu-shortcut">Ctrl+T</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onNewCompilerTab)}
            >
              <span className="doc-tab-kind-dot kind-compiler">
                {t("tabs.badgeCompiler")}
              </span>
              <span className="menu-label">{t("menu.newCompilerTab")}</span>
              <span className="menu-shortcut">Ctrl+Shift+T</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onNewBlankTab)}
            >
              <span className="doc-tab-kind-dot kind-blank">⌂</span>
              <span className="menu-label">{t("menu.newBlankTab")}</span>
              <span className="menu-shortcut">Ctrl+N</span>
            </button>

            <div className="menu-sep" />
            <div className="menu-section-label">{t("menu.openIntoTabSection")}</div>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(() => onOpenFilesIntoTab("trace"))}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.openFilesTrace")}</span>
              <span className="menu-shortcut">Ctrl+O</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(() => onOpenFolderIntoTab("trace"))}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.openFolderTrace")}</span>
              <span className="menu-shortcut">Ctrl+Shift+O</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(() => onOpenFilesIntoTab("compiler"))}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.openFilesCompiler")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(() => onOpenFolderIntoTab("compiler"))}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.openFolderCompiler")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              disabled={loading}
              onClick={() => runAndClose(() => onOpenManualPaths("trace"))}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.fileOpenManual")}</span>
            </button>

            {recentWorkspaces.length > 0 && (
              <>
                <div className="menu-sep" />
                <div className="menu-section-label">{t("menu.fileRecent")}</div>
                {recentWorkspaces.slice(0, 5).map((entry) => (
                  <button
                    key={`${entry.name}:${entry.paths.join("|")}`}
                    type="button"
                    role="menuitem"
                    className="menu-entry"
                    disabled={loading}
                    onClick={() => runAndClose(() => onOpenRecent(entry, "trace"))}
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
                    onClick={() => runAndClose(() => onOpenExample(ex, "trace"))}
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
              onClick={() => runAndClose(onCloseCurrentTab)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.closeCurrentTab")}</span>
              <span className="menu-shortcut">Ctrl+W</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onCloseAllTabs)}
            >
              <span className="menu-check" />
              <span className="menu-label">{t("menu.closeAllTabs")}</span>
            </button>
          </div>
        )}
      </div>

      {/* 2. View (Strictly global appearance & layout only — zero pane controls!) */}
      <div className="menubar-item">
        {renderTrigger("view", t("menu.view"))}
        {openMenu === "view" && (
          <div className="menu-dropdown" role="menu">
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => runAndClose(onResetLayouts)}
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

      {/* 3. Help */}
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

      <span className="menubar-context">
        {t("tabs.openCount", { count: tabCount })}
      </span>
    </nav>
  );
}
