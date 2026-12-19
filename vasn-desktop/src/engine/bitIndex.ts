import type {
  DecodeDiagnosticDto,
  DecodeStatus,
  DesktopBitSpan,
  DesktopTreeNode,
  SpanRoleGroup,
  TraceResponse,
} from "../api/types";

export const ROLE_GROUP_NONE = 0;
export const ROLE_GROUP_VALUE = 1;
export const ROLE_GROUP_PREAMBLE = 2;
export const ROLE_GROUP_EXTENSION = 3;
export const ROLE_GROUP_CHOICE = 4;
export const ROLE_GROUP_LENGTH = 5;
export const ROLE_GROUP_PADDING = 6;

export const ROLE_GROUP_TO_CODE: Record<SpanRoleGroup, number> = {
  value: ROLE_GROUP_VALUE,
  preamble: ROLE_GROUP_PREAMBLE,
  extension: ROLE_GROUP_EXTENSION,
  choice: ROLE_GROUP_CHOICE,
  length: ROLE_GROUP_LENGTH,
  padding: ROLE_GROUP_PADDING,
};

export const CODE_TO_ROLE_GROUP: readonly (SpanRoleGroup | null)[] = [
  null,
  "value",
  "preamble",
  "extension",
  "choice",
  "length",
  "padding",
];

export interface RoleLegendItem {
  group: SpanRoleGroup;
  code: number;
  label: string;
  shortTag: string;
  description: string;
}

export const ROLE_LEGEND_ITEMS: readonly RoleLegendItem[] = [
  {
    group: "value",
    code: ROLE_GROUP_VALUE,
    label: "Value",
    shortTag: "VAL",
    description: "Decoded ASN.1 payload value bits",
  },
  {
    group: "preamble",
    code: ROLE_GROUP_PREAMBLE,
    label: "Preamble",
    shortTag: "OPT",
    description: "OPTIONAL / DEFAULT presence bitmap bits",
  },
  {
    group: "extension",
    code: ROLE_GROUP_EXTENSION,
    label: "Extension",
    shortTag: "EXT",
    description: "Extension root marker & extension addition bitmap",
  },
  {
    group: "choice",
    code: ROLE_GROUP_CHOICE,
    label: "CHOICE",
    shortTag: "CHC",
    description: "CHOICE alternative index selector bits",
  },
  {
    group: "length",
    code: ROLE_GROUP_LENGTH,
    label: "Length",
    shortTag: "LEN",
    description: "Length determinant, OpenType length, or fragment length",
  },
  {
    group: "padding",
    code: ROLE_GROUP_PADDING,
    label: "Padding",
    shortTag: "PAD",
    description: "APER byte-alignment padding or trailing PDU zero padding",
  },
];

export interface HoverState {
  hoveredBit: number | null;
  pinnedBit: number | null;
  hoveredNodeId: number | null;
  pinnedNodeId: number | null;
  hoveredByteIdx: number | null;
  activeRoleGroup: SpanRoleGroup | null;
  hoveredRoleGroup: SpanRoleGroup | null;
}

export const EMPTY_HOVER_STATE: HoverState = {
  hoveredBit: null,
  pinnedBit: null,
  hoveredNodeId: null,
  pinnedNodeId: null,
  hoveredByteIdx: null,
  activeRoleGroup: null,
  hoveredRoleGroup: null,
};

export function hasPinnedSelection(hoverState: HoverState): boolean {
  return hoverState.pinnedBit !== null || hoverState.pinnedNodeId !== null;
}

export interface BitSliceInfo {
  bitOffset: number;
  byteIdx: number;
  /** MSB-first bit position inside the byte: b7 (MSB) .. b0 (LSB) */
  bitInByte: number;
  bitValue: 0 | 1;
  span: DesktopBitSpan | null;
  node: DesktopTreeNode | null;
  breadcrumbPath: DesktopTreeNode[];
  rawBitsBinary: string;
  rawHex: string;
  unsignedDec: string;
}

export type NodeHighlightKind = "active" | "ancestor" | "descendant" | "none";

export const DIAG_SEV_NONE = 0;
export const DIAG_SEV_WARN = 1;
export const DIAG_SEV_ERROR = 2;

export interface BitIndex {
  readonly status: DecodeStatus;
  readonly consumedBits: number;
  readonly totalBits: number;
  readonly totalBytes: number;
  readonly bytes: Uint8Array;
  readonly spanOfBit: Int32Array;
  readonly nodeOfBit: Int32Array;
  readonly roleGroupOfBit: Uint8Array;
  readonly diagSeverityOfBit: Uint8Array;
  readonly diagIndexOfBit: Int32Array;
  readonly diagnostics: DecodeDiagnosticDto[];
  readonly ancestorsOfNode: number[][];
  readonly nodeById: DesktopTreeNode[];
  readonly spans: DesktopBitSpan[];
  readonly diffByteFlags: Uint8Array;
  readonly roleCounts: Record<SpanRoleGroup, number>;

  bitSliceInfo(bitOffset: number): BitSliceInfo;
  diagnosticForBit(bitOffset: number): DecodeDiagnosticDto | null;
  spansInByte(byteIdx: number): DesktopBitSpan[];
  nodesInByte(byteIdx: number): number[];
  breadcrumbForNode(nodeId: number): DesktopTreeNode[];
  isNodeHighlighted(nodeId: number, hoverState: HoverState): NodeHighlightKind;
  getActiveBit(hoverState: HoverState): number | null;
  getActiveSpan(hoverState: HoverState): DesktopBitSpan | null;
  getActiveNodeId(hoverState: HoverState): number | null;
  extractBitsBinary(startBit: number, bitLen: number): string;
}

/**
 * Extract MSB-first bits from a byte array as a binary string ("0101...").
 */
export function extractBitsBinaryFromBytes(
  bytes: Uint8Array,
  startBit: number,
  bitLen: number,
): string {
  if (!Number.isFinite(startBit) || !Number.isFinite(bitLen)) return "";
  const safeStart = Math.trunc(startBit);
  const safeLen = Math.trunc(bitLen);
  if (safeLen <= 0 || safeStart < 0) return "";
  const maxBits = bytes.length * 8;
  const endBit = Math.min(safeStart + safeLen, maxBits);
  if (endBit <= safeStart) return "";

  const len = endBit - safeStart;
  const chars: string[] = new Array(len);
  for (let i = 0; i < len; i++) {
    const absBit = safeStart + i;
    const byteIdx = absBit >>> 3;
    const shift = 7 - (absBit & 7);
    chars[i] = ((bytes[byteIdx] >>> shift) & 1) === 1 ? "1" : "0";
  }
  return chars.join("");
}

/**
 * Convert a binary bitstring to uppercase hex and unsigned decimal strings.
 * Uses BigInt for exact precision on bit lengths > 53 bits, capping very large
 * payloads cleanly so rendering remains instant.
 */
export function formatBinarySlice(binary: string): {
  rawHex: string;
  unsignedDec: string;
} {
  if (binary.length === 0) {
    return { rawHex: "0x0", unsignedDec: "0" };
  }

  // Exact conversion up to 256 bits; for very large spans show truncated hex preview
  if (binary.length <= 256) {
    const val = BigInt(`0b${binary}`);
    const hexDigits = Math.max(1, Math.ceil(binary.length / 4));
    const rawHex = `0x${val.toString(16).toUpperCase().padStart(hexDigits, "0")}`;
    const unsignedDec = val.toString(10);
    return { rawHex, unsignedDec };
  }

  const prefix = binary.slice(0, 64);
  const val = BigInt(`0b${prefix}`);
  const hexPrefix = val.toString(16).toUpperCase().padStart(16, "0");
  return {
    rawHex: `0x${hexPrefix}… (${binary.length}b)`,
    unsignedDec: `>2^64 (${binary.length} bits)`,
  };
}

/**
 * Build O(1) bit-level spatial index from a TraceResponse.
 * Optimized with flat typed arrays so 64 KiB (524,288 bits) indexes in a few ms.
 */
export function buildBitIndex(trace: TraceResponse): BitIndex {
  const totalBits = Math.max(0, trace.totalBits | 0);
  const bytes = Uint8Array.from(trace.bytes);
  const totalBytes = Math.max(bytes.length, Math.ceil(totalBits / 8));

  const spanOfBit = new Int32Array(totalBits);
  spanOfBit.fill(-1);

  const nodeOfBit = new Int32Array(totalBits);
  nodeOfBit.fill(-1);

  const roleGroupOfBit = new Uint8Array(totalBits);

  const spans = trace.spans;
  const roleCounts: Record<SpanRoleGroup, number> = {
    value: 0,
    preamble: 0,
    extension: 0,
    choice: 0,
    length: 0,
    padding: 0,
  };

  // Map spans onto bit positions. If spans ever overlap (e.g. enclosing container
  // and child leaf), prefer the narrower (more specific) span, or later span on tie.
  for (let i = 0; i < spans.length; i++) {
    const sp = spans[i];
    const groupCode = ROLE_GROUP_TO_CODE[sp.roleGroup] ?? ROLE_GROUP_NONE;
    if (sp.roleGroup in roleCounts) {
      roleCounts[sp.roleGroup]++;
    }

    if (sp.bitLen <= 0 || totalBits === 0) continue;

    const start = sp.startBit < 0 ? 0 : sp.startBit;
    const end =
      sp.startBit + sp.bitLen > totalBits ? totalBits : sp.startBit + sp.bitLen;
    if (start >= end) continue;

    const nodeId = sp.nodeId;
    const spLen = sp.bitLen;

    for (let b = start; b < end; b++) {
      const existing = spanOfBit[b];
      if (existing === -1 || spLen <= spans[existing].bitLen) {
        spanOfBit[b] = i;
        nodeOfBit[b] = nodeId;
        roleGroupOfBit[b] = groupCode;
      }
    }
  }

  // Index nodes by ID
  let maxNodeId = -1;
  for (let i = 0; i < trace.nodes.length; i++) {
    if (trace.nodes[i].id > maxNodeId) {
      maxNodeId = trace.nodes[i].id;
    }
  }
  const nodeById: DesktopTreeNode[] = new Array(Math.max(0, maxNodeId + 1));
  for (let i = 0; i < trace.nodes.length; i++) {
    const n = trace.nodes[i];
    nodeById[n.id] = n;
  }

  // Precompute ancestor chains [root, ..., parent] for every node
  const ancestorsOfNode: number[][] = new Array(nodeById.length);
  for (let i = 0; i < nodeById.length; i++) {
    const node = nodeById[i];
    if (!node) {
      ancestorsOfNode[i] = [];
      continue;
    }
    const chain: number[] = [];
    let cur = node.parent;
    let guard = 0;
    while (cur !== null && cur !== undefined && guard < 256) {
      chain.push(cur);
      const p = nodeById[cur];
      cur = p ? p.parent : null;
      guard++;
    }
    chain.reverse();
    ancestorsOfNode[i] = chain;
  }

  // Diff byte lookup flags
  const diffByteFlags = new Uint8Array(totalBytes);
  for (let i = 0; i < trace.diffByteIndices.length; i++) {
    const idx = trace.diffByteIndices[i];
    if (idx >= 0 && idx < totalBytes) {
      diffByteFlags[idx] = 1;
    }
  }

  // Diagnostic bit-range spatial index (error severity overrides warning on overlap)
  const status: DecodeStatus = trace.status ?? "ok";
  const consumedBits = Math.max(
    0,
    Math.min(totalBits, (trace.consumedBits ?? totalBits) | 0),
  );
  const diagnostics = trace.diagnostics ?? [];
  const diagSeverityOfBit = new Uint8Array(totalBits);
  const diagIndexOfBit = new Int32Array(totalBits);
  diagIndexOfBit.fill(-1);

  if (totalBits > 0 && diagnostics.length > 0) {
    for (let i = 0; i < diagnostics.length; i++) {
      const diag = diagnostics[i];
      const sev =
        diag.severity === "error" ? DIAG_SEV_ERROR : DIAG_SEV_WARN;
      const start = Math.max(0, Math.min(diag.bitOffset | 0, totalBits - 1));
      const len = Math.max(1, diag.bitLen | 0);
      const end = Math.min(totalBits, start + len);
      for (let b = start; b < end; b++) {
        if (sev >= diagSeverityOfBit[b]) {
          diagSeverityOfBit[b] = sev;
          diagIndexOfBit[b] = i;
        }
      }
    }
  }

  function diagnosticForBit(bitOffset: number): DecodeDiagnosticDto | null {
    if (!Number.isFinite(bitOffset) || totalBits === 0) return null;
    const b = Math.trunc(bitOffset);
    if (b < 0 || b >= totalBits) return null;
    const idx = diagIndexOfBit[b];
    return idx >= 0 ? (diagnostics[idx] ?? null) : null;
  }

  function breadcrumbForNode(nodeId: number): DesktopTreeNode[] {
    const node = nodeById[nodeId];
    if (!node) return [];
    const anc = ancestorsOfNode[nodeId] ?? [];
    const result: DesktopTreeNode[] = [];
    for (let i = 0; i < anc.length; i++) {
      const a = nodeById[anc[i]];
      if (a) result.push(a);
    }
    result.push(node);
    return result;
  }

  function bitSliceInfo(bitOffset: number): BitSliceInfo {
    const safeBit = Number.isFinite(bitOffset)
      ? Math.max(0, Math.trunc(bitOffset))
      : 0;
    const byteIdx = safeBit >>> 3;
    const bitInByte = 7 - (safeBit & 7);
    const bitValue: 0 | 1 =
      byteIdx < bytes.length && ((bytes[byteIdx] >>> bitInByte) & 1) === 1
        ? 1
        : 0;

    if (!Number.isFinite(bitOffset) || bitOffset < 0 || safeBit >= totalBits) {
      return {
        bitOffset: safeBit,
        byteIdx,
        bitInByte,
        bitValue,
        span: null,
        node: null,
        breadcrumbPath: [],
        rawBitsBinary: "",
        rawHex: "0x0",
        unsignedDec: "0",
      };
    }

    const spanIdx = spanOfBit[safeBit];
    const span = spanIdx >= 0 ? spans[spanIdx] : null;
    const nodeId = nodeOfBit[safeBit];
    const node = nodeId >= 0 ? (nodeById[nodeId] ?? null) : null;
    const breadcrumbPath = node ? breadcrumbForNode(node.id) : [];

    const rawBitsBinary = span
      ? extractBitsBinaryFromBytes(bytes, span.startBit, span.bitLen)
      : String(bitValue);
    const { rawHex, unsignedDec } = formatBinarySlice(rawBitsBinary);

    return {
      bitOffset: safeBit,
      byteIdx,
      bitInByte,
      bitValue,
      span,
      node,
      breadcrumbPath,
      rawBitsBinary,
      rawHex,
      unsignedDec,
    };
  }

  function spansInByte(byteIdx: number): DesktopBitSpan[] {
    if (!Number.isFinite(byteIdx)) return [];
    const safeByte = Math.trunc(byteIdx);
    if (safeByte < 0 || totalBits === 0) return [];
    const startBit = safeByte * 8;
    if (startBit >= totalBits) return [];
    const endBit = Math.min(startBit + 8, totalBits);
    const result: DesktopBitSpan[] = [];
    let lastSpanIdx = -2;

    for (let b = startBit; b < endBit; b++) {
      const sIdx = spanOfBit[b];
      if (sIdx >= 0 && sIdx !== lastSpanIdx) {
        // Avoid duplicates even if non-contiguous in the same byte
        let exists = false;
        for (let k = 0; k < result.length; k++) {
          if (result[k] === spans[sIdx]) {
            exists = true;
            break;
          }
        }
        if (!exists) {
          result.push(spans[sIdx]);
        }
        lastSpanIdx = sIdx;
      }
    }
    return result;
  }

  function nodesInByte(byteIdx: number): number[] {
    if (!Number.isFinite(byteIdx)) return [];
    const safeByte = Math.trunc(byteIdx);
    if (safeByte < 0 || totalBits === 0) return [];
    const startBit = safeByte * 8;
    if (startBit >= totalBits) return [];
    const endBit = Math.min(startBit + 8, totalBits);
    const result: number[] = [];
    for (let b = startBit; b < endBit; b++) {
      const nId = nodeOfBit[b];
      if (nId >= 0 && !result.includes(nId)) {
        result.push(nId);
      }
    }
    return result;
  }

  function hasSelection(hoverState: HoverState): boolean {
    return (
      hoverState.pinnedBit !== null || hoverState.pinnedNodeId !== null
    );
  }

  function getActiveBit(hoverState: HoverState): number | null {
    // Strict selection-lock: once a bit or node is selected, mouse hover never steals focus
    if (hasSelection(hoverState)) {
      return hoverState.pinnedBit;
    }
    if (hoverState.hoveredBit !== null) return hoverState.hoveredBit;
    if (hoverState.hoveredByteIdx !== null || hoverState.hoveredNodeId !== null) {
      return null;
    }
    return null;
  }

  function getActiveSpan(hoverState: HoverState): DesktopBitSpan | null {
    const bit = getActiveBit(hoverState);
    if (bit !== null && bit >= 0 && bit < totalBits) {
      const sIdx = spanOfBit[bit];
      if (sIdx >= 0) return spans[sIdx];
    }
    return null;
  }

  function getActiveNodeId(hoverState: HoverState): number | null {
    // Strict selection-lock: pinned node/bit stays locked until cleared or another item is clicked
    if (hasSelection(hoverState)) {
      if (hoverState.pinnedNodeId !== null) {
        return hoverState.pinnedNodeId;
      }
      if (hoverState.pinnedBit !== null) {
        const b = hoverState.pinnedBit;
        if (b >= 0 && b < totalBits && nodeOfBit[b] >= 0) {
          return nodeOfBit[b];
        }
      }
      return null;
    }

    if (hoverState.hoveredBit !== null) {
      const b = hoverState.hoveredBit;
      if (b >= 0 && b < totalBits && nodeOfBit[b] >= 0) {
        return nodeOfBit[b];
      }
    }
    if (hoverState.hoveredNodeId !== null) {
      return hoverState.hoveredNodeId;
    }
    if (hoverState.hoveredByteIdx !== null) {
      const byteNodes = nodesInByte(hoverState.hoveredByteIdx);
      if (byteNodes.length > 0) return byteNodes[0];
    }
    return null;
  }

  function isNodeHighlighted(
    nodeId: number,
    hoverState: HoverState,
  ): NodeHighlightKind {
    const activeNodeId = getActiveNodeId(hoverState);
    if (activeNodeId === null) return "none";
    if (nodeId === activeNodeId) return "active";

    // Is `nodeId` an ancestor of `activeNodeId`?
    const activeAncestors = ancestorsOfNode[activeNodeId];
    if (activeAncestors && activeAncestors.includes(nodeId)) {
      return "ancestor";
    }

    // Is `nodeId` a descendant of `activeNodeId`?
    const myAncestors = ancestorsOfNode[nodeId];
    if (myAncestors && myAncestors.includes(activeNodeId)) {
      return "descendant";
    }

    return "none";
  }

  return {
    status,
    consumedBits,
    totalBits,
    totalBytes,
    bytes,
    spanOfBit,
    nodeOfBit,
    roleGroupOfBit,
    diagSeverityOfBit,
    diagIndexOfBit,
    diagnostics,
    ancestorsOfNode,
    nodeById,
    spans,
    diffByteFlags,
    roleCounts,
    bitSliceInfo,
    diagnosticForBit,
    spansInByte,
    nodesInByte,
    breadcrumbForNode,
    isNodeHighlighted,
    getActiveBit,
    getActiveSpan,
    getActiveNodeId,
    extractBitsBinary: (startBit: number, bitLen: number) =>
      extractBitsBinaryFromBytes(bytes, startBit, bitLen),
  };
}
