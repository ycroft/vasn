import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DesktopTreeNode, SpanRoleGroup, TraceResponse } from "../api/types";
import type { BitIndex, HoverState } from "../engine/bitIndex";
import { type TranslationKey, useI18n } from "../i18n";

const ROW_HEIGHT = 28;
const OVERSCAN = 15;

interface ProtocolTreeProps {
  trace: TraceResponse | null;
  bitIndex: BitIndex | null;
  hoverState: HoverState;
  revealNodeRequest: { nodeId: number; seq: number } | null;
  onHoverNode: (nodeId: number | null) => void;
  onSelectNode: (node: DesktopTreeNode) => void;
}

const OVERHEAD_TAG_MAP: Partial<Record<SpanRoleGroup, string>> = {
  extension: "EXT",
  preamble: "OPT",
  choice: "CHC",
  length: "LEN",
  padding: "PAD",
};

export function ProtocolTree({
  trace,
  bitIndex,
  hoverState,
  revealNodeRequest,
  onHoverNode,
  onSelectNode,
}: ProtocolTreeProps) {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState<Set<number>>(() => new Set());
  const [search, setSearch] = useState("");
  const scrollRef = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(500);

  // Initialize expansion to depth <= 2 when a new trace arrives
  useEffect(() => {
    if (!trace) {
      setExpanded(new Set());
      return;
    }
    const next = new Set<number>();
    for (const node of trace.nodes) {
      if (node.children.length > 0 && node.depth <= 2) {
        next.add(node.id);
      }
    }
    setExpanded(next);
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
      setScrollTop(0);
    }
  }, [trace]);

  // Track viewport height via ResizeObserver
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => setViewportHeight(el.clientHeight || 500);
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Precompute overhead badges owned directly by each node
  const overheadByNode = useMemo(() => {
    const map = new Map<number, SpanRoleGroup[]>();
    if (!trace) return map;
    const spans = trace.spans;
    for (const node of trace.nodes) {
      if (node.ownSpanIndices.length === 0) continue;
      const groups: SpanRoleGroup[] = [];
      for (const sIdx of node.ownSpanIndices) {
        const sp = spans[sIdx];
        if (!sp || sp.roleGroup === "value") continue;
        if (!groups.includes(sp.roleGroup)) {
          groups.push(sp.roleGroup);
        }
      }
      if (groups.length > 0) {
        map.set(node.id, groups);
      }
    }
    return map;
  }, [trace]);

  // Search matching set (includes matching nodes and all their ancestors)
  const searchVisibleIds = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q || !trace || !bitIndex) return null;
    const visible = new Set<number>();
    for (const node of trace.nodes) {
      const hay =
        `${node.fieldName} ${node.typeName} ${node.kind} ${node.summary}`.toLowerCase();
      if (hay.includes(q)) {
        visible.add(node.id);
        const ancestors = bitIndex.ancestorsOfNode[node.id] ?? [];
        for (const a of ancestors) visible.add(a);
      }
    }
    return visible;
  }, [search, trace, bitIndex]);

  // Flatten visible tree rows in DFS order
  const flatNodes = useMemo(() => {
    if (!trace || !bitIndex || trace.nodes.length === 0) return [];
    const result: DesktopTreeNode[] = [];
    const root = bitIndex.nodeById[trace.rootNodeId] ?? trace.nodes[0];
    if (!root) return [];

    const stack: DesktopTreeNode[] = [root];
    const isSearching = searchVisibleIds !== null;

    while (stack.length > 0) {
      const node = stack.pop()!;
      if (searchVisibleIds && !searchVisibleIds.has(node.id)) {
        continue;
      }
      result.push(node);

      if (
        node.children.length > 0 &&
        (isSearching || expanded.has(node.id))
      ) {
        for (let i = node.children.length - 1; i >= 0; i--) {
          const child = bitIndex.nodeById[node.children[i]];
          if (child) stack.push(child);
        }
      }
    }
    return result;
  }, [trace, bitIndex, expanded, searchVisibleIds]);

  // Auto-expand ancestors and scroll owning node into view when a bit is clicked in HexBitGrid
  useEffect(() => {
    if (!revealNodeRequest || !bitIndex) return;
    const { nodeId } = revealNodeRequest;
    const ancestors = bitIndex.ancestorsOfNode[nodeId] ?? [];
    if (ancestors.length > 0) {
      setExpanded((prev) => {
        let changed = false;
        const next = new Set(prev);
        for (const a of ancestors) {
          if (!next.has(a)) {
            next.add(a);
            changed = true;
          }
        }
        return changed ? next : prev;
      });
    }
  }, [revealNodeRequest, bitIndex]);

  // Scroll after expansion settles
  useEffect(() => {
    if (!revealNodeRequest || !scrollRef.current) return;
    const idx = flatNodes.findIndex((n) => n.id === revealNodeRequest.nodeId);
    if (idx < 0) return;
    const el = scrollRef.current;
    const rowTop = idx * ROW_HEIGHT;
    const rowBottom = rowTop + ROW_HEIGHT;
    if (rowTop < el.scrollTop || rowBottom > el.scrollTop + el.clientHeight) {
      const targetTop = Math.max(0, rowTop - Math.floor(el.clientHeight / 3));
      el.scrollTop = targetTop;
      setScrollTop(targetTop);
    }
  }, [revealNodeRequest, flatNodes]);

  const toggleNode = useCallback((nodeId: number) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(nodeId)) {
        next.delete(nodeId);
      } else {
        next.add(nodeId);
      }
      return next;
    });
  }, []);

  const expandAll = useCallback(() => {
    if (!trace) return;
    const next = new Set<number>();
    for (const node of trace.nodes) {
      if (node.children.length > 0) next.add(node.id);
    }
    setExpanded(next);
  }, [trace]);

  const collapseAll = useCallback(() => {
    if (!trace) return;
    setExpanded(new Set([trace.rootNodeId]));
  }, [trace]);

  // Virtual window calculation
  const totalHeight = flatNodes.length * ROW_HEIGHT;
  const startIdx = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN);
  const endIdx = Math.min(
    flatNodes.length,
    Math.ceil((scrollTop + viewportHeight) / ROW_HEIGHT) + OVERSCAN,
  );
  const visibleSlice = flatNodes.slice(startIdx, endIdx);

  return (
    <section className="pane" aria-label={t("tree.aria")}>
      <div className="pane-toolbar tree-toolbar">
        <span className="pane-title">{t("tree.title")}</span>
        <input
          type="text"
          className="ui-input tree-search"
          placeholder={t("tree.filterPlaceholder")}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
        <button
          type="button"
          className="ui-btn xs tree-toolbar-btn"
          onClick={expandAll}
          disabled={!trace}
          title={t("tree.expandTitle")}
        >
          {t("tree.expand")}
        </button>
        <button
          type="button"
          className="ui-btn xs tree-toolbar-btn"
          onClick={collapseAll}
          disabled={!trace}
          title={t("tree.collapseTitle")}
        >
          {t("tree.collapse")}
        </button>
      </div>

      {!trace || !bitIndex ? (
        <div className="empty-state">
          <div className="empty-state-title">{t("tree.emptyTitle")}</div>
          <div>{t("tree.emptyHint")}</div>
        </div>
      ) : flatNodes.length === 0 ? (
        <div className="empty-state">
          <div className="empty-state-title">{t("tree.noMatchTitle")}</div>
          <div>{t("tree.noMatchHint", { count: trace.nodes.length })}</div>
        </div>
      ) : (
        <div
          ref={scrollRef}
          className="virtual-scroll"
          onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
          onMouseLeave={() => onHoverNode(null)}
        >
          <div className="virtual-spacer" style={{ height: totalHeight }}>
            {visibleSlice.map((node, offset) => {
              const rowIndex = startIdx + offset;
              const hasChildren = node.children.length > 0;
              const isExpanded = searchVisibleIds !== null || expanded.has(node.id);
              const hl = bitIndex.isNodeHighlighted(node.id, hoverState);
              const overheads = overheadByNode.get(node.id);
              const endBit = node.startBit + node.bitLen;

              return (
                <div
                  key={node.id}
                  className={`tree-row ${hl !== "none" ? `hl-${hl}` : ""}`}
                  style={{ top: rowIndex * ROW_HEIGHT }}
                  onMouseEnter={() => onHoverNode(node.id)}
                  onClick={() => onSelectNode(node)}
                >
                  <span className="tree-indent">
                    {Array.from({ length: node.depth }, (_, i) => (
                      <span key={i} className="tree-guide" />
                    ))}
                  </span>

                  <button
                    type="button"
                    className={`tree-caret ${hasChildren ? "" : "leaf"}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      if (hasChildren) toggleNode(node.id);
                    }}
                    tabIndex={-1}
                    aria-label={
                      isExpanded ? t("tree.collapse") : t("tree.expand")
                    }
                  >
                    {hasChildren ? (isExpanded ? "▾" : "▸") : "•"}
                  </button>

                  <div className="tree-main">
                    <span className="tree-field">{node.fieldName}</span>
                    {node.typeName && node.typeName !== node.fieldName && (
                      <span className="tree-type">: {node.typeName}</span>
                    )}
                    {node.isOpenType && <span className="tree-tag open">OPEN</span>}
                    {node.isExtension && <span className="tree-tag ext">EXT</span>}
                    {node.summary && (
                      <span className="tree-summary" title={node.summary}>
                        = {node.summary}
                      </span>
                    )}
                  </div>

                  <div className="tree-meta">
                    {overheads && (
                      <span className="tree-overhead-dots">
                        {overheads.map((g) => (
                          <span
                            key={g}
                            className={`overhead-dot role-${g}`}
                            title={t("tree.ownsBitsTitle", {
                              role: t(`roleGroup.${g}` as TranslationKey),
                            })}
                          >
                            {OVERHEAD_TAG_MAP[g] ?? g.slice(0, 3).toUpperCase()}
                          </span>
                        ))}
                      </span>
                    )}
                    <span className="tree-range">
                      [{node.startBit}..{endBit}) ({node.bitLen}b)
                    </span>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </section>
  );
}
