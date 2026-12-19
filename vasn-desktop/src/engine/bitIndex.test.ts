import { describe, expect, it } from "vitest";
import type {
  DesktopBitSpan,
  DesktopTreeNode,
  TraceResponse,
} from "../api/types";
import {
  buildBitIndex,
  EMPTY_HOVER_STATE,
  ROLE_GROUP_LENGTH,
  ROLE_GROUP_PADDING,
  ROLE_GROUP_PREAMBLE,
  ROLE_GROUP_VALUE,
} from "./bitIndex";

function makeBaseTrace(overrides: Partial<TraceResponse>): TraceResponse {
  const totalBits = overrides.totalBits ?? 0;
  return {
    workspaceId: "ws-test",
    rule: "aper",
    rootType: "TestPDU",
    status: "ok",
    mode: "strict",
    hex: "",
    bytes: [],
    consumedBits: totalBits,
    totalBits,
    hasCompleteCoverage: true,
    rootNodeId: 0,
    nodes: [],
    spans: [],
    formats: { json: "{}", jsonSpans: "{}", xml: "<TestPDU/>", asn1: "{}" },
    diffByteIndices: [],
    diagnostics: [],
    ...overrides,
  };
}

describe("buildBitIndex", () => {
  it("handles an empty PDU (totalBits = 0) safely", () => {
    const trace = makeBaseTrace({
      hex: "",
      bytes: [],
      totalBits: 0,
      nodes: [],
      spans: [],
    });

    const idx = buildBitIndex(trace);
    expect(idx.totalBits).toBe(0);
    expect(idx.totalBytes).toBe(0);
    expect(idx.spanOfBit.length).toBe(0);
    expect(idx.nodeOfBit.length).toBe(0);
    expect(idx.roleGroupOfBit.length).toBe(0);
    expect(idx.spansInByte(0)).toEqual([]);
    expect(idx.nodesInByte(0)).toEqual([]);

    const info = idx.bitSliceInfo(0);
    expect(info.span).toBeNull();
    expect(info.node).toBeNull();
    expect(info.breadcrumbPath).toEqual([]);
    expect(info.rawBitsBinary).toBe("");
    expect(idx.isNodeHighlighted(0, EMPTY_HOVER_STATE)).toBe("none");
  });

  it("distinguishes APER alignment padding (align_pad), value, preamble, and open_type_length", () => {
    // Byte 0: 0b10_000000 (0x80) -> bit 0 = opt_bitmap (1), bit 1 = value (0), bits 2..8 = align_pad (6 bits of 0)
    // Byte 1: 0x02 (open_type_length = 2 bytes)
    // Byte 2..3: 0xAB, 0xCD (open type payload value = 16 bits)
    const nodes: DesktopTreeNode[] = [
      {
        id: 0,
        parent: null,
        depth: 0,
        fieldName: "S1AP-PDU",
        typeName: "S1AP-PDU",
        kind: "Sequence",
        summary: "{ ... }",
        startBit: 0,
        bitLen: 32,
        children: [1, 2],
        ownSpanIndices: [0],
        isExtension: false,
        isOpenType: false,
      },
      {
        id: 1,
        parent: 0,
        depth: 1,
        fieldName: "flag",
        typeName: "BOOLEAN",
        kind: "Boolean",
        summary: "false",
        startBit: 1,
        bitLen: 1,
        children: [],
        ownSpanIndices: [1],
        isExtension: false,
        isOpenType: false,
      },
      {
        id: 2,
        parent: 0,
        depth: 1,
        fieldName: "value",
        typeName: "OpenType",
        kind: "OpenType",
        summary: "0xABCD",
        startBit: 8,
        bitLen: 24,
        children: [],
        ownSpanIndices: [2, 3, 4],
        isExtension: false,
        isOpenType: true,
      },
    ];

    const spans: DesktopBitSpan[] = [
      {
        index: 0,
        startBit: 0,
        bitLen: 1,
        nodeId: 0,
        role: "opt_bitmap",
        roleGroup: "preamble",
        roleLabel: "Optional Bitmap",
        x691Clause: "X.691 §19.2",
      },
      {
        index: 1,
        startBit: 1,
        bitLen: 1,
        nodeId: 1,
        role: "value",
        roleGroup: "value",
        roleLabel: "Boolean Value",
        x691Clause: "X.691 §12",
      },
      {
        index: 2,
        startBit: 2,
        bitLen: 6,
        nodeId: 2,
        role: "align_pad",
        roleGroup: "padding",
        roleLabel: "APER Align Pad",
        x691Clause: "X.691 §11.1.4",
      },
      {
        index: 3,
        startBit: 8,
        bitLen: 8,
        nodeId: 2,
        role: "open_type_length",
        roleGroup: "length",
        roleLabel: "Open Type Length",
        x691Clause: "X.691 §11.2",
      },
      {
        index: 4,
        startBit: 16,
        bitLen: 16,
        nodeId: 2,
        role: "value",
        roleGroup: "value",
        roleLabel: "Open Type Payload",
        x691Clause: "X.691 §11.2",
      },
    ];

    const trace = makeBaseTrace({
      rule: "aper",
      hex: "8002ABCD",
      bytes: [0x80, 0x02, 0xab, 0xcd],
      totalBits: 32,
      nodes,
      spans,
      diffByteIndices: [2],
    });

    const idx = buildBitIndex(trace);

    expect(idx.roleGroupOfBit[0]).toBe(ROLE_GROUP_PREAMBLE);
    expect(idx.roleGroupOfBit[1]).toBe(ROLE_GROUP_VALUE);
    for (let b = 2; b < 8; b++) {
      expect(idx.roleGroupOfBit[b]).toBe(ROLE_GROUP_PADDING);
      expect(idx.spanOfBit[b]).toBe(2);
    }
    for (let b = 8; b < 16; b++) {
      expect(idx.roleGroupOfBit[b]).toBe(ROLE_GROUP_LENGTH);
      expect(idx.spanOfBit[b]).toBe(3);
    }
    for (let b = 16; b < 32; b++) {
      expect(idx.roleGroupOfBit[b]).toBe(ROLE_GROUP_VALUE);
      expect(idx.spanOfBit[b]).toBe(4);
    }

    // Byte 0 contains 3 distinct spans: opt_bitmap, value, align_pad
    expect(idx.spansInByte(0).map((s) => s.role)).toEqual([
      "opt_bitmap",
      "value",
      "align_pad",
    ]);

    // Check align_pad slice info at bit 5 (Byte 0, b2)
    const padInfo = idx.bitSliceInfo(5);
    expect(padInfo.byteIdx).toBe(0);
    expect(padInfo.bitInByte).toBe(2);
    expect(padInfo.span?.role).toBe("align_pad");
    expect(padInfo.rawBitsBinary).toBe("000000");
    expect(padInfo.unsignedDec).toBe("0");

    // Check open_type_length at bit 14 (Byte 1, b1)
    const lenInfo = idx.bitSliceInfo(14);
    expect(lenInfo.byteIdx).toBe(1);
    expect(lenInfo.bitInByte).toBe(1);
    expect(lenInfo.span?.role).toBe("open_type_length");
    expect(lenInfo.rawBitsBinary).toBe("00000010");
    expect(lenInfo.rawHex).toBe("0x02");
    expect(lenInfo.unsignedDec).toBe("2");

    // Check diff byte flags
    expect(idx.diffByteFlags[0]).toBe(0);
    expect(idx.diffByteFlags[2]).toBe(1);
    expect(idx.diffByteFlags[3]).toBe(0);
  });

  it("handles UPER unaligned bit spans crossing byte boundaries (startBit=5, bitLen=12)", () => {
    // 3 bytes = 24 bits:
    // Byte 0: 0b11010_101 = 0xD5 -> bits 0..5 = 11010 (26), bits 5..8 = 101
    // Byte 1: 0b01101100 = 0x6C -> bits 8..16 = 01101100
    // Byte 2: 0b1_0000000 = 0x80 -> bit 16 = 1, bits 17..24 = 0000000 (pdu_pad)
    // Span 1 (startBit=5, bitLen=12) => "101" + "01101100" + "1" = "101011011001" = 0xAD9 = 2777
    const nodes: DesktopTreeNode[] = [
      {
        id: 0,
        parent: null,
        depth: 0,
        fieldName: "RRC-Msg",
        typeName: "RRC-Msg",
        kind: "Sequence",
        summary: "RRC",
        startBit: 0,
        bitLen: 24,
        children: [1, 2],
        ownSpanIndices: [2],
        isExtension: false,
        isOpenType: false,
      },
      {
        id: 1,
        parent: 0,
        depth: 1,
        fieldName: "header5",
        typeName: "INTEGER (0..31)",
        kind: "Integer",
        summary: "26",
        startBit: 0,
        bitLen: 5,
        children: [],
        ownSpanIndices: [0],
        isExtension: false,
        isOpenType: false,
      },
      {
        id: 2,
        parent: 0,
        depth: 1,
        fieldName: "cellId12",
        typeName: "INTEGER (0..4095)",
        kind: "Integer",
        summary: "2777",
        startBit: 5,
        bitLen: 12,
        children: [],
        ownSpanIndices: [1],
        isExtension: false,
        isOpenType: false,
      },
    ];

    const spans: DesktopBitSpan[] = [
      {
        index: 0,
        startBit: 0,
        bitLen: 5,
        nodeId: 1,
        role: "value",
        roleGroup: "value",
        roleLabel: "Constrained Integer",
        x691Clause: "X.691 §13.2",
      },
      {
        index: 1,
        startBit: 5,
        bitLen: 12,
        nodeId: 2,
        role: "value",
        roleGroup: "value",
        roleLabel: "Constrained Integer",
        x691Clause: "X.691 §13.2",
      },
      {
        index: 2,
        startBit: 17,
        bitLen: 7,
        nodeId: 0,
        role: "pdu_pad",
        roleGroup: "padding",
        roleLabel: "Trailing PDU Pad",
        x691Clause: "X.691 §11.1.4",
      },
    ];

    const trace = makeBaseTrace({
      rule: "uper",
      hex: "D56C80",
      bytes: [0xd5, 0x6c, 0x80],
      totalBits: 24,
      nodes,
      spans,
    });

    const idx = buildBitIndex(trace);

    // Every bit in [5..17) maps to span 1 and node 2
    for (let b = 5; b < 17; b++) {
      expect(idx.spanOfBit[b]).toBe(1);
      expect(idx.nodeOfBit[b]).toBe(2);
    }

    // Check cross-byte extraction from a bit in byte 1 (bit 11)
    const slice = idx.bitSliceInfo(11);
    expect(slice.byteIdx).toBe(1);
    expect(slice.bitInByte).toBe(4);
    expect(slice.rawBitsBinary).toBe("101011011001");
    expect(slice.rawHex).toBe("0xAD9");
    expect(slice.unsignedDec).toBe("2777");
    expect(slice.node?.fieldName).toBe("cellId12");

    // Check spans touching each byte
    expect(idx.spansInByte(0).map((s) => s.index)).toEqual([0, 1]);
    expect(idx.spansInByte(1).map((s) => s.index)).toEqual([1]);
    expect(idx.spansInByte(2).map((s) => s.index)).toEqual([1, 2]);
  });

  it("resolves nested OpenType / Sequence ancestor paths and highlight states", () => {
    const nodes: DesktopTreeNode[] = [
      {
        id: 0,
        parent: null,
        depth: 0,
        fieldName: "S1AP-PDU",
        typeName: "S1AP-PDU",
        kind: "Choice",
        summary: "initiatingMessage",
        startBit: 0,
        bitLen: 32,
        children: [1],
        ownSpanIndices: [],
        isExtension: false,
        isOpenType: false,
      },
      {
        id: 1,
        parent: 0,
        depth: 1,
        fieldName: "initiatingMessage",
        typeName: "InitiatingMessage",
        kind: "Sequence",
        summary: "proc=17",
        startBit: 0,
        bitLen: 32,
        children: [2],
        ownSpanIndices: [],
        isExtension: false,
        isOpenType: false,
      },
      {
        id: 2,
        parent: 1,
        depth: 2,
        fieldName: "value",
        typeName: "S1SetupRequest",
        kind: "OpenType",
        summary: "S1SetupRequest",
        startBit: 8,
        bitLen: 24,
        children: [3],
        ownSpanIndices: [0],
        isExtension: false,
        isOpenType: true,
      },
      {
        id: 3,
        parent: 2,
        depth: 3,
        fieldName: "eNBname",
        typeName: "PrintableString",
        kind: "String",
        summary: "\"AB\"",
        startBit: 16,
        bitLen: 16,
        children: [],
        ownSpanIndices: [1],
        isExtension: false,
        isOpenType: false,
      },
    ];

    const spans: DesktopBitSpan[] = [
      {
        index: 0,
        startBit: 8,
        bitLen: 8,
        nodeId: 2,
        role: "open_type_length",
        roleGroup: "length",
        roleLabel: "Open Type Length",
        x691Clause: "X.691 §11.2",
      },
      {
        index: 1,
        startBit: 16,
        bitLen: 16,
        nodeId: 3,
        role: "value",
        roleGroup: "value",
        roleLabel: "PrintableString",
        x691Clause: "X.691 §30",
      },
    ];

    const trace = makeBaseTrace({
      hex: "00024142",
      bytes: [0x00, 0x02, 0x41, 0x42],
      totalBits: 32,
      nodes,
      spans,
    });

    const idx = buildBitIndex(trace);

    expect(idx.ancestorsOfNode[0]).toEqual([]);
    expect(idx.ancestorsOfNode[1]).toEqual([0]);
    expect(idx.ancestorsOfNode[2]).toEqual([0, 1]);
    expect(idx.ancestorsOfNode[3]).toEqual([0, 1, 2]);

    const slice = idx.bitSliceInfo(20);
    expect(slice.breadcrumbPath.map((n) => n.fieldName)).toEqual([
      "S1AP-PDU",
      "initiatingMessage",
      "value",
      "eNBname",
    ]);

    // Hovering bit 20 highlights node 3 as active, nodes 0/1/2 as ancestor
    const hoverLeafBit = { ...EMPTY_HOVER_STATE, hoveredBit: 20 };
    expect(idx.isNodeHighlighted(3, hoverLeafBit)).toBe("active");
    expect(idx.isNodeHighlighted(2, hoverLeafBit)).toBe("ancestor");
    expect(idx.isNodeHighlighted(1, hoverLeafBit)).toBe("ancestor");
    expect(idx.isNodeHighlighted(0, hoverLeafBit)).toBe("ancestor");

    // Hovering container node 1 highlights node 1 as active, 0 as ancestor, 2 & 3 as descendant
    const hoverContainer = { ...EMPTY_HOVER_STATE, hoveredNodeId: 1 };
    expect(idx.isNodeHighlighted(1, hoverContainer)).toBe("active");
    expect(idx.isNodeHighlighted(0, hoverContainer)).toBe("ancestor");
    expect(idx.isNodeHighlighted(2, hoverContainer)).toBe("descendant");
    expect(idx.isNodeHighlighted(3, hoverContainer)).toBe("descendant");

    // Strict selection-lock: once node 2 is selected (pinned), hovering node 3 or bit 20 must NOT hijack focus
    const lockedNode = {
      ...EMPTY_HOVER_STATE,
      pinnedNodeId: 2,
      hoveredNodeId: 3,
      hoveredBit: 20,
      hoveredByteIdx: 2,
    };
    expect(idx.getActiveNodeId(lockedNode)).toBe(2);
    expect(idx.getActiveBit(lockedNode)).toBeNull();
    expect(idx.isNodeHighlighted(2, lockedNode)).toBe("active");
    expect(idx.isNodeHighlighted(3, lockedNode)).toBe("descendant");
    expect(idx.isNodeHighlighted(1, lockedNode)).toBe("ancestor");

    // Strict selection-lock: once bit 10 (in node 2) is pinned, hovering bit 20 (in node 3) must NOT hijack focus
    const lockedBit = {
      ...EMPTY_HOVER_STATE,
      pinnedBit: 10,
      pinnedNodeId: 2,
      hoveredBit: 20,
      hoveredNodeId: 3,
    };
    expect(idx.getActiveBit(lockedBit)).toBe(10);
    expect(idx.getActiveSpan(lockedBit)?.index).toBe(0);
    expect(idx.getActiveNodeId(lockedBit)).toBe(2);
  });

  it("indexes a 64 KiB (524,288-bit) PDU in < 50ms with exact O(1) bit queries", () => {
    const byteCount = 65_536;
    const totalBits = byteCount * 8; // 524,288 bits
    const bytes = new Array<number>(byteCount);
    for (let i = 0; i < byteCount; i++) {
      bytes[i] = i & 0xff;
    }

    // 4,096 spans of 128 bits each (16 bytes each)
    const spanCount = 4096;
    const nodes: DesktopTreeNode[] = new Array(spanCount + 1);
    const rootChildren: number[] = new Array(spanCount);
    const spans: DesktopBitSpan[] = new Array(spanCount);

    for (let i = 0; i < spanCount; i++) {
      const nodeId = i + 1;
      rootChildren[i] = nodeId;
      nodes[nodeId] = {
        id: nodeId,
        parent: 0,
        depth: 1,
        fieldName: `item[${i}]`,
        typeName: "OCTET STRING (SIZE(16))",
        kind: "OctetString",
        summary: `16B`,
        startBit: i * 128,
        bitLen: 128,
        children: [],
        ownSpanIndices: [i],
        isExtension: false,
        isOpenType: false,
      };
      spans[i] = {
        index: i,
        startBit: i * 128,
        bitLen: 128,
        nodeId,
        role: i % 16 === 0 ? "length" : "value",
        roleGroup: i % 16 === 0 ? "length" : "value",
        roleLabel: i % 16 === 0 ? "Length" : "Octet String",
        x691Clause: "X.691 §17",
      };
    }

    nodes[0] = {
      id: 0,
      parent: null,
      depth: 0,
      fieldName: "BulkPDU",
      typeName: "BulkPDU",
      kind: "SequenceOf",
      summary: `${spanCount} items`,
      startBit: 0,
      bitLen: totalBits,
      children: rootChildren,
      ownSpanIndices: [],
      isExtension: false,
      isOpenType: false,
    };

    const trace = makeBaseTrace({
      bytes,
      totalBits,
      nodes,
      spans,
    });

    const t0 = performance.now();
    const idx = buildBitIndex(trace);
    const elapsedMs = performance.now() - t0;

    expect(elapsedMs).toBeLessThan(50);
    expect(idx.totalBits).toBe(524_288);
    expect(idx.spanOfBit.length).toBe(524_288);

    // Exact O(1) lookups across start, middle, and end
    expect(idx.spanOfBit[0]).toBe(0);
    expect(idx.nodeOfBit[0]).toBe(1);
    expect(idx.roleGroupOfBit[0]).toBe(ROLE_GROUP_LENGTH);

    const midBit = 2048 * 128 + 37;
    expect(idx.spanOfBit[midBit]).toBe(2048);
    expect(idx.nodeOfBit[midBit]).toBe(2049);
    const midInfo = idx.bitSliceInfo(midBit);
    expect(midInfo.node?.fieldName).toBe("item[2048]");
    expect(midInfo.breadcrumbPath.map((n) => n.fieldName)).toEqual([
      "BulkPDU",
      "item[2048]",
    ]);

    const lastBit = totalBits - 1;
    expect(idx.spanOfBit[lastBit]).toBe(spanCount - 1);
    expect(idx.nodeOfBit[lastBit]).toBe(spanCount);
    expect(idx.bitSliceInfo(lastBit).node?.fieldName).toBe(
      `item[${spanCount - 1}]`,
    );
  });

  it("sanitizes NaN, Infinity, negative, and float inputs without throwing", () => {
    const trace = makeBaseTrace({
      hex: "A55A",
      bytes: [0xa5, 0x5a],
      totalBits: 16,
      nodes: [
        {
          id: 0,
          parent: null,
          depth: 0,
          fieldName: "root",
          typeName: "Root",
          kind: "OctetString",
          summary: "A55A",
          startBit: 0,
          bitLen: 16,
          children: [],
          ownSpanIndices: [0],
          isExtension: false,
          isOpenType: false,
        },
      ],
      spans: [
        {
          index: 0,
          startBit: 0,
          bitLen: 16,
          nodeId: 0,
          role: "value",
          roleGroup: "value",
          roleLabel: "Value",
          x691Clause: "X.691 §17",
        },
      ],
    });

    const idx = buildBitIndex(trace);

    expect(idx.extractBitsBinary(Number.NaN, 8)).toBe("");
    expect(idx.extractBitsBinary(0, Number.NaN)).toBe("");
    expect(idx.extractBitsBinary(Number.POSITIVE_INFINITY, 8)).toBe("");
    expect(idx.extractBitsBinary(0, Number.POSITIVE_INFINITY)).toBe("");
    expect(idx.extractBitsBinary(-5, 8)).toBe("");
    expect(idx.extractBitsBinary(0, -5)).toBe("");
    // Floats truncate safely (1.7 -> 1, 4.9 -> 4 bits from 0xA5 = 10100101 -> bits [1..5) = "0100")
    expect(idx.extractBitsBinary(1.7, 4.9)).toBe("0100");

    expect(idx.bitSliceInfo(Number.NaN).span).toBeNull();
    expect(idx.bitSliceInfo(Number.POSITIVE_INFINITY).span).toBeNull();
    expect(idx.bitSliceInfo(-5).span).toBeNull();
    expect(idx.bitSliceInfo(1.7).bitOffset).toBe(1);

    expect(idx.spansInByte(Number.NaN)).toEqual([]);
    expect(idx.spansInByte(Number.POSITIVE_INFINITY)).toEqual([]);
    expect(idx.spansInByte(-5)).toEqual([]);
    expect(idx.spansInByte(1.7).length).toBe(1);

    expect(idx.nodesInByte(Number.NaN)).toEqual([]);
    expect(idx.nodesInByte(Number.POSITIVE_INFINITY)).toEqual([]);
    expect(idx.nodesInByte(-5)).toEqual([]);
    expect(idx.nodesInByte(1.7)).toEqual([0]);
  });

  it("indexes diagnostic fault ranges, warning vs error precedence, and EOF clamping", () => {
    const trace = makeBaseTrace({
      status: "partial",
      mode: "strict",
      hex: "00110020",
      bytes: [0x00, 0x11, 0x00, 0x20],
      consumedBits: 16,
      totalBits: 32,
      hasCompleteCoverage: false,
      diagnostics: [
        {
          index: 0,
          severity: "warning",
          kind: {
            type: "nonZeroPadding",
            paddingBits: 2,
            rawValue: 1,
            isAlignment: true,
          },
          bitOffset: 10,
          bitLen: 2,
          byteOffset: 1,
          bitInByte: 5,
          stepRole: "align_pad",
          x691Clause: "X.691 §11.1.4",
          message: "non-zero alignment padding",
          expected: "0",
          actual: "1",
          path: [],
          toleratable: true,
        },
        {
          index: 1,
          severity: "error",
          kind: {
            type: "truncatedBitstream",
            neededBits: 8,
            remainingBits: 0,
          },
          bitOffset: 32,
          bitLen: 0,
          byteOffset: 4,
          bitInByte: 0,
          stepRole: "value",
          x691Clause: "X.691 §11",
          message: "unexpected EOF",
          expected: "8 bits",
          actual: "0 bits",
          path: [],
          toleratable: false,
        },
      ],
    });

    const idx = buildBitIndex(trace);
    expect(idx.status).toBe("partial");
    expect(idx.consumedBits).toBe(16);
    expect(idx.diagnosticForBit(10)?.severity).toBe("warning");
    expect(idx.diagnosticForBit(11)?.severity).toBe("warning");
    expect(idx.diagnosticForBit(12)).toBeNull();
    expect(idx.diagnosticForBit(31)?.severity).toBe("error");
    expect(idx.diagnosticForBit(31)?.message).toBe("unexpected EOF");
  });
});
