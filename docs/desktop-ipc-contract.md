# `vasn-desktop` IPC & HTTP Bridge Contract (`v1`)

> Frozen contract shared by `vasn-desktop/src-tauri/` (Tauri v2 commands + `vasn_web_bridge`) and `vasn-desktop/src/api/` (TypeScript transport).
> All JSON payloads use `camelCase` (`#[serde(rename_all = "camelCase")]`).

## Transport Mapping

| Command | Tauri v2 (`invoke`) | Web Bridge (`http://127.0.0.1:<port>`) |
| :--- | :--- | :--- |
| `list_presets` | `invoke("list_presets")` | `POST /api/list_presets` with `{}` |
| `load_preset` | `invoke("load_preset", { req })` | `POST /api/load_preset` with `req` |
| `compile_sources` | `invoke("compile_sources", { req })` | `POST /api/compile_sources` with `req` |
| `load_local_paths` | `invoke("load_local_paths", { req })` | `POST /api/load_local_paths` with `req` |
| `decode_pdu` | `invoke("decode_pdu", { req })` | `POST /api/decode_pdu` with `req` |
| `encode_and_trace` | `invoke("encode_and_trace", { req })` | `POST /api/encode_and_trace` with `req` |
| `inspect_ir` | `invoke("inspect_ir", { req })` | `POST /api/inspect_ir` with `req` |
| `generate_rust` | `invoke("generate_rust", { req })` | `POST /api/generate_rust` with `req` |
| `export_rust_file` | `invoke("export_rust_file", { req })` | `POST /api/export_rust_file` with `req` |

- Errors return `ApiError { code: string, message: string, detail?: string }` (HTTP 400/422/500 JSON on Web Bridge; rejected stringified JSON or structured error object in Tauri v2).
- `GET /api/health` returns `{ ok: true, version: "0.1.0" }`.

## TypeScript / Rust DTO Definitions (1:1 Alignment)

```ts
export type EncodingRule = "aper" | "uper";
export type PayloadFormat = "json" | "xml" | "asn1";
export type UnrollTierName = "tier0" | "tier1" | "tier2";
export type SpanRoleName =
  | "value"
  | "opt_bitmap"
  | "ext_marker"
  | "ext_bitmap_length"
  | "ext_bitmap"
  | "choice_index"
  | "length"
  | "align_pad"
  | "open_type_length"
  | "fragment_length"
  | "pdu_pad";
export type SpanRoleGroup = "value" | "preamble" | "extension" | "choice" | "length" | "padding";

export interface SourceFileDto {
  filename: string;
  content: string;
}

export interface PresetSummary {
  id: string;
  name: string;
  description: string;
  defaultRule: EncodingRule;
  defaultRoot: string;
  sampleHex: string;
  sampleName: string;
  defaultProfile: string;
  isLocal3gpp: boolean;
}

export interface SchemaStatsDto {
  moduleCount: number;
  typeCount: number;
  rootTypeCount: number;
  memberCount: number;
  iocSetCount: number;
  iocKindCounts: { denseLut: number; simdSoaU16: number; sortedI64: number; empty: number };
  simdHintCounts: {
    none: number;
    fixedBitWindow: number;
    batchConstrainedInt: number;
    unalignedBitCopy: number;
    preambleScan: number;
    simdIocU16: number;
    restrictedStringPack: number;
  };
}

export interface WorkspaceLoadedResponse {
  workspaceId: string;
  name: string;
  sources: SourceFileDto[];
  defaultRule: EncodingRule;
  defaultRoot: string;
  sampleHex: string;
  defaultProfile: string;
  modules: string[];
  rootTypes: string[];
  stats: SchemaStatsDto;
}

export interface DesktopTreeNode {
  id: number;
  parent: number | null;
  depth: number;
  fieldName: string;
  typeName: string;
  kind: string;
  summary: string;
  startBit: number;
  bitLen: number;
  children: number[];
  ownSpanIndices: number[];
  isExtension: boolean;
  isOpenType: boolean;
}

export interface DesktopBitSpan {
  index: number;
  startBit: number;
  bitLen: number;
  nodeId: number;
  role: SpanRoleName;
  roleGroup: SpanRoleGroup;
  roleLabel: string;
  x691Clause: string;
}

export interface TraceResponse {
  workspaceId: string;
  rule: EncodingRule;
  rootType: string;
  hex: string;
  bytes: number[];
  totalBits: number;
  hasCompleteCoverage: boolean;
  rootNodeId: number;
  nodes: DesktopTreeNode[];
  spans: DesktopBitSpan[];
  formats: {
    json: string;
    jsonSpans: string;
    xml: string;
    asn1: string;
  };
  diffByteIndices: number[];
}

export interface IrTypeEntryDto {
  typeId: number;
  module: string;
  name: string;
  kind: string;
  regime: string;
  bitWidth: number;
  fixedBitWidth: number;
  lb: string;
  ub: string;
  storage: string;
  staticCap: number;
  simdHint: string;
  preambleBits: number;
  isExtensible: boolean;
  memberCount: number;
  iocSetId: number | null;
}

export interface IrIocSetDto {
  id: number;
  name: string;
  dispatchKind: string;
  count: number;
  extensible: boolean;
  sampleKeys: string[];
}

export interface IrInspectResponse {
  rule: EncodingRule;
  totalTypes: number;
  types: IrTypeEntryDto[];
  iocSets: IrIocSetDto[];
}

export interface TypeTierDto {
  name: string;
  kind: string;
  tier: UnrollTierName;
  simdHint: string;
}

export interface GenerateRustResponse {
  code: string;
  byteLen: number;
  lineCount: number;
  rule: EncodingRule;
  totalTypes: number;
  structCount: number;
  choiceCount: number;
  tier0Count: number;
  tier1Count: number;
  tier2Count: number;
  typeTiers: TypeTierDto[];
}

export interface ExportRustResponse {
  savedPath: string;
  bytesWritten: number;
}
```

## Request Shapes

- `LoadPresetRequest`: `{ presetId: string }`
- `CompileSourcesRequest`: `{ name: string, sources: SourceFileDto[], storagePolicy?: string, pathCaps?: Record<string, number> }`
- `LoadLocalPathsRequest`: `{ paths: string[] }`
- `DecodePduRequest`: `{ workspaceId: string, rule: EncodingRule, rootType: string, hex: string }`
- `EncodeAndTraceRequest`: `{ workspaceId: string, rule: EncodingRule, rootType: string, inputFormat: PayloadFormat, payload: string, prevHex?: string }`
- `InspectIrRequest`: `{ workspaceId: string, rule: EncodingRule, query?: string, limit?: number }`
- `GenerateRustRequest`: `{ workspaceId: string, rule: EncodingRule, roots: string[], profileText: string, storagePolicy?: string, pathCaps?: Record<string, number>, forceTier?: UnrollTierName | null }`
- `ExportRustRequest`: `{ path: string, content: string }`
