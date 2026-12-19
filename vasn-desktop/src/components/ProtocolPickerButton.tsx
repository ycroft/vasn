import { useEffect, useRef, useState } from "react";
import type { ProtocolEntryDto } from "../api/types";
import { useI18n } from "../i18n";

interface ProtocolPickerButtonProps {
  protocols: ProtocolEntryDto[];
  disabled?: boolean;
  onSelectProtocol: (protocolId: string) => void;
  onOpenSettings: () => void;
}

export function ProtocolPickerButton({
  protocols,
  disabled = false,
  onSelectProtocol,
  onOpenSettings,
}: ProtocolPickerButtonProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    function onMouseDown(e: MouseEvent) {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    }
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") setOpen(false);
    }
    document.addEventListener("mousedown", onMouseDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const builtins = protocols.filter((p) => p.sourceKind === "builtin");
  const customs = protocols.filter((p) => p.sourceKind === "custom");

  return (
    <div className="protocol-picker-wrap" ref={wrapRef}>
      <button
        type="button"
        className={`ui-btn ${open ? "active" : ""}`}
        onClick={() => setOpen((v) => !v)}
        disabled={disabled}
        aria-haspopup="menu"
        aria-expanded={open}
        title={t("protocols.pickerTitle")}
      >
        {t("protocols.pickerBtn")} ▾
      </button>

      {open && (
        <div className="menu-dropdown protocol-picker-menu" role="menu">
          {builtins.length > 0 && (
            <>
              <div className="menu-section-label">
                {t("protocols.builtinSection")}
              </div>
              {builtins.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  role="menuitem"
                  className="menu-entry"
                  onClick={() => {
                    setOpen(false);
                    onSelectProtocol(p.id);
                  }}
                >
                  <span className="menu-label">
                    {p.name}{" "}
                    <span className="menu-sub-spec">{p.spec}</span>
                  </span>
                  <span className="menu-shortcut">
                    {p.defaultRule.toUpperCase()}
                  </span>
                </button>
              ))}
            </>
          )}

          {customs.length > 0 && (
            <>
              <div className="menu-sep" />
              <div className="menu-section-label">
                {t("protocols.customSection")}
              </div>
              {customs.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  role="menuitem"
                  className="menu-entry"
                  onClick={() => {
                    setOpen(false);
                    onSelectProtocol(p.id);
                  }}
                >
                  <span className="menu-label">{p.name}</span>
                  <span className="menu-shortcut">
                    {p.defaultRule.toUpperCase()}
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
            onClick={() => {
              setOpen(false);
              onOpenSettings();
            }}
          >
            <span className="menu-label">⚙ {t("protocols.manageInSettings")}</span>
          </button>
        </div>
      )}
    </div>
  );
}
