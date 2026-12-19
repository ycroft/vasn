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
}

export function TabBar({
  tabs,
  activeTabId,
  onSelectTab,
  onCloseTab,
  onNewBlankTab,
}: TabBarProps) {
  const { t } = useI18n();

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

      {/* Direct "+" Button opens a fresh Blank Tab launcher */}
      <div className="doc-tab-add-wrap">
        <button
          type="button"
          className="doc-tab-add-btn"
          onClick={onNewBlankTab}
          title={`${t("menu.newBlankTab")} (Ctrl+N)`}
          aria-label={t("menu.newBlankTab")}
        >
          +
        </button>
      </div>
    </div>
  );
}
