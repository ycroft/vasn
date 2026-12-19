import { memo, useEffect, useRef, useState } from "react";
import type { VasnApiError } from "../api/transport";
import type { PayloadFormat, TraceResponse } from "../api/types";
import { useI18n } from "../i18n";

type PayloadTab = "json" | "jsonSpans" | "xml" | "asn1";

interface PayloadPanelProps {
  trace: TraceResponse | null;
  encoding: boolean;
  encodeError: VasnApiError | null;
  copyPayloadSeq?: number;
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
  copyPayloadSeq = 0,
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
  const copySeqRef = useRef(copyPayloadSeq);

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
  const isDirty = !isReadOnly && currentValue !== originalValue;
  const canEncode = !isReadOnly && !encoding && currentValue.trim().length > 0;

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

  useEffect(() => {
    if (copyPayloadSeq !== copySeqRef.current) {
      copySeqRef.current = copyPayloadSeq;
      void handleCopy();
    }
  });

  function handleReset() {
    if (isReadOnly) return;
    setDrafts((prev) => ({
      ...prev,
      [activeTab]: trace ? trace.formats[activeTab] : "",
    }));
    onDismissError();
  }

  async function handleReEncode() {
    if (isReadOnly || !drafts[activeTab].trim()) return;
    await onReEncode(activeTab, drafts[activeTab]);
  }

  return (
    <section className="pane" aria-label={t("payload.aria")}>
      {/* Unified 30px Pane Header with Integrated Format Tabs */}
      <div className="pane-header pane-header-tabs" role="tablist">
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

      {/* Compact 26px Action Subbar (aligned with HexBitGrid role legend strip) */}
      <div className="pane-subbar payload-actions">
        <span
          className={`payload-status ${isDirty ? "dirty" : ""}`}
          title={
            isReadOnly
              ? t("payload.statusReadOnly")
              : !trace
                ? currentValue.trim()
                  ? t("payload.statusReadyEncode")
                  : t("payload.statusEmpty")
                : isDirty
                  ? t("payload.statusDirty")
                  : t("payload.statusSynced")
          }
        >
          {isReadOnly
            ? t("payload.statusReadOnly")
            : !trace
              ? currentValue.trim()
                ? t("payload.statusReadyEncode")
                : t("payload.statusEmpty")
              : isDirty
                ? t("payload.statusDirty")
                : t("payload.statusSynced")}
        </span>

        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 5,
            flexShrink: 0,
          }}
        >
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
                disabled={!canEncode}
                title={t("payload.reEncodeTitle")}
              >
                {encoding
                  ? t("payload.encoding")
                  : trace
                    ? t("payload.reEncode")
                    : t("payload.encodeForward")}
              </button>
            </>
          )}
        </div>
      </div>

      {/* Encode Error Banner */}
      {encodeError && (
        <div className="inline-error" role="alert">
          <div
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
            }}
          >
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

      {/* Editable Code Textarea (stays editable even when trace === null for forward encoding!) */}
      {isReadOnly && !trace ? (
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
            placeholder={
              !isReadOnly ? t("payload.forwardPlaceholder") : undefined
            }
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
