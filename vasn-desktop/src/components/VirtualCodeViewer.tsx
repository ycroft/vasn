import {
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useI18n } from "../i18n";

export const VIRTUAL_CODE_ROW_HEIGHT = 19;
export const VIRTUAL_CODE_OVERSCAN = 20;

export type CodeLanguage = "rust" | "asn1";

export type CodeTokenKind =
  | "plain"
  | "comment"
  | "attr"
  | "str"
  | "kw"
  | "type"
  | "num"
  | "op";

export interface CodeToken {
  kind: CodeTokenKind;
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

const ASN1_KEYWORDS = new Set([
  "DEFINITIONS",
  "AUTOMATIC",
  "IMPLICIT",
  "EXPLICIT",
  "TAGS",
  "EXTENSIBILITY",
  "IMPLIED",
  "BEGIN",
  "END",
  "IMPORTS",
  "EXPORTS",
  "FROM",
  "SEQUENCE",
  "SET",
  "CHOICE",
  "OF",
  "INTEGER",
  "BOOLEAN",
  "ENUMERATED",
  "BIT",
  "OCTET",
  "STRING",
  "OBJECT",
  "IDENTIFIER",
  "NULL",
  "OPTIONAL",
  "DEFAULT",
  "SIZE",
  "CONTAINING",
  "ENCODED",
  "BY",
  "CLASS",
  "WITH",
  "SYNTAX",
  "UNIQUE",
  "PRESENT",
  "ABSENT",
  "COMPONENTS",
  "ALL",
  "EXCEPT",
  "INCLUDES",
  "MIN",
  "MAX",
  "UTF8String",
  "PrintableString",
  "IA5String",
  "VisibleString",
  "NumericString",
  "GeneralString",
  "GraphicString",
  "BMPString",
  "UniversalString",
  "TeletexString",
  "REAL",
  "EXTERNAL",
  "EMBEDDED",
  "PDV",
  "TRUE",
  "FALSE",
]);

function isUpperAscii(ch: number): boolean {
  return ch >= 65 && ch <= 90;
}

function isLowerAscii(ch: number): boolean {
  return ch >= 97 && ch <= 122;
}

function isIdentStart(ch: number): boolean {
  return isUpperAscii(ch) || isLowerAscii(ch) || ch === 95;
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

function isAsn1IdentCont(line: string, idx: number): boolean {
  const ch = line.charCodeAt(idx);
  if (isIdentCont(ch)) return true;
  // Single hyphen is valid inside an ASN.1 identifier only if NOT `--` and followed by alnum/underscore
  if (
    ch === 45 &&
    idx + 1 < line.length &&
    line.charCodeAt(idx + 1) !== 45 &&
    isIdentCont(line.charCodeAt(idx + 1))
  ) {
    return true;
  }
  return false;
}

/**
 * Lightweight zero-dependency single-line Rust tokenizer.
 * Invoked ONLY for the ~60-80 currently visible virtualized lines.
 */
export function tokenizeRustLine(line: string): CodeToken[] {
  const len = line.length;
  if (len === 0) return [];

  const tokens: CodeToken[] = [];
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
    (line.charCodeAt(firstNonWs + 1) === 91 || // '['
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
          while (
            i < len &&
            (isDigit(line.charCodeAt(i)) || line.charCodeAt(i) === 95)
          ) {
            i++;
          }
        }
      } else {
        i++;
        while (
          i < len &&
          (isDigit(line.charCodeAt(i)) || line.charCodeAt(i) === 95)
        ) {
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

/**
 * Lightweight zero-dependency single-line ASN.1 tokenizer.
 * Lossless (`tokens.map(t => t.text).join("") === line`).
 */
export function tokenizeAsn1Line(line: string): CodeToken[] {
  const len = line.length;
  if (len === 0) return [];

  const tokens: CodeToken[] = [];
  let plainStart = 0;
  let i = 0;

  const flushPlain = (end: number) => {
    if (end > plainStart) {
      tokens.push({ kind: "plain", text: line.slice(plainStart, end) });
    }
  };

  while (i < len) {
    const ch = line.charCodeAt(i);

    // ASN.1 comment `-- ...` (to EOL, or closed by inline `--` unless banner `---`)
    if (ch === 45 && i + 1 < len && line.charCodeAt(i + 1) === 45) {
      flushPlain(i);
      const start = i;
      if (i + 2 < len && line.charCodeAt(i + 2) === 45) {
        tokens.push({ kind: "comment", text: line.slice(start) });
        return tokens;
      }
      i += 2;
      let closed = false;
      while (i + 1 < len) {
        if (
          line.charCodeAt(i) === 45 &&
          line.charCodeAt(i + 1) === 45 &&
          line.charCodeAt(i + 2) !== 45
        ) {
          i += 2;
          closed = true;
          break;
        }
        i++;
      }
      if (!closed) {
        tokens.push({ kind: "comment", text: line.slice(start) });
        return tokens;
      }
      tokens.push({ kind: "comment", text: line.slice(start, i) });
      plainStart = i;
      continue;
    }

    // C-style block comment `/* ... */` (single-line)
    if (ch === 47 && i + 1 < len && line.charCodeAt(i + 1) === 42) {
      flushPlain(i);
      const start = i;
      const closeIdx = line.indexOf("*/", i + 2);
      if (closeIdx >= 0) {
        i = closeIdx + 2;
        tokens.push({ kind: "comment", text: line.slice(start, i) });
        plainStart = i;
        continue;
      }
      tokens.push({ kind: "comment", text: line.slice(start) });
      return tokens;
    }

    // String literal `"..."` (supports `""` ASN.1 escaping and `\"`)
    if (ch === 34) {
      flushPlain(i);
      const start = i;
      i++;
      while (i < len) {
        const c = line.charCodeAt(i);
        if (c === 92 && i + 1 < len) {
          i += 2;
          continue;
        }
        if (c === 34) {
          if (i + 1 < len && line.charCodeAt(i + 1) === 34) {
            i += 2;
            continue;
          }
          i++;
          break;
        }
        i++;
      }
      tokens.push({ kind: "str", text: line.slice(start, i) });
      plainStart = i;
      continue;
    }

    // Hex `'...'H` or Bit `'...'B` literal
    if (ch === 39) {
      const closeIdx = line.indexOf("'", i + 1);
      if (closeIdx > i) {
        const suffix = closeIdx + 1 < len ? line.charCodeAt(closeIdx + 1) : 0;
        if (suffix === 72 || suffix === 104 || suffix === 66 || suffix === 98) {
          flushPlain(i);
          const end = closeIdx + 2;
          tokens.push({ kind: "num", text: line.slice(i, end) });
          i = end;
          plainStart = i;
          continue;
        }
      }
    }

    // Information Object field (`&id`, `&Type`, `&criticality`)
    if (
      ch === 38 &&
      i + 1 < len &&
      (isUpperAscii(line.charCodeAt(i + 1)) ||
        isLowerAscii(line.charCodeAt(i + 1)))
    ) {
      flushPlain(i);
      const start = i;
      i += 2;
      while (i < len && isAsn1IdentCont(line, i)) {
        i++;
      }
      tokens.push({ kind: "attr", text: line.slice(start, i) });
      plainStart = i;
      continue;
    }

    // Assignment operator `::=`
    if (
      ch === 58 &&
      i + 2 < len &&
      line.charCodeAt(i + 1) === 58 &&
      line.charCodeAt(i + 2) === 61
    ) {
      flushPlain(i);
      tokens.push({ kind: "op", text: "::=" });
      i += 3;
      plainStart = i;
      continue;
    }

    // Range / ellipsis operators `...` and `..`
    if (ch === 46 && i + 1 < len && line.charCodeAt(i + 1) === 46) {
      flushPlain(i);
      const isEllipsis = i + 2 < len && line.charCodeAt(i + 2) === 46;
      const end = isEllipsis ? i + 3 : i + 2;
      tokens.push({ kind: "op", text: line.slice(i, end) });
      i = end;
      plainStart = i;
      continue;
    }

    // Brackets & delimiters `{ } ( ) [ ]`
    if (
      ch === 123 ||
      ch === 125 ||
      ch === 40 ||
      ch === 41 ||
      ch === 91 ||
      ch === 93
    ) {
      flushPlain(i);
      tokens.push({ kind: "op", text: line.charAt(i) });
      i++;
      plainStart = i;
      continue;
    }

    // Identifier -> keyword, Type identifier (UpperCamel / hyphenated), or plain value/field name
    if (isUpperAscii(ch) || isLowerAscii(ch)) {
      const start = i;
      const startsUpper = isUpperAscii(ch);
      i++;
      while (i < len && isAsn1IdentCont(line, i)) {
        i++;
      }
      const word = line.slice(start, i);
      if (ASN1_KEYWORDS.has(word)) {
        flushPlain(start);
        tokens.push({ kind: "kw", text: word });
        plainStart = i;
        continue;
      }
      if (startsUpper) {
        flushPlain(start);
        tokens.push({ kind: "type", text: word });
        plainStart = i;
        continue;
      }
      // Lowercase field/value identifier stays plain (do not split embedded digits as numbers)
      continue;
    }

    // Numeric literal
    if (isDigit(ch)) {
      flushPlain(i);
      const start = i;
      i++;
      while (i < len && isDigit(line.charCodeAt(i))) {
        i++;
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

export function tokenizeCodeLine(
  line: string,
  language: CodeLanguage,
): CodeToken[] {
  return language === "asn1" ? tokenizeAsn1Line(line) : tokenizeRustLine(line);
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
  rowHeight = VIRTUAL_CODE_ROW_HEIGHT,
  overscan = VIRTUAL_CODE_OVERSCAN,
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

export function findSearchMatches(
  lines: readonly string[],
  query: string,
): number[] {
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

export interface VirtualCodeJumpTarget {
  line: number;
  seq: number;
}

export interface VirtualCodeViewerProps {
  code: string;
  language?: CodeLanguage;
  highlightLine?: number | null;
  jumpTarget?: VirtualCodeJumpTarget | null;
  searchPlaceholder?: string;
  searchAriaLabel?: string;
  regionAriaLabel?: string;
}

function renderTokenWithSearch(
  token: CodeToken,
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

export function VirtualCodeViewer({
  code,
  language = "rust",
  highlightLine = null,
  jumpTarget = null,
  searchPlaceholder,
  searchAriaLabel,
  regionAriaLabel,
}: VirtualCodeViewerProps) {
  const { t } = useI18n();
  const scrollRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);

  const lines = useMemo(() => (code ? code.split(/\r?\n/) : []), [code]);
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
        (clamped - 1) * VIRTUAL_CODE_ROW_HEIGHT -
          Math.floor(vh / 2) +
          Math.floor(VIRTUAL_CODE_ROW_HEIGHT / 2),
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
  const totalHeight = lines.length * VIRTUAL_CODE_ROW_HEIGHT;
  const gutterCh = Math.max(4, String(lines.length).length) + 1;

  const visibleRows = useMemo(() => {
    const out: Array<{
      lineNo: number;
      tokens: CodeToken[];
    }> = [];
    for (let idx = startLine; idx < endLine; idx++) {
      out.push({
        lineNo: idx + 1,
        tokens: tokenizeCodeLine(lines[idx] ?? "", language),
      });
    }
    return out;
  }, [lines, startLine, endLine, language]);

  const resolvedSearchPlaceholder =
    searchPlaceholder ??
    (language === "asn1"
      ? t("compiler.asnSearchPlaceholder")
      : t("compiler.rustSearchPlaceholder"));
  const resolvedSearchAria =
    searchAriaLabel ??
    (language === "asn1"
      ? t("compiler.asnSearchAria")
      : t("compiler.rustSearchAria"));
  const resolvedRegionAria =
    regionAriaLabel ??
    (language === "asn1" ? t("compiler.asnModules") : t("compiler.tabRust"));

  return (
    <div
      className="vr-viewer"
      onKeyDown={(e) => {
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f") {
          e.preventDefault();
          searchInputRef.current?.focus();
          searchInputRef.current?.select();
        }
      }}
    >
      {/* Compact Inline Search Bar */}
      <div className="vr-search-bar">
        <input
          ref={searchInputRef}
          type="text"
          className="ui-input mono vr-search-input"
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
          placeholder={resolvedSearchPlaceholder}
          aria-label={resolvedSearchAria}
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
        tabIndex={0}
        onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
        role="region"
        aria-label={resolvedRegionAria}
      >
        <div className="vr-spacer" style={{ height: totalHeight }}>
          <div
            className="vr-slice"
            style={{
              transform: `translateY(${startLine * VIRTUAL_CODE_ROW_HEIGHT}px)`,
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
                  style={{ height: VIRTUAL_CODE_ROW_HEIGHT }}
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

export type VirtualRustViewerProps = Omit<VirtualCodeViewerProps, "language">;

export function VirtualRustViewer(props: VirtualRustViewerProps) {
  return <VirtualCodeViewer {...props} language="rust" />;
}
