import { useEffect } from "react";
import { getRuntimeMode } from "../api/transport";
import { useI18n } from "../i18n";

export type DialogKind = "shortcuts" | "about" | null;

interface AppDialogsProps {
  activeDialog: DialogKind;
  onClose: () => void;
}

export function AppDialogs({ activeDialog, onClose }: AppDialogsProps) {
  const { t } = useI18n();

  useEffect(() => {
    if (!activeDialog) return;
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    }
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [activeDialog, onClose]);

  if (!activeDialog) return null;

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="modal-card">
        <div className="modal-header">
          <span className="modal-title">
            {activeDialog === "shortcuts"
              ? t("dialog.shortcutsTitle")
              : t("dialog.aboutTitle")}
          </span>
          <button
            type="button"
            className="ui-btn xs"
            onClick={onClose}
            aria-label={t("common.dismiss")}
          >
            ×
          </button>
        </div>

        <div className="modal-body">
          {activeDialog === "shortcuts" ? (
            <table className="shortcuts-table">
              <tbody>
                <tr>
                  <td><kbd>F5</kbd></td>
                  <td>{t("menu.toolsDecode")}</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl</kbd>+<kbd>1</kbd> / <kbd>Ctrl</kbd>+<kbd>2</kbd></td>
                  <td>{t("dialog.shortcutSwitchMode")}</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl</kbd>+<kbd>O</kbd></td>
                  <td>{t("menu.fileOpenFiles")}</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd></td>
                  <td>{t("menu.fileOpenFolder")}</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl</kbd>+<kbd>W</kbd></td>
                  <td>{t("menu.fileCloseWorkspace")}</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl</kbd>+<kbd>B</kbd></td>
                  <td>{t("menu.viewTreePane")}</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl</kbd>+<kbd>J</kbd></td>
                  <td>{t("menu.viewInspectorDock")} / {t("menu.viewBuildConfig")}</td>
                </tr>
                <tr>
                  <td><kbd>↑</kbd> / <kbd>↓</kbd> / <kbd>←</kbd> / <kbd>→</kbd></td>
                  <td>{t("dialog.shortcutTreeNav")}</td>
                </tr>
                <tr>
                  <td><kbd>Esc</kbd></td>
                  <td>{t("menu.editClearSelection")}</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl</kbd>+<kbd>Enter</kbd></td>
                  <td>{t("dialog.shortcutReEncode")}</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>B</kbd></td>
                  <td>{t("menu.toolsRecompile")}</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl</kbd>+<kbd>G</kbd></td>
                  <td>{t("menu.toolsGenerateRust")}</td>
                </tr>
              </tbody>
            </table>
          ) : (
            <div className="about-body">
              <div className="about-headline">VASN Studio v0.1.0</div>
              <p className="about-desc">{t("dialog.aboutDesc")}</p>
              <div className="about-meta">
                <span>Runtime: <code>{getRuntimeMode()}</code></span>
                <span>Codecs: <code>APER / UPER (ITU-T X.691)</code></span>
                <span>Compiler: <code>X.680–X.683 Hybrid 3-Tier + 6-ISA SIMD</code></span>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
