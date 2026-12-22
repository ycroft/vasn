import { useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../i18n";

export interface RootCandidateMeta {
  module: string;
  kind: string;
}

interface RootPickerModalProps {
  open: boolean;
  rootTypes: string[];
  recommendedRoots: string[];
  typeMetaMap: Map<string, RootCandidateMeta>;
  selectedRoots: string[];
  onApply: (nextRoots: string[]) => void;
  onClose: () => void;
}

const MAX_RENDERED_ITEMS = 300;

export function RootPickerModal({
  open,
  rootTypes,
  recommendedRoots,
  typeMetaMap,
  selectedRoots,
  onApply,
  onClose,
}: RootPickerModalProps) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [draft, setDraft] = useState<string[]>([]);
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setDraft([...selectedRoots]);
    window.setTimeout(() => searchRef.current?.focus(), 0);
  }, [open, selectedRoots]);

  useEffect(() => {
    if (!open) return;
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  const recommendedSet = useMemo(
    () => new Set(recommendedRoots),
    [recommendedRoots],
  );
  const draftSet = useMemo(() => new Set(draft), [draft]);

  const orderedCandidates = useMemo(() => {
    const seen = new Set<string>();
    const list: string[] = [];
    for (const r of recommendedRoots) {
      if (rootTypes.includes(r) && !seen.has(r)) {
        seen.add(r);
        list.push(r);
      }
    }
    for (const r of rootTypes) {
      if (!seen.has(r)) {
        seen.add(r);
        list.push(r);
      }
    }
    return list;
  }, [rootTypes, recommendedRoots]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return orderedCandidates;
    const matched = orderedCandidates.filter((name) => {
      if (name.toLowerCase().includes(q)) return true;
      const meta = typeMetaMap.get(name);
      return meta ? meta.module.toLowerCase().includes(q) : false;
    });
    matched.sort((a, b) => {
      const al = a.toLowerCase();
      const bl = b.toLowerCase();
      const aRank = al === q ? 0 : al.startsWith(q) ? 1 : al.includes(q) ? 2 : 3;
      const bRank = bl === q ? 0 : bl.startsWith(q) ? 1 : bl.includes(q) ? 2 : 3;
      if (aRank !== bRank) return aRank - bRank;
      const aRec = recommendedSet.has(a) ? 0 : 1;
      const bRec = recommendedSet.has(b) ? 0 : 1;
      if (aRec !== bRec) return aRec - bRec;
      return a.localeCompare(b);
    });
    return matched;
  }, [orderedCandidates, query, typeMetaMap, recommendedSet]);

  const visibleItems = useMemo(
    () => filtered.slice(0, MAX_RENDERED_ITEMS),
    [filtered],
  );
  const hiddenCount = Math.max(0, filtered.length - visibleItems.length);

  if (!open) return null;

  function toggleType(name: string) {
    setDraft((prev) =>
      prev.includes(name) ? prev.filter((x) => x !== name) : [...prev, name],
    );
  }

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t("compiler.rootPickerTitle")}
      onClick={onClose}
    >
      <div
        className="modal-card root-picker-modal"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-header">
          <span className="modal-title">{t("compiler.rootPickerTitle")}</span>
          <button
            type="button"
            className="ui-btn xs"
            onClick={onClose}
            aria-label={t("common.dismiss")}
          >
            ×
          </button>
        </div>

        <div className="root-picker-search-bar">
          <input
            ref={searchRef}
            type="text"
            className="ui-input mono root-picker-search-input"
            placeholder={t("compiler.rootPickerSearchPlaceholder")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <span className="root-picker-match-count mono">
            {filtered.length}
          </span>
        </div>

        <div className="root-picker-list" role="listbox" aria-multiselectable="true">
          {visibleItems.length === 0 ? (
            <div className="root-picker-empty">{t("compiler.rootPickerEmpty")}</div>
          ) : (
            visibleItems.map((name) => {
              const checked = draftSet.has(name);
              const isRec = recommendedSet.has(name);
              const meta = typeMetaMap.get(name);
              return (
                <label
                  key={name}
                  className={`root-picker-item ${checked ? "is-checked" : ""}`}
                >
                  <input
                    type="checkbox"
                    checked={checked}
                    onChange={() => toggleType(name)}
                  />
                  <span className="root-picker-name mono">{name}</span>
                  {isRec && (
                    <span className="root-picker-rec-tag">
                      {t("compiler.rootPickerCandidateTag")}
                    </span>
                  )}
                  <span className="root-picker-meta mono">
                    {meta?.module || ""}
                  </span>
                </label>
              );
            })
          )}
          {hiddenCount > 0 && (
            <div className="root-picker-more">
              {t("compiler.rootPickerMoreHint", { count: hiddenCount })}
            </div>
          )}
        </div>

        <div className="modal-footer root-picker-footer">
          <span className="root-picker-selected-summary mono">
            {t("compiler.rootPickerSelectedCount", { count: draft.length })}
          </span>
          <div style={{ flex: 1 }} />
          {draft.length > 0 && (
            <button
              type="button"
              className="ui-btn xs"
              onClick={() => setDraft([])}
            >
              {t("compiler.rootsClear")}
            </button>
          )}
          <button type="button" className="ui-btn xs" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button
            type="button"
            className="ui-btn xs primary"
            onClick={() => {
              onApply(draft);
              onClose();
            }}
          >
            {t("compiler.rootPickerConfirm")}
          </button>
        </div>
      </div>
    </div>
  );
}
