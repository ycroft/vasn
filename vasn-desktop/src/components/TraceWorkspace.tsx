import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { VasnApiError } from "../api/transport";
import type {
  DesktopTreeNode,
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

  useEffect(() => {
    setHoverState(EMPTY_HOVER_STATE);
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
      const label = info.node ? info.node.fieldName : `Bit #${info.bitOffset}`;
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

  const handleSelectNode = useCallback((node: DesktopTreeNode) => {
    setHoverState((prev) => ({
      ...prev,
      pinnedNodeId: node.id,
      pinnedBit: null,
    }));
    setScrollToBitRequest((prev) => ({
      bitOffset: node.startBit,
      seq: (prev?.seq ?? 0) + 1,
    }));
  }, []);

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
      const owningNodeId =
        bitIndex && bitOffset >= 0 && bitOffset < bitIndex.totalBits
          ? bitIndex.nodeOfBit[bitOffset]
          : -1;

      setHoverState((prev) => ({
        ...prev,
        pinnedBit: bitOffset,
        pinnedNodeId: owningNodeId >= 0 ? owningNodeId : null,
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
          encoding={encoding}
          encodeError={encodeError}
          copyPayloadSeq={copyPayloadSeq}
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
