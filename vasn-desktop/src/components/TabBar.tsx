import { useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";

export type TabKind = "blank" | "trace" | "compiler";

export interface TabBarItem {
  id: string;
  kind: TabKind;
  title: string;
}

interface TabBarProps {
  tabs: TabBarItem[];
  activeTabId: string;
  onSelectTab: (tabId: string) => void;
  onCloseTab: (tabId: string) => void;
  onNewBlankTab: () => void;
  onNewTraceTab: () => void;
  onNewCompilerTab: () => void;
}

export function TabBar({
  tabs,
  activeTabId,
  onSelectTab,
  onCloseTab,
  onNewBlankTab,
  onNewTraceTab,
  onNewCompilerTab,
}: TabBarProps) {
  const { t } = useI18n();
  const [addMenuOpen, setAddMenuOpen] = useState(false);
  const addRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!addMenuOpen) return;
    function onMouseDown(e: MouseEvent) {
      if (addRef.current && !addRef.current.contains(e.target as Node)) {
        setAddMenuOpen(false);
      }
    }
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") setAddMenuOpen(false);
    }
    document.addEventListener("mousedown", onMouseDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [addMenuOpen]);

  return (
    <div className="doc-tabbar" role="tablist" aria-label={t("tabs.aria")}>
      <div className="doc-tabs-scroll">
        {tabs.map((tab) => {
          const isActive = tab.id === activeTabId;
          const label =
            tab.kind === "blank"
              ? t("tabs.blankTitle")
              : tab.title ||
                (tab.kind === "trace"
                  ? t("tabs.untitledTrace")
                  : t("tabs.untitledCompiler"));

          return (
            <div
              key={tab.id}
              role="tab"
              aria-selected={isActive}
              tabIndex={isActive ? 0 : -1}
              className={`doc-tab kind-${tab.kind} ${isActive ? "active" : ""}`}
              onClick={() => onSelectTab(tab.id)}
              onMouseDown={(e) => {
                // Classic middle-click closes tab
                if (e.button === 1) {
                  e.preventDefault();
                  onCloseTab(tab.id);
                }
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  onSelectTab(tab.id);
                }
              }}
              title={label}
            >
              <span className={`doc-tab-kind-dot kind-${tab.kind}`}>
                {tab.kind === "trace"
                  ? t("tabs.badgeTrace")
                  : tab.kind === "compiler"
                    ? t("tabs.badgeCompiler")
                    : "⌂"}
              </span>
              <span className="doc-tab-title">{label}</span>
              <button
                type="button"
                className="doc-tab-close"
                onClick={(e) => {
                  e.stopPropagation();
                  onCloseTab(tab.id);
                }}
                title={`${t("tabs.closeTab")} (Ctrl+W)`}
                aria-label={`${t("tabs.closeTab")}: ${label}`}
              >
                ×
              </button>
            </div>
          );
        })}
      </div>

      {/* New Tab "+" Dropdown Button (outside scroll container so dropdown is never clipped) */}
      <div className="doc-tab-add-wrap" ref={addRef}>
        <button
          type="button"
          className={`doc-tab-add-btn ${addMenuOpen ? "open" : ""}`}
          onClick={() => setAddMenuOpen((v) => !v)}
          title={t("tabs.newTabTooltip")}
          aria-haspopup="menu"
          aria-expanded={addMenuOpen}
          aria-label={t("tabs.newTabTooltip")}
        >
          +
        </button>

        {addMenuOpen && (
          <div className="menu-dropdown doc-tab-add-menu" role="menu">
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => {
                setAddMenuOpen(false);
                onNewTraceTab();
              }}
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
              onClick={() => {
                setAddMenuOpen(false);
                onNewCompilerTab();
              }}
            >
              <span className="doc-tab-kind-dot kind-compiler">
                {t("tabs.badgeCompiler")}
              </span>
              <span className="menu-label">{t("menu.newCompilerTab")}</span>
              <span className="menu-shortcut">Ctrl+Shift+T</span>
            </button>
            <div className="menu-sep" />
            <button
              type="button"
              role="menuitem"
              className="menu-entry"
              onClick={() => {
                setAddMenuOpen(false);
                onNewBlankTab();
              }}
            >
              <span className="doc-tab-kind-dot kind-blank">⌂</span>
              <span className="menu-label">{t("menu.newBlankTab")}</span>
              <span className="menu-shortcut">Ctrl+N</span>
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
