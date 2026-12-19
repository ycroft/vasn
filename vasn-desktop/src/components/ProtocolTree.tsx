import {
  type KeyboardEvent as ReactKeyboardEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { DesktopTreeNode, SpanRoleGroup, TraceResponse } from "../api/types";
import type { BitIndex, HoverState } from "../engine/bitIndex";
import { type TranslationKey, useI18n } from "../i18n";

const ROW_HEIGHT = 28;
const OVERSCAN = 15;
const AUTO_EXPAND_ALL_LIMIT = 5000;

interface ProtocolTreeProps {
  trace: TraceResponse | null;
  bitIndex: BitIndex | null;
  hoverState: HoverState;
  revealNodeRequest: { nodeId: number; seq: number } | null;
  expandAllSeq: number;
  collapseAllSeq: number;
  onHoverNode: (nodeId: number | null) => void;
  onSelectNode: (node: DesktopTreeNode) => void;
  onClearSelection: () => void;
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
  expandAllSeq,
  collapseAllSeq,
  onHoverNode,
  onSelectNode,
  onClearSelection,
}: ProtocolTreeProps) {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState<Set<number>>(() => new Set());
  const [search, setSearch] = useState("");
  const scrollRef = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(500);
  const expandSeqRef = useRef(expandAllSeq);
  const collapseSeqRef = useRef(collapseAllSeq);

  // Default to ALL nodes expanded when a new trace arrives (with safety cap for gigantic PDUs),
  // and always ensure ancestors of any error/warning node are expanded.
  useEffect(() => {
    if (!trace) {
      setExpanded(new Set());
      return;
    }
    const next = new Set<number>();
    const expandAll = trace.nodes.length <= AUTO_EXPAND_ALL_LIMIT;
    for (const node of trace.nodes) {
      if (node.children.length > 0 && (expandAll || node.depth <= 3)) {
        next.add(node.id);
      }
      if (node.isError && bitIndex) {
        const ancestors = bitIndex.ancestorsOfNode[node.id] ?? [];
        for (const a of ancestors) next.add(a);
      }
    }
    setExpanded(next);
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
      setScrollTop(0);
    }
  }, [trace, bitIndex]);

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

  const scrollRowIntoView = useCallback((rowIdx: number) => {
    const el = scrollRef.current;
    if (!el || rowIdx < 0) return;
    const rowTop = rowIdx * ROW_HEIGHT;
    const rowBottom = rowTop + ROW_HEIGHT;
    if (rowTop < el.scrollTop || rowBottom > el.scrollTop + el.clientHeight) {
      const targetTop = Math.max(0, rowTop - Math.floor(el.clientHeight / 3));
      el.scrollTop = targetTop;
      setScrollTop(targetTop);
    }
  }, []);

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
    if (!revealNodeRequest) return;
    const idx = flatNodes.findIndex((n) => n.id === revealNodeRequest.nodeId);
    if (idx >= 0) {
      scrollRowIntoView(idx);
    }
  }, [revealNodeRequest, flatNodes, scrollRowIntoView]);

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

  // External triggers from MenuBar / Main Toolbar
  useEffect(() => {
    if (expandAllSeq !== expandSeqRef.current) {
      expandSeqRef.current = expandAllSeq;
      expandAll();
    }
  }, [expandAllSeq, expandAll]);

  useEffect(() => {
    if (collapseAllSeq !== collapseSeqRef.current) {
      collapseSeqRef.current = collapseAllSeq;
      collapseAll();
    }
  }, [collapseAllSeq, collapseAll]);

  // Classic desktop tree keyboard navigation (ArrowUp/Down/Left/Right/Home/End)
  const handleTreeKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (!bitIndex || flatNodes.length === 0) return;
      const curId = hoverState.pinnedNodeId;
      const curIdx =
        curId !== null ? flatNodes.findIndex((n) => n.id === curId) : -1;

      if (e.key === "ArrowDown") {
        e.preventDefault();
        const nextIdx =
          curIdx < 0 ? 0 : Math.min(flatNodes.length - 1, curIdx + 1);
        const target = flatNodes[nextIdx];
        if (target) {
          onSelectNode(target);
          scrollRowIntoView(nextIdx);
        }
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        const nextIdx = curIdx < 0 ? flatNodes.length - 1 : Math.max(0, curIdx - 1);
        const target = flatNodes[nextIdx];
        if (target) {
          onSelectNode(target);
          scrollRowIntoView(nextIdx);
        }
      } else if (e.key === "Home") {
        e.preventDefault();
        onSelectNode(flatNodes[0]);
        scrollRowIntoView(0);
      } else if (e.key === "End") {
        e.preventDefault();
        const lastIdx = flatNodes.length - 1;
        onSelectNode(flatNodes[lastIdx]);
        scrollRowIntoView(lastIdx);
      } else if (e.key === "ArrowRight" && curIdx >= 0) {
        e.preventDefault();
        const node = flatNodes[curIdx];
        if (node.children.length > 0) {
          if (!expanded.has(node.id)) {
            toggleNode(node.id);
          } else {
            const firstChild = bitIndex.nodeById[node.children[0]];
            if (firstChild) {
              onSelectNode(firstChild);
              scrollRowIntoView(curIdx + 1);
            }
          }
        }
      } else if (e.key === "ArrowLeft" && curIdx >= 0) {
        e.preventDefault();
        const node = flatNodes[curIdx];
        if (node.children.length > 0 && expanded.has(node.id)) {
          toggleNode(node.id);
        } else if (node.parent !== null) {
          const parentNode = bitIndex.nodeById[node.parent];
          if (parentNode) {
            onSelectNode(parentNode);
            const pIdx = flatNodes.findIndex((n) => n.id === parentNode.id);
            if (pIdx >= 0) scrollRowIntoView(pIdx);
          }
        }
      }
    },
    [
      bitIndex,
      expanded,
      flatNodes,
      hoverState.pinnedNodeId,
      onSelectNode,
      scrollRowIntoView,
      toggleNode,
    ],
  );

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
      {/* Unified 30px Pane Header */}
      <div className="pane-header">
        <span className="pane-title">{t("tree.title")}</span>
        {trace && (
          <span className="pane-badge mono">{trace.nodes.length}</span>
        )}
        <input
          type="text"
          className="ui-input tree-search"
          placeholder={t("tree.filterPlaceholder")}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
        <button
          type="button"
          className="ui-btn xs icon-compact"
          onClick={expandAll}
          disabled={!trace}
          title={t("tree.expandTitle")}
          aria-label={t("tree.expandTitle")}
        >
          ⊞
        </button>
        <button
          type="button"
          className="ui-btn xs icon-compact"
          onClick={collapseAll}
          disabled={!trace}
          title={t("tree.collapseTitle")}
          aria-label={t("tree.collapseTitle")}
        >
          ⊟
        </button>
      </div>

      {!trace || !bitIndex ? (
        <div className="empty-state">
          <div className="empty-state-title">{t("tree.emptyTitle")}</div>
          <div>{t("tree.emptyHint")}</div>
        </div>
      ) : trace.nodes.length === 0 && trace.diagnostics.length > 0 ? (
        <div className="empty-state">
          <div className="empty-state-title diag-empty-err-title">
            {t("diag.treeFailedRootTitle")}
          </div>
          <div>{t("diag.treeFailedRootHint")}</div>
        </div>
      ) : flatNodes.length === 0 ? (
        <div className="empty-state">
          <div className="empty-state-title">{t("tree.noMatchTitle")}</div>
          <div>{t("tree.noMatchHint", { count: trace.nodes.length })}</div>
        </div>
      ) : (
        <div
          ref={scrollRef}
          className="virtual-scroll tree-scroll"
          role="tree"
          tabIndex={0}
          aria-label={t("tree.aria")}
          onKeyDown={handleTreeKeyDown}
          onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
          onMouseLeave={() => onHoverNode(null)}
          onClick={(e) => {
            if (e.target === e.currentTarget) {
              onClearSelection();
            }
          }}
        >
          <div className="virtual-spacer" style={{ height: totalHeight }}>
            {visibleSlice.map((node, offset) => {
              const rowIndex = startIdx + offset;
              const hasChildren = node.children.length > 0;
              const isExpanded = searchVisibleIds !== null || expanded.has(node.id);
              const hl = bitIndex.isNodeHighlighted(node.id, hoverState);
              const isSelected = hoverState.pinnedNodeId === node.id;
              const overheads = overheadByNode.get(node.id);
              const endBit = node.startBit + node.bitLen;
              const isWarnNode = Boolean(node.isError && node.kind === "WARNING");
              const isErrNode = Boolean(node.isError && !isWarnNode);

              return (
                <div
                  key={node.id}
                  role="treeitem"
                  aria-selected={isSelected}
                  aria-expanded={hasChildren ? isExpanded : undefined}
                  className={[
                    "tree-row",
                    hl !== "none" ? `hl-${hl}` : "",
                    isSelected ? "is-selected" : "",
                    isErrNode ? "is-error-node" : "",
                    isWarnNode ? "is-warn-node" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                  style={{ top: rowIndex * ROW_HEIGHT }}
                  onMouseEnter={() => onHoverNode(node.id)}
                  onClick={() => {
                    onSelectNode(node);
                    scrollRef.current?.focus({ preventScroll: true });
                  }}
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
                    {isErrNode && (
                      <span className="tree-tag diag-err">ERR</span>
                    )}
                    {isWarnNode && (
                      <span className="tree-tag diag-warn">WARN</span>
                    )}
                    <span className="tree-field">{node.fieldName}</span>
                    {node.typeName && node.typeName !== node.fieldName && (
                      <span className="tree-type">: {node.typeName}</span>
                    )}
                    {node.isOpenType && <span className="tree-tag open">OPEN</span>}
                    {node.isExtension && <span className="tree-tag ext">EXT</span>}
                    {node.summary && (
                      <span
                        className={`tree-summary ${
                          isErrNode
                            ? "is-err"
                            : isWarnNode
                              ? "is-warn"
                              : ""
                        }`}
                        title={node.summary}
                      >
                        {node.isError ? `· ${node.summary}` : `= ${node.summary}`}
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
