import type { ExampleEntryDto, RecentWorkspaceEntry } from "../api/types";
import { useI18n } from "../i18n";

interface WelcomeScreenProps {
  examplesDir: string | null;
  lastDir: string | null;
  examples: ExampleEntryDto[];
  recentWorkspaces: RecentWorkspaceEntry[];
  loading: boolean;
  onOpenFiles: () => void;
  onOpenFolder: () => void;
  onOpenRecent: (entry: RecentWorkspaceEntry) => void;
  onClearRecent: () => void;
  onOpenExample: (example: ExampleEntryDto) => void;
}

export function WelcomeScreen({
  examplesDir,
  lastDir,
  examples,
  recentWorkspaces,
  loading,
  onOpenFiles,
  onOpenFolder,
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

        <div className="welcome-actions">
          <button
            type="button"
            className="ui-btn primary welcome-action-btn"
            onClick={onOpenFiles}
            disabled={loading}
          >
            <span>{t("welcome.openFiles")}</span>
            <kbd className="welcome-kbd">Ctrl+O</kbd>
          </button>
          <button
            type="button"
            className="ui-btn welcome-action-btn"
            onClick={onOpenFolder}
            disabled={loading}
          >
            <span>{t("welcome.openFolder")}</span>
            <kbd className="welcome-kbd">Ctrl+Shift+O</kbd>
          </button>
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
                  <button
                    key={`${item.name}:${item.paths.join("|")}`}
                    type="button"
                    className="welcome-list-item"
                    disabled={loading}
                    onClick={() => onOpenRecent(item)}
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
                  </button>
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
                  <button
                    key={ex.id}
                    type="button"
                    className="welcome-list-item"
                    disabled={loading}
                    onClick={() => onOpenExample(ex)}
                    title={ex.path}
                  >
                    <div className="welcome-item-top">
                      <span className="welcome-item-name">{ex.name}</span>
                      <span className="welcome-rule-badge">
                        {ex.defaultRule.toUpperCase()}
                      </span>
                    </div>
                    <div className="welcome-item-desc">{ex.description}</div>
                  </button>
                ))}
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
