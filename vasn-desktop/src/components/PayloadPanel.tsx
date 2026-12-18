import { memo, useEffect, useState } from "react";
import type { VasnApiError } from "../api/transport";
import type { PayloadFormat, TraceResponse } from "../api/types";
import { useI18n } from "../i18n";

type PayloadTab = "json" | "jsonSpans" | "xml" | "asn1";

interface PayloadPanelProps {
  trace: TraceResponse | null;
  encoding: boolean;
  encodeError: VasnApiError | null;
  onReEncode: (format: PayloadFormat, payload: string) => Promise<void>;
  onDismissError: () => void;
}

const TAB_DEFS: { id: PayloadTab; label: string; editable: boolean }[] = [
  { id: "json", label: "VASN-JSON", editable: true },
  { id: "jsonSpans", label: "JSON+Spans", editable: false },
  { id: "xml", label: "XML", editable: true },
  { id: "asn1", label: "ASN.1", editable: true },
];

export const PayloadPanel = memo(function PayloadPanel({
  trace,
  encoding,
  encodeError,
  onReEncode,
  onDismissError,
}: PayloadPanelProps) {
  const { t } = useI18n();
  const [activeTab, setActiveTab] = useState<PayloadTab>("json");
  const [drafts, setDrafts] = useState<Record<PayloadFormat, string>>({
    json: "",
    xml: "",
    asn1: "",
  });
  const [copied, setCopied] = useState(false);

  // Sync drafts whenever a fresh trace comes back from decode or encode_and_trace
  useEffect(() => {
    if (!trace) {
      setDrafts({ json: "", xml: "", asn1: "" });
      return;
    }
    setDrafts({
      json: trace.formats.json,
      xml: trace.formats.xml,
      asn1: trace.formats.asn1,
    });
  }, [trace]);

  const isReadOnly = activeTab === "jsonSpans";
  const currentValue =
    activeTab === "jsonSpans"
      ? (trace?.formats.jsonSpans ?? "")
      : drafts[activeTab];

  const originalValue = trace ? trace.formats[activeTab] : "";
  const isDirty = !isReadOnly && trace !== null && currentValue !== originalValue;

  async function handleCopy() {
    if (!currentValue) return;
    try {
      await navigator.clipboard.writeText(currentValue);
      setCopied(true);
      setTimeout(() => setCopied(false), 1400);
    } catch {
      // Clipboard may be unavailable in headless browser
    }
  }

  function handleReset() {
    if (!trace || isReadOnly) return;
    setDrafts((prev) => ({
      ...prev,
      [activeTab]: trace.formats[activeTab],
    }));
    onDismissError();
  }

  async function handleReEncode() {
    if (!trace || isReadOnly) return;
    await onReEncode(activeTab, drafts[activeTab]);
  }

  return (
    <section className="pane" aria-label={t("payload.aria")}>
      {/* Format Tabs */}
      <div className="tab-strip" role="tablist">
        {TAB_DEFS.map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            aria-selected={activeTab === tab.id}
            className={`tab-btn ${activeTab === tab.id ? "active" : ""}`}
            onClick={() => {
              setActiveTab(tab.id);
              onDismissError();
            }}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {/* Action Bar */}
      <div className="payload-actions">
        <span className={`payload-status ${isDirty ? "dirty" : ""}`}>
          {!trace
            ? t("payload.statusEmpty")
            : isReadOnly
              ? t("payload.statusReadOnly")
              : isDirty
                ? t("payload.statusDirty")
                : t("payload.statusSynced")}
        </span>

        <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
          <button
            type="button"
            className="ui-btn xs"
            onClick={() => void handleCopy()}
            disabled={!currentValue}
          >
            {copied ? t("common.copied") : t("common.copy")}
          </button>

          {!isReadOnly && (
            <>
              <button
                type="button"
                className="ui-btn xs"
                onClick={handleReset}
                disabled={!isDirty || encoding}
              >
                {t("common.reset")}
              </button>
              <button
                type="button"
                className="ui-btn xs primary"
                onClick={() => void handleReEncode()}
                disabled={!trace || encoding}
                title={t("payload.reEncodeTitle")}
              >
                {encoding ? t("payload.encoding") : t("payload.reEncode")}
              </button>
            </>
          )}
        </div>
      </div>

      {/* Encode Error Banner */}
      {encodeError && (
        <div className="inline-error" role="alert">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span className="inline-error-msg">
              [{encodeError.code}] {encodeError.message}
            </span>
            <button
              type="button"
              className="ui-btn xs"
              onClick={onDismissError}
              aria-label={t("common.dismissError")}
            >
              ×
            </button>
          </div>
          {encodeError.detail && (
            <div className="inline-error-detail">{encodeError.detail}</div>
          )}
        </div>
      )}

      {/* Code Textarea */}
      {!trace ? (
        <div className="empty-state">
          <div className="empty-state-title">{t("payload.emptyTitle")}</div>
          <div>{t("payload.emptyHint")}</div>
        </div>
      ) : (
        <div className="payload-editor-wrap">
          <textarea
            className="payload-textarea"
            spellCheck={false}
            readOnly={isReadOnly}
            value={currentValue}
            onChange={(e) => {
              if (isReadOnly) return;
              const val = e.target.value;
              setDrafts((prev) => ({ ...prev, [activeTab]: val }));
            }}
            onKeyDown={(e) => {
              if (
                !isReadOnly &&
                (e.metaKey || e.ctrlKey) &&
                e.key === "Enter"
              ) {
                e.preventDefault();
                void handleReEncode();
              }
            }}
            aria-label={t("payload.editorAria", { format: activeTab })}
          />
        </div>
      )}
    </section>
  );
});
