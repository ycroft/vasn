import { useCallback, useEffect, useMemo, useState } from "react";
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
  type HoverState,
} from "../engine/bitIndex";
import { useI18n } from "../i18n";
import { HexBitGrid } from "./HexBitGrid";
import { PayloadPanel } from "./PayloadPanel";
import { ProtocolTree } from "./ProtocolTree";

interface TraceWorkspaceProps {
  hexInput: string;
  trace: TraceResponse | null;
  decoding: boolean;
  encoding: boolean;
  encodeError: VasnApiError | null;
  onChangeHexInput: (hex: string) => void;
  onDecodeHex: (hex?: string) => Promise<void>;
  onReEncode: (format: PayloadFormat, payload: string) => Promise<void>;
  onDismissEncodeError: () => void;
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
  trace,
  decoding,
  encoding,
  encodeError,
  onChangeHexInput,
  onDecodeHex,
  onReEncode,
  onDismissEncodeError,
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

  const bitIndex = useMemo(() => (trace ? buildBitIndex(trace) : null), [trace]);

  // Reset hover/pin state when a new trace loads
  useEffect(() => {
    setHoverState(EMPTY_HOVER_STATE);
  }, [trace]);

  // Escape key clears pinned bit/node selection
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

  const diffCount = trace?.diffByteIndices.length ?? 0;

  return (
    <div className="trace-workspace">
      {/* Hex Command Strip */}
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

        {/* Live Telemetry Badges */}
        {trace && (
          <div className="telemetry-badges">
            <span className="telemetry-badge">
              {t("trace.sizeSummary", {
                bytes: trace.bytes.length,
                bits: trace.totalBits,
              })}
            </span>
            {trace.hasCompleteCoverage ? (
              <span
                className="telemetry-badge ok"
                title={t("trace.fullCoverageTitle")}
              >
                {t("trace.fullCoverage")}
              </span>
            ) : (
              <span
                className="telemetry-badge warn"
                title={t("trace.partialCoverageTitle")}
              >
                {t("trace.partialCoverage")}
              </span>
            )}
            {diffCount > 0 && (
              <span
                className="telemetry-badge warn"
                title={t("trace.diffTitle")}
              >
                {diffCount === 1
                  ? t("trace.diffSingle", { count: diffCount })
                  : t("trace.diffPlural", { count: diffCount })}
              </span>
            )}
          </div>
        )}
      </div>

      {/* Synchronized 3-Pane Layout */}
      <div className="trace-panes">
        <ProtocolTree
          trace={trace}
          bitIndex={bitIndex}
          hoverState={hoverState}
          revealNodeRequest={revealNodeRequest}
          onHoverNode={handleHoverNode}
          onSelectNode={handleSelectNode}
        />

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
          onSelectBreadcrumbNode={handleSelectBreadcrumbNode}
        />

        <PayloadPanel
          trace={trace}
          encoding={encoding}
          encodeError={encodeError}
          onReEncode={onReEncode}
          onDismissError={onDismissEncodeError}
        />
      </div>
    </div>
  );
}
