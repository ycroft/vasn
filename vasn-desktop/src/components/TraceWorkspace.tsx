import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { VasnApiError } from "../api/transport";
import type {
  DecodeDiagnosticDto,
  DesktopTreeNode,
  DiagnosticFrameDto,
  PayloadFormat,
  SpanRoleGroup,
  TraceResponse,
} from "../api/types";
import {
  buildBitIndex,
  EMPTY_HOVER_STATE,
  hasPinnedSelection,
  type HoverState,
} from "../engine/bitIndex";
import { useI18n } from "../i18n";
import { BitInspectorBar } from "./BitInspectorBar";
import { HexBitGrid } from "./HexBitGrid";
import { PayloadPanel } from "./PayloadPanel";
import { ProtocolTree } from "./ProtocolTree";
import { SplitPane, type SplitPaneItem } from "./SplitPane";
import type { SelectionSummary } from "./StatusBar";

const TRACE_DEFAULT_RATIOS = [0.25, 0.52, 0.23] as const;

interface TraceWorkspaceProps {
  hexInput: string;
  hexFileName?: string | null;
  saveNotice?: string | null;
  trace: TraceResponse | null;
  tolerant: boolean;
  decoding: boolean;
  encoding: boolean;
  encodeError: VasnApiError | null;
  showTreePane: boolean;
  showPayloadPane: boolean;
  showInspectorDock: boolean;
  expandAllSeq: number;
  collapseAllSeq: number;
  clearSelectionSeq: number;
  copyPayloadSeq: number;
  resetLayoutSeq: number;
  onChangeHexInput: (hex: string) => void;
  onSetTolerant: (tolerant: boolean) => void;
  onDecodeHex: (hex?: string) => Promise<void>;
  onOpenHexFile: () => void;
  onSaveHexFile: () => void;
  onReEncode: (format: PayloadFormat, payload: string) => Promise<void>;
  onDismissEncodeError: () => void;
  onCollapseInspectorDock: () => void;
  onSelectionSummaryChange: (summary: SelectionSummary | null) => void;
}

export function formatHexPairs(raw: string): string {
  const cleaned = raw.replace(/[^0-9a-fA-F]/g, "").toUpperCase();
  if (!cleaned) return "";
  const pairs: string[] = [];
  for (let i = 0; i < cleaned.length; i += 2) {
    pairs.push(cleaned.slice(i, i + 2));
  }
  return pairs.join(" ");
}

export function TraceWorkspace({
  hexInput,
  hexFileName,
  saveNotice,
  trace,
  tolerant,
  decoding,
  encoding,
  encodeError,
  showTreePane,
  showPayloadPane,
  showInspectorDock,
  expandAllSeq,
  collapseAllSeq,
  clearSelectionSeq,
  copyPayloadSeq,
  resetLayoutSeq,
  onChangeHexInput,
  onSetTolerant,
  onDecodeHex,
  onOpenHexFile,
  onSaveHexFile,
  onReEncode,
  onDismissEncodeError,
  onCollapseInspectorDock,
  onSelectionSummaryChange,
}: TraceWorkspaceProps) {
  const { t } = useI18n();
  const [hoverState, setHoverState] = useState<HoverState>(EMPTY_HOVER_STATE);
  const [activeDiagIdx, setActiveDiagIdx] = useState<number>(0);
  const [scrollToBitRequest, setScrollToBitRequest] = useState<{
    bitOffset: number;
    seq: number;
  } | null>(null);
  const [revealNodeRequest, setRevealNodeRequest] = useState<{
    nodeId: number;
    seq: number;
  } | null>(null);
  const clearSeqRef = useRef(clearSelectionSeq);

  const bitIndex = useMemo(() => (trace ? buildBitIndex(trace) : null), [trace]);

  // Auto-focus first diagnostic when a trace arrives with errors/warnings; otherwise reset selection
  useEffect(() => {
    setActiveDiagIdx(0);
    if (!trace || trace.diagnostics.length === 0) {
      setHoverState(EMPTY_HOVER_STATE);
      return;
    }
    const first = trace.diagnostics[0];
    const clampedBit =
      trace.totalBits > 0
        ? Math.max(0, Math.min(first.bitOffset, trace.totalBits - 1))
        : null;
    setHoverState({
      ...EMPTY_HOVER_STATE,
      pinnedBit: clampedBit,
      pinnedNodeId: first.nodeId ?? null,
    });
    if (clampedBit !== null) {
      setScrollToBitRequest((prev) => ({
        bitOffset: clampedBit,
        seq: (prev?.seq ?? 0) + 1,
      }));
    }
    if (first.nodeId !== undefined && first.nodeId !== null) {
      setRevealNodeRequest((prev) => ({
        nodeId: first.nodeId!,
        seq: (prev?.seq ?? 0) + 1,
      }));
    }
  }, [trace]);

  useEffect(() => {
    if (clearSelectionSeq !== clearSeqRef.current) {
      clearSeqRef.current = clearSelectionSeq;
      setHoverState((prev) => ({
        ...prev,
        pinnedBit: null,
        pinnedNodeId: null,
        activeRoleGroup: null,
      }));
    }
  }, [clearSelectionSeq]);

  useEffect(() => {
    if (!bitIndex || bitIndex.totalBits === 0) {
      onSelectionSummaryChange(null);
      return;
    }
    const locked = hasPinnedSelection(hoverState);
    const activeNodeId = bitIndex.getActiveNodeId(hoverState);
    const activeBit = bitIndex.getActiveBit(hoverState);

    if (activeBit !== null) {
      const info = bitIndex.bitSliceInfo(activeBit);
      const span = info.span;
      const diag = bitIndex.diagnosticForBit(activeBit);
      const label = diag
        ? `${diag.severity.toUpperCase()} (${diag.x691Clause})`
        : info.node
          ? info.node.fieldName
          : `Bit #${info.bitOffset}`;
      const rangeText = span
        ? `[${span.startBit}..${span.startBit + span.bitLen}) (${span.bitLen}b) · Byte ${info.byteIdx}:b${info.bitInByte}`
        : `Bit #${info.bitOffset} (Byte ${info.byteIdx}:b${info.bitInByte})`;
      onSelectionSummaryChange({ locked, label, rangeText });
      return;
    }

    if (activeNodeId !== null) {
      const node = bitIndex.nodeById[activeNodeId];
      if (node) {
        onSelectionSummaryChange({
          locked,
          label: node.fieldName,
          rangeText: `[${node.startBit}..${node.startBit + node.bitLen}) (${node.bitLen}b)`,
        });
        return;
      }
    }

    onSelectionSummaryChange(null);
  }, [bitIndex, hoverState, onSelectionSummaryChange]);

  useEffect(() => {
    function handleKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        setHoverState((prev) =>
          prev.pinnedBit !== null ||
          prev.pinnedNodeId !== null ||
          prev.activeRoleGroup !== null
            ? {
                ...prev,
                pinnedBit: null,
                pinnedNodeId: null,
                activeRoleGroup: null,
              }
            : prev,
        );
      }
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, []);

  const handleHoverNode = useCallback((nodeId: number | null) => {
    setHoverState((prev) =>
      prev.hoveredNodeId === nodeId ? prev : { ...prev, hoveredNodeId: nodeId },
    );
  }, []);

  const handleSelectNode = useCallback(
    (node: DesktopTreeNode) => {
      if (node.isError && node.diagIndex !== undefined && node.diagIndex !== null && trace) {
        const idx = trace.diagnostics.findIndex((d) => d.index === node.diagIndex);
        if (idx >= 0) setActiveDiagIdx(idx);
      }
      setHoverState((prev) => ({
        ...prev,
        pinnedNodeId: node.id,
        pinnedBit: null,
      }));
      setScrollToBitRequest((prev) => ({
        bitOffset: node.startBit,
        seq: (prev?.seq ?? 0) + 1,
      }));
    },
    [trace],
  );

  const handleHoverBit = useCallback((bitOffset: number | null) => {
    setHoverState((prev) =>
      prev.hoveredBit === bitOffset ? prev : { ...prev, hoveredBit: bitOffset },
    );
  }, []);

  const handleHoverByte = useCallback((byteIdx: number | null) => {
    setHoverState((prev) =>
      prev.hoveredByteIdx === byteIdx
        ? prev
        : { ...prev, hoveredByteIdx: byteIdx },
    );
  }, []);

  const handlePinBit = useCallback(
    (bitOffset: number) => {
      const clampedBit =
        bitIndex && bitIndex.totalBits > 0
          ? Math.max(0, Math.min(bitOffset, bitIndex.totalBits - 1))
          : bitOffset;
      const owningNodeId =
        bitIndex && clampedBit >= 0 && clampedBit < bitIndex.totalBits
          ? bitIndex.nodeOfBit[clampedBit]
          : -1;

      setHoverState((prev) => ({
        ...prev,
        pinnedBit: clampedBit,
        pinnedNodeId: owningNodeId >= 0 ? owningNodeId : null,
      }));

      setScrollToBitRequest((prev) => ({
        bitOffset: clampedBit,
        seq: (prev?.seq ?? 0) + 1,
      }));

      if (owningNodeId >= 0) {
        setRevealNodeRequest((prev) => ({
          nodeId: owningNodeId,
          seq: (prev?.seq ?? 0) + 1,
        }));
      }
    },
    [bitIndex],
  );

  const handleFocusDiagnostic = useCallback(
    (diag: DecodeDiagnosticDto, listIdx: number) => {
      setActiveDiagIdx(listIdx);
      const clampedBit =
        trace && trace.totalBits > 0
          ? Math.max(0, Math.min(diag.bitOffset, trace.totalBits - 1))
          : null;
      setHoverState((prev) => ({
        ...prev,
        pinnedBit: clampedBit,
        pinnedNodeId: diag.nodeId ?? null,
      }));
      if (clampedBit !== null) {
        setScrollToBitRequest((prev) => ({
          bitOffset: clampedBit,
          seq: (prev?.seq ?? 0) + 1,
        }));
      }
      if (diag.nodeId !== undefined && diag.nodeId !== null) {
        setRevealNodeRequest((prev) => ({
          nodeId: diag.nodeId!,
          seq: (prev?.seq ?? 0) + 1,
        }));
      }
    },
    [trace],
  );

  const handleFocusCallFrame = useCallback(
    (frame: DiagnosticFrameDto) => {
      if (frame.nodeId !== undefined && frame.nodeId !== null) {
        setHoverState((prev) => ({
          ...prev,
          pinnedNodeId: frame.nodeId!,
          pinnedBit: null,
        }));
        setRevealNodeRequest((prev) => ({
          nodeId: frame.nodeId!,
          seq: (prev?.seq ?? 0) + 1,
        }));
      } else {
        setHoverState((prev) => ({
          ...prev,
          pinnedBit: frame.startBit,
          pinnedNodeId: null,
        }));
      }
      setScrollToBitRequest((prev) => ({
        bitOffset: frame.startBit,
        seq: (prev?.seq ?? 0) + 1,
      }));
    },
    [],
  );

  const handleSelectBreadcrumbNode = useCallback(
    (nodeId: number) => {
      if (!bitIndex) return;
      const node = bitIndex.nodeById[nodeId];
      if (!node) return;
      setHoverState((prev) => ({
        ...prev,
        pinnedNodeId: nodeId,
        pinnedBit: null,
      }));
      setRevealNodeRequest((prev) => ({
        nodeId,
        seq: (prev?.seq ?? 0) + 1,
      }));
      setScrollToBitRequest((prev) => ({
        bitOffset: node.startBit,
        seq: (prev?.seq ?? 0) + 1,
      }));
    },
    [bitIndex],
  );

  const handleToggleRoleGroup = useCallback((group: SpanRoleGroup) => {
    setHoverState((prev) => ({
      ...prev,
      activeRoleGroup: prev.activeRoleGroup === group ? null : group,
    }));
  }, []);

  const handleHoverRoleGroup = useCallback((group: SpanRoleGroup | null) => {
    setHoverState((prev) =>
      prev.hoveredRoleGroup === group
        ? prev
        : { ...prev, hoveredRoleGroup: group },
    );
  }, []);

  const handleClearPin = useCallback(() => {
    setHoverState((prev) => ({
      ...prev,
      pinnedBit: null,
      pinnedNodeId: null,
    }));
  }, []);

  const handleFormatHex = () => {
    onChangeHexInput(formatHexPairs(hexInput));
  };

  const diagnostics = trace?.diagnostics ?? [];
  const errCount = diagnostics.filter((d) => d.severity === "error").length;
  const warnCount = diagnostics.filter((d) => d.severity === "warning").length;
  const canRetryTolerant =
    !tolerant && diagnostics.some((d) => d.toleratable);
  const currentDiag = diagnostics[activeDiagIdx] ?? diagnostics[0] ?? null;
  const consumedPct =
    trace && trace.totalBits > 0
      ? Math.round((trace.consumedBits / trace.totalBits) * 100)
      : 0;

  const panes: SplitPaneItem[] = [
    {
      id: "protocol-tree",
      minSize: 200,
      visible: showTreePane,
      content: (
        <ProtocolTree
          trace={trace}
          bitIndex={bitIndex}
          hoverState={hoverState}
          revealNodeRequest={revealNodeRequest}
          expandAllSeq={expandAllSeq}
          collapseAllSeq={collapseAllSeq}
          onHoverNode={handleHoverNode}
          onSelectNode={handleSelectNode}
          onClearSelection={handleClearPin}
        />
      ),
    },
    {
      id: "hex-bit-grid",
      minSize: 320,
      visible: true,
      content: (
        <HexBitGrid
          bitIndex={bitIndex}
          hoverState={hoverState}
          scrollToBitRequest={scrollToBitRequest}
          onHoverBit={handleHoverBit}
          onPinBit={handlePinBit}
          onHoverByte={handleHoverByte}
          onToggleRoleGroup={handleToggleRoleGroup}
          onHoverRoleGroup={handleHoverRoleGroup}
          onClearPin={handleClearPin}
        />
      ),
    },
    {
      id: "payload-panel",
      minSize: 220,
      visible: showPayloadPane,
      content: (
        <PayloadPanel
          trace={trace}
          tolerant={tolerant}
          activeDiagIdx={activeDiagIdx}
          encoding={encoding}
          encodeError={encodeError}
          copyPayloadSeq={copyPayloadSeq}
          onSetTolerant={onSetTolerant}
          onFocusDiagnostic={handleFocusDiagnostic}
          onFocusCallFrame={handleFocusCallFrame}
          onPinBit={handlePinBit}
          onReEncode={onReEncode}
          onDismissError={onDismissEncodeError}
        />
      ),
    },
  ];

  return (
    <div className="trace-workspace">
      {/* Compact Wireshark-style PDU Hex Input Strip with Open & Save Stream As */}
      <div className="hex-strip">
        <span className="hex-strip-label">{t("trace.pduHex")}</span>
        <textarea
          className="hex-input-box"
          rows={1}
          spellCheck={false}
          placeholder={t("trace.hexPlaceholder")}
          value={hexInput}
          onChange={(e) => onChangeHexInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              void onDecodeHex();
            }
          }}
        />
        {hexFileName && (
          <span className="hex-file-pill mono" title={hexFileName}>
            {hexFileName}
          </span>
        )}
        {saveNotice && (
          <span className="hex-save-pill" role="status" title={saveNotice}>
            ✓ {saveNotice}
          </span>
        )}
        <button
          type="button"
          className="ui-btn"
          onClick={onOpenHexFile}
          disabled={decoding}
          title={t("trace.openHexFileTitle")}
        >
          {t("trace.openHexFile")}
        </button>
        <button
          type="button"
          className="ui-btn"
          onClick={onSaveHexFile}
          disabled={decoding || hexInput.trim().length === 0}
          title={t("trace.saveHexFileTitle")}
        >
          {t("trace.saveHexFile")}
        </button>
        <button
          type="button"
          className="ui-btn primary"
          onClick={() => void onDecodeHex()}
          disabled={decoding || hexInput.trim().length === 0}
        >
          {decoding ? t("trace.decoding") : t("trace.decode")}
        </button>
        <button
          type="button"
          className="ui-btn"
          onClick={handleFormatHex}
          disabled={hexInput.trim().length === 0}
          title={t("trace.formatHexTitle")}
        >
          {t("trace.formatHex")}
        </button>
      </div>

      {/* Compact Flat Diagnostic Summary Strip (shown on partial/failed decode or tolerant warnings) */}
      {trace && (diagnostics.length > 0 || trace.status !== "ok") && (
        <div
          className={`diag-summary-strip ${errCount > 0 || trace.status !== "ok" ? "is-err" : "is-warn"}`}
          role="status"
        >
          <span
            className={`diag-strip-status ${errCount > 0 || trace.status !== "ok" ? "is-err" : "is-warn"}`}
          >
            {trace.status === "failed"
              ? t("diag.statusFailed")
              : trace.status === "partial"
                ? t("diag.statusPartial")
                : t("diag.statusWarnings")}
          </span>

          <span className="diag-strip-counts mono">
            {[
              errCount > 0 ? t("diag.errorCount", { count: errCount }) : null,
              warnCount > 0 ? t("diag.warnCount", { count: warnCount }) : null,
            ]
              .filter(Boolean)
              .join(" · ")}
          </span>

          <span className="diag-strip-progress mono">
            {t("diag.consumedProgress", {
              consumed: trace.consumedBits,
              total: trace.totalBits,
              pct: consumedPct,
            })}
          </span>

          {currentDiag && (
            <span
              className="diag-strip-headline"
              title={`${currentDiag.x691Clause} · ${currentDiag.message}`}
            >
              <span className="mono diag-strip-clause">
                {currentDiag.x691Clause}
              </span>
              <span>
                Bit #{currentDiag.bitOffset} · {currentDiag.message}
              </span>
            </span>
          )}

          <div className="diag-strip-actions">
            {diagnostics.length > 1 && (
              <div className="diag-stepper">
                <button
                  type="button"
                  className="ui-btn xs icon-compact"
                  onClick={() => {
                    const nextIdx =
                      (activeDiagIdx - 1 + diagnostics.length) %
                      diagnostics.length;
                    handleFocusDiagnostic(diagnostics[nextIdx], nextIdx);
                  }}
                  title={t("diag.prevDiag")}
                  aria-label={t("diag.prevDiag")}
                >
                  ↑
                </button>
                <span className="mono diag-stepper-pos">
                  {activeDiagIdx + 1}/{diagnostics.length}
                </span>
                <button
                  type="button"
                  className="ui-btn xs icon-compact"
                  onClick={() => {
                    const nextIdx = (activeDiagIdx + 1) % diagnostics.length;
                    handleFocusDiagnostic(diagnostics[nextIdx], nextIdx);
                  }}
                  title={t("diag.nextDiag")}
                  aria-label={t("diag.nextDiag")}
                >
                  ↓
                </button>
              </div>
            )}

            {currentDiag && (
              <button
                type="button"
                className="ui-btn xs"
                onClick={() => handleFocusDiagnostic(currentDiag, activeDiagIdx)}
              >
                {t("diag.jumpToFault")}
              </button>
            )}

            {canRetryTolerant && (
              <button
                type="button"
                className="ui-btn xs diag-retry-btn"
                onClick={() => onSetTolerant(true)}
                title={t("diag.modeTolerantTooltip")}
              >
                {t("diag.retryTolerant")}
              </button>
            )}
          </div>
        </div>
      )}

      {/* Synchronized Resizable 3-Pane Split Layout */}
      <SplitPane
        direction="horizontal"
        storageKey="vasn-split-trace-v2"
        defaultRatios={TRACE_DEFAULT_RATIOS}
        panes={panes}
        resetSeq={resetLayoutSeq}
        className="trace-panes-split"
      />

      {/* Full-Width Collapsible X.691 Bit Provenance Inspector Dock */}
      {showInspectorDock && (
        <BitInspectorBar
          bitIndex={bitIndex}
          hoverState={hoverState}
          onSelectBreadcrumbNode={handleSelectBreadcrumbNode}
          onClearPin={handleClearPin}
          onCollapseDock={onCollapseInspectorDock}
        />
      )}
    </div>
  );
}
