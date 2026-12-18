import type { BitIndex, HoverState } from "../engine/bitIndex";
import { roleLabelForLocale, useI18n } from "../i18n";

interface BitInspectorBarProps {
  bitIndex: BitIndex | null;
  hoverState: HoverState;
  onSelectBreadcrumbNode: (nodeId: number) => void;
}

export function BitInspectorBar({
  bitIndex,
  hoverState,
  onSelectBreadcrumbNode,
}: BitInspectorBarProps) {
  const { locale, t } = useI18n();

  if (!bitIndex || bitIndex.totalBits === 0) {
    return (
      <div className="bit-inspector-bar">
        <div className="inspector-idle">
          <span>{t("inspector.emptyHint")}</span>
          <span style={{ fontFamily: "var(--font-mono)" }}>
            {t("inspector.zeroBits")}
          </span>
        </div>
      </div>
    );
  }

  // Determine target bit to inspect with strict hover-over-pin precedence:
  // 1) Hovered bit
  // 2) Hovered hex byte -> first bit of that byte (clamped to totalBits - 1)
  // 3) Hovered tree node -> node.startBit
  // 4) Pinned bit
  // 5) Pinned tree node -> node.startBit
  let targetBit: number | null = null;
  if (hoverState.hoveredBit !== null) {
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
    }
  } else if (hoverState.pinnedBit !== null) {
    targetBit = Math.min(Math.max(0, hoverState.pinnedBit), bitIndex.totalBits - 1);
  } else if (hoverState.pinnedNodeId !== null) {
    const node = bitIndex.nodeById[hoverState.pinnedNodeId];
    if (node) {
      targetBit = Math.min(Math.max(0, node.startBit), bitIndex.totalBits - 1);
    }
  }

  if (targetBit === null) {
    return (
      <div className="bit-inspector-bar">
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
    );
  }

  const info = bitIndex.bitSliceInfo(targetBit);
  const span = info.span;
  const spanEnd = span ? span.startBit + span.bitLen : info.bitOffset + 1;
  const binaryDisplay =
    info.rawBitsBinary.length > 40
      ? `${info.rawBitsBinary.slice(0, 40)}…`
      : info.rawBitsBinary;

  return (
    <div className="bit-inspector-bar" aria-live="polite">
      <div className="inspector-top-row">
        <span className="inspector-pos">
          {t("inspector.bitPos", {
            bit: info.bitOffset,
            byte: info.byteIdx,
            bitInByte: info.bitInByte,
          })}
        </span>

        {span ? (
          <>
            <span className={`inspector-role-badge role-${span.roleGroup}`}>
              <span>{roleLabelForLocale(span.role, locale)}</span>
              {span.x691Clause && (
                <span className="inspector-clause">{span.x691Clause}</span>
              )}
            </span>
            <span className="inspector-span-range">
              {span.bitLen === 1
                ? t("inspector.spanRangeSingle", {
                    start: span.startBit,
                    end: spanEnd,
                    len: span.bitLen,
                  })
                : t("inspector.spanRangePlural", {
                    start: span.startBit,
                    end: spanEnd,
                    len: span.bitLen,
                  })}
            </span>
          </>
        ) : (
          <span className="inspector-role-badge role-padding">
            {t("inspector.uncoveredBit")}
          </span>
        )}
      </div>

      <div className="inspector-bottom-row">
        <div
          className="inspector-breadcrumb"
          title={t("inspector.breadcrumbTitle")}
        >
          {info.breadcrumbPath.length > 0 ? (
            info.breadcrumbPath.map((node, i) => {
              const isLast = i === info.breadcrumbPath.length - 1;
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

        <div className="inspector-values">
          <span className="inspector-kv" title={info.rawBitsBinary}>
            <span className="inspector-kv-k">BIN</span>
            <span className="inspector-kv-v">{binaryDisplay || "—"}</span>
          </span>
          <span className="inspector-kv">
            <span className="inspector-kv-k">HEX</span>
            <span className="inspector-kv-v">{info.rawHex}</span>
          </span>
          <span className="inspector-kv">
            <span className="inspector-kv-k">DEC</span>
            <span className="inspector-kv-v">{info.unsignedDec}</span>
          </span>
        </div>
      </div>
    </div>
  );
}
