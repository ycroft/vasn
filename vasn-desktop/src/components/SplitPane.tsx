import {
  Fragment,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

export interface SplitPaneItem {
  id: string;
  content: ReactNode;
  minSize: number;
  visible?: boolean;
}

interface SplitPaneProps {
  direction: "horizontal" | "vertical";
  storageKey: string;
  defaultRatios: readonly number[];
  panes: SplitPaneItem[];
  resetSeq?: number;
  className?: string;
}

function normalizeRatios(raw: readonly number[], count: number): number[] {
  if (count <= 0) return [];
  const clamped = Array.from({ length: count }, (_, i) => {
    const v = raw[i];
    return Number.isFinite(v) && v > 0.02 ? v : 1 / count;
  });
  const sum = clamped.reduce((a, b) => a + b, 0);
  return sum > 0 ? clamped.map((v) => v / sum) : clamped.map(() => 1 / count);
}

function loadStoredRatios(
  storageKey: string,
  defaultRatios: readonly number[],
  count: number,
): number[] {
  try {
    const raw = window.localStorage.getItem(storageKey);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed) && parsed.length === count) {
        return normalizeRatios(parsed, count);
      }
    }
  } catch {
    // ignore storage restrictions
  }
  return normalizeRatios(defaultRatios, count);
}

/**
 * Zero-dependency classic desktop split-pane container supporting 2- or 3-pane
 * horizontal/vertical layouts, direct-sibling drag sashes (never clipped by
 * pane overflow), double-click reset, keyboard control, visibility toggling,
 * and localStorage persistence.
 */
export function SplitPane({
  direction,
  storageKey,
  defaultRatios,
  panes,
  resetSeq = 0,
  className = "",
}: SplitPaneProps) {
  const paneCount = panes.length;
  const containerRef = useRef<HTMLDivElement>(null);
  const [ratios, setRatios] = useState<number[]>(() =>
    loadStoredRatios(storageKey, defaultRatios, paneCount),
  );
  const [draggingSash, setDraggingSash] = useState<number | null>(null);
  const resetSeqRef = useRef(resetSeq);

  // Reset ratios when parent triggers View -> Reset Panel Layout
  useEffect(() => {
    if (resetSeq !== resetSeqRef.current) {
      resetSeqRef.current = resetSeq;
      const next = normalizeRatios(defaultRatios, paneCount);
      setRatios(next);
      try {
        window.localStorage.removeItem(storageKey);
      } catch {
        // ignore
      }
    }
  }, [resetSeq, defaultRatios, paneCount, storageKey]);

  const persistRatios = useCallback(
    (next: number[]) => {
      try {
        window.localStorage.setItem(storageKey, JSON.stringify(next));
      } catch {
        // ignore
      }
    },
    [storageKey],
  );

  // Compute visible indices and their effective normalized ratios
  const visibleIndices: number[] = [];
  for (let i = 0; i < panes.length; i++) {
    if (panes[i].visible !== false) {
      visibleIndices.push(i);
    }
  }

  const visibleWeightSum = visibleIndices.reduce(
    (sum, idx) => sum + (ratios[idx] ?? 1 / Math.max(1, paneCount)),
    0,
  );
  const visibleRatios = visibleIndices.map((idx) =>
    visibleWeightSum > 0
      ? (ratios[idx] ?? 1 / paneCount) / visibleWeightSum
      : 1 / Math.max(1, visibleIndices.length),
  );

  const handleResetSash = useCallback(() => {
    const next = normalizeRatios(defaultRatios, paneCount);
    setRatios(next);
    try {
      window.localStorage.removeItem(storageKey);
    } catch {
      // ignore
    }
  }, [defaultRatios, paneCount, storageKey]);

  const applyPairDelta = useCallback(
    (leftVisPos: number, deltaPx: number) => {
      const container = containerRef.current;
      if (!container) return;
      const totalPx =
        direction === "horizontal"
          ? container.clientWidth
          : container.clientHeight;
      if (totalPx <= 0) return;

      const leftIdx = visibleIndices[leftVisPos];
      const rightIdx = visibleIndices[leftVisPos + 1];
      if (leftIdx === undefined || rightIdx === undefined) return;

      setRatios((prev) => {
        const curVisibleSum = visibleIndices.reduce(
          (acc, idx) => acc + (prev[idx] ?? 1 / paneCount),
          0,
        );
        if (curVisibleSum <= 0) return prev;

        const leftShare = prev[leftIdx] / curVisibleSum;
        const rightShare = prev[rightIdx] / curVisibleSum;
        const pairShare = leftShare + rightShare;

        const minLeftShare = Math.min(
          pairShare * 0.85,
          panes[leftIdx].minSize / totalPx,
        );
        const minRightShare = Math.min(
          pairShare * 0.85,
          panes[rightIdx].minSize / totalPx,
        );

        let nextLeftShare = leftShare + deltaPx / totalPx;
        const maxLeftShare = Math.max(minLeftShare, pairShare - minRightShare);
        nextLeftShare = Math.min(
          maxLeftShare,
          Math.max(minLeftShare, nextLeftShare),
        );
        const nextRightShare = Math.max(0.02, pairShare - nextLeftShare);

        const next = [...prev];
        next[leftIdx] = nextLeftShare * curVisibleSum;
        next[rightIdx] = nextRightShare * curVisibleSum;
        persistRatios(next);
        return next;
      });
    },
    [direction, panes, paneCount, persistRatios, visibleIndices],
  );

  const handleSashPointerDown = useCallback(
    (leftVisPos: number, e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return;
      e.preventDefault();
      e.stopPropagation();
      const target = e.currentTarget;
      const container = containerRef.current;
      if (!container) return;

      const totalPx =
        direction === "horizontal"
          ? container.clientWidth
          : container.clientHeight;
      if (totalPx <= 0) return;

      const leftIdx = visibleIndices[leftVisPos];
      const rightIdx = visibleIndices[leftVisPos + 1];
      if (leftIdx === undefined || rightIdx === undefined) return;

      const startCoord = direction === "horizontal" ? e.clientX : e.clientY;
      const startRatios = [...ratios];
      const curVisibleSum = visibleIndices.reduce(
        (acc, idx) => acc + (startRatios[idx] ?? 1 / paneCount),
        0,
      );
      const startLeftShare = startRatios[leftIdx] / curVisibleSum;
      const startRightShare = startRatios[rightIdx] / curVisibleSum;
      const pairShare = startLeftShare + startRightShare;
      const minLeftShare = Math.min(
        pairShare * 0.85,
        panes[leftIdx].minSize / totalPx,
      );
      const minRightShare = Math.min(
        pairShare * 0.85,
        panes[rightIdx].minSize / totalPx,
      );
      const maxLeftShare = Math.max(minLeftShare, pairShare - minRightShare);

      setDraggingSash(leftVisPos);
      document.body.classList.add(
        direction === "horizontal" ? "resizing-col" : "resizing-row",
      );

      let latestRatios = startRatios;

      const onMove = (moveEvent: PointerEvent) => {
        const curCoord =
          direction === "horizontal" ? moveEvent.clientX : moveEvent.clientY;
        const deltaPx = curCoord - startCoord;
        let nextLeftShare = startLeftShare + deltaPx / totalPx;
        nextLeftShare = Math.min(
          maxLeftShare,
          Math.max(minLeftShare, nextLeftShare),
        );
        const nextRightShare = Math.max(0.02, pairShare - nextLeftShare);

        const next = [...startRatios];
        next[leftIdx] = nextLeftShare * curVisibleSum;
        next[rightIdx] = nextRightShare * curVisibleSum;
        latestRatios = next;
        setRatios(next);
      };

      const onUp = () => {
        setDraggingSash(null);
        document.body.classList.remove("resizing-col", "resizing-row");
        persistRatios(latestRatios);
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        window.removeEventListener("pointercancel", onUp);
        if (target.hasPointerCapture(e.pointerId)) {
          try {
            target.releasePointerCapture(e.pointerId);
          } catch {
            // ignore
          }
        }
      };

      try {
        target.setPointerCapture(e.pointerId);
      } catch {
        // ignore synthetic events
      }
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
      window.addEventListener("pointercancel", onUp);
    },
    [direction, panes, paneCount, persistRatios, ratios, visibleIndices],
  );

  return (
    <div
      ref={containerRef}
      className={`split-pane split-${direction} ${className}`.trim()}
    >
      {visibleIndices.map((paneIdx, visPos) => {
        const pane = panes[paneIdx];
        const share = visibleRatios[visPos] ?? 1 / visibleIndices.length;
        const isLastVisible = visPos === visibleIndices.length - 1;

        return (
          <Fragment key={pane.id}>
            <div
              className="split-slot-wrap"
              style={{
                flex: `${share} 1 0%`,
                minWidth: direction === "horizontal" ? pane.minSize : 0,
                minHeight: direction === "vertical" ? pane.minSize : 0,
              }}
            >
              <div className="split-slot-content">{pane.content}</div>
            </div>
            {!isLastVisible && (
              <div
                role="separator"
                tabIndex={0}
                aria-orientation={
                  direction === "horizontal" ? "vertical" : "horizontal"
                }
                aria-label={`Resize ${pane.id}`}
                title="Drag to resize · Double-click to reset"
                className={`split-sash split-sash-${direction} ${
                  draggingSash === visPos ? "is-dragging" : ""
                }`}
                onPointerDown={(e) => handleSashPointerDown(visPos, e)}
                onDoubleClick={handleResetSash}
                onKeyDown={(e) => {
                  const step = 24;
                  if (direction === "horizontal") {
                    if (e.key === "ArrowLeft") {
                      e.preventDefault();
                      applyPairDelta(visPos, -step);
                    } else if (e.key === "ArrowRight") {
                      e.preventDefault();
                      applyPairDelta(visPos, step);
                    } else if (e.key === "Home") {
                      e.preventDefault();
                      handleResetSash();
                    }
                  } else {
                    if (e.key === "ArrowUp") {
                      e.preventDefault();
                      applyPairDelta(visPos, -step);
                    } else if (e.key === "ArrowDown") {
                      e.preventDefault();
                      applyPairDelta(visPos, step);
                    } else if (e.key === "Home") {
                      e.preventDefault();
                      handleResetSash();
                    }
                  }
                }}
              />
            )}
          </Fragment>
        );
      })}
    </div>
  );
}
