import { useEffect, useMemo, useRef, useState } from "react";
import type { SpanRoleGroup } from "../api/types";
import {
  type BitIndex,
  CODE_TO_ROLE_GROUP,
  DIAG_SEV_ERROR,
  DIAG_SEV_WARN,
  hasPinnedSelection,
  type HoverState,
  ROLE_GROUP_TO_CODE,
  ROLE_LEGEND_ITEMS,
} from "../engine/bitIndex";
import { type TranslationKey, useI18n } from "../i18n";

const ROW_HEIGHT = 28;
const OVERSCAN = 15;

export type GridDisplayMode = "both" | "hex" | "bits";

interface HexBitGridProps {
  bitIndex: BitIndex | null;
  hoverState: HoverState;
  scrollToBitRequest: { bitOffset: number; seq: number } | null;
  onHoverBit: (bitOffset: number | null) => void;
  onPinBit: (bitOffset: number) => void;
  onHoverByte: (byteIdx: number | null) => void;
  onToggleRoleGroup: (group: SpanRoleGroup) => void;
  onHoverRoleGroup: (group: SpanRoleGroup | null) => void;
  onClearPin: () => void;
}

export function HexBitGrid({
  bitIndex,
  hoverState,
  scrollToBitRequest,
  onHoverBit,
  onPinBit,
  onHoverByte,
  onToggleRoleGroup,
  onHoverRoleGroup,
  onClearPin,
}: HexBitGridProps) {
  const { t } = useI18n();
  const [bytesPerRow, setBytesPerRow] = useState<4 | 8 | 16>(() =>
    typeof window !== "undefined" && window.innerWidth <= 1440 ? 4 : 8,
  );
  const [displayMode, setDisplayMode] = useState<GridDisplayMode>("both");
  const scrollRef = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(460);

  // Reset scroll position whenever PDU or row stride changes to avoid stale scrollTop
  useEffect(() => {
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
    }
    setScrollTop(0);
  }, [bitIndex, bytesPerRow]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => setViewportHeight(el.clientHeight || 460);
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Scroll to target bit when a tree node is clicked
  useEffect(() => {
    if (!scrollToBitRequest || !scrollRef.current || !bitIndex) return;
    const byteIdx = scrollToBitRequest.bitOffset >>> 3;
    const rowIdx = Math.floor(byteIdx / bytesPerRow);
    const el = scrollRef.current;
    const rowTop = rowIdx * ROW_HEIGHT;
    const rowBottom = rowTop + ROW_HEIGHT;
    if (rowTop < el.scrollTop || rowBottom > el.scrollTop + el.clientHeight) {
      const target = Math.max(0, rowTop - Math.floor(el.clientHeight / 3));
      el.scrollTop = target;
      setScrollTop(target);
    }
  }, [scrollToBitRequest, bytesPerRow, bitIndex]);

  const totalBytes = bitIndex?.totalBytes ?? 0;
  const totalRows = Math.ceil(totalBytes / bytesPerRow);
  const totalHeight = totalRows * ROW_HEIGHT;

  const startRow = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN);
  const endRow = Math.min(
    totalRows,
    Math.ceil((scrollTop + viewportHeight) / ROW_HEIGHT) + OVERSCAN,
  );
  const safeStartRow = Math.min(startRow, endRow);

  const isPinned = hasPinnedSelection(hoverState);

  // Active highlight targets (strict selection-lock handled in bitIndex)
  const activeBit = bitIndex?.getActiveBit(hoverState) ?? null;
  const activeSpan = bitIndex?.getActiveSpan(hoverState) ?? null;
  const activeSpanIndex = activeSpan ? activeSpan.index : -1;
  const activeNodeId = bitIndex?.getActiveNodeId(hoverState) ?? null;

  // Build set of highlighted nodes (activeNodeId + its descendants when a container is active)
  const highlightedNodeSet = useMemo(() => {
    if (!bitIndex || activeNodeId === null) return null;
    const set = new Set<number>([activeNodeId]);
    const stack = [activeNodeId];
    while (stack.length > 0) {
      const nid = stack.pop()!;
      const node = bitIndex.nodeById[nid];
      if (!node) continue;
      for (const childId of node.children) {
        if (!set.has(childId)) {
          set.add(childId);
          stack.push(childId);
        }
      }
    }
    return set;
  }, [bitIndex, activeNodeId]);

  // Spans touched by hovered hex byte — suppressed when a selection is locked
  const hoveredByteSpanSet = useMemo(() => {
    if (isPinned || !bitIndex || hoverState.hoveredByteIdx === null) return null;
    const spans = bitIndex.spansInByte(hoverState.hoveredByteIdx);
    if (spans.length === 0) return null;
    return new Set(spans.map((s) => s.index));
  }, [isPinned, bitIndex, hoverState.hoveredByteIdx]);

  // Emphasized role group (hovered pill takes temporary precedence over sticky clicked pill)
  const emphasizedRoleGroup =
    hoverState.hoveredRoleGroup ?? hoverState.activeRoleGroup;
  const emphasizedRoleCode = emphasizedRoleGroup
    ? ROLE_GROUP_TO_CODE[emphasizedRoleGroup]
    : 0;

  const pinnedNodeLabel =
    hoverState.pinnedNodeId !== null && bitIndex
      ? bitIndex.nodeById[hoverState.pinnedNodeId]?.fieldName
      : null;

  return (
    <section className="pane" aria-label={t("grid.aria")}>
      {/* Unified 30px Pane Header */}
      <div className="pane-header">
        <span className="pane-title">{t("grid.title")}</span>

        <div
          className="segmented compact"
          role="group"
          aria-label={t("grid.bytesPerRowAria")}
        >
          <button
            type="button"
            className={`mono ${bytesPerRow === 4 ? "active" : ""}`}
            onClick={() => setBytesPerRow(4)}
          >
            4B
          </button>
          <button
            type="button"
            className={`mono ${bytesPerRow === 8 ? "active" : ""}`}
            onClick={() => setBytesPerRow(8)}
          >
            8B
          </button>
          <button
            type="button"
            className={`mono ${bytesPerRow === 16 ? "active" : ""}`}
            onClick={() => setBytesPerRow(16)}
          >
            16B
          </button>
        </div>

        <div
          className="segmented compact"
          role="group"
          aria-label={t("grid.displayModeAria")}
        >
          <button
            type="button"
            className={displayMode === "both" ? "active" : ""}
            onClick={() => setDisplayMode("both")}
          >
            {t("grid.modeBoth")}
          </button>
          <button
            type="button"
            className={displayMode === "hex" ? "active" : ""}
            onClick={() => setDisplayMode("hex")}
          >
            {t("grid.modeHex")}
          </button>
          <button
            type="button"
            className={displayMode === "bits" ? "active" : ""}
            onClick={() => setDisplayMode("bits")}
          >
            {t("grid.modeBits")}
          </button>
        </div>

        <div style={{ flex: 1 }} />

        {isPinned && (
          <span className="pinned-pill">
            <span>
              {hoverState.pinnedBit !== null
                ? t("grid.pinnedBit", { bit: hoverState.pinnedBit })
                : pinnedNodeLabel
                  ? t("grid.pinnedField", { field: pinnedNodeLabel })
                  : t("grid.pinnedNode", { node: hoverState.pinnedNodeId ?? 0 })}
            </span>
            <button type="button" onClick={onClearPin}>
              ×
            </button>
          </span>
        )}
      </div>

      {/* Compact Single-Line Semantic Role Legend Strip */}
      <div
        className="pane-subbar role-legend"
        role="group"
        aria-label={t("grid.roleLegendAria")}
      >
        {ROLE_LEGEND_ITEMS.map((item) => {
          const count = bitIndex?.roleCounts[item.group] ?? 0;
          const isSelected = hoverState.activeRoleGroup === item.group;
          const label = t(`roleGroup.${item.group}` as TranslationKey);
          const description = t(
            `roleGroupDesc.${item.group}` as TranslationKey,
          );
          return (
            <button
              key={item.group}
              type="button"
              className={`role-pill role-${item.group} ${isSelected ? "active" : ""}`}
              title={t("grid.rolePillTitle", { label, description, count })}
              onMouseEnter={() => onHoverRoleGroup(item.group)}
              onMouseLeave={() => onHoverRoleGroup(null)}
              onClick={() => onToggleRoleGroup(item.group)}
            >
              <span className="role-pill-swatch" />
              <span>{label}</span>
              {count > 0 && <span className="role-pill-count">{count}</span>}
            </button>
          );
        })}
        {bitIndex && bitIndex.diagnostics.some((d) => d.severity === "error") && (
          <span className="role-pill role-diag-error is-static">
            <span className="role-pill-swatch" />
            <span>{t("diag.legendError")}</span>
            <span className="role-pill-count">
              {bitIndex.diagnostics.filter((d) => d.severity === "error").length}
            </span>
          </span>
        )}
        {bitIndex && bitIndex.diagnostics.some((d) => d.severity === "warning") && (
          <span className="role-pill role-diag-warn is-static">
            <span className="role-pill-swatch" />
            <span>{t("diag.legendWarn")}</span>
            <span className="role-pill-count">
              {bitIndex.diagnostics.filter((d) => d.severity === "warning").length}
            </span>
          </span>
        )}
        {bitIndex &&
          bitIndex.totalBits > 0 &&
          bitIndex.consumedBits < bitIndex.totalBits && (
            <span className="role-pill role-unconsumed is-static">
              <span className="role-pill-swatch" />
              <span>{t("diag.legendUnconsumed")}</span>
              <span className="role-pill-count">
                {bitIndex.totalBits - bitIndex.consumedBits}b
              </span>
            </span>
          )}
      </div>

      {/* Column Header */}
      {bitIndex && totalBytes > 0 && (
        <div className="bitgrid-header">
          <span className="bitgrid-offset">OFFS</span>
          {displayMode !== "bits" && (
            <div className="hex-group">
              {Array.from({ length: bytesPerRow }, (_, i) => (
                <span
                  key={i}
                  style={{ width: 21, textAlign: "center", display: "inline-block" }}
                >
                  {i.toString(16).toUpperCase().padStart(2, "0")}
                </span>
              ))}
            </div>
          )}
          {displayMode === "both" && <span className="hex-divider" />}
          {displayMode !== "hex" && (
            <div className="bits-row-group">
              {Array.from({ length: bytesPerRow }, (_, i) => (
                <span
                  key={i}
                  style={{
                    width: 14 * 8,
                    display: "inline-flex",
                    justifyContent: "space-between",
                    padding: "0 2px",
                  }}
                >
                  <span>b7</span>
                  <span>B+{i}</span>
                  <span>b0</span>
                </span>
              ))}
            </div>
          )}
        </div>
      )}

      {/* Virtualized Rows */}
      {!bitIndex || totalBytes === 0 ? (
        <div className="empty-state">
          <div className="empty-state-title">{t("grid.emptyTitle")}</div>
          <div>{t("grid.emptyHint")}</div>
        </div>
      ) : (
        <div
          ref={scrollRef}
          className="virtual-scroll"
          onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
          onMouseLeave={() => {
            onHoverBit(null);
            onHoverByte(null);
          }}
        >
          <div className="virtual-spacer" style={{ height: totalHeight }}>
            {Array.from({ length: endRow - safeStartRow }, (_, offset) => {
              const rowIdx = safeStartRow + offset;
              const rowByteStart = rowIdx * bytesPerRow;

              return (
                <div
                  key={rowIdx}
                  className={`bitgrid-row ${rowIdx % 2 === 1 ? "bitgrid-row-alt" : ""}`}
                  style={{ top: rowIdx * ROW_HEIGHT }}
                >
                  <span className="bitgrid-offset">
                    {rowByteStart.toString(16).toUpperCase().padStart(4, "0")}:
                  </span>

                  {/* Hex Byte Cells */}
                  {displayMode !== "bits" && (
                    <div className="hex-group">
                      {Array.from({ length: bytesPerRow }, (_, col) => {
                        const byteIdx = rowByteStart + col;
                        if (byteIdx >= totalBytes) {
                          return (
                            <span
                              key={col}
                              className="hex-cell is-placeholder"
                              aria-hidden="true"
                            >
                              00
                            </span>
                          );
                        }

                        const byteVal = bitIndex.bytes[byteIdx] ?? 0;
                        const isDiff = bitIndex.diffByteFlags[byteIdx] === 1;

                        let byteMatchesActiveSpan = false;
                        let byteMatchesNode = false;
                        let byteHasSpan = false;
                        let byteDiagSev = 0;
                        let byteDiagIdx = -1;
                        const bStart = byteIdx * 8;
                        const bEnd = Math.min(bStart + 8, bitIndex.totalBits);
                        for (let b = bStart; b < bEnd; b++) {
                          const sIdx = bitIndex.spanOfBit[b];
                          if (sIdx >= 0) byteHasSpan = true;
                          if (
                            (activeSpanIndex >= 0 && sIdx === activeSpanIndex) ||
                            (hoveredByteSpanSet && hoveredByteSpanSet.has(sIdx))
                          ) {
                            byteMatchesActiveSpan = true;
                          }
                          const nId = bitIndex.nodeOfBit[b];
                          if (highlightedNodeSet && highlightedNodeSet.has(nId)) {
                            byteMatchesNode = true;
                          }
                          const dSev = bitIndex.diagSeverityOfBit[b];
                          if (dSev > byteDiagSev) {
                            byteDiagSev = dSev;
                            byteDiagIdx = bitIndex.diagIndexOfBit[b];
                          }
                        }

                        const isUnconsumedByte =
                          !byteHasSpan &&
                          byteDiagSev === 0 &&
                          bitIndex.consumedBits < bitIndex.totalBits &&
                          bStart >= bitIndex.consumedBits;
                        const isHoveredByte =
                          !isPinned && hoverState.hoveredByteIdx === byteIdx;
                        const hexCls = [
                          "hex-cell",
                          isDiff ? "is-diff" : "",
                          byteDiagSev === DIAG_SEV_ERROR
                            ? "is-diag-error"
                            : byteDiagSev === DIAG_SEV_WARN
                              ? "is-diag-warn"
                              : isUnconsumedByte
                                ? "is-unconsumed"
                                : "",
                          byteMatchesActiveSpan || isHoveredByte
                            ? "is-active"
                            : byteMatchesNode
                              ? "is-node-match"
                              : "",
                        ]
                          .filter(Boolean)
                          .join(" ");

                        const hexPair = byteVal
                          .toString(16)
                          .toUpperCase()
                          .padStart(2, "0");
                        const byteDiag =
                          byteDiagIdx >= 0
                            ? bitIndex.diagnostics[byteDiagIdx]
                            : null;
                        const byteTitle = byteDiag
                          ? t("diag.byteFaultTooltip", {
                              index: byteIdx,
                              hex: hexPair,
                              severity:
                                byteDiag.severity === "error"
                                  ? t("diag.severityError")
                                  : t("diag.severityWarning"),
                              message: byteDiag.message,
                            })
                          : isUnconsumedByte
                            ? t("diag.byteUnconsumedTooltip", {
                                index: byteIdx,
                                hex: hexPair,
                              })
                            : t("grid.byteTooltip", {
                                index: byteIdx,
                                hex: hexPair,
                              });

                        return (
                          <span
                            key={col}
                            className={hexCls}
                            onMouseEnter={() => {
                              onHoverBit(null);
                              onHoverByte(byteIdx);
                            }}
                            onClick={() => {
                              if (bStart < bitIndex.totalBits) {
                                onPinBit(bStart);
                              }
                            }}
                            title={byteTitle}
                          >
                            {hexPair}
                          </span>
                        );
                      })}
                    </div>
                  )}

                  {displayMode === "both" && <span className="hex-divider" />}

                  {/* Binary Bit-Grid Cells */}
                  {displayMode !== "hex" && (
                    <div className="bits-row-group">
                      {Array.from({ length: bytesPerRow }, (_, col) => {
                        const byteIdx = rowByteStart + col;
                        if (byteIdx >= totalBytes) return null;
                        const byteVal = bitIndex.bytes[byteIdx] ?? 0;
                        const baseBit = byteIdx * 8;

                        return (
                          <span key={col} className="byte-bits">
                            {Array.from({ length: 8 }, (_, bitCol) => {
                              const absBit = baseBit + bitCol;
                              if (absBit >= bitIndex.totalBits) return null;

                              const bitVal = (byteVal >>> (7 - bitCol)) & 1;
                              const spanIdx = bitIndex.spanOfBit[absBit];
                              const nodeId = bitIndex.nodeOfBit[absBit];
                              const roleCode = bitIndex.roleGroupOfBit[absBit];
                              const roleName = CODE_TO_ROLE_GROUP[roleCode] ?? "none";
                              const diagSev = bitIndex.diagSeverityOfBit[absBit];
                              const isUnconsumedBit =
                                spanIdx < 0 &&
                                diagSev === 0 &&
                                bitIndex.consumedBits < bitIndex.totalBits &&
                                absBit >= bitIndex.consumedBits;
                              const isStopBoundary =
                                bitIndex.status !== "ok" &&
                                bitIndex.consumedBits > 0 &&
                                bitIndex.consumedBits < bitIndex.totalBits &&
                                absBit === bitIndex.consumedBits;

                              const prevSpanIdx =
                                absBit > 0 ? bitIndex.spanOfBit[absBit - 1] : -2;
                              const nextSpanIdx =
                                absBit + 1 < bitIndex.totalBits
                                  ? bitIndex.spanOfBit[absBit + 1]
                                  : -2;

                              const isSpanStart =
                                spanIdx >= 0 && prevSpanIdx !== spanIdx;
                              const isSpanEnd =
                                spanIdx >= 0 && nextSpanIdx !== spanIdx;

                              const isActiveSpanBit =
                                (activeSpanIndex >= 0 &&
                                  spanIdx === activeSpanIndex) ||
                                (hoveredByteSpanSet !== null &&
                                  hoveredByteSpanSet.has(spanIdx));

                              const isNodeMatchBit =
                                !isActiveSpanBit &&
                                highlightedNodeSet !== null &&
                                highlightedNodeSet.has(nodeId);

                              const isDimmed =
                                emphasizedRoleCode !== 0 &&
                                roleCode !== emphasizedRoleCode;

                              const isExactBit = activeBit === absBit;

                              const bitCls = [
                                "bit-cell",
                                `role-${roleName}`,
                                isSpanStart ? "span-start" : "",
                                isSpanEnd ? "span-end" : "",
                                diagSev === DIAG_SEV_ERROR
                                  ? "is-diag-error"
                                  : diagSev === DIAG_SEV_WARN
                                    ? "is-diag-warn"
                                    : isUnconsumedBit
                                      ? "is-unconsumed"
                                      : "",
                                isStopBoundary ? "is-stop-boundary" : "",
                                isDimmed ? "is-dimmed" : "",
                                isNodeMatchBit ? "is-node-match" : "",
                                isActiveSpanBit ? "is-active-span" : "",
                                isExactBit ? "is-exact-bit" : "",
                              ]
                                .filter(Boolean)
                                .join(" ");

                              return (
                                <span
                                  key={bitCol}
                                  className={bitCls}
                                  onMouseEnter={() => {
                                    onHoverByte(null);
                                    onHoverBit(absBit);
                                  }}
                                  onClick={() => onPinBit(absBit)}
                                >
                                  {bitVal}
                                </span>
                              );
                            })}
                          </span>
                        );
                      })}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}
    </section>
  );
}
