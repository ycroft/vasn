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

export type SpanRoleGroup =
  | "value"
  | "preamble"
  | "extension"
  | "choice"
  | "length"
  | "padding";

export interface ApiError {
  code: string;
  message: string;
  detail?: string;
}

export interface HealthResponse {
  ok: boolean;
  version: string;
}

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
  iocKindCounts: {
    denseLut: number;
    simdSoaU16: number;
    sortedI64: number;
    empty: number;
  };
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

// Request Shapes

export interface LoadPresetRequest {
  presetId: string;
}

export interface CompileSourcesRequest {
  name: string;
  sources: SourceFileDto[];
  storagePolicy?: string;
  pathCaps?: Record<string, number>;
}

export interface LoadLocalPathsRequest {
  paths: string[];
}

export interface DecodePduRequest {
  workspaceId: string;
  rule: EncodingRule;
  rootType: string;
  hex: string;
}

export interface EncodeAndTraceRequest {
  workspaceId: string;
  rule: EncodingRule;
  rootType: string;
  inputFormat: PayloadFormat;
  payload: string;
  prevHex?: string;
}

export interface InspectIrRequest {
  workspaceId: string;
  rule: EncodingRule;
  query?: string;
  limit?: number;
}

export interface GenerateRustRequest {
  workspaceId: string;
  rule: EncodingRule;
  roots: string[];
  profileText: string;
  storagePolicy?: string;
  pathCaps?: Record<string, number>;
  forceTier?: UnrollTierName | null;
}

export interface ExportRustRequest {
  path: string;
  content: string;
}

export interface ExampleEntryDto {
  id: string;
  name: string;
  path: string;
  description: string;
  defaultRule: EncodingRule;
}

export interface DefaultPathsResponse {
  examplesDir?: string | null;
  examples: ExampleEntryDto[];
}

export interface PickDialogRequest {
  defaultDir?: string | null;
  defaultName?: string | null;
}

export interface PickDialogResponse {
  paths: string[];
  parentDir?: string | null;
}

export interface RecentWorkspaceEntry {
  name: string;
  paths: string[];
  parentDir: string;
  rule: EncodingRule;
  openedAt: number;
  presetFallbackId?: string;
}
