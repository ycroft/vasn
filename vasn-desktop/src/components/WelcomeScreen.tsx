import type { ExampleEntryDto, RecentWorkspaceEntry } from "../api/types";
import { useI18n } from "../i18n";
import type { TargetTabKind } from "./ManualPathModal";

interface WelcomeScreenProps {
  examplesDir: string | null;
  lastDir: string | null;
  examples: ExampleEntryDto[];
  recentWorkspaces: RecentWorkspaceEntry[];
  loading: boolean;
  onOpenFiles: (kind: TargetTabKind) => void;
  onOpenFolder: (kind: TargetTabKind) => void;
  onCreateEmptyTab: (kind: TargetTabKind) => void;
  onOpenRecent: (entry: RecentWorkspaceEntry, kind: TargetTabKind) => void;
  onClearRecent: () => void;
  onOpenExample: (example: ExampleEntryDto, kind: TargetTabKind) => void;
}

export function WelcomeScreen({
  examplesDir,
  lastDir,
  examples,
  recentWorkspaces,
  loading,
  onOpenFiles,
  onOpenFolder,
  onCreateEmptyTab,
  onOpenRecent,
  onClearRecent,
  onOpenExample,
}: WelcomeScreenProps) {
  const { t } = useI18n();
  const initialDirDisplay = lastDir || examplesDir || "";

  return (
    <div className="welcome-screen">
      <div className="welcome-card">
        <div className="welcome-hero">
          <div className="welcome-logo" aria-hidden="true">
            <svg width="22" height="22" viewBox="0 0 24 24" fill="none">
              <path
                d="M2 15h4l3-9 4 12 3-7 2 4h4"
                stroke="currentColor"
                strokeWidth="2.3"
                strokeLinecap="round"
                strokeLinejoin="round"
              />
            </svg>
          </div>
          <div>
            <h1 className="welcome-title">VASN Studio</h1>
            <p className="welcome-subtitle">{t("welcome.subtitle")}</p>
          </div>
        </div>

        {/* Dual-track Tab Launchers: Trace Tab vs Compiler Tab */}
        <div className="welcome-launch-grid">
          <div className="welcome-launch-box kind-trace">
            <div className="welcome-launch-head">
              <span className="doc-tab-kind-dot kind-trace">
                {t("tabs.badgeTrace")}
              </span>
              <span className="welcome-launch-title">
                {t("tabs.traceTabTitle")}
              </span>
            </div>
            <p className="welcome-launch-desc">{t("tabs.traceTabDesc")}</p>
            <div className="welcome-launch-btns">
              <button
                type="button"
                className="ui-btn primary"
                onClick={() => onOpenFiles("trace")}
                disabled={loading}
              >
                {t("bar.openFiles")}
              </button>
              <button
                type="button"
                className="ui-btn"
                onClick={() => onOpenFolder("trace")}
                disabled={loading}
              >
                {t("bar.openFolder")}
              </button>
              <button
                type="button"
                className="ui-btn"
                onClick={() => onCreateEmptyTab("trace")}
                disabled={loading}
              >
                {t("tabs.emptyTabBtn")}
              </button>
            </div>
          </div>

          <div className="welcome-launch-box kind-compiler">
            <div className="welcome-launch-head">
              <span className="doc-tab-kind-dot kind-compiler">
                {t("tabs.badgeCompiler")}
              </span>
              <span className="welcome-launch-title">
                {t("tabs.compilerTabTitle")}
              </span>
            </div>
            <p className="welcome-launch-desc">{t("tabs.compilerTabDesc")}</p>
            <div className="welcome-launch-btns">
              <button
                type="button"
                className="ui-btn success"
                onClick={() => onOpenFiles("compiler")}
                disabled={loading}
              >
                {t("bar.openFiles")}
              </button>
              <button
                type="button"
                className="ui-btn"
                onClick={() => onOpenFolder("compiler")}
                disabled={loading}
              >
                {t("bar.openFolder")}
              </button>
              <button
                type="button"
                className="ui-btn"
                onClick={() => onCreateEmptyTab("compiler")}
                disabled={loading}
              >
                {t("tabs.emptyTabBtn")}
              </button>
            </div>
          </div>
        </div>

        {initialDirDisplay && (
          <div className="welcome-dir-hint" title={initialDirDisplay}>
            <span className="welcome-dir-label">
              {lastDir ? t("welcome.lastDirLabel") : t("welcome.defaultDirLabel")}
            </span>
            <code className="welcome-dir-path">{initialDirDisplay}</code>
          </div>
        )}

        <div className="welcome-columns">
          {/* Left: Recent Workspaces */}
          <section className="welcome-section" aria-label={t("welcome.recentTitle")}>
            <div className="welcome-section-head">
              <h2 className="welcome-section-title">{t("welcome.recentTitle")}</h2>
              {recentWorkspaces.length > 0 && (
                <button
                  type="button"
                  className="welcome-link-btn"
                  onClick={onClearRecent}
                >
                  {t("welcome.clearRecent")}
                </button>
              )}
            </div>

            {recentWorkspaces.length === 0 ? (
              <div className="welcome-empty-note">{t("welcome.noRecent")}</div>
            ) : (
              <div className="welcome-list">
                {recentWorkspaces.map((item) => (
                  <div
                    key={`${item.name}:${item.paths.join("|")}`}
                    className="welcome-list-card"
                    title={item.paths.join("\n")}
                  >
                    <div className="welcome-item-top">
                      <span className="welcome-item-name">{item.name}</span>
                      <span className="welcome-rule-badge">
                        {item.rule.toUpperCase()}
                      </span>
                    </div>
                    <div className="welcome-item-path">
                      {item.paths[0] || item.parentDir}
                    </div>
                    <div className="welcome-item-actions">
                      <button
                        type="button"
                        className="ui-btn xs primary"
                        disabled={loading}
                        onClick={() => onOpenRecent(item, "trace")}
                      >
                        {t("tabs.openTraceAction")}
                      </button>
                      <button
                        type="button"
                        className="ui-btn xs"
                        disabled={loading}
                        onClick={() => onOpenRecent(item, "compiler")}
                      >
                        {t("tabs.openCompilerAction")}
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>

          {/* Right: Physical Examples Directory */}
          <section className="welcome-section" aria-label={t("welcome.examplesTitle")}>
            <div className="welcome-section-head">
              <h2 className="welcome-section-title">{t("welcome.examplesTitle")}</h2>
              <span className="welcome-section-tag mono">examples/</span>
            </div>

            {examples.length === 0 ? (
              <div className="welcome-empty-note">{t("welcome.noExamples")}</div>
            ) : (
              <div className="welcome-list">
                {examples.map((ex) => (
                  <div
                    key={ex.id}
                    className="welcome-list-card"
                    title={ex.path}
                  >
                    <div className="welcome-item-top">
                      <span className="welcome-item-name">{ex.name}</span>
                      <span className="welcome-rule-badge">
                        {ex.defaultRule.toUpperCase()}
                      </span>
                    </div>
                    <div className="welcome-item-desc">{ex.description}</div>
                    <div className="welcome-item-actions">
                      <button
                        type="button"
                        className="ui-btn xs primary"
                        disabled={loading}
                        onClick={() => onOpenExample(ex, "trace")}
                      >
                        {t("tabs.openTraceAction")}
                      </button>
                      <button
                        type="button"
                        className="ui-btn xs"
                        disabled={loading}
                        onClick={() => onOpenExample(ex, "compiler")}
                      >
                        {t("tabs.openCompilerAction")}
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
