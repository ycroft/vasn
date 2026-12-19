import { useEffect, useState } from "react";
import type { ProtocolEntryDto } from "../api/types";
import { useI18n } from "../i18n";

export type TargetTabKind = "trace" | "compiler";

interface ManualPathModalProps {
  open: boolean;
  targetKind: TargetTabKind;
  initialPaths?: string[];
  defaultPathHint: string;
  protocols: ProtocolEntryDto[];
  onClose: () => void;
  onSubmitPaths: (paths: string[], targetKind: TargetTabKind) => void;
  onSelectProtocol: (protocol: ProtocolEntryDto, targetKind: TargetTabKind) => void;
}

export function ManualPathModal({
  open,
  targetKind,
  initialPaths,
  defaultPathHint,
  protocols,
  onClose,
  onSubmitPaths,
  onSelectProtocol,
}: ManualPathModalProps) {
  const { t } = useI18n();
  const [pathsText, setPathsText] = useState("");
  const [chosenKind, setChosenKind] = useState<TargetTabKind>(targetKind);

  useEffect(() => {
    if (open) {
      setChosenKind(targetKind);
      if (initialPaths && initialPaths.length > 0) {
        setPathsText(initialPaths.join("\n"));
      } else if (defaultPathHint) {
        setPathsText(defaultPathHint);
      } else {
        setPathsText("");
      }
    }
  }, [open, targetKind, initialPaths, defaultPathHint]);

  if (!open) return null;

  function handleSubmit() {
    const paths = pathsText
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0);
    if (paths.length === 0) return;
    onClose();
    onSubmitPaths(paths, chosenKind);
  }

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
          <span className="modal-title">{t("bar.loadPopoverTitle")}</span>
          <button
            type="button"
            className="ui-btn xs"
            onClick={onClose}
            aria-label={t("common.cancel")}
          >
            ×
          </button>
        </div>
        <div
          className="modal-body"
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 8,
            }}
          >
            <span className="ws-label">{t("tabs.openAsLabel")}</span>
            <div className="segmented compact" role="group">
              <button
                type="button"
                className={chosenKind === "trace" ? "active" : ""}
                onClick={() => setChosenKind("trace")}
              >
                {t("tabs.traceTabShort")}
              </button>
              <button
                type="button"
                className={chosenKind === "compiler" ? "active" : ""}
                onClick={() => setChosenKind("compiler")}
              >
                {t("tabs.compilerTabShort")}
              </button>
            </div>
          </div>

          <div className="popover-hint" style={{ margin: 0 }}>
            {t("bar.loadPopoverHintPrefix")}
            <code>.asn</code>
            {t("bar.loadPopoverHintSuffix")}
          </div>

          <textarea
            className="popover-textarea"
            placeholder={defaultPathHint || "/path/to/MyProtocol-Module1.asn"}
            value={pathsText}
            onChange={(e) => setPathsText(e.target.value)}
            onKeyDown={(e) => {
              if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                e.preventDefault();
                handleSubmit();
              } else if (e.key === "Escape") {
                onClose();
              }
            }}
            autoFocus
          />

          {protocols.length > 0 && (
            <div className="manual-examples-row">
              <span className="ws-label">{t("protocols.libraryTitle")}:</span>
              {protocols.slice(0, 8).map((proto) => (
                <button
                  key={proto.id}
                  type="button"
                  className="ui-btn xs"
                  onClick={() => {
                    onClose();
                    onSelectProtocol(proto, chosenKind);
                  }}
                >
                  {proto.name}
                </button>
              ))}
            </div>
          )}

          <div className="popover-actions" style={{ marginTop: 2 }}>
            <button type="button" className="ui-btn xs" onClick={onClose}>
              {t("common.cancel")}
            </button>
            <button
              type="button"
              className="ui-btn xs primary"
              onClick={handleSubmit}
              disabled={pathsText.trim().length === 0}
            >
              {t("bar.compileAndLoad")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
