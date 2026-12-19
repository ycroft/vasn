import { useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../i18n";

interface RootComboboxProps {
  rootTypes: string[];
  recommendedRoots?: string[];
  selectedRoot: string;
  disabled?: boolean;
  onChangeRoot: (rootType: string) => void;
}

export function RootCombobox({
  rootTypes,
  recommendedRoots = [],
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

  const recommendedSet = useMemo(
    () => new Set(recommendedRoots),
    [recommendedRoots],
  );

  const validRecommended = useMemo(
    () => recommendedRoots.filter((r) => rootTypes.includes(r)),
    [recommendedRoots, rootTypes],
  );

  const remainingTypes = useMemo(
    () => rootTypes.filter((r) => !recommendedSet.has(r)),
    [rootTypes, recommendedSet],
  );

  const filteredRoots = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return [];
    const recMatches = validRecommended.filter((rt) =>
      rt.toLowerCase().includes(q),
    );
    const otherMatches = remainingTypes.filter((rt) =>
      rt.toLowerCase().includes(q),
    );
    return [...recMatches, ...otherMatches];
  }, [validRecommended, remainingTypes, search]);

  const hasSearch = search.trim().length > 0;
  const isSelectedRecommended = recommendedSet.has(selectedRoot);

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
          {isSelectedRecommended && (
            <span className="root-star-inline" aria-hidden="true">
              ★{" "}
            </span>
          )}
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
                } else if (e.key === "Enter") {
                  const first = hasSearch
                    ? filteredRoots[0]
                    : (validRecommended[0] ?? remainingTypes[0]);
                  if (first) {
                    onChangeRoot(first);
                    setOpen(false);
                  }
                }
              }}
            />
          </div>
          <div className="combobox-list">
            {hasSearch ? (
              filteredRoots.length === 0 ? (
                <div className="combobox-empty">{t("bar.noMatchingTypes")}</div>
              ) : (
                <>
                  {filteredRoots.slice(0, 200).map((rt) => (
                    <button
                      key={rt}
                      type="button"
                      className={`combobox-item ${rt === selectedRoot ? "selected" : ""}`}
                      onClick={() => {
                        onChangeRoot(rt);
                        setOpen(false);
                      }}
                    >
                      <span>
                        {recommendedSet.has(rt) && (
                          <span className="root-star-inline" aria-hidden="true">
                            ★{" "}
                          </span>
                        )}
                        {rt}
                      </span>
                      {rt === selectedRoot && <span>✓</span>}
                    </button>
                  ))}
                  {filteredRoots.length > 200 && (
                    <div className="combobox-empty">
                      {t("bar.showingFirstRoots", {
                        shown: 200,
                        total: filteredRoots.length,
                      })}
                    </div>
                  )}
                </>
              )
            ) : (
              <>
                {validRecommended.length > 0 && (
                  <>
                    <div className="combobox-group-label recommended">
                      ★ {t("bar.recommendedRootsGroup")} ({validRecommended.length})
                    </div>
                    {validRecommended.map((rt) => (
                      <button
                        key={`rec-${rt}`}
                        type="button"
                        className={`combobox-item is-recommended ${rt === selectedRoot ? "selected" : ""}`}
                        onClick={() => {
                          onChangeRoot(rt);
                          setOpen(false);
                        }}
                      >
                        <span>{rt}</span>
                        {rt === selectedRoot && <span>✓</span>}
                      </button>
                    ))}
                  </>
                )}

                {remainingTypes.length > 0 && (
                  <>
                    <div className="combobox-group-label">
                      {t("bar.allExportedTypesGroup")} ({remainingTypes.length})
                    </div>
                    {remainingTypes.slice(0, 200).map((rt) => (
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
                    ))}
                    {remainingTypes.length > 200 && (
                      <div className="combobox-empty">
                        {t("bar.showingFirstRoots", {
                          shown: 200,
                          total: remainingTypes.length,
                        })}
                      </div>
                    )}
                  </>
                )}
              </>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
