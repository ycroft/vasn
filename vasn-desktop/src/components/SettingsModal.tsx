import { useState } from "react";
import {
  isTauriRuntime,
  parseApiError,
  vasnApi,
  type VasnApiError,
} from "../api/transport";
import type { EncodingRule, ProtocolEntryDto } from "../api/types";
import { useI18n } from "../i18n";
import type { ThemeMode } from "./MenuBar";

interface SettingsModalProps {
  open: boolean;
  userDir: string | null;
  protocolsDir: string | null;
  protocols: ProtocolEntryDto[];
  lastAsnDir: string | null;
  theme: ThemeMode;
  onClose: () => void;
  onToggleTheme: () => void;
  onProtocolsChanged: () => Promise<void>;
  onRememberAsnDir: (dir: string | null | undefined) => void;
}

export function SettingsModal({
  open,
  userDir,
  protocolsDir,
  protocols,
  lastAsnDir,
  theme,
  onClose,
  onToggleTheme,
  onProtocolsChanged,
  onRememberAsnDir,
}: SettingsModalProps) {
  const { locale, toggleLocale, t } = useI18n();
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [ruleChoice, setRuleChoice] = useState<"auto" | EncodingRule>("auto");
  const [defaultRoot, setDefaultRoot] = useState("");
  const [selectedPaths, setSelectedPaths] = useState<string[]>([]);
  const [manualPathsText, setManualPathsText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<VasnApiError | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  if (!open) return null;

  const builtins = protocols.filter((p) => p.sourceKind === "builtin");
  const customs = protocols.filter((p) => p.sourceKind === "custom");

  function effectivePaths(): string[] {
    if (isTauriRuntime()) return selectedPaths;
    const fromText = manualPathsText
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
    return Array.from(new Set([...selectedPaths, ...fromText]));
  }

  async function handlePickAsnFiles() {
    setError(null);
    if (!isTauriRuntime()) return;
    try {
      const picked = await vasnApi.pickAsnFiles({
        defaultDir: lastAsnDir || undefined,
      });
      if (picked.paths.length > 0) {
        if (picked.parentDir) onRememberAsnDir(picked.parentDir);
        setSelectedPaths((prev) => Array.from(new Set([...prev, ...picked.paths])));
        if (!name.trim() && picked.paths.length > 0) {
          const first = picked.paths[0].replace(/\\/g, "/");
          const base = first.slice(first.lastIndexOf("/") + 1).replace(/\.(asn|asn1)$/i, "");
          setName(base);
        }
      }
    } catch (err) {
      setError(parseApiError(err, "DIALOG_ERROR"));
    }
  }

  async function handleAddProtocol() {
    const paths = effectivePaths();
    if (!name.trim() || paths.length === 0) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const created = await vasnApi.addCustomProtocol({
        name: name.trim(),
        description: description.trim(),
        defaultRule: ruleChoice === "auto" ? null : ruleChoice,
        defaultRoot: defaultRoot.trim() || null,
        paths,
      });
      await onProtocolsChanged();
      setName("");
      setDescription("");
      setDefaultRoot("");
      setRuleChoice("auto");
      setSelectedPaths([]);
      setManualPathsText("");
      setNotice(t("settings.addedNotice", { name: created.name, count: created.fileCount }));
    } catch (err) {
      setError(parseApiError(err, "ADD_PROTOCOL_ERROR"));
    } finally {
      setBusy(false);
    }
  }

  async function handleDeleteCustom(protocolId: string) {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await vasnApi.deleteCustomProtocol({ protocolId });
      await onProtocolsChanged();
      setNotice(t("settings.deletedNotice"));
    } catch (err) {
      setError(parseApiError(err, "DELETE_PROTOCOL_ERROR"));
    } finally {
      setBusy(false);
    }
  }

  async function handleResetBuiltins() {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await vasnApi.resetBuiltinProtocols();
      await onProtocolsChanged();
      setNotice(t("settings.resetBuiltinsNotice"));
    } catch (err) {
      setError(parseApiError(err, "RESET_BUILTINS_ERROR"));
    } finally {
      setBusy(false);
    }
  }

  const pathsReady = effectivePaths();

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t("settings.title")}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="modal-card modal-card-wide">
        <div className="modal-header">
          <span className="modal-title">⚙ {t("settings.title")}</span>
          <button
            type="button"
            className="ui-btn xs"
            onClick={onClose}
            aria-label={t("common.dismiss")}
          >
            ×
          </button>
        </div>

        <div className="modal-body settings-body">
          {/* User Data Directory & Preferences */}
          <div className="settings-section">
            <div className="settings-section-head">
              <h3>{t("settings.generalSection")}</h3>
            </div>
            <div className="settings-kv-grid">
              <span className="settings-kv-label">{t("settings.userDirLabel")}</span>
              <code className="settings-kv-code">{userDir || "~/.vasn"}</code>
              <span className="settings-kv-label">{t("settings.protocolsDirLabel")}</span>
              <code className="settings-kv-code">
                {protocolsDir || "~/.vasn/protocols"}
              </code>
              <span className="settings-kv-label">{t("settings.appearanceLabel")}</span>
              <div style={{ display: "flex", gap: 8 }}>
                <button type="button" className="ui-btn xs" onClick={onToggleTheme}>
                  {theme === "dark" ? t("bar.switchToLight") : t("bar.switchToDark")}
                </button>
                <button type="button" className="ui-btn xs" onClick={toggleLocale}>
                  {locale === "en" ? "切换语言 → 中文" : "Switch → English"}
                </button>
              </div>
            </div>
          </div>

          {error && (
            <div className="inline-error" role="alert">
              <div className="inline-error-msg">
                [{error.code}] {error.message}
              </div>
              {error.missingModules && error.missingModules.length > 0 && (
                <div className="missing-modules-row">
                  <span>{t("errors.missingModulesLabel")}:</span>
                  {error.missingModules.map((m) => (
                    <code key={m} className="missing-module-pill">
                      {m}
                    </code>
                  ))}
                </div>
              )}
              {error.detail && (
                <div className="inline-error-detail">{error.detail}</div>
              )}
            </div>
          )}

          {notice && (
            <div className="settings-notice" role="status">
              {notice}
            </div>
          )}

          {/* Add Custom Protocol (Copy Mode into ~/.vasn/protocols/custom/) */}
          <div className="settings-section">
            <div className="settings-section-head">
              <h3>+ {t("settings.addCustomTitle")}</h3>
              <span className="settings-hint-inline">
                {t("settings.copyModeHint")}
              </span>
            </div>

            <div className="settings-form-grid">
              <label className="settings-field">
                <span>{t("settings.protoNameLabel")}</span>
                <input
                  type="text"
                  className="ui-input"
                  placeholder={t("settings.protoNamePlaceholder")}
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                />
              </label>

              <label className="settings-field">
                <span>{t("bar.rule")}</span>
                <select
                  className="ui-select"
                  value={ruleChoice}
                  onChange={(e) =>
                    setRuleChoice(e.target.value as "auto" | EncodingRule)
                  }
                >
                  <option value="auto">{t("settings.ruleAuto")}</option>
                  <option value="aper">APER (Aligned)</option>
                  <option value="uper">UPER (Unaligned)</option>
                </select>
              </label>

              <label className="settings-field">
                <span>{t("settings.defaultRootLabel")}</span>
                <input
                  type="text"
                  className="ui-input mono"
                  placeholder={t("settings.defaultRootPlaceholder")}
                  value={defaultRoot}
                  onChange={(e) => setDefaultRoot(e.target.value)}
                />
              </label>

              <label className="settings-field">
                <span>{t("settings.descriptionLabel")}</span>
                <input
                  type="text"
                  className="ui-input"
                  placeholder={t("settings.descriptionPlaceholder")}
                  value={description}
                  onChange={(e) => setDescription(e.target.value)}
                />
              </label>
            </div>

            <div className="settings-files-box">
              {isTauriRuntime() ? (
                <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  <button
                    type="button"
                    className="ui-btn"
                    onClick={() => void handlePickAsnFiles()}
                    disabled={busy}
                  >
                    {t("settings.pickAsnFilesBtn")}
                  </button>
                  {selectedPaths.length > 0 && (
                    <button
                      type="button"
                      className="ui-btn xs"
                      onClick={() => setSelectedPaths([])}
                    >
                      {t("welcome.clearRecent")}
                    </button>
                  )}
                  <span className="settings-hint-inline">
                    {t("protocols.fileCount", { count: selectedPaths.length })}
                  </span>
                </div>
              ) : (
                <textarea
                  className="popover-textarea"
                  rows={3}
                  placeholder={t("settings.manualPathsPlaceholder")}
                  value={manualPathsText}
                  onChange={(e) => setManualPathsText(e.target.value)}
                />
              )}

              {selectedPaths.length > 0 && (
                <div className="settings-selected-files">
                  {selectedPaths.map((p) => (
                    <span key={p} className="settings-file-chip mono" title={p}>
                      {p.replace(/\\/g, "/").split("/").pop()}
                      <button
                        type="button"
                        className="chip-x"
                        onClick={() =>
                          setSelectedPaths((prev) => prev.filter((x) => x !== p))
                        }
                      >
                        ×
                      </button>
                    </span>
                  ))}
                </div>
              )}
            </div>

            <div style={{ display: "flex", justifyContent: "flex-end", marginTop: 8 }}>
              <button
                type="button"
                className="ui-btn primary"
                disabled={busy || !name.trim() || pathsReady.length === 0}
                onClick={() => void handleAddProtocol()}
              >
                {busy ? t("compiler.compiling") : t("settings.saveCustomBtn")}
              </button>
            </div>
          </div>

          {/* Custom Protocols List */}
          <div className="settings-section">
            <div className="settings-section-head">
              <h3>
                {t("protocols.customSection")} ({customs.length})
              </h3>
            </div>
            {customs.length === 0 ? (
              <div className="welcome-empty-note">{t("settings.noCustomYet")}</div>
            ) : (
              <div className="settings-proto-list">
                {customs.map((p) => (
                  <div key={p.id} className="settings-proto-row">
                    <div className="settings-proto-info">
                      <strong>{p.name}</strong>
                      <span className="welcome-rule-badge">
                        {p.defaultRule.toUpperCase()}
                      </span>
                      <span className="settings-proto-meta mono">
                        {p.defaultRoot} · {t("protocols.fileCount", { count: p.fileCount })}
                      </span>
                    </div>
                    <button
                      type="button"
                      className="ui-btn xs danger"
                      disabled={busy}
                      onClick={() => void handleDeleteCustom(p.id)}
                    >
                      {t("settings.deleteBtn")}
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>

          {/* Built-in 3GPP Protocols List */}
          <div className="settings-section">
            <div className="settings-section-head">
              <h3>
                {t("protocols.builtinSection")} ({builtins.length})
              </h3>
              <button
                type="button"
                className="ui-btn xs"
                disabled={busy}
                onClick={() => void handleResetBuiltins()}
              >
                {t("settings.resetBuiltinsBtn")}
              </button>
            </div>
            <div className="settings-proto-list">
              {builtins.map((p) => (
                <div key={p.id} className="settings-proto-row">
                  <div className="settings-proto-info">
                    <strong>{p.name}</strong>
                    <span className="proto-source-badge builtin">{p.spec}</span>
                    <span className="welcome-rule-badge">
                      {p.defaultRule.toUpperCase()}
                    </span>
                    <span className="settings-proto-meta mono">
                      {p.defaultRoot} · {t("protocols.fileCount", { count: p.fileCount })}
                    </span>
                  </div>
                </div>
              ))}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
