import type { BitIndex, HoverState } from "../engine/bitIndex";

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
  if (!bitIndex || bitIndex.totalBits === 0) {
    return (
      <div className="bit-inspector-bar">
        <div className="inspector-idle">
          <span>Hover or click any bit cell to inspect exact ASN.1 provenance.</span>
          <span style={{ fontFamily: "var(--font-mono)" }}>0 bits</span>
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
          <span className="inspector-idle-hint">
            Hover any bit, hex byte, or tree node to inspect X.691 provenance ·
            Click to pin · Esc to clear
          </span>
          <span className="inspector-idle-summary">
            {bitIndex.totalBytes} B · {bitIndex.totalBits} bits ·{" "}
            {bitIndex.spans.length} spans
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
          Bit #{info.bitOffset} (Byte {info.byteIdx} · b{info.bitInByte})
        </span>

        {span ? (
          <>
            <span className={`inspector-role-badge role-${span.roleGroup}`}>
              <span>{span.roleLabel}</span>
              {span.x691Clause && (
                <span className="inspector-clause">{span.x691Clause}</span>
              )}
            </span>
            <span className="inspector-span-range">
              Span [{span.startBit}..{spanEnd}) ({span.bitLen}{" "}
              {span.bitLen === 1 ? "bit" : "bits"})
            </span>
          </>
        ) : (
          <span className="inspector-role-badge role-padding">
            Uncovered Bit
          </span>
        )}
      </div>

      <div className="inspector-bottom-row">
        <div className="inspector-breadcrumb" title="ASN.1 node hierarchy">
          {info.breadcrumbPath.length > 0 ? (
            info.breadcrumbPath.map((node, i) => {
              const isLast = i === info.breadcrumbPath.length - 1;
              return (
                <span key={node.id} style={{ display: "inline-flex", alignItems: "center", gap: 3 }}>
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
            <span style={{ color: "var(--text-muted)" }}>No owning node</span>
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
