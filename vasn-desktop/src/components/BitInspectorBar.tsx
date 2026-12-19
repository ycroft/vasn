import {
  type BitIndex,
  formatBinarySlice,
  hasPinnedSelection,
  type HoverState,
} from "../engine/bitIndex";
import { roleLabelForLocale, useI18n } from "../i18n";

interface BitInspectorBarProps {
  bitIndex: BitIndex | null;
  hoverState: HoverState;
  onSelectBreadcrumbNode: (nodeId: number) => void;
  onClearPin: () => void;
  onCollapseDock: () => void;
}

export function BitInspectorBar({
  bitIndex,
  hoverState,
  onSelectBreadcrumbNode,
  onClearPin,
  onCollapseDock,
}: BitInspectorBarProps) {
  const { locale, t } = useI18n();
  const isLocked = hasPinnedSelection(hoverState);

  const renderDockHeader = (modeBadge: "locked" | "preview" | "idle") => (
    <div className="inspector-dock-header">
      <span className="pane-title">{t("inspector.dockTitle")}</span>
      <span className={`inspector-mode-pill mode-${modeBadge}`}>
        {modeBadge === "locked"
          ? t("inspector.modeLocked")
          : modeBadge === "preview"
            ? t("inspector.modePreview")
            : t("inspector.modeIdle")}
      </span>
      <div style={{ flex: 1 }} />
      {isLocked && (
        <button
          type="button"
          className="ui-btn xs"
          onClick={onClearPin}
          title={t("grid.clearPin")}
        >
          {t("grid.clearPin")}
        </button>
      )}
      <button
        type="button"
        className="ui-btn xs icon-compact"
        onClick={onCollapseDock}
        title={`${t("inspector.collapseDock")} (Ctrl+J)`}
        aria-label={t("inspector.collapseDock")}
      >
        ▾
      </button>
    </div>
  );

  if (!bitIndex || bitIndex.totalBits === 0) {
    return (
      <section className="bit-inspector-dock" aria-label={t("inspector.dockTitle")}>
        {renderDockHeader("idle")}
        <div className="bit-inspector-body">
          <div className="inspector-idle">
            <span>{t("inspector.emptyHint")}</span>
            <span className="mono">{t("inspector.zeroBits")}</span>
          </div>
        </div>
      </section>
    );
  }

  // Strict selection-lock precedence (Wireshark / 010 Editor):
  // 1) Pinned bit
  // 2) Pinned tree node -> node.startBit (full node range readout)
  // 3) Hovered bit (only when nothing is selected)
  // 4) Hovered hex byte -> first bit of byte
  // 5) Hovered tree node -> node.startBit
  let targetBit: number | null = null;
  let inspectedNodeOnly = false;

  if (hoverState.pinnedBit !== null) {
    targetBit = Math.min(Math.max(0, hoverState.pinnedBit), bitIndex.totalBits - 1);
  } else if (hoverState.pinnedNodeId !== null) {
    const node = bitIndex.nodeById[hoverState.pinnedNodeId];
    if (node) {
      targetBit = Math.min(Math.max(0, node.startBit), bitIndex.totalBits - 1);
      inspectedNodeOnly = true;
    }
  } else if (hoverState.hoveredBit !== null) {
    targetBit = Math.min(Math.max(0, hoverState.hoveredBit), bitIndex.totalBits - 1);
  } else if (hoverState.hoveredByteIdx !== null) {
    targetBit = Math.min(
      Math.max(0, Math.trunc(hoverState.hoveredByteIdx) * 8),
      bitIndex.totalBits - 1,
    );
  } else if (hoverState.hoveredNodeId !== null) {
    const node = bitIndex.nodeById[hoverState.hoveredNodeId];
    if (node) {
      targetBit = Math.min(Math.max(0, node.startBit), bitIndex.totalBits - 1);
      inspectedNodeOnly = true;
    }
  }

  if (targetBit === null) {
    return (
      <section className="bit-inspector-dock" aria-label={t("inspector.dockTitle")}>
        {renderDockHeader("idle")}
        <div className="bit-inspector-body">
          <div className="inspector-idle">
            <span className="inspector-idle-hint">{t("inspector.idleHint")}</span>
            <span className="inspector-idle-summary">
              {t("inspector.idleSummary", {
                bytes: bitIndex.totalBytes,
                bits: bitIndex.totalBits,
                spans: bitIndex.spans.length,
              })}
            </span>
          </div>
        </div>
      </section>
    );
  }

  const info = bitIndex.bitSliceInfo(targetBit);
  const diag = bitIndex.diagnosticForBit(targetBit);
  const isUnconsumed =
    !info.span &&
    !diag &&
    bitIndex.consumedBits < bitIndex.totalBits &&
    targetBit >= bitIndex.consumedBits;
  const selectedNodeId = isLocked
    ? hoverState.pinnedNodeId
    : hoverState.hoveredNodeId;
  const selectedNode =
    inspectedNodeOnly && selectedNodeId !== null
      ? (bitIndex.nodeById[selectedNodeId] ?? info.node)
      : info.node;
  const breadcrumbPath = selectedNode
    ? bitIndex.breadcrumbForNode(selectedNode.id)
    : info.breadcrumbPath;

  const span = info.span;
  const displayStart = inspectedNodeOnly && selectedNode
    ? selectedNode.startBit
    : (span ? span.startBit : info.bitOffset);
  const displayLen = inspectedNodeOnly && selectedNode
    ? selectedNode.bitLen
    : (span ? span.bitLen : 1);
  const displayEnd = displayStart + displayLen;

  const rawBitsBinary =
    inspectedNodeOnly && selectedNode
      ? bitIndex.extractBitsBinary(selectedNode.startBit, Math.min(selectedNode.bitLen, 256))
      : info.rawBitsBinary;
  const formattedSlice =
    inspectedNodeOnly && selectedNode
      ? formatBinarySlice(rawBitsBinary)
      : { rawHex: info.rawHex, unsignedDec: info.unsignedDec };
  const binaryDisplay =
    rawBitsBinary.length > 48
      ? `${rawBitsBinary.slice(0, 48)}…`
      : rawBitsBinary;

  return (
    <section
      className="bit-inspector-dock"
      aria-label={t("inspector.dockTitle")}
      aria-live="polite"
    >
      {renderDockHeader(isLocked ? "locked" : "preview")}

      <div className="bit-inspector-body">
        <div className="inspector-top-row">
          <span className="inspector-pos">
            {t("inspector.bitPos", {
              bit: info.bitOffset,
              byte: info.byteIdx,
              bitInByte: info.bitInByte,
            })}
          </span>

          {diag ? (
            <span
              className={`inspector-role-badge ${
                diag.severity === "error" ? "role-diag-error" : "role-diag-warn"
              }`}
              title={diag.message}
            >
              <span>
                {diag.severity === "error"
                  ? t("diag.severityError")
                  : t("diag.severityWarning")}
              </span>
              {diag.x691Clause && (
                <span className="inspector-clause">{diag.x691Clause}</span>
              )}
            </span>
          ) : span ? (
            <span className={`inspector-role-badge role-${span.roleGroup}`}>
              <span>{roleLabelForLocale(span.role, locale)}</span>
              {span.x691Clause && (
                <span className="inspector-clause">{span.x691Clause}</span>
              )}
            </span>
          ) : isUnconsumed ? (
            <span className="inspector-role-badge role-unconsumed">
              {t("diag.unconsumedBit")}
            </span>
          ) : (
            <span className="inspector-role-badge role-padding">
              {t("inspector.uncoveredBit")}
            </span>
          )}

          {isUnconsumed ? (
            <span className="inspector-span-range">
              {t("diag.unconsumedAfterStop", {
                consumed: bitIndex.consumedBits,
                delta: targetBit - bitIndex.consumedBits,
              })}
            </span>
          ) : (
            <span className="inspector-span-range">
              {displayLen === 1
                ? t("inspector.spanRangeSingle", {
                    start: displayStart,
                    end: displayEnd,
                    len: displayLen,
                  })
                : t("inspector.spanRangePlural", {
                    start: displayStart,
                    end: displayEnd,
                    len: displayLen,
                  })}
            </span>
          )}

          {diag ? (
            <span
              className={`inspector-node-summary ${
                diag.severity === "error" ? "is-err" : "is-warn"
              }`}
              title={diag.message}
            >
              {diag.message}
            </span>
          ) : selectedNode?.summary ? (
            <span className="inspector-node-summary" title={selectedNode.summary}>
              = {selectedNode.summary}
            </span>
          ) : null}

          <div style={{ flex: 1 }} />

          <div className="inspector-values">
            <span className="inspector-kv" title={rawBitsBinary}>
              <span className="inspector-kv-k">BIN</span>
              <span className="inspector-kv-v">{binaryDisplay || "—"}</span>
            </span>
            <span className="inspector-kv">
              <span className="inspector-kv-k">HEX</span>
              <span className="inspector-kv-v">{formattedSlice.rawHex}</span>
            </span>
            <span className="inspector-kv">
              <span className="inspector-kv-k">DEC</span>
              <span className="inspector-kv-v">{formattedSlice.unsignedDec}</span>
            </span>
          </div>
        </div>

        <div className="inspector-bottom-row">
          <div
            className="inspector-breadcrumb"
            title={t("inspector.breadcrumbTitle")}
          >
            {breadcrumbPath.length > 0 ? (
              breadcrumbPath.map((node, i) => {
                const isLast = i === breadcrumbPath.length - 1;
                return (
                  <span
                    key={node.id}
                    style={{ display: "inline-flex", alignItems: "center", gap: 3 }}
                  >
                    {i > 0 && <span className="breadcrumb-sep">›</span>}
                    <button
                      type="button"
                      className={`breadcrumb-btn ${isLast ? "current" : ""}`}
                      onClick={() => onSelectBreadcrumbNode(node.id)}
                    >
                      {node.fieldName}
                    </button>
                  </span>
                );
              })
            ) : (
              <span style={{ color: "var(--text-muted)" }}>
                {t("inspector.noOwningNode")}
              </span>
            )}
          </div>
        </div>
      </div>
    </section>
  );
}
