import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";

export interface InfoTipProps {
  title?: string;
  lines?: string[];
  children?: ReactNode;
  ariaLabel?: string;
  width?: number;
}

interface PopoverPos {
  left: number;
  top: number;
  placement: "top" | "bottom";
}

const VIEWPORT_GAP = 10;
const TRIGGER_GAP = 6;

export function InfoTip({
  title,
  lines,
  children,
  ariaLabel,
  width = 300,
}: InfoTipProps) {
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);
  const closeTimerRef = useRef<number | null>(null);

  const [hovered, setHovered] = useState(false);
  const [pinned, setPinned] = useState(false);
  const [pos, setPos] = useState<PopoverPos | null>(null);

  const open = pinned || hovered;

  const cancelCloseTimer = useCallback(() => {
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  }, []);

  const scheduleHoverClose = useCallback(() => {
    cancelCloseTimer();
    closeTimerRef.current = window.setTimeout(() => {
      setHovered(false);
      closeTimerRef.current = null;
    }, 120);
  }, [cancelCloseTimer]);

  const updatePosition = useCallback(() => {
    const trigger = triggerRef.current;
    if (!trigger) return;
    const tr = trigger.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const popRect = popoverRef.current?.getBoundingClientRect();
    const popW = Math.min(width, vw - VIEWPORT_GAP * 2);
    const popH = popRect?.height ?? 120;

    // Prefer opening above when in lower half of viewport (e.g. bottom build config drawer)
    const spaceAbove = tr.top - VIEWPORT_GAP;
    const spaceBelow = vh - tr.bottom - VIEWPORT_GAP;
    let placement: "top" | "bottom" = "bottom";
    if (spaceBelow < popH + TRIGGER_GAP && spaceAbove > spaceBelow) {
      placement = "top";
    }

    let left = tr.left + tr.width / 2 - popW / 2;
    left = Math.max(VIEWPORT_GAP, Math.min(left, vw - popW - VIEWPORT_GAP));

    let top =
      placement === "top"
        ? tr.top - popH - TRIGGER_GAP
        : tr.bottom + TRIGGER_GAP;
    top = Math.max(VIEWPORT_GAP, Math.min(top, vh - popH - VIEWPORT_GAP));

    setPos({ left: Math.round(left), top: Math.round(top), placement });
  }, [width]);

  useLayoutEffect(() => {
    if (!open) {
      setPos(null);
      return;
    }
    updatePosition();
    // Re-measure one frame later once popover height is rendered
    const raf = window.requestAnimationFrame(updatePosition);
    return () => window.cancelAnimationFrame(raf);
  }, [open, updatePosition, title, lines]);

  useEffect(() => {
    if (!open) return;
    function onPointerDown(e: MouseEvent) {
      const target = e.target as Node | null;
      if (
        triggerRef.current?.contains(target) ||
        popoverRef.current?.contains(target)
      ) {
        return;
      }
      setPinned(false);
      setHovered(false);
    }
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        setPinned(false);
        setHovered(false);
      }
    }
    function onReposition() {
      updatePosition();
    }
    window.addEventListener("mousedown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onReposition);
    window.addEventListener("scroll", onReposition, true);
    return () => {
      window.removeEventListener("mousedown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onReposition);
      window.removeEventListener("scroll", onReposition, true);
    };
  }, [open, updatePosition]);

  useEffect(() => {
    return () => cancelCloseTimer();
  }, [cancelCloseTimer]);

  const popoverNode =
    open && typeof document !== "undefined"
      ? createPortal(
          <div
            ref={popoverRef}
            role="tooltip"
            className={`info-tip-popover ${pos?.placement === "top" ? "place-top" : "place-bottom"}`}
            style={{
              width: Math.min(width, window.innerWidth - VIEWPORT_GAP * 2),
              left: pos?.left ?? -9999,
              top: pos?.top ?? -9999,
              visibility: pos ? "visible" : "hidden",
            }}
            onMouseEnter={() => {
              cancelCloseTimer();
              setHovered(true);
            }}
            onMouseLeave={() => {
              if (!pinned) scheduleHoverClose();
            }}
          >
            {title && <div className="info-tip-title">{title}</div>}
            {lines && lines.length > 0 && (
              <div className="info-tip-lines">
                {lines.map((line, idx) => (
                  <p key={idx} className="info-tip-line">
                    {line}
                  </p>
                ))}
              </div>
            )}
            {children}
          </div>,
          document.body,
        )
      : null;

  return (
    <span className="info-tip-anchor">
      <button
        ref={triggerRef}
        type="button"
        className={`info-tip-btn ${pinned ? "is-pinned" : ""}`}
        aria-label={ariaLabel || title || "Info"}
        aria-expanded={open}
        onMouseEnter={() => {
          cancelCloseTimer();
          setHovered(true);
        }}
        onMouseLeave={() => {
          if (!pinned) scheduleHoverClose();
        }}
        onFocus={() => {
          cancelCloseTimer();
          setHovered(true);
        }}
        onBlur={() => {
          if (!pinned) setHovered(false);
        }}
        onClick={(e) => {
          e.preventDefault();
          e.stopPropagation();
          cancelCloseTimer();
          setPinned((prev) => {
            const next = !prev;
            if (!next) setHovered(false);
            return next;
          });
        }}
      >
        i
      </button>
      {popoverNode}
    </span>
  );
}
