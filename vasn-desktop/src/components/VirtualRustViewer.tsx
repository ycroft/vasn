import {
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useI18n } from "../i18n";

export const VIRTUAL_RUST_ROW_HEIGHT = 19;
export const VIRTUAL_RUST_OVERSCAN = 20;

export type RustTokenKind =
  | "plain"
  | "comment"
  | "attr"
  | "str"
  | "kw"
  | "type"
  | "num";

export interface RustToken {
  kind: RustTokenKind;
  text: string;
}

const RUST_KEYWORDS = new Set([
  "pub",
  "fn",
  "struct",
  "enum",
  "impl",
  "type",
  "static",
  "const",
  "let",
  "mut",
  "if",
  "else",
  "match",
  "for",
  "while",
  "in",
  "return",
  "unsafe",
  "as",
  "ref",
  "where",
  "use",
  "Ok",
  "Err",
  "Some",
  "None",
  "mod",
  "trait",
  "loop",
  "break",
  "continue",
  "true",
  "false",
  "self",
  "crate",
  "super",
]);

const RUST_CORE_TYPES = new Set([
  "u8",
  "u16",
  "u32",
  "u64",
  "u128",
  "i8",
  "i16",
  "i32",
  "i64",
  "i128",
  "usize",
  "isize",
  "bool",
  "str",
  "Result",
  "Option",
  "AsnOpt",
  "FixedVec",
  "BitReader",
  "BitWriter",
  "BumpArena",
  "CodecError",
  "Self",
  "Vec",
  "Box",
  "PhantomData",
]);

function isIdentStart(ch: number): boolean {
  return (
    (ch >= 65 && ch <= 90) || // A-Z
    (ch >= 97 && ch <= 122) || // a-z
    ch === 95 // _
  );
}

function isIdentCont(ch: number): boolean {
  return isIdentStart(ch) || (ch >= 48 && ch <= 57);
}

function isDigit(ch: number): boolean {
  return ch >= 48 && ch <= 57;
}

function isHexDigit(ch: number): boolean {
  return (
    isDigit(ch) ||
    (ch >= 65 && ch <= 70) ||
    (ch >= 97 && ch <= 102) ||
    ch === 95
  );
}

/**
 * Lightweight zero-dependency single-line Rust tokenizer.
 * Invoked ONLY for the ~60-80 currently visible virtualized lines.
 */
export function tokenizeRustLine(line: string): RustToken[] {
  const len = line.length;
  if (len === 0) return [];

  const tokens: RustToken[] = [];
  let plainStart = 0;
  let i = 0;

  const flushPlain = (end: number) => {
    if (end > plainStart) {
      tokens.push({ kind: "plain", text: line.slice(plainStart, end) });
    }
  };

  // Detect leading attribute line (`#[...]` or `#![...]`)
  let firstNonWs = 0;
  while (
    firstNonWs < len &&
    (line.charCodeAt(firstNonWs) === 32 || line.charCodeAt(firstNonWs) === 9)
  ) {
    firstNonWs++;
  }
  if (
    line.charCodeAt(firstNonWs) === 35 && // '#'
    ((line.charCodeAt(firstNonWs + 1) === 91) || // '['
      (line.charCodeAt(firstNonWs + 1) === 33 &&
        line.charCodeAt(firstNonWs + 2) === 91)) // '!['
  ) {
    if (firstNonWs > 0) {
      tokens.push({ kind: "plain", text: line.slice(0, firstNonWs) });
    }
    const commentIdx = findOutsideStrings(line, "//", firstNonWs);
    if (commentIdx >= 0) {
      tokens.push({ kind: "attr", text: line.slice(firstNonWs, commentIdx) });
      tokens.push({ kind: "comment", text: line.slice(commentIdx) });
    } else {
      tokens.push({ kind: "attr", text: line.slice(firstNonWs) });
    }
    return tokens;
  }

  while (i < len) {
    const ch = line.charCodeAt(i);

    // Line comment `//...`
    if (ch === 47 && i + 1 < len && line.charCodeAt(i + 1) === 47) {
      flushPlain(i);
      tokens.push({ kind: "comment", text: line.slice(i) });
      return tokens;
    }

    // String literal `"..."` (or byte string `b"..."`)
    if (
      ch === 34 ||
      (ch === 98 &&
        i + 1 < len &&
        line.charCodeAt(i + 1) === 34 &&
        (i === 0 || !isIdentCont(line.charCodeAt(i - 1))))
    ) {
      flushPlain(i);
      const start = i;
      i = ch === 98 ? i + 2 : i + 1;
      while (i < len) {
        const c = line.charCodeAt(i);
        if (c === 92) {
          i += 2;
          continue;
        }
        if (c === 34) {
          i++;
          break;
        }
        i++;
      }
      tokens.push({ kind: "str", text: line.slice(start, i) });
      plainStart = i;
      continue;
    }

    // Identifier -> keyword or core type
    if (isIdentStart(ch)) {
      const start = i;
      i++;
      while (i < len && isIdentCont(line.charCodeAt(i))) {
        i++;
      }
      const word = line.slice(start, i);
      // Avoid coloring lifetime `'a` or field/method names after `.`
      const prevChar = start > 0 ? line.charCodeAt(start - 1) : 0;
      if (prevChar !== 39 && prevChar !== 46) {
        if (RUST_KEYWORDS.has(word)) {
          flushPlain(start);
          tokens.push({ kind: "kw", text: word });
          plainStart = i;
          continue;
        }
        if (RUST_CORE_TYPES.has(word)) {
          flushPlain(start);
          tokens.push({ kind: "type", text: word });
          plainStart = i;
          continue;
        }
      }
      continue;
    }

    // Numeric literal (hex / bin / oct / decimal + optional type suffix)
    if (isDigit(ch) && (i === 0 || !isIdentCont(line.charCodeAt(i - 1)))) {
      flushPlain(i);
      const start = i;
      if (ch === 48 && i + 1 < len) {
        const next = line.charCodeAt(i + 1);
        if (next === 120 || next === 88) {
          i += 2;
          while (i < len && isHexDigit(line.charCodeAt(i))) i++;
        } else if (next === 98 || next === 66) {
          i += 2;
          while (
            i < len &&
            (line.charCodeAt(i) === 48 ||
              line.charCodeAt(i) === 49 ||
              line.charCodeAt(i) === 95)
          ) {
            i++;
          }
        } else if (next === 111 || next === 79) {
          i += 2;
          while (
            i < len &&
            ((line.charCodeAt(i) >= 48 && line.charCodeAt(i) <= 55) ||
              line.charCodeAt(i) === 95)
          ) {
            i++;
          }
        } else {
          i++;
          while (i < len && (isDigit(line.charCodeAt(i)) || line.charCodeAt(i) === 95)) {
            i++;
          }
        }
      } else {
        i++;
        while (i < len && (isDigit(line.charCodeAt(i)) || line.charCodeAt(i) === 95)) {
          i++;
        }
      }
      // Optional Rust numeric type suffix (e.g. `0u32`, `16usize`)
      if (
        i < len &&
        (line.charCodeAt(i) === 117 || line.charCodeAt(i) === 105)
      ) {
        const sufStart = i;
        i++;
        while (i < len && isIdentCont(line.charCodeAt(i))) i++;
        const suf = line.slice(sufStart, i);
        if (!RUST_CORE_TYPES.has(suf)) {
          i = sufStart;
        }
      }
      tokens.push({ kind: "num", text: line.slice(start, i) });
      plainStart = i;
      continue;
    }

    i++;
  }

  flushPlain(len);
  return tokens;
}

function findOutsideStrings(line: string, needle: string, from: number): number {
  let inStr = false;
  for (let i = from; i <= line.length - needle.length; i++) {
    const c = line.charCodeAt(i);
    if (c === 92 && inStr) {
      i++;
      continue;
    }
    if (c === 34) {
      inStr = !inStr;
      continue;
    }
    if (!inStr && line.startsWith(needle, i)) {
      return i;
    }
  }
  return -1;
}

export function computeVisibleRange(
  totalLines: number,
  scrollTop: number,
  viewportHeight: number,
  rowHeight = VIRTUAL_RUST_ROW_HEIGHT,
  overscan = VIRTUAL_RUST_OVERSCAN,
): { startLine: number; endLine: number } {
  if (totalLines <= 0) return { startLine: 0, endLine: 0 };
  const safeHeight = Math.max(viewportHeight, rowHeight * 10);
  const startLine = Math.max(0, Math.floor(scrollTop / rowHeight) - overscan);
  const endLine = Math.min(
    totalLines,
    Math.ceil((scrollTop + safeHeight) / rowHeight) + overscan,
  );
  return { startLine, endLine };
}

export function findSearchMatches(lines: readonly string[], query: string): number[] {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const matches: number[] = [];
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].toLowerCase().includes(q)) {
      matches.push(i + 1); // 1-based line number
    }
  }
  return matches;
}

export interface VirtualRustJumpTarget {
  line: number;
  seq: number;
}

export interface VirtualRustViewerProps {
  code: string;
  highlightLine?: number | null;
  jumpTarget?: VirtualRustJumpTarget | null;
}

function renderTokenWithSearch(
  token: RustToken,
  queryLower: string,
  keyPrefix: string,
): ReactNode {
  const cls = token.kind === "plain" ? undefined : `vr-tok-${token.kind}`;
  if (!queryLower) {
    return cls ? (
      <span key={keyPrefix} className={cls}>
        {token.text}
      </span>
    ) : (
      token.text
    );
  }
  const lower = token.text.toLowerCase();
  if (!lower.includes(queryLower)) {
    return cls ? (
      <span key={keyPrefix} className={cls}>
        {token.text}
      </span>
    ) : (
      token.text
    );
  }

  const parts: ReactNode[] = [];
  let pos = 0;
  let idx = lower.indexOf(queryLower, pos);
  let partIdx = 0;
  while (idx >= 0) {
    if (idx > pos) {
      parts.push(token.text.slice(pos, idx));
    }
    parts.push(
      <mark key={`${keyPrefix}-m-${partIdx++}`} className="vr-search-hit">
        {token.text.slice(idx, idx + queryLower.length)}
      </mark>,
    );
    pos = idx + queryLower.length;
    idx = lower.indexOf(queryLower, pos);
  }
  if (pos < token.text.length) {
    parts.push(token.text.slice(pos));
  }
  return (
    <span key={keyPrefix} className={cls}>
      {parts}
    </span>
  );
}

export function VirtualRustViewer({
  code,
  highlightLine = null,
  jumpTarget = null,
}: VirtualRustViewerProps) {
  const { t } = useI18n();
  const scrollRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);

  const lines = useMemo(() => (code ? code.split("\n") : []), [code]);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(420);
  const [activeLine, setActiveLine] = useState<number | null>(highlightLine);

  // Compact inline search state
  const [searchQuery, setSearchQuery] = useState("");
  const [matchCursor, setMatchCursor] = useState(0);

  useEffect(() => {
    setActiveLine(highlightLine);
  }, [highlightLine]);

  // Observe viewport height so virtualization stays accurate during SplitPane / window resizes
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const syncSize = () => {
      if (el.clientHeight > 0) {
        setViewportHeight(el.clientHeight);
      }
    };
    syncSize();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(syncSize);
      ro.observe(el);
      return () => ro.disconnect();
    }
    window.addEventListener("resize", syncSize);
    return () => window.removeEventListener("resize", syncSize);
  }, []);

  const scrollToLine = useCallback(
    (line1Based: number, smooth = true) => {
      const el = scrollRef.current;
      if (!el || lines.length === 0) return;
      const clamped = Math.max(1, Math.min(lines.length, Math.trunc(line1Based)));
      const vh = el.clientHeight || viewportHeight;
      const targetTop = Math.max(
        0,
        (clamped - 1) * VIRTUAL_RUST_ROW_HEIGHT -
          Math.floor(vh / 2) +
          Math.floor(VIRTUAL_RUST_ROW_HEIGHT / 2),
      );
      if (typeof el.scrollTo === "function") {
        el.scrollTo({
          top: targetTop,
          behavior: smooth ? "smooth" : "auto",
        });
      } else {
        el.scrollTop = targetTop;
      }
      setScrollTop(targetTop);
      setActiveLine(clamped);
    },
    [lines.length, viewportHeight],
  );

  // Jump whenever external jumpTarget updates
  const lastJumpSeqRef = useRef<number | null>(null);
  useEffect(() => {
    if (!jumpTarget) return;
    if (lastJumpSeqRef.current === jumpTarget.seq) return;
    lastJumpSeqRef.current = jumpTarget.seq;
    scrollToLine(jumpTarget.line, true);
  }, [jumpTarget, scrollToLine]);

  // Search matches across all lines (millisecond scan over string[])
  const queryTrimmed = searchQuery.trim();
  const queryLower = queryTrimmed.toLowerCase();
  const matchedLines = useMemo(
    () => findSearchMatches(lines, searchQuery),
    [lines, searchQuery],
  );
  const matchedLineSet = useMemo(() => new Set(matchedLines), [matchedLines]);

  useEffect(() => {
    setMatchCursor(0);
    if (matchedLines.length > 0) {
      scrollToLine(matchedLines[0], false);
    }
  }, [queryLower, matchedLines, scrollToLine]);

  const handleStepMatch = useCallback(
    (delta: 1 | -1) => {
      if (matchedLines.length === 0) return;
      const next =
        (matchCursor + delta + matchedLines.length) % matchedLines.length;
      setMatchCursor(next);
      scrollToLine(matchedLines[next], true);
    },
    [matchedLines, matchCursor, scrollToLine],
  );

  // Compute visible slice
  const { startLine, endLine } = computeVisibleRange(
    lines.length,
    scrollTop,
    viewportHeight,
  );
  const totalHeight = lines.length * VIRTUAL_RUST_ROW_HEIGHT;
  const gutterCh = Math.max(4, String(lines.length).length) + 1;

  const visibleRows = useMemo(() => {
    const out: Array<{
      lineNo: number;
      tokens: RustToken[];
    }> = [];
    for (let idx = startLine; idx < endLine; idx++) {
      out.push({
        lineNo: idx + 1,
        tokens: tokenizeRustLine(lines[idx] ?? ""),
      });
    }
    return out;
  }, [lines, startLine, endLine]);

  return (
    <div className="vr-viewer">
      {/* Compact Inline Search Bar */}
      <div className="vr-search-bar">
        <input
          ref={searchInputRef}
          type="text"
          className="ui-input mono vr-search-input"
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
          placeholder={t("compiler.rustSearchPlaceholder")}
          aria-label={t("compiler.rustSearchAria")}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              handleStepMatch(e.shiftKey ? -1 : 1);
            } else if (e.key === "Escape") {
              setSearchQuery("");
            }
          }}
        />
        {queryTrimmed && (
          <span className="vr-search-count mono">
            {matchedLines.length > 0
              ? `${matchCursor + 1} / ${matchedLines.length}`
              : "0 / 0"}
          </span>
        )}
        <button
          type="button"
          className="ui-btn xs"
          disabled={matchedLines.length === 0}
          onClick={() => handleStepMatch(-1)}
          title={t("compiler.rustSearchPrev")}
          aria-label={t("compiler.rustSearchPrev")}
        >
          ↑
        </button>
        <button
          type="button"
          className="ui-btn xs"
          disabled={matchedLines.length === 0}
          onClick={() => handleStepMatch(1)}
          title={t("compiler.rustSearchNext")}
          aria-label={t("compiler.rustSearchNext")}
        >
          ↓
        </button>
        {queryTrimmed && (
          <button
            type="button"
            className="ui-btn xs"
            onClick={() => setSearchQuery("")}
            aria-label={t("compiler.rustSearchClear")}
          >
            ×
          </button>
        )}
        <span className="vr-line-total mono">
          {lines.length.toLocaleString()} L
        </span>
      </div>

      {/* Virtualized Scroll Container */}
      <div
        ref={scrollRef}
        className="vr-scroll"
        onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
        role="region"
        aria-label={t("compiler.tabRust")}
      >
        <div className="vr-spacer" style={{ height: totalHeight }}>
          <div
            className="vr-slice"
            style={{
              transform: `translateY(${startLine * VIRTUAL_RUST_ROW_HEIGHT}px)`,
            }}
          >
            {visibleRows.map(({ lineNo, tokens }) => {
              const isHighlighted = activeLine === lineNo;
              const isSearchMatch =
                queryLower.length > 0 && matchedLineSet.has(lineNo);
              return (
                <div
                  key={lineNo}
                  className={`vr-row${isHighlighted ? " is-highlight" : ""}${
                    isSearchMatch ? " is-match" : ""
                  }`}
                  style={{ height: VIRTUAL_RUST_ROW_HEIGHT }}
                  onClick={() => setActiveLine(lineNo)}
                >
                  <span
                    className="vr-gutter"
                    style={{ width: `${gutterCh}ch` }}
                    aria-hidden="true"
                  >
                    {lineNo}
                  </span>
                  <span className="vr-code">
                    {tokens.length === 0
                      ? "\u00A0"
                      : tokens.map((tok, ti) =>
                          renderTokenWithSearch(
                            tok,
                            isSearchMatch ? queryLower : "",
                            `${lineNo}-${ti}`,
                          ),
                        )}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
      </div>
    </div>
  );
}
