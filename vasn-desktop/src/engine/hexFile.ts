import type { EncodingRule } from "../api/types";

export interface ParsedHexFile {
  filename: string;
  hex: string;
  byteLen: number;
  hintProtocol?: string;
  hintRule?: EncodingRule;
  hintRoot?: string;
  hintDescription?: string;
}

/**
 * Parses a `.hex`, `.txt`, `.bin`, or `.per` File in browser mode with the exact same
 * header-comment (`# Protocol / Rule / Root / Description`) and hex/binary semantics
 * as the Rust backend `core::read_hex_file`.
 */
export async function parseBrowserHexFile(file: File): Promise<ParsedHexFile> {
  const filename = file.name || "payload.hex";
  const lower = filename.toLowerCase();
  const isBinaryExt = lower.endsWith(".bin") || lower.endsWith(".per");

  if (isBinaryExt) {
    const buf = new Uint8Array(await file.arrayBuffer());
    if (buf.length === 0) {
      throw new Error(`Binary payload file '${filename}' is empty`);
    }
    const hex = Array.from(buf, (b) => b.toString(16).toUpperCase().padStart(2, "0")).join(" ");
    return { filename, hex, byteLen: buf.length };
  }

  const text = await file.text();
  let hintProtocol: string | undefined;
  let hintRule: EncodingRule | undefined;
  let hintRoot: string | undefined;
  let hintDescription: string | undefined;
  let digits = "";

  for (const line of text.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;

    if (
      trimmed.startsWith("#") ||
      trimmed.startsWith("//") ||
      trimmed.startsWith("--")
    ) {
      const comment = trimmed.replace(/^(#|\/\/|--)\s*/, "");
      const colonIdx = comment.indexOf(":");
      if (colonIdx > 0) {
        const key = comment.slice(0, colonIdx).trim().toLowerCase();
        const val = comment.slice(colonIdx + 1).trim();
        if (val) {
          if (key === "protocol") hintProtocol = val;
          else if (key === "rule") {
            if (val.toLowerCase() === "aper") hintRule = "aper";
            else if (val.toLowerCase() === "uper") hintRule = "uper";
          } else if (key === "root") hintRoot = val;
          else if (key === "description") hintDescription = val;
        }
      }
      continue;
    }

    const dataPart = trimmed.split("#")[0].split("//")[0];
    for (const rawTok of dataPart.split(/[\s:,\-_]+/)) {
      if (!rawTok) continue;
      const tok = rawTok.replace(/^0[xX]/, "");
      if (!/^[0-9a-fA-F]+$/.test(tok)) {
        throw new Error(`Unexpected token '${rawTok}' in hex file '${filename}'`);
      }
      digits += tok.toUpperCase();
    }
  }

  if (!digits) {
    throw new Error(`No hexadecimal bytes found in '${filename}'`);
  }
  if (digits.length % 2 !== 0) {
    throw new Error(
      `Odd number of hexadecimal digits (${digits.length}) in '${filename}'`,
    );
  }

  const pairs: string[] = [];
  for (let i = 0; i < digits.length; i += 2) {
    pairs.push(digits.slice(i, i + 2));
  }

  return {
    filename,
    hex: pairs.join(" "),
    byteLen: pairs.length,
    hintProtocol,
    hintRule,
    hintRoot,
    hintDescription,
  };
}

/**
 * Formats a hex stream with clean `# Protocol / Rule / Root` header comments and 16-byte lines,
 * matching the Rust backend `core::save_hex_file` format.
 */
export function formatHexFileContent(options: {
  hex: string;
  protocol?: string;
  rule?: EncodingRule;
  rootType?: string;
  description?: string;
}): string {
  const digits = options.hex.replace(/[^0-9a-fA-F]/g, "").toUpperCase();
  if (!digits || digits.length % 2 !== 0) {
    throw new Error("Invalid or empty hexadecimal stream");
  }
  const lines: string[] = [];
  if (options.protocol?.trim()) {
    lines.push(`# Protocol: ${options.protocol.trim()}`);
  }
  if (options.rule) {
    lines.push(`# Rule: ${options.rule.toUpperCase()}`);
  }
  if (options.rootType?.trim()) {
    lines.push(`# Root: ${options.rootType.trim()}`);
  }
  if (options.description?.trim()) {
    lines.push(`# Description: ${options.description.trim()}`);
  }
  const pairs: string[] = [];
  for (let i = 0; i < digits.length; i += 2) {
    pairs.push(digits.slice(i, i + 2));
  }
  for (let i = 0; i < pairs.length; i += 16) {
    lines.push(pairs.slice(i, i + 16).join(" "));
  }
  return `${lines.join("\n")}\n`;
}
