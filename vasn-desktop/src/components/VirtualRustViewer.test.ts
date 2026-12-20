import { describe, expect, it } from "vitest";
import {
  computeVisibleRange,
  findSearchMatches,
  tokenizeAsn1Line,
  tokenizeCodeLine,
  tokenizeRustLine,
} from "./VirtualCodeViewer";

describe("VirtualCodeViewer engine", () => {
  it("tokenizes Rust attributes, keywords, core types, strings, numbers, and comments losslessly", () => {
    const samples = [
      "#[inline(always)] // fused bit window",
      "#![no_std]",
      "pub fn decode<'a>(r: &mut BitReader<'a>, arena: &'a BumpArena) -> Result<AsnOpt<u32>, CodecError> {",
      '    let msg = "escaped \\"quote\\" // not a comment"; // real comment',
      "    let mask: u64 = 0xFF_00u64 | 0b1010_0101 | 42;",
      "    if let Some(val) = r.read_bits(8) { Ok(val) } else { Err(CodecError::Eof) }",
    ];

    for (const line of samples) {
      const tokens = tokenizeRustLine(line);
      // Reconstructing all token texts must match the exact original line byte-for-byte
      expect(tokens.map((t) => t.text).join("")).toBe(line);
      expect(tokenizeCodeLine(line, "rust")).toEqual(tokens);
    }

    const attrTokens = tokenizeRustLine("#[inline(always)] // fused bit window");
    expect(attrTokens.map((t) => [t.kind, t.text])).toEqual([
      ["attr", "#[inline(always)] "],
      ["comment", "// fused bit window"],
    ]);

    const fnTokens = tokenizeRustLine(
      "pub fn decode<'a>(r: &mut BitReader<'a>) -> Result<u32, CodecError>",
    );
    expect(fnTokens.some((t) => t.kind === "kw" && t.text === "pub")).toBe(true);
    expect(fnTokens.some((t) => t.kind === "kw" && t.text === "fn")).toBe(true);
    expect(fnTokens.some((t) => t.kind === "type" && t.text === "BitReader")).toBe(true);
    expect(fnTokens.some((t) => t.kind === "type" && t.text === "Result")).toBe(true);
    expect(fnTokens.some((t) => t.kind === "type" && t.text === "u32")).toBe(true);
    expect(fnTokens.some((t) => t.kind === "type" && t.text === "CodecError")).toBe(true);

    const strTokens = tokenizeRustLine(
      'let s = "hello // not comment"; // trailing',
    );
    expect(
      strTokens.some((t) => t.kind === "str" && t.text === '"hello // not comment"'),
    ).toBe(true);
    expect(strTokens.some((t) => t.kind === "comment" && t.text === "// trailing")).toBe(
      true,
    );

    const numTokens = tokenizeRustLine("const MASK: u64 = 0xDEAD_BEEFu64 + 16;");
    expect(numTokens.some((t) => t.kind === "num" && t.text === "0xDEAD_BEEFu64")).toBe(
      true,
    );
    expect(numTokens.some((t) => t.kind === "num" && t.text === "16")).toBe(true);
  });

  it("tokenizes ASN.1 comments, keywords, hyphenated types, IOC fields, numbers, strings, and operators losslessly", () => {
    const samples = [
      "S1AP-PDU-Descriptions DEFINITIONS AUTOMATIC TAGS ::= BEGIN",
      "-- 3GPP TS 36.413 Rel-17",
      "--------------------------------------------------",
      "S1AP-ELEMENTARY-PROCEDURE ::= CLASS {",
      "    &InitiatingMessage,",
      "    &id ProcedureCode UNIQUE,",
      "    &criticality Criticality DEFAULT ignore",
      '} WITH SYNTAX { INITIATING MESSAGE &InitiatingMessage "tag" }',
      "E-RABToBeSetupList ::= SEQUENCE (SIZE (1..maxnoofE-RABs, ...)) OF ProtocolIE-SingleContainer",
      "mask BIT STRING DEFAULT '01011010'B, hex OCTET STRING DEFAULT 'DEADBEEF'H /* inline */",
      "id -- inline comment -- INTEGER (0..65535) OPTIONAL, -- trailing",
      "label UTF8String (SIZE (1..64))",
    ];

    for (const line of samples) {
      const tokens = tokenizeAsn1Line(line);
      expect(tokens.map((t) => t.text).join("")).toBe(line);
      expect(tokenizeCodeLine(line, "asn1")).toEqual(tokens);
    }

    const defTokens = tokenizeAsn1Line(
      "S1AP-PDU-Descriptions DEFINITIONS AUTOMATIC TAGS ::= BEGIN",
    );
    expect(
      defTokens.some((t) => t.kind === "type" && t.text === "S1AP-PDU-Descriptions"),
    ).toBe(true);
    expect(defTokens.some((t) => t.kind === "kw" && t.text === "DEFINITIONS")).toBe(true);
    expect(defTokens.some((t) => t.kind === "kw" && t.text === "AUTOMATIC")).toBe(true);
    expect(defTokens.some((t) => t.kind === "kw" && t.text === "TAGS")).toBe(true);
    expect(defTokens.some((t) => t.kind === "op" && t.text === "::=")).toBe(true);
    expect(defTokens.some((t) => t.kind === "kw" && t.text === "BEGIN")).toBe(true);

    const iocTokens = tokenizeAsn1Line("    &id ProcedureCode UNIQUE, &Type");
    expect(iocTokens.some((t) => t.kind === "attr" && t.text === "&id")).toBe(true);
    expect(iocTokens.some((t) => t.kind === "type" && t.text === "ProcedureCode")).toBe(
      true,
    );
    expect(iocTokens.some((t) => t.kind === "kw" && t.text === "UNIQUE")).toBe(true);
    expect(iocTokens.some((t) => t.kind === "attr" && t.text === "&Type")).toBe(true);

    const litTokens = tokenizeAsn1Line(
      `a BIT STRING DEFAULT '0101'B, b 'CAFE'H, c "hello", d INTEGER (0..255, ...) -- note`,
    );
    expect(litTokens.some((t) => t.kind === "num" && t.text === "'0101'B")).toBe(true);
    expect(litTokens.some((t) => t.kind === "num" && t.text === "'CAFE'H")).toBe(true);
    expect(litTokens.some((t) => t.kind === "str" && t.text === '"hello"')).toBe(true);
    expect(litTokens.some((t) => t.kind === "num" && t.text === "0")).toBe(true);
    expect(litTokens.some((t) => t.kind === "num" && t.text === "255")).toBe(true);
    expect(litTokens.some((t) => t.kind === "op" && t.text === "..")).toBe(true);
    expect(litTokens.some((t) => t.kind === "op" && t.text === "...")).toBe(true);
    expect(litTokens.some((t) => t.kind === "comment" && t.text === "-- note")).toBe(true);

    const inlineCommentTokens = tokenizeAsn1Line(
      "id -- inline -- INTEGER /* block */ OPTIONAL",
    );
    expect(
      inlineCommentTokens.some((t) => t.kind === "comment" && t.text === "-- inline --"),
    ).toBe(true);
    expect(
      inlineCommentTokens.some((t) => t.kind === "kw" && t.text === "INTEGER"),
    ).toBe(true);
    expect(
      inlineCommentTokens.some((t) => t.kind === "comment" && t.text === "/* block */"),
    ).toBe(true);
    expect(
      inlineCommentTokens.some((t) => t.kind === "kw" && t.text === "OPTIONAL"),
    ).toBe(true);
  });

  it("computes bounded visible slice for 250,000-line files with overscan", () => {
    const top = computeVisibleRange(250_000, 0, 570, 19, 20);
    expect(top).toEqual({ startLine: 0, endLine: 50 });

    const mid = computeVisibleRange(250_000, 100_000 * 19, 570, 19, 20);
    expect(mid.startLine).toBe(99_980);
    expect(mid.endLine).toBe(100_050);
    expect(mid.endLine - mid.startLine).toBe(70);

    const bottom = computeVisibleRange(250_000, 249_990 * 19, 570, 19, 20);
    expect(bottom.endLine).toBe(250_000);
    expect(bottom.startLine).toBe(249_970);
  });

  it("searches 200,000 lines case-insensitively and returns 1-based line numbers", () => {
    const lines = new Array<string>(200_000).fill("    let x: u32 = 0;");
    lines[41] = "pub struct S1apPdu<'a> {";
    lines[123_455] = "impl<'a> S1apPdu<'a> {";
    const matches = findSearchMatches(lines, "s1appdu");
    expect(matches).toEqual([42, 123_456]);
    expect(findSearchMatches(lines, "   ")).toEqual([]);
  });
});
