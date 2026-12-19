import { memo, useEffect, useRef, useState } from "react";
import type { VasnApiError } from "../api/transport";
import type {
  DecodeDiagnosticDto,
  DiagnosticFrameDto,
  PayloadFormat,
  TraceResponse,
} from "../api/types";
import { useI18n } from "../i18n";

type PayloadTab = "json" | "jsonSpans" | "xml" | "asn1" | "diagnostics";

interface PayloadPanelProps {
  trace: TraceResponse | null;
  tolerant: boolean;
  activeDiagIdx: number;
  encoding: boolean;
  encodeError: VasnApiError | null;
  copyPayloadSeq?: number;
  onSetTolerant: (tolerant: boolean) => void;
  onFocusDiagnostic: (diag: DecodeDiagnosticDto, listIdx: number) => void;
  onFocusCallFrame: (frame: DiagnosticFrameDto) => void;
  onPinBit: (bitOffset: number) => void;
  onReEncode: (format: PayloadFormat, payload: string) => Promise<void>;
  onDismissError: () => void;
}

const FORMAT_TAB_DEFS: { id: Exclude<PayloadTab, "diagnostics">; label: string }[] = [
  { id: "json", label: "VASN-JSON" },
  { id: "jsonSpans", label: "JSON+Spans" },
  { id: "xml", label: "XML" },
  { id: "asn1", label: "ASN.1" },
];

function formatDiagnosticsPlainText(trace: TraceResponse): string {
  const lines: string[] = [
    `VASN Diagnostic Report — ${trace.rule.toUpperCase()} / ${trace.rootType} (${trace.mode})`,
    `Status: ${trace.status.toUpperCase()} | Consumed: ${trace.consumedBits}/${trace.totalBits} bits`,
    "",
  ];
  for (const d of trace.diagnostics) {
    lines.push(
      `[#${d.index + 1}] ${d.severity.toUpperCase()} (${d.x691Clause}) @ Bit #${d.bitOffset} (Byte ${d.byteOffset}:b${d.bitInByte})`,
    );
    lines.push(`  Message:  ${d.message}`);
    lines.push(`  Expected: ${d.expected}`);
    lines.push(`  Actual:   ${d.actual}`);
    if (d.suggestion) lines.push(`  Hint:     ${d.suggestion}`);
    if (d.path.length > 0) {
      lines.push(
        `  Path:     ${d.path.map((f) => `${f.fieldName}:${f.typeName}@${f.startBit}`).join(" > ")}`,
      );
    }
    lines.push("");
  }
  return lines.join("\n");
}

function BitMicroscope({
  bytes,
  totalBits,
  diag,
  onPinBit,
}: {
  bytes: number[];
  totalBits: number;
  diag: DecodeDiagnosticDto;
  onPinBit: (bitOffset: number) => void;
}) {
  if (bytes.length === 0 || totalBits === 0) return null;
  const clampedByte = Math.max(0, Math.min(diag.byteOffset, bytes.length - 1));
  const startByte = Math.max(0, clampedByte - 1);
  const endByte = Math.min(bytes.length, startByte + 4);
  const faultStart = Math.max(0, Math.min(diag.bitOffset, totalBits - 1));
  const faultEnd = Math.min(totalBits, faultStart + Math.max(1, diag.bitLen));

  return (
    <div className="diag-microscope" role="group">
      {Array.from({ length: endByte - startByte }, (_, i) => {
        const bIdx = startByte + i;
        const val = bytes[bIdx] ?? 0;
        const hexPair = val.toString(16).toUpperCase().padStart(2, "0");
        return (
          <div key={bIdx} className="diag-micro-byte">
            <div className="diag-micro-byte-hdr mono">
              <span>B{bIdx}</span>
              <span>0x{hexPair}</span>
            </div>
            <div className="diag-micro-bits mono">
              {Array.from({ length: 8 }, (_, bitCol) => {
                const absBit = bIdx * 8 + bitCol;
                if (absBit >= totalBits) return null;
                const bitVal = (val >>> (7 - bitCol)) & 1;
                const isFault = absBit >= faultStart && absBit < faultEnd;
                const isExact = absBit === faultStart;
                const cls = [
                  "diag-micro-bit",
                  isFault
                    ? diag.severity === "error"
                      ? "is-err"
                      : "is-warn"
                    : "",
                  isExact ? "is-exact" : "",
                ]
                  .filter(Boolean)
                  .join(" ");
                return (
                  <button
                    key={bitCol}
                    type="button"
                    className={cls}
                    title={`Bit #${absBit} (Byte ${bIdx}:b${7 - bitCol}) = ${bitVal}`}
                    onClick={() => onPinBit(absBit)}
                  >
                    {bitVal}
                  </button>
                );
              })}
            </div>
          </div>
        );
      })}
    </div>
  );
}

export const PayloadPanel = memo(function PayloadPanel({
  trace,
  tolerant,
  activeDiagIdx,
  encoding,
  encodeError,
  copyPayloadSeq = 0,
  onSetTolerant,
  onFocusDiagnostic,
  onFocusCallFrame,
  onPinBit,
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

  // Sync drafts & auto-select Diagnostics tab whenever a trace arrives with diagnostics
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
    if (trace.diagnostics.length > 0) {
      setActiveTab("diagnostics");
    } else {
      setActiveTab((prev) => (prev === "diagnostics" ? "json" : prev));
    }
  }, [trace]);

  const diagnostics = trace?.diagnostics ?? [];
  const errCount = diagnostics.filter((d) => d.severity === "error").length;
  const warnCount = diagnostics.filter((d) => d.severity === "warning").length;

  const isDiagTab = activeTab === "diagnostics";
  const isReadOnly = activeTab === "jsonSpans" || isDiagTab;
  const currentValue = isDiagTab
    ? trace
      ? formatDiagnosticsPlainText(trace)
      : ""
    : activeTab === "jsonSpans"
      ? (trace?.formats.jsonSpans ?? "")
      : drafts[activeTab];

  const originalValue =
    !isDiagTab && trace ? trace.formats[activeTab] : "";
  const isDirty = !isReadOnly && currentValue !== originalValue;
  const isPartialUnedited =
    !isDirty && Boolean(trace && trace.status !== "ok");
  const canEncode =
    !isReadOnly &&
    !encoding &&
    !isPartialUnedited &&
    currentValue.trim().length > 0;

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
      {/* Unified 30px Pane Header with Integrated Format + Diagnostics Tabs */}
      <div className="pane-header pane-header-tabs" role="tablist">
        {FORMAT_TAB_DEFS.map((tab) => (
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
        <button
          type="button"
          role="tab"
          aria-selected={isDiagTab}
          className={`tab-btn tab-btn-diag ${isDiagTab ? "active" : ""}`}
          onClick={() => {
            setActiveTab("diagnostics");
            onDismissError();
          }}
        >
          <span>{t("diag.tabLabel")}</span>
          {diagnostics.length > 0 && (
            <span
              className={`diag-tab-count ${errCount > 0 ? "is-err" : "is-warn"}`}
            >
              {diagnostics.length}
            </span>
          )}
        </button>
      </div>

      {/* Compact Action Subbar */}
      <div className="pane-subbar payload-actions">
        <span
          className={`payload-status ${isDirty ? "dirty" : ""}`}
          title={
            isDiagTab
              ? diagnostics.length > 0
                ? `${errCount > 0 ? t("diag.errorCount", { count: errCount }) : ""}${
                    errCount > 0 && warnCount > 0 ? " · " : ""
                  }${warnCount > 0 ? t("diag.warnCount", { count: warnCount }) : ""}`
                : t("diag.emptyTitle")
              : isReadOnly
                ? t("payload.statusReadOnly")
                : !trace
                  ? currentValue.trim()
                    ? t("payload.statusReadyEncode")
                    : t("payload.statusEmpty")
                  : isPartialUnedited
                    ? t("payload.statusPartial")
                    : isDirty
                      ? t("payload.statusDirty")
                      : t("payload.statusSynced")
          }
        >
          {isDiagTab
            ? diagnostics.length > 0
              ? [
                  errCount > 0 ? t("diag.errorCount", { count: errCount }) : null,
                  warnCount > 0 ? t("diag.warnCount", { count: warnCount }) : null,
                ]
                  .filter(Boolean)
                  .join(" · ")
              : t("diag.emptyTitle")
            : isReadOnly
              ? t("payload.statusReadOnly")
              : !trace
                ? currentValue.trim()
                  ? t("payload.statusReadyEncode")
                  : t("payload.statusEmpty")
                : isPartialUnedited
                  ? t("payload.statusPartial")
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
            {copied
              ? t("common.copied")
              : isDiagTab
                ? t("diag.copyReport")
                : t("common.copy")}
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

      {/* Diagnostics View OR Format Editor */}
      {isDiagTab ? (
        !trace ? (
          <div className="empty-state">
            <div className="empty-state-title">{t("diag.tabLabel")}</div>
            <div>{t("diag.emptyNoTraceHint")}</div>
          </div>
        ) : diagnostics.length === 0 ? (
          <div className="empty-state">
            <div className="empty-state-title">{t("diag.emptyTitle")}</div>
            <div>{t("diag.emptyHint")}</div>
          </div>
        ) : (
          <div className="diag-panel-scroll">
            {diagnostics.map((diag, listIdx) => {
              const isActive = listIdx === activeDiagIdx;
              const isErr = diag.severity === "error";
              return (
                <article
                  key={`${diag.index}-${diag.bitOffset}`}
                  className={`diag-card ${isErr ? "is-err" : "is-warn"} ${
                    isActive ? "is-active" : ""
                  }`}
                >
                  <div className="diag-card-header">
                    <span
                      className={`diag-sev-pill ${isErr ? "is-err" : "is-warn"}`}
                    >
                      #{listIdx + 1}{" "}
                      {isErr
                        ? t("diag.severityError")
                        : t("diag.severityWarning")}
                    </span>
                    {diag.x691Clause && (
                      <span className="diag-clause-pill mono">
                        {diag.x691Clause}
                      </span>
                    )}
                    <button
                      type="button"
                      className="diag-loc-btn mono"
                      onClick={() => onFocusDiagnostic(diag, listIdx)}
                      title={t("diag.jumpToFault")}
                    >
                      {t("diag.bitPosShort", {
                        bit: diag.bitOffset,
                        byte: diag.byteOffset,
                        bitInByte: diag.bitInByte,
                      })}
                    </button>
                    {diag.containerBounds && (
                      <span className="diag-bounds-pill mono">
                        {t("diag.containerBounds", {
                          start: diag.containerBounds[0],
                          end: diag.containerBounds[1],
                        })}
                      </span>
                    )}
                  </div>

                  <div className="diag-card-msg">{diag.message}</div>

                  <div className="diag-kv-grid">
                    <span className="diag-kv-k">{t("diag.expected")}</span>
                    <span className="diag-kv-v mono">{diag.expected}</span>
                    <span className="diag-kv-k">{t("diag.actual")}</span>
                    <span className="diag-kv-v mono">{diag.actual}</span>
                  </div>

                  {diag.suggestion && (
                    <div className="diag-suggestion">
                      <span className="diag-suggestion-label">
                        {t("diag.suggestion")}:
                      </span>{" "}
                      <span>{diag.suggestion}</span>
                    </div>
                  )}

                  {!tolerant && diag.toleratable && (
                    <div className="diag-card-actions">
                      <button
                        type="button"
                        className="ui-btn xs"
                        onClick={() => onSetTolerant(true)}
                        title={t("diag.modeTolerantTooltip")}
                      >
                        {t("diag.retryTolerant")}
                      </button>
                    </div>
                  )}

                  {trace.bytes.length > 0 && (
                    <div className="diag-subblock">
                      <div className="diag-subblock-title">
                        {t("diag.bitContext")}
                      </div>
                      <BitMicroscope
                        bytes={trace.bytes}
                        totalBits={trace.totalBits}
                        diag={diag}
                        onPinBit={onPinBit}
                      />
                    </div>
                  )}

                  {diag.path.length > 0 && (
                    <div className="diag-subblock">
                      <div className="diag-subblock-title">
                        {t("diag.callStack")}
                      </div>
                      <ol className="diag-callstack">
                        {diag.path.map((frame, fIdx) => (
                          <li key={`${frame.startBit}-${frame.fieldName}-${fIdx}`}>
                            <button
                              type="button"
                              className="diag-frame-btn"
                              onClick={() => onFocusCallFrame(frame)}
                            >
                              <span className="diag-frame-depth mono">
                                {fIdx}
                              </span>
                              <span className="diag-frame-field mono">
                                {frame.fieldName}
                              </span>
                              {frame.typeName &&
                                frame.typeName !== frame.fieldName && (
                                  <span className="diag-frame-type mono">
                                    : {frame.typeName}
                                  </span>
                                )}
                              <span className="diag-frame-kind mono">
                                {frame.typeKind}
                              </span>
                              {frame.constraint && (
                                <span className="diag-frame-constraint mono">
                                  {frame.constraint}
                                </span>
                              )}
                              <span className="diag-frame-bit mono">
                                @{frame.startBit}
                              </span>
                            </button>
                          </li>
                        ))}
                      </ol>
                    </div>
                  )}
                </article>
              );
            })}
          </div>
        )
      ) : isReadOnly && !trace ? (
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
