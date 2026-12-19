export type EncodingRule = "aper" | "uper";
export type PayloadFormat = "json" | "xml" | "asn1";
export type UnrollTierName = "table" | "unrolled";
export type ProtocolSourceKind = "builtin" | "custom";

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
  missingModules?: string[];
}

export interface HealthResponse {
  ok: boolean;
  version: string;
}

export interface SourceFileDto {
  filename: string;
  content: string;
}

export interface ProtocolEntryDto {
  id: string;
  name: string;
  spec: string;
  description: string;
  sourceKind: ProtocolSourceKind;
  defaultRule: EncodingRule;
  defaultRoot: string;
  fileCount: number;
  files: string[];
  dirPath: string;
}

export interface ProtocolListResponse {
  userDir: string;
  protocolsDir: string;
  streamsDir: string;
  defaultStreamsDir: string;
  protocols: ProtocolEntryDto[];
}

export type PaletteId = "nordic" | "warm" | "swiss";

export interface UserConfigDto {
  locale: "zh" | "en";
  theme: "light" | "dark";
  palette?: PaletteId;
  streamsDir?: string | null;
  lastAsnDir?: string | null;
  lastHexDir?: string | null;
  lastExportDir?: string | null;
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
  sourcePaths: string[];
  defaultRule: EncodingRule;
  defaultRoot: string;
  recommendedRoots: string[];
  defaultProfile: string;
  modules: string[];
  rootTypes: string[];
  stats: SchemaStatsDto;
}

export type DecodeMode = "strict" | "tolerant";
export type DecodeStatus = "ok" | "partial" | "failed";
export type DiagnosticSeverity = "error" | "warning";

export interface DiagnosticFrameDto {
  nodeId?: number;
  fieldName: string;
  typeName: string;
  typeKind: string;
  constraint?: string;
  startBit: number;
}

export type DecodeErrorKindDto =
  | { type: "truncatedBitstream"; neededBits: number; remainingBits: number }
  | { type: "constraintViolation"; detail: string }
  | { type: "invalidChoiceIndex"; index: number; rootCount: number; isExtension: boolean }
  | { type: "invalidEnumIndex"; index: number; rootCount: number }
  | { type: "lengthOutOfBounds"; detail: string }
  | { type: "invalidFragmentation"; multiplier: number }
  | { type: "openTypeLengthMismatch"; declaredBits: number; consumedBits: number; remainingBits: number }
  | { type: "openTypeInnerError"; detail: string }
  | { type: "nonZeroPadding"; paddingBits: number; rawValue: number; isAlignment: boolean }
  | { type: "trailingBytes"; extraBits: number; expectedPadBits: number }
  | { type: "invalidCharacterEncoding"; detail: string }
  | { type: "invalidOidOrReal"; detail: string }
  | { type: "recursionLimitExceeded"; maxDepth: number }
  | { type: "other"; detail: string };

export interface DecodeDiagnosticDto {
  index: number;
  severity: DiagnosticSeverity;
  kind: DecodeErrorKindDto;
  bitOffset: number;
  bitLen: number;
  byteOffset: number;
  bitInByte: number;
  stepRole: string;
  x691Clause: string;
  message: string;
  expected: string;
  actual: string;
  suggestion?: string;
  path: DiagnosticFrameDto[];
  containerBounds?: [number, number];
  nodeId?: number;
  toleratable: boolean;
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
  isError?: boolean;
  diagIndex?: number | null;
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
  status: DecodeStatus;
  mode: DecodeMode;
  hex: string;
  bytes: number[];
  consumedBits: number;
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
  diagnostics: DecodeDiagnosticDto[];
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
  typeId: number;
  name: string;
  tier: UnrollTierName;
  isSimd: boolean;
  isHot: boolean;
}

export interface GenerateRustResponse {
  code: string;
  byteLen: number;
  lineCount: number;
  rule: EncodingRule;
  totalTypes: number;
  structCount: number;
  choiceCount: number;
  tableCount: number;
  unrolledCount: number;
  simdUnrolledCount: number;
  hotUnrolledCount: number;
  typeTiers: TypeTierDto[];
}

export interface ExportRustResponse {
  savedPath: string;
  bytesWritten: number;
}

export interface ReadHexFileResponse {
  path: string;
  filename: string;
  hex: string;
  byteLen: number;
  hintProtocol?: string | null;
  hintRule?: EncodingRule | null;
  hintRoot?: string | null;
  hintDescription?: string | null;
}

export interface SaveHexFileResponse {
  savedPath: string;
  bytesWritten: number;
  hexByteLen: number;
}

// Request Shapes

export interface LoadProtocolRequest {
  protocolId: string;
}

export interface AddCustomProtocolRequest {
  name: string;
  description?: string;
  defaultRule?: EncodingRule | null;
  defaultRoot?: string | null;
  paths: string[];
}

export interface DeleteCustomProtocolRequest {
  protocolId: string;
}

export interface ReadHexFileRequest {
  path: string;
}

export interface SaveHexFileRequest {
  path: string;
  hex: string;
  protocol?: string | null;
  rule?: EncodingRule | null;
  rootType?: string | null;
  description?: string | null;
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
  tolerant?: boolean;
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
  protocolId?: string;
}
