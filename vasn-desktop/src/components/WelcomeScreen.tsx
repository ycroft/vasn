import type { ProtocolEntryDto, RecentWorkspaceEntry } from "../api/types";
import { useI18n } from "../i18n";
import type { TargetTabKind } from "./ManualPathModal";

interface WelcomeScreenProps {
  userDir: string | null;
  examplesDir: string | null;
  protocols: ProtocolEntryDto[];
  recentWorkspaces: RecentWorkspaceEntry[];
  loading: boolean;
  onOpenFiles: (kind: TargetTabKind) => void;
  onCreateEmptyTab: (kind: TargetTabKind) => void;
  onOpenProtocol: (protocol: ProtocolEntryDto, kind: TargetTabKind) => void;
  onOpenRecent: (entry: RecentWorkspaceEntry, kind: TargetTabKind) => void;
  onClearRecent: () => void;
  onOpenSettings: () => void;
}

export function WelcomeScreen({
  userDir,
  examplesDir,
  protocols,
  recentWorkspaces,
  loading,
  onOpenFiles,
  onCreateEmptyTab,
  onOpenProtocol,
  onOpenRecent,
  onClearRecent,
  onOpenSettings,
}: WelcomeScreenProps) {
  const { t } = useI18n();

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
          <div style={{ flex: 1 }}>
            <h1 className="welcome-title">VASN Studio</h1>
            <p className="welcome-subtitle">{t("welcome.subtitle")}</p>
          </div>
          <button
            type="button"
            className="ui-btn"
            onClick={onOpenSettings}
            title={t("settings.openTitle")}
          >
            ⚙ {t("settings.openBtn")}
          </button>
        </div>

        {/* Dual-track Tab Launchers: Trace Tab vs Compiler Tab (Multi-File ASN.1 Only) */}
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
                {t("welcome.openFiles")}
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
                {t("welcome.openFiles")}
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

        <div className="welcome-dir-hint">
          <span className="welcome-dir-label">{t("welcome.multiSelectLabel")}</span>
          <span className="welcome-tip-text">{t("welcome.multiSelectTip")}</span>
        </div>

        <div className="welcome-columns">
          {/* Left: Built-in 3GPP & User Custom Protocols (~/.vasn/protocols/) */}
          <section
            className="welcome-section"
            aria-label={t("protocols.libraryTitle")}
          >
            <div className="welcome-section-head">
              <h2 className="welcome-section-title">
                {t("protocols.libraryTitle")}
              </h2>
              <button
                type="button"
                className="welcome-link-btn"
                onClick={onOpenSettings}
              >
                + {t("protocols.addCustomShort")}
              </button>
            </div>

            {protocols.length === 0 ? (
              <div className="welcome-empty-note">{t("protocols.noneFound")}</div>
            ) : (
              <div className="welcome-list">
                {protocols.map((proto) => (
                  <div
                    key={proto.id}
                    className="welcome-list-card"
                    title={`${proto.dirPath}\n${proto.files.join(", ")}`}
                  >
                    <div className="welcome-item-top">
                      <span className="welcome-item-name">
                        {proto.name}
                        <span
                          className={`proto-source-badge ${proto.sourceKind}`}
                        >
                          {proto.sourceKind === "builtin"
                            ? proto.spec
                            : t("protocols.badgeCustom")}
                        </span>
                      </span>
                      <span className="welcome-rule-badge">
                        {proto.defaultRule.toUpperCase()}
                      </span>
                    </div>
                    <div className="welcome-item-desc">
                      {proto.description} ·{" "}
                      {t("protocols.fileCount", { count: proto.fileCount })}
                    </div>
                    <div className="welcome-item-actions">
                      <button
                        type="button"
                        className="ui-btn xs primary"
                        disabled={loading}
                        onClick={() => onOpenProtocol(proto, "trace")}
                      >
                        {t("tabs.openTraceAction")}
                      </button>
                      <button
                        type="button"
                        className="ui-btn xs"
                        disabled={loading}
                        onClick={() => onOpenProtocol(proto, "compiler")}
                      >
                        {t("tabs.openCompilerAction")}
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>

          {/* Right: Recent Opened + User Directory & Hex Samples Note */}
          <section
            className="welcome-section"
            aria-label={t("welcome.recentTitle")}
          >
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
                    key={`${item.name}:${item.protocolId ?? item.paths.join("|")}`}
                    className="welcome-list-card"
                    title={item.paths.join("\n") || item.parentDir}
                  >
                    <div className="welcome-item-top">
                      <span className="welcome-item-name">{item.name}</span>
                      <span className="welcome-rule-badge">
                        {item.rule.toUpperCase()}
                      </span>
                    </div>
                    <div className="welcome-item-path">
                      {item.protocolId
                        ? `~/.vasn/protocols (${item.protocolId})`
                        : item.paths.length > 1
                          ? `${item.paths[0]} (+${item.paths.length - 1})`
                          : item.paths[0] || item.parentDir}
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

            <div className="welcome-info-card">
              <div className="welcome-info-row">
                <span className="welcome-dir-label">{t("settings.userDirLabel")}</span>
                <code className="welcome-dir-path">{userDir || "~/.vasn"}</code>
              </div>
              {examplesDir && (
                <div className="welcome-info-row">
                  <span className="welcome-dir-label">{t("welcome.hexSamplesLabel")}</span>
                  <code className="welcome-dir-path">{examplesDir}</code>
                </div>
              )}
              <div className="welcome-info-note">{t("welcome.hexSamplesNote")}</div>
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
