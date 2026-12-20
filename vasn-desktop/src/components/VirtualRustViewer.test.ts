import { describe, expect, it } from "vitest";
import {
  computeVisibleRange,
  findSearchMatches,
  tokenizeRustLine,
} from "./VirtualRustViewer";

describe("VirtualRustViewer engine", () => {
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
    expect(strTokens.some((t) => t.kind === "str" && t.text === '"hello // not comment"')).toBe(
      true,
    );
    expect(strTokens.some((t) => t.kind === "comment" && t.text === "// trailing")).toBe(
      true,
    );

    const numTokens = tokenizeRustLine("const MASK: u64 = 0xDEAD_BEEFu64 + 16;");
    expect(numTokens.some((t) => t.kind === "num" && t.text === "0xDEAD_BEEFu64")).toBe(
      true,
    );
    expect(numTokens.some((t) => t.kind === "num" && t.text === "16")).toBe(true);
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
