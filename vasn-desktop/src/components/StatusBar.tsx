import { getRuntimeMode } from "../api/transport";
import type {
  EncodingRule,
  TraceResponse,
  WorkspaceLoadedResponse,
} from "../api/types";
import { useI18n } from "../i18n";
import type { ThemeMode } from "./MenuBar";
import type { TabKind } from "./TabBar";

export interface SelectionSummary {
  locked: boolean;
  label: string;
  rangeText: string;
}

interface StatusBarProps {
  activeTabKind: TabKind;
  workspace: WorkspaceLoadedResponse | null;
  rule: EncodingRule;
  selectedRoot: string;
  theme: ThemeMode;
  trace: TraceResponse | null;
  loading: boolean;
  selectionSummary: SelectionSummary | null;
  showInspectorDock: boolean;
  onClearSelection?: () => void;
  onToggleInspectorDock?: () => void;
  onToggleTheme: () => void;
}

export function StatusBar({
  activeTabKind,
  workspace,
  rule,
  selectedRoot,
  theme,
  trace,
  loading,
  selectionSummary,
  showInspectorDock,
  onClearSelection,
  onToggleInspectorDock,
  onToggleTheme,
}: StatusBarProps) {
  const { locale, toggleLocale, t } = useI18n();
  const runtimeMode = getRuntimeMode();
  const diffCount = trace?.diffByteIndices.length ?? 0;

  return (
    <footer className="status-bar" role="status" aria-live="polite">
      {/* Left: Transport + Active Tab Schema Telemetry */}
      <div className="status-group status-left">
        <span
          className="status-chip status-transport"
          title={t("bar.brandTitle", { runtime: runtimeMode })}
        >
          {runtimeMode.toUpperCase()}
        </span>
        <span className="status-divider" />
        {activeTabKind === "blank" ? (
          <span className="status-item muted">{t("tabs.blankStatus")}</span>
        ) : !workspace ? (
          <>
            <span className={`doc-tab-kind-dot kind-${activeTabKind}`}>
              {activeTabKind === "trace"
                ? t("tabs.badgeTrace")
                : t("tabs.badgeCompiler")}
            </span>
            <span className="status-item muted">{t("bar.noWorkspace")}</span>
          </>
        ) : (
          <>
            <span className={`doc-tab-kind-dot kind-${activeTabKind}`}>
              {activeTabKind === "trace"
                ? t("tabs.badgeTrace")
                : t("tabs.badgeCompiler")}
            </span>
            <span className="status-item mono">
              {rule.toUpperCase()} · {selectedRoot || "—"}
            </span>
            <span className="status-divider" />
            <span className="status-item muted">
              {t("status.schemaStats", {
                types: workspace.stats.typeCount,
                ioc: workspace.stats.iocSetCount,
              })}
            </span>
          </>
        )}
      </div>

      {/* Center: Selection / Activity Telemetry */}
      <div className="status-group status-center">
        {loading ? (
          <span className="status-item accent">{t("common.loading")}…</span>
        ) : selectionSummary ? (
          <span
            className={`status-item status-selection ${
              selectionSummary.locked ? "locked" : "preview"
            }`}
          >
            <span className="status-sel-badge">
              {selectionSummary.locked
                ? t("status.selected")
                : t("status.preview")}
            </span>
            <span className="mono status-sel-label">
              {selectionSummary.label}
            </span>
            <span className="mono muted">{selectionSummary.rangeText}</span>
            {selectionSummary.locked && onClearSelection && (
              <button
                type="button"
                className="status-clear-btn"
                onClick={onClearSelection}
                title={t("grid.clearPin")}
              >
                ×
              </button>
            )}
          </span>
        ) : workspace && activeTabKind === "trace" ? (
          <span className="status-item muted">{t("status.ready")}</span>
        ) : null}
      </div>

      {/* Right: PDU Telemetry + Dock/Locale/Theme Quick Controls */}
      <div className="status-group status-right">
        {trace && activeTabKind === "trace" && (() => {
          const errCount = trace.diagnostics.filter((d) => d.severity === "error").length;
          const warnCount = trace.diagnostics.filter((d) => d.severity === "warning").length;
          return (
            <>
              <span className="status-item mono">
                {t("trace.sizeSummary", {
                  bytes: trace.bytes.length,
                  bits: trace.totalBits,
                })}
              </span>
              {trace.status === "failed" ? (
                <span className="status-item status-err">
                  {t("diag.statusBarFailed", { errors: Math.max(1, errCount) })}
                </span>
              ) : trace.status === "partial" ? (
                <span className="status-item status-err">
                  {t("diag.statusBarPartial", {
                    consumed: trace.consumedBits,
                    total: trace.totalBits,
                  })}
                </span>
              ) : warnCount > 0 ? (
                <span className="status-item status-warn">
                  {t("diag.statusBarWarnings", { warnings: warnCount })}
                </span>
              ) : (
                <span
                  className={`status-item ${
                    trace.hasCompleteCoverage ? "status-ok" : "status-warn"
                  }`}
                  title={
                    trace.hasCompleteCoverage
                      ? t("trace.fullCoverageTitle")
                      : t("trace.partialCoverageTitle")
                  }
                >
                  {trace.hasCompleteCoverage
                    ? t("trace.fullCoverage")
                    : t("trace.partialCoverage")}
                </span>
              )}
              {diffCount > 0 && (
                <span className="status-item status-warn">
                  {diffCount === 1
                    ? t("trace.diffSingle", { count: diffCount })
                    : t("trace.diffPlural", { count: diffCount })}
                </span>
              )}
              <span className="status-divider" />
            </>
          );
        })()}

        {workspace && activeTabKind === "trace" && onToggleInspectorDock && (
          <button
            type="button"
            className={`status-btn ${showInspectorDock ? "active" : ""}`}
            onClick={onToggleInspectorDock}
            title={t("status.toggleDockTitle")}
          >
            {t("status.inspectorLabel")} {showInspectorDock ? "▾" : "▴"}
          </button>
        )}

        <button
          type="button"
          className="status-btn"
          onClick={toggleLocale}
          title={t("bar.switchLanguage")}
          aria-label={t("bar.switchLanguageAria")}
        >
          {locale === "en" ? "EN / 中" : "中 / EN"}
        </button>

        <button
          type="button"
          className="status-btn"
          onClick={onToggleTheme}
          title={
            theme === "dark" ? t("bar.switchToLight") : t("bar.switchToDark")
          }
          aria-label={t("bar.toggleThemeAria")}
        >
          {theme === "dark" ? `☾ ${t("status.dark")}` : `☀ ${t("status.light")}`}
        </button>
      </div>
    </footer>
  );
}
