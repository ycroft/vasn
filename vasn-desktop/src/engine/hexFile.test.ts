import { describe, expect, it } from "vitest";
import { formatHexFileContent, parseBrowserHexFile } from "./hexFile";

describe("parseBrowserHexFile", () => {
  it("parses .hex text with # metadata headers and whitespace into clean uppercase hex", async () => {
    const content = [
      "# Protocol: s1ap",
      "# Rule: APER",
      "# Root: S1AP-PDU",
      "# Description: S1SetupRequest",
      "00 11 00 1f",
      "00 00 03 # inline comment",
    ].join("\n");
    const file = new File([content], "s1_setup_request.hex", {
      type: "text/plain",
    });

    const parsed = await parseBrowserHexFile(file);
    expect(parsed.filename).toBe("s1_setup_request.hex");
    expect(parsed.hex).toBe("00 11 00 1F 00 00 03");
    expect(parsed.byteLen).toBe(7);
    expect(parsed.hintProtocol).toBe("s1ap");
    expect(parsed.hintRule).toBe("aper");
    expect(parsed.hintRoot).toBe("S1AP-PDU");
    expect(parsed.hintDescription).toBe("S1SetupRequest");
  });

  it("converts raw .bin binary bytes directly into uppercase space-separated hex pairs", async () => {
    const bytes = new Uint8Array([0x41, 0x2d, 0xea, 0xdb, 0xee, 0xf6]);
    const file = new File([bytes], "ul_ccch.bin", {
      type: "application/octet-stream",
    });

    const parsed = await parseBrowserHexFile(file);
    expect(parsed.hex).toBe("41 2D EA DB EE F6");
    expect(parsed.byteLen).toBe(6);
  });

  it("rejects odd-length or non-hex payloads", async () => {
    const bad = new File(["00 11 F"], "broken.hex", { type: "text/plain" });
    await expect(parseBrowserHexFile(bad)).rejects.toThrow(/Odd number/i);
  });

  it("round-trips formatHexFileContent back through parseBrowserHexFile cleanly", async () => {
    const formatted = formatHexFileContent({
      hex: "00110020 00000100 3b000800 00f11000 000001aa bbcc",
      protocol: "s1ap",
      rule: "aper",
      rootType: "S1AP-PDU",
      description: "Saved from Trace Tab",
    });

    expect(formatted).toContain("# Protocol: s1ap");
    expect(formatted).toContain("# Rule: APER");
    expect(formatted).toContain("# Root: S1AP-PDU");
    expect(formatted).toContain("# Description: Saved from Trace Tab");

    const file = new File([formatted], "saved_s1ap.hex", { type: "text/plain" });
    const parsed = await parseBrowserHexFile(file);
    expect(parsed.byteLen).toBe(22);
    expect(parsed.hex).toBe(
      "00 11 00 20 00 00 01 00 3B 00 08 00 00 F1 10 00 00 00 01 AA BB CC",
    );
    expect(parsed.hintProtocol).toBe("s1ap");
    expect(parsed.hintRule).toBe("aper");
    expect(parsed.hintRoot).toBe("S1AP-PDU");
  });
});

