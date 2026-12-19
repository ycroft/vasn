import { useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../i18n";

interface RootComboboxProps {
  rootTypes: string[];
  selectedRoot: string;
  disabled?: boolean;
  onChangeRoot: (rootType: string) => void;
}

export function RootCombobox({
  rootTypes,
  selectedRoot,
  disabled = false,
  onChangeRoot,
}: RootComboboxProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const rootComboRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    function handleOutsideClick(e: MouseEvent) {
      if (
        rootComboRef.current &&
        !rootComboRef.current.contains(e.target as Node)
      ) {
        setOpen(false);
      }
    }
    document.addEventListener("mousedown", handleOutsideClick);
    return () => document.removeEventListener("mousedown", handleOutsideClick);
  }, [open]);

  useEffect(() => {
    if (open) {
      setTimeout(() => searchInputRef.current?.focus(), 0);
    } else {
      setSearch("");
    }
  }, [open]);

  const filteredRoots = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return rootTypes;
    return rootTypes.filter((rt) => rt.toLowerCase().includes(q));
  }, [rootTypes, search]);

  return (
    <div className="combobox" ref={rootComboRef}>
      <button
        type="button"
        className="combobox-trigger"
        onClick={() => setOpen((v) => !v)}
        disabled={disabled || rootTypes.length === 0}
        title={selectedRoot || t("bar.selectRootTitle")}
      >
        <span className="combobox-value">
          {selectedRoot || t("bar.noRootTypes")}
        </span>
        <span style={{ opacity: 0.6, fontSize: 9 }}>▾</span>
      </button>

      {open && (
        <div className="combobox-menu">
          <div className="combobox-search">
            <input
              ref={searchInputRef}
              type="text"
              className="ui-input mono"
              placeholder={t("bar.filterRootTypes", {
                count: rootTypes.length,
              })}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  setOpen(false);
                } else if (e.key === "Enter" && filteredRoots.length > 0) {
                  onChangeRoot(filteredRoots[0]);
                  setOpen(false);
                }
              }}
            />
          </div>
          <div className="combobox-list">
            {filteredRoots.length === 0 ? (
              <div className="combobox-empty">{t("bar.noMatchingTypes")}</div>
            ) : (
              filteredRoots.slice(0, 200).map((rt) => (
                <button
                  key={rt}
                  type="button"
                  className={`combobox-item ${rt === selectedRoot ? "selected" : ""}`}
                  onClick={() => {
                    onChangeRoot(rt);
                    setOpen(false);
                  }}
                >
                  <span>{rt}</span>
                  {rt === selectedRoot && <span>✓</span>}
                </button>
              ))
            )}
            {filteredRoots.length > 200 && (
              <div className="combobox-empty">
                {t("bar.showingFirstRoots", {
                  shown: 200,
                  total: filteredRoots.length,
                })}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
