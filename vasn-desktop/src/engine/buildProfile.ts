import type {
  ApiExportMode,
  BuildProfileCodegenDto,
  BuildProfileCostModelDto,
  BuildProfileDataDto,
  BuildProfileMemoryDto,
  MemoryStorageMode,
  SavedProfileDto,
} from "../api/types";

export const BUILTIN_DEFAULT_PROFILE_ID = "default";
export const BUILD_PROFILE_SCHEMA_VERSION = 1;
export const MIN_AUTO_STATIC_THRESHOLD = 0;
export const MAX_AUTO_STATIC_THRESHOLD = 65535;
export const DEFAULT_AUTO_STATIC_THRESHOLD = 16;
export const MIN_STATIC_CAP = 1;
export const MAX_STATIC_CAP = 65535;
export const MIN_HOT_DEPTH = 1;
export const MAX_HOT_DEPTH = 16;

export type CostModelIntFieldKey = keyof BuildProfileCostModelDto;

export const COST_MODEL_BOUNDS: Record<
  CostModelIntFieldKey,
  { min: number; max: number; default: number }
> = {
  maxColdUnrollRootFields: { min: 0, max: 1024, default: 24 },
  minBitWindowSavedReads: { min: 1, max: 64, default: 2 },
  minBitWindowCoverageNum: { min: 0, max: 1000, default: 1 },
  minBitWindowCoverageDen: { min: 1, max: 1000, default: 3 },
  minSparsePreambleRun: { min: 2, max: 256, default: 8 },
  maxHotIocPropagationEntries: { min: 0, max: 1024, default: 16 },
  maxInlineAlwaysSeqFields: { min: 0, max: 256, default: 8 },
  maxInlineAlwaysChoiceArms: { min: 0, max: 256, default: 4 },
  maxCrossLayerFuseDepth: { min: 1, max: 8, default: 4 },
  maxSroaAnalysisDepth: { min: 0, max: 16, default: 8 },
  maxSroaWrapperDepth: { min: 0, max: 16, default: 4 },
  maxAutoSeqOfElemFields: { min: 0, max: 64, default: 12 },
  maxAutoSeqOfChildDepth: { min: 0, max: 4, default: 2 },
  maxAutoChoiceArms: { min: 0, max: 64, default: 16 },
  maxAutoRootEnvelopeDepth: { min: 0, max: 12, default: 6 },
  maxAutoRootStructFields: { min: 0, max: 64, default: 12 },
  maxAutoRootBodyHops: { min: 0, max: 8, default: 2 },
  maxAutoRootBodyTotalFields: { min: 0, max: 256, default: 32 },
  maxAutoChoiceArmZeroExtFields: { min: 0, max: 64, default: 6 },
  maxAutoFlatContainerChoiceArms: { min: 0, max: 64, default: 8 },
  maxAutoInlineSeqFields: { min: 0, max: 64, default: 12 },
  maxAutoInlineNonUnitFields: { min: 0, max: 64, default: 4 },
  maxAutoInlineChoiceArms: { min: 0, max: 64, default: 2 },
};

export function createDefaultCostModel(): BuildProfileCostModelDto {
  return {
    maxColdUnrollRootFields: COST_MODEL_BOUNDS.maxColdUnrollRootFields.default,
    minBitWindowSavedReads: COST_MODEL_BOUNDS.minBitWindowSavedReads.default,
    minBitWindowCoverageNum: COST_MODEL_BOUNDS.minBitWindowCoverageNum.default,
    minBitWindowCoverageDen: COST_MODEL_BOUNDS.minBitWindowCoverageDen.default,
    minSparsePreambleRun: COST_MODEL_BOUNDS.minSparsePreambleRun.default,
    maxHotIocPropagationEntries:
      COST_MODEL_BOUNDS.maxHotIocPropagationEntries.default,
    maxInlineAlwaysSeqFields: COST_MODEL_BOUNDS.maxInlineAlwaysSeqFields.default,
    maxInlineAlwaysChoiceArms:
      COST_MODEL_BOUNDS.maxInlineAlwaysChoiceArms.default,
    maxCrossLayerFuseDepth: COST_MODEL_BOUNDS.maxCrossLayerFuseDepth.default,
    maxSroaAnalysisDepth: COST_MODEL_BOUNDS.maxSroaAnalysisDepth.default,
    maxSroaWrapperDepth: COST_MODEL_BOUNDS.maxSroaWrapperDepth.default,
    maxAutoSeqOfElemFields: COST_MODEL_BOUNDS.maxAutoSeqOfElemFields.default,
    maxAutoSeqOfChildDepth: COST_MODEL_BOUNDS.maxAutoSeqOfChildDepth.default,
    maxAutoChoiceArms: COST_MODEL_BOUNDS.maxAutoChoiceArms.default,
    maxAutoRootEnvelopeDepth:
      COST_MODEL_BOUNDS.maxAutoRootEnvelopeDepth.default,
    maxAutoRootStructFields: COST_MODEL_BOUNDS.maxAutoRootStructFields.default,
    maxAutoRootBodyHops: COST_MODEL_BOUNDS.maxAutoRootBodyHops.default,
    maxAutoRootBodyTotalFields:
      COST_MODEL_BOUNDS.maxAutoRootBodyTotalFields.default,
    maxAutoChoiceArmZeroExtFields:
      COST_MODEL_BOUNDS.maxAutoChoiceArmZeroExtFields.default,
    maxAutoFlatContainerChoiceArms:
      COST_MODEL_BOUNDS.maxAutoFlatContainerChoiceArms.default,
    maxAutoInlineSeqFields: COST_MODEL_BOUNDS.maxAutoInlineSeqFields.default,
    maxAutoInlineNonUnitFields:
      COST_MODEL_BOUNDS.maxAutoInlineNonUnitFields.default,
    maxAutoInlineChoiceArms: COST_MODEL_BOUNDS.maxAutoInlineChoiceArms.default,
  };
}

export function normalizeCostModel(
  input: Partial<BuildProfileCostModelDto> | null | undefined,
): BuildProfileCostModelDto {
  const def = createDefaultCostModel();
  if (!input || typeof input !== "object") return def;

  const den = clampInt(
    input.minBitWindowCoverageDen,
    COST_MODEL_BOUNDS.minBitWindowCoverageDen.min,
    COST_MODEL_BOUNDS.minBitWindowCoverageDen.max,
    def.minBitWindowCoverageDen,
  );
  const num = clampInt(
    input.minBitWindowCoverageNum,
    COST_MODEL_BOUNDS.minBitWindowCoverageNum.min,
    den,
    Math.min(def.minBitWindowCoverageNum, den),
  );

  return {
    maxColdUnrollRootFields: clampInt(
      input.maxColdUnrollRootFields,
      COST_MODEL_BOUNDS.maxColdUnrollRootFields.min,
      COST_MODEL_BOUNDS.maxColdUnrollRootFields.max,
      def.maxColdUnrollRootFields,
    ),
    minBitWindowSavedReads: clampInt(
      input.minBitWindowSavedReads,
      COST_MODEL_BOUNDS.minBitWindowSavedReads.min,
      COST_MODEL_BOUNDS.minBitWindowSavedReads.max,
      def.minBitWindowSavedReads,
    ),
    minBitWindowCoverageNum: num,
    minBitWindowCoverageDen: den,
    minSparsePreambleRun: clampInt(
      input.minSparsePreambleRun,
      COST_MODEL_BOUNDS.minSparsePreambleRun.min,
      COST_MODEL_BOUNDS.minSparsePreambleRun.max,
      def.minSparsePreambleRun,
    ),
    maxHotIocPropagationEntries: clampInt(
      input.maxHotIocPropagationEntries,
      COST_MODEL_BOUNDS.maxHotIocPropagationEntries.min,
      COST_MODEL_BOUNDS.maxHotIocPropagationEntries.max,
      def.maxHotIocPropagationEntries,
    ),
    maxInlineAlwaysSeqFields: clampInt(
      input.maxInlineAlwaysSeqFields,
      COST_MODEL_BOUNDS.maxInlineAlwaysSeqFields.min,
      COST_MODEL_BOUNDS.maxInlineAlwaysSeqFields.max,
      def.maxInlineAlwaysSeqFields,
    ),
    maxInlineAlwaysChoiceArms: clampInt(
      input.maxInlineAlwaysChoiceArms,
      COST_MODEL_BOUNDS.maxInlineAlwaysChoiceArms.min,
      COST_MODEL_BOUNDS.maxInlineAlwaysChoiceArms.max,
      def.maxInlineAlwaysChoiceArms,
    ),
    maxCrossLayerFuseDepth: clampInt(
      input.maxCrossLayerFuseDepth,
      COST_MODEL_BOUNDS.maxCrossLayerFuseDepth.min,
      COST_MODEL_BOUNDS.maxCrossLayerFuseDepth.max,
      def.maxCrossLayerFuseDepth,
    ),
    maxSroaAnalysisDepth: clampInt(
      input.maxSroaAnalysisDepth,
      COST_MODEL_BOUNDS.maxSroaAnalysisDepth.min,
      COST_MODEL_BOUNDS.maxSroaAnalysisDepth.max,
      def.maxSroaAnalysisDepth,
    ),
    maxSroaWrapperDepth: clampInt(
      input.maxSroaWrapperDepth,
      COST_MODEL_BOUNDS.maxSroaWrapperDepth.min,
      COST_MODEL_BOUNDS.maxSroaWrapperDepth.max,
      def.maxSroaWrapperDepth,
    ),
    maxAutoSeqOfElemFields: clampInt(
      input.maxAutoSeqOfElemFields,
      COST_MODEL_BOUNDS.maxAutoSeqOfElemFields.min,
      COST_MODEL_BOUNDS.maxAutoSeqOfElemFields.max,
      def.maxAutoSeqOfElemFields,
    ),
    maxAutoSeqOfChildDepth: clampInt(
      input.maxAutoSeqOfChildDepth,
      COST_MODEL_BOUNDS.maxAutoSeqOfChildDepth.min,
      COST_MODEL_BOUNDS.maxAutoSeqOfChildDepth.max,
      def.maxAutoSeqOfChildDepth,
    ),
    maxAutoChoiceArms: clampInt(
      input.maxAutoChoiceArms,
      COST_MODEL_BOUNDS.maxAutoChoiceArms.min,
      COST_MODEL_BOUNDS.maxAutoChoiceArms.max,
      def.maxAutoChoiceArms,
    ),
    maxAutoRootEnvelopeDepth: clampInt(
      input.maxAutoRootEnvelopeDepth,
      COST_MODEL_BOUNDS.maxAutoRootEnvelopeDepth.min,
      COST_MODEL_BOUNDS.maxAutoRootEnvelopeDepth.max,
      def.maxAutoRootEnvelopeDepth,
    ),
    maxAutoRootStructFields: clampInt(
      input.maxAutoRootStructFields,
      COST_MODEL_BOUNDS.maxAutoRootStructFields.min,
      COST_MODEL_BOUNDS.maxAutoRootStructFields.max,
      def.maxAutoRootStructFields,
    ),
    maxAutoRootBodyHops: clampInt(
      input.maxAutoRootBodyHops,
      COST_MODEL_BOUNDS.maxAutoRootBodyHops.min,
      COST_MODEL_BOUNDS.maxAutoRootBodyHops.max,
      def.maxAutoRootBodyHops,
    ),
    maxAutoRootBodyTotalFields: clampInt(
      input.maxAutoRootBodyTotalFields,
      COST_MODEL_BOUNDS.maxAutoRootBodyTotalFields.min,
      COST_MODEL_BOUNDS.maxAutoRootBodyTotalFields.max,
      def.maxAutoRootBodyTotalFields,
    ),
    maxAutoChoiceArmZeroExtFields: clampInt(
      input.maxAutoChoiceArmZeroExtFields,
      COST_MODEL_BOUNDS.maxAutoChoiceArmZeroExtFields.min,
      COST_MODEL_BOUNDS.maxAutoChoiceArmZeroExtFields.max,
      def.maxAutoChoiceArmZeroExtFields,
    ),
    maxAutoFlatContainerChoiceArms: clampInt(
      input.maxAutoFlatContainerChoiceArms,
      COST_MODEL_BOUNDS.maxAutoFlatContainerChoiceArms.min,
      COST_MODEL_BOUNDS.maxAutoFlatContainerChoiceArms.max,
      def.maxAutoFlatContainerChoiceArms,
    ),
    maxAutoInlineSeqFields: clampInt(
      input.maxAutoInlineSeqFields,
      COST_MODEL_BOUNDS.maxAutoInlineSeqFields.min,
      COST_MODEL_BOUNDS.maxAutoInlineSeqFields.max,
      def.maxAutoInlineSeqFields,
    ),
    maxAutoInlineNonUnitFields: clampInt(
      input.maxAutoInlineNonUnitFields,
      COST_MODEL_BOUNDS.maxAutoInlineNonUnitFields.min,
      COST_MODEL_BOUNDS.maxAutoInlineNonUnitFields.max,
      def.maxAutoInlineNonUnitFields,
    ),
    maxAutoInlineChoiceArms: clampInt(
      input.maxAutoInlineChoiceArms,
      COST_MODEL_BOUNDS.maxAutoInlineChoiceArms.min,
      COST_MODEL_BOUNDS.maxAutoInlineChoiceArms.max,
      def.maxAutoInlineChoiceArms,
    ),
  };
}

export function costModelsEqual(
  a: BuildProfileCostModelDto,
  b: BuildProfileCostModelDto,
): boolean {
  return (
    a.maxColdUnrollRootFields === b.maxColdUnrollRootFields &&
    a.minBitWindowSavedReads === b.minBitWindowSavedReads &&
    a.minBitWindowCoverageNum === b.minBitWindowCoverageNum &&
    a.minBitWindowCoverageDen === b.minBitWindowCoverageDen &&
    a.minSparsePreambleRun === b.minSparsePreambleRun &&
    a.maxHotIocPropagationEntries === b.maxHotIocPropagationEntries &&
    a.maxInlineAlwaysSeqFields === b.maxInlineAlwaysSeqFields &&
    a.maxInlineAlwaysChoiceArms === b.maxInlineAlwaysChoiceArms &&
    a.maxCrossLayerFuseDepth === b.maxCrossLayerFuseDepth &&
    a.maxSroaAnalysisDepth === b.maxSroaAnalysisDepth &&
    a.maxSroaWrapperDepth === b.maxSroaWrapperDepth &&
    a.maxAutoSeqOfElemFields === b.maxAutoSeqOfElemFields &&
    a.maxAutoSeqOfChildDepth === b.maxAutoSeqOfChildDepth &&
    a.maxAutoChoiceArms === b.maxAutoChoiceArms &&
    a.maxAutoRootEnvelopeDepth === b.maxAutoRootEnvelopeDepth &&
    a.maxAutoRootStructFields === b.maxAutoRootStructFields &&
    a.maxAutoRootBodyHops === b.maxAutoRootBodyHops &&
    a.maxAutoRootBodyTotalFields === b.maxAutoRootBodyTotalFields &&
    a.maxAutoChoiceArmZeroExtFields === b.maxAutoChoiceArmZeroExtFields &&
    a.maxAutoFlatContainerChoiceArms === b.maxAutoFlatContainerChoiceArms &&
    a.maxAutoInlineSeqFields === b.maxAutoInlineSeqFields &&
    a.maxAutoInlineNonUnitFields === b.maxAutoInlineNonUnitFields &&
    a.maxAutoInlineChoiceArms === b.maxAutoInlineChoiceArms
  );
}

/** Counts how many of the 22 logical CostModel parameters differ from defaults. */
export function countCustomizedCostModelFields(
  cost: BuildProfileCostModelDto,
): number {
  const def = createDefaultCostModel();
  let count = 0;
  if (cost.maxColdUnrollRootFields !== def.maxColdUnrollRootFields) count++;
  if (cost.minBitWindowSavedReads !== def.minBitWindowSavedReads) count++;
  if (
    cost.minBitWindowCoverageNum !== def.minBitWindowCoverageNum ||
    cost.minBitWindowCoverageDen !== def.minBitWindowCoverageDen
  ) {
    count++;
  }
  if (cost.minSparsePreambleRun !== def.minSparsePreambleRun) count++;
  if (cost.maxHotIocPropagationEntries !== def.maxHotIocPropagationEntries) {
    count++;
  }
  if (cost.maxInlineAlwaysSeqFields !== def.maxInlineAlwaysSeqFields) count++;
  if (cost.maxInlineAlwaysChoiceArms !== def.maxInlineAlwaysChoiceArms) count++;
  if (cost.maxCrossLayerFuseDepth !== def.maxCrossLayerFuseDepth) count++;
  if (cost.maxSroaAnalysisDepth !== def.maxSroaAnalysisDepth) count++;
  if (cost.maxSroaWrapperDepth !== def.maxSroaWrapperDepth) count++;
  if (cost.maxAutoSeqOfElemFields !== def.maxAutoSeqOfElemFields) count++;
  if (cost.maxAutoSeqOfChildDepth !== def.maxAutoSeqOfChildDepth) count++;
  if (cost.maxAutoChoiceArms !== def.maxAutoChoiceArms) count++;
  if (cost.maxAutoRootEnvelopeDepth !== def.maxAutoRootEnvelopeDepth) count++;
  if (cost.maxAutoRootStructFields !== def.maxAutoRootStructFields) count++;
  if (cost.maxAutoRootBodyHops !== def.maxAutoRootBodyHops) count++;
  if (cost.maxAutoRootBodyTotalFields !== def.maxAutoRootBodyTotalFields) {
    count++;
  }
  if (
    cost.maxAutoChoiceArmZeroExtFields !== def.maxAutoChoiceArmZeroExtFields
  ) {
    count++;
  }
  if (
    cost.maxAutoFlatContainerChoiceArms !== def.maxAutoFlatContainerChoiceArms
  ) {
    count++;
  }
  if (cost.maxAutoInlineSeqFields !== def.maxAutoInlineSeqFields) count++;
  if (cost.maxAutoInlineNonUnitFields !== def.maxAutoInlineNonUnitFields) {
    count++;
  }
  if (cost.maxAutoInlineChoiceArms !== def.maxAutoInlineChoiceArms) count++;
  return count;
}

export function createDefaultBuildProfile(): BuildProfileDataDto {
  return {
    schemaVersion: BUILD_PROFILE_SCHEMA_VERSION,
    codegen: {
      roots: [],
      apiExport: "roots",
      flattenProtocolIe: false,
    },
    memory: {
      mode: "pool",
      autoStaticThreshold: DEFAULT_AUTO_STATIC_THRESHOLD,
      pathCaps: {},
    },
    optimization: {
      simdAutoUnroll: true,
      hotEnabled: false,
      hotTypes: [],
      hotDepth: 4,
      costModel: createDefaultCostModel(),
    },
  };
}

export function createFallbackBuiltinSavedProfile(
  name: string,
  description: string,
): SavedProfileDto {
  return {
    id: BUILTIN_DEFAULT_PROFILE_ID,
    name,
    description,
    isBuiltin: true,
    filePath: null,
    profile: createDefaultBuildProfile(),
  };
}

export function cloneBuildProfile(
  profile: BuildProfileDataDto,
): BuildProfileDataDto {
  const cg = profile.codegen ?? createDefaultBuildProfile().codegen;
  const cm = profile.optimization.costModel ?? createDefaultCostModel();
  return {
    schemaVersion: profile.schemaVersion,
    codegen: {
      roots: [...cg.roots],
      apiExport: cg.apiExport,
      flattenProtocolIe: cg.flattenProtocolIe,
    },
    memory: {
      mode: profile.memory.mode,
      autoStaticThreshold: profile.memory.autoStaticThreshold,
      pathCaps: { ...profile.memory.pathCaps },
    },
    optimization: {
      simdAutoUnroll: profile.optimization.simdAutoUnroll,
      hotEnabled: profile.optimization.hotEnabled,
      hotTypes: [...profile.optimization.hotTypes],
      hotDepth: profile.optimization.hotDepth,
      costModel: { ...cm },
    },
  };
}

export function normalizeBuildProfile(
  input: Partial<BuildProfileDataDto> | null | undefined,
): BuildProfileDataDto {
  const def = createDefaultBuildProfile();
  if (!input || typeof input !== "object") return def;

  const rawCg = input.codegen as Partial<BuildProfileCodegenDto> | undefined;
  const roots = Array.isArray(rawCg?.roots)
    ? dedupeNonEmptyStrings(
        rawCg.roots.filter((item): item is string => typeof item === "string"),
      )
    : [];
  const apiExport: ApiExportMode =
    rawCg?.apiExport === "all" ? "all" : "roots";
  const flattenProtocolIe =
    typeof rawCg?.flattenProtocolIe === "boolean"
      ? rawCg.flattenProtocolIe
      : def.codegen.flattenProtocolIe;

  const rawMem = input.memory as
    | (Omit<Partial<BuildProfileMemoryDto>, "mode"> & {
        mode?: string;
        staticCap?: unknown;
      })
    | undefined;
  const mode: MemoryStorageMode =
    rawMem?.mode === "static_hybrid" || rawMem?.mode === "static_cap"
      ? "static_hybrid"
      : "pool";
  const rawThreshold =
    rawMem?.autoStaticThreshold !== undefined
      ? rawMem.autoStaticThreshold
      : rawMem?.staticCap;
  const autoStaticThreshold = clampInt(
    rawThreshold,
    MIN_AUTO_STATIC_THRESHOLD,
    MAX_AUTO_STATIC_THRESHOLD,
    def.memory.autoStaticThreshold,
  );
  const pathCaps: Record<string, number> = {};
  if (rawMem?.pathCaps && typeof rawMem.pathCaps === "object") {
    for (const [k, v] of Object.entries(rawMem.pathCaps)) {
      const key = k.trim();
      if (
        key &&
        typeof v === "number" &&
        Number.isInteger(v) &&
        v >= MIN_STATIC_CAP &&
        v <= MAX_STATIC_CAP
      ) {
        pathCaps[key] = v;
      }
    }
  }

  const rawOpt = input.optimization;
  const simdAutoUnroll =
    typeof rawOpt?.simdAutoUnroll === "boolean"
      ? rawOpt.simdAutoUnroll
      : def.optimization.simdAutoUnroll;
  const hotEnabled =
    typeof rawOpt?.hotEnabled === "boolean"
      ? rawOpt.hotEnabled
      : def.optimization.hotEnabled;
  const hotTypes = Array.isArray(rawOpt?.hotTypes)
    ? dedupeNonEmptyStrings(
        rawOpt.hotTypes.filter((item): item is string => typeof item === "string"),
      )
    : [];
  const hotDepth = clampInt(
    rawOpt?.hotDepth,
    MIN_HOT_DEPTH,
    MAX_HOT_DEPTH,
    def.optimization.hotDepth,
  );
  const costModel = normalizeCostModel(rawOpt?.costModel);

  return {
    schemaVersion:
      typeof input.schemaVersion === "number" &&
      Number.isInteger(input.schemaVersion) &&
      input.schemaVersion >= 1
        ? input.schemaVersion
        : BUILD_PROFILE_SCHEMA_VERSION,
    codegen: { roots, apiExport, flattenProtocolIe },
    memory: { mode, autoStaticThreshold, pathCaps },
    optimization: { simdAutoUnroll, hotEnabled, hotTypes, hotDepth, costModel },
  };
}

export function profilesEqual(
  a: BuildProfileDataDto,
  b: BuildProfileDataDto,
): boolean {
  if (
    a.schemaVersion !== b.schemaVersion ||
    a.codegen.apiExport !== b.codegen.apiExport ||
    a.codegen.flattenProtocolIe !== b.codegen.flattenProtocolIe ||
    a.memory.mode !== b.memory.mode ||
    a.memory.autoStaticThreshold !== b.memory.autoStaticThreshold ||
    a.optimization.simdAutoUnroll !== b.optimization.simdAutoUnroll ||
    a.optimization.hotEnabled !== b.optimization.hotEnabled ||
    a.optimization.hotDepth !== b.optimization.hotDepth ||
    !costModelsEqual(
      a.optimization.costModel ?? createDefaultCostModel(),
      b.optimization.costModel ?? createDefaultCostModel(),
    )
  ) {
    return false;
  }
  if (a.codegen.roots.length !== b.codegen.roots.length) return false;
  for (let i = 0; i < a.codegen.roots.length; i++) {
    if (a.codegen.roots[i] !== b.codegen.roots[i]) return false;
  }
  const aKeys = Object.keys(a.memory.pathCaps).sort();
  const bKeys = Object.keys(b.memory.pathCaps).sort();
  if (aKeys.length !== bKeys.length) return false;
  for (let i = 0; i < aKeys.length; i++) {
    if (aKeys[i] !== bKeys[i]) return false;
    if (a.memory.pathCaps[aKeys[i]] !== b.memory.pathCaps[bKeys[i]]) return false;
  }
  if (a.optimization.hotTypes.length !== b.optimization.hotTypes.length) {
    return false;
  }
  for (let i = 0; i < a.optimization.hotTypes.length; i++) {
    if (a.optimization.hotTypes[i] !== b.optimization.hotTypes[i]) return false;
  }
  return true;
}

export function formatPathCapsText(pathCaps: Record<string, number>): string {
  const entries = Object.entries(pathCaps);
  if (entries.length === 0) return "";
  return entries.map(([key, cap]) => `${key} = ${cap}`).join("\n");
}

export type PathCapsParseError =
  | { kind: "format"; line: number; text: string }
  | { kind: "missingKey"; line: number }
  | { kind: "notInt"; line: number; key: string; val: string }
  | { kind: "bounds"; line: number; key: string; val: number };

export function parsePathCapsText(text: string): {
  pathCaps?: Record<string, number>;
  error?: PathCapsParseError;
} {
  const result: Record<string, number> = {};
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line || line.startsWith("#") || line.startsWith("//")) continue;
    const eqIdx = line.indexOf("=");
    if (eqIdx <= 0) {
      return { error: { kind: "format", line: i + 1, text: line } };
    }
    const key = line.slice(0, eqIdx).trim();
    const rawVal = line.slice(eqIdx + 1).trim();
    if (!key) {
      return { error: { kind: "missingKey", line: i + 1 } };
    }
    if (!/^\d+$/.test(rawVal)) {
      return { error: { kind: "notInt", line: i + 1, key, val: rawVal } };
    }
    const val = Number.parseInt(rawVal, 10);
    if (!Number.isSafeInteger(val) || val < MIN_STATIC_CAP || val > MAX_STATIC_CAP) {
      return { error: { kind: "bounds", line: i + 1, key, val } };
    }
    result[key] = val;
  }
  return { pathCaps: result };
}

export function formatHotTypesText(hotTypes: string[]): string {
  return hotTypes.join(", ");
}

export function parseHotTypesText(text: string): string[] {
  return dedupeNonEmptyStrings(text.split(/[,\r\n]+/));
}

export function serializeBuildProfileJson(
  profile: BuildProfileDataDto,
): string {
  return JSON.stringify(profile, null, 2);
}

export function parseBuildProfileJson(raw: string): {
  profile?: BuildProfileDataDto;
  error?: string;
} {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    return {
      error: err instanceof Error ? err.message : "Invalid JSON syntax",
    };
  }

  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return { error: "Profile root must be a JSON object" };
  }
  const obj = parsed as Record<string, unknown>;

  const schemaVersion = obj.schemaVersion ?? BUILD_PROFILE_SCHEMA_VERSION;
  if (
    typeof schemaVersion !== "number" ||
    !Number.isInteger(schemaVersion) ||
    schemaVersion < 1
  ) {
    return { error: "`schemaVersion` must be a positive integer" };
  }

  // Optional `codegen` block for seamless backward compatibility with older profile JSON files.
  let roots: string[] = [];
  let apiExport: ApiExportMode = "roots";
  let flattenProtocolIe = false;
  if (obj.codegen !== undefined) {
    if (!obj.codegen || typeof obj.codegen !== "object" || Array.isArray(obj.codegen)) {
      return { error: "`codegen` must be an object" };
    }
    const cg = obj.codegen as Record<string, unknown>;
    if (cg.roots !== undefined) {
      if (!Array.isArray(cg.roots)) {
        return { error: "`codegen.roots` must be a string array" };
      }
      const nextRoots: string[] = [];
      for (const item of cg.roots) {
        if (typeof item !== "string") {
          return { error: "`codegen.roots` entries must be strings" };
        }
        const clean = item.trim();
        if (clean && !nextRoots.includes(clean)) {
          nextRoots.push(clean);
        }
      }
      roots = nextRoots;
    }
    if (cg.apiExport !== undefined) {
      if (cg.apiExport !== "roots" && cg.apiExport !== "all") {
        return { error: '`codegen.apiExport` must be "roots" or "all"' };
      }
      apiExport = cg.apiExport;
    }
    if (cg.flattenProtocolIe !== undefined) {
      if (typeof cg.flattenProtocolIe !== "boolean") {
        return { error: "`codegen.flattenProtocolIe` must be a boolean" };
      }
      flattenProtocolIe = cg.flattenProtocolIe;
    }
  }

  if (!obj.memory || typeof obj.memory !== "object" || Array.isArray(obj.memory)) {
    return { error: "`memory` must be an object" };
  }
  const mem = obj.memory as Record<string, unknown>;
  let mode: MemoryStorageMode;
  if (mem.mode === "pool") {
    mode = "pool";
  } else if (mem.mode === "static_hybrid" || mem.mode === "static_cap") {
    mode = "static_hybrid";
  } else {
    return { error: '`memory.mode` must be "pool" or "static_hybrid"' };
  }

  const rawThreshold =
    mem.autoStaticThreshold !== undefined
      ? mem.autoStaticThreshold
      : mem.staticCap !== undefined
        ? mem.staticCap
        : DEFAULT_AUTO_STATIC_THRESHOLD;
  if (
    typeof rawThreshold !== "number" ||
    !Number.isInteger(rawThreshold) ||
    rawThreshold < MIN_AUTO_STATIC_THRESHOLD ||
    rawThreshold > MAX_AUTO_STATIC_THRESHOLD
  ) {
    return {
      error: `\`memory.autoStaticThreshold\` must be an integer in ${MIN_AUTO_STATIC_THRESHOLD}..=${MAX_AUTO_STATIC_THRESHOLD}`,
    };
  }
  const autoStaticThreshold = rawThreshold;

  const rawPathCaps = mem.pathCaps ?? {};
  if (typeof rawPathCaps !== "object" || Array.isArray(rawPathCaps) || rawPathCaps === null) {
    return { error: "`memory.pathCaps` must be a key-value map" };
  }
  const pathCaps: Record<string, number> = {};
  for (const [k, v] of Object.entries(rawPathCaps as Record<string, unknown>)) {
    const key = k.trim();
    if (!key) {
      return { error: "`memory.pathCaps` contains an empty path key" };
    }
    if (
      typeof v !== "number" ||
      !Number.isInteger(v) ||
      v < MIN_STATIC_CAP ||
      v > MAX_STATIC_CAP
    ) {
      return {
        error: `\`memory.pathCaps["${key}"]\` must be an integer in ${MIN_STATIC_CAP}..=${MAX_STATIC_CAP}`,
      };
    }
    pathCaps[key] = v;
  }

  if (
    !obj.optimization ||
    typeof obj.optimization !== "object" ||
    Array.isArray(obj.optimization)
  ) {
    return { error: "`optimization` must be an object" };
  }
  const opt = obj.optimization as Record<string, unknown>;
  if ("forceTier" in opt || "unrollAll" in opt) {
    return {
      error: "`forceTier` / `unrollAll` are not supported in build profiles",
    };
  }
  if (typeof opt.simdAutoUnroll !== "boolean") {
    return { error: "`optimization.simdAutoUnroll` must be a boolean" };
  }
  if (typeof opt.hotEnabled !== "boolean") {
    return { error: "`optimization.hotEnabled` must be a boolean" };
  }
  if (!Array.isArray(opt.hotTypes)) {
    return { error: "`optimization.hotTypes` must be a string array" };
  }
  const hotTypes: string[] = [];
  for (const item of opt.hotTypes) {
    if (typeof item !== "string") {
      return { error: "`optimization.hotTypes` entries must be strings" };
    }
    const clean = item.trim();
    if (clean && !hotTypes.includes(clean)) {
      hotTypes.push(clean);
    }
  }
  const hotDepth = opt.hotDepth ?? 4;
  if (
    typeof hotDepth !== "number" ||
    !Number.isInteger(hotDepth) ||
    hotDepth < MIN_HOT_DEPTH ||
    hotDepth > MAX_HOT_DEPTH
  ) {
    return {
      error: `\`optimization.hotDepth\` must be an integer in ${MIN_HOT_DEPTH}..=${MAX_HOT_DEPTH}`,
    };
  }

  const parsedCost = parseCostModelJson(opt.costModel);
  if (parsedCost.error || !parsedCost.costModel) {
    return { error: parsedCost.error };
  }

  return {
    profile: {
      schemaVersion,
      codegen: {
        roots,
        apiExport,
        flattenProtocolIe,
      },
      memory: {
        mode,
        autoStaticThreshold,
        pathCaps,
      },
      optimization: {
        simdAutoUnroll: opt.simdAutoUnroll,
        hotEnabled: opt.hotEnabled,
        hotTypes,
        hotDepth,
        costModel: parsedCost.costModel,
      },
    },
  };
}

function parseCostModelJson(raw: unknown): {
  costModel?: BuildProfileCostModelDto;
  error?: string;
} {
  const def = createDefaultCostModel();
  if (raw === undefined) {
    return { costModel: def };
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return { error: "`optimization.costModel` must be an object" };
  }
  const obj = raw as Record<string, unknown>;
  const out: BuildProfileCostModelDto = { ...def };

  for (const key of Object.keys(COST_MODEL_BOUNDS) as CostModelIntFieldKey[]) {
    const val = obj[key];
    if (val === undefined) continue;
    const bounds = COST_MODEL_BOUNDS[key];
    if (
      typeof val !== "number" ||
      !Number.isInteger(val) ||
      val < bounds.min ||
      val > bounds.max
    ) {
      return {
        error: `\`optimization.costModel.${key}\` must be an integer in ${bounds.min}..=${bounds.max}`,
      };
    }
    out[key] = val;
  }

  if (out.minBitWindowCoverageNum > out.minBitWindowCoverageDen) {
    return {
      error:
        "`optimization.costModel.minBitWindowCoverageNum` must be <= `minBitWindowCoverageDen`",
    };
  }

  return { costModel: out };
}

export function deriveStoragePolicy(memory: BuildProfileMemoryDto): string {
  return memory.mode === "static_hybrid"
    ? `static-hybrid=${clampInt(memory.autoStaticThreshold, MIN_AUTO_STATIC_THRESHOLD, MAX_AUTO_STATIC_THRESHOLD, DEFAULT_AUTO_STATIC_THRESHOLD)}`
    : "pool";
}

export function buildLegacyProfileText(profile: BuildProfileDataDto): string {
  const lines: string[] = [];
  if (profile.codegen.roots.length > 0) {
    lines.push(`roots = ${profile.codegen.roots.join(", ")}`);
  }
  if (
    profile.optimization.hotEnabled &&
    profile.optimization.hotTypes.length > 0
  ) {
    lines.push(`hot = ${profile.optimization.hotTypes.join(", ")}`);
  }
  lines.push(`hot_depth = ${profile.optimization.hotDepth}`);
  lines.push(
    `unroll = ${profile.optimization.simdAutoUnroll ? "auto" : "none"}`,
  );
  lines.push(`api = ${profile.codegen.apiExport}`);
  if (profile.codegen.flattenProtocolIe) {
    lines.push("flatten_protocol_ie = true");
  }

  const def = createDefaultCostModel();
  const cost = profile.optimization.costModel ?? def;
  if (cost.maxColdUnrollRootFields !== def.maxColdUnrollRootFields) {
    lines.push(
      `cost.max_cold_unroll_root_fields = ${cost.maxColdUnrollRootFields}`,
    );
  }
  if (cost.minBitWindowSavedReads !== def.minBitWindowSavedReads) {
    lines.push(
      `cost.min_bit_window_saved_reads = ${cost.minBitWindowSavedReads}`,
    );
  }
  if (
    cost.minBitWindowCoverageNum !== def.minBitWindowCoverageNum ||
    cost.minBitWindowCoverageDen !== def.minBitWindowCoverageDen
  ) {
    lines.push(
      `cost.min_bit_window_coverage_ratio = ${cost.minBitWindowCoverageNum}/${cost.minBitWindowCoverageDen}`,
    );
  }
  if (cost.minSparsePreambleRun !== def.minSparsePreambleRun) {
    lines.push(`cost.min_sparse_preamble_run = ${cost.minSparsePreambleRun}`);
  }
  if (cost.maxHotIocPropagationEntries !== def.maxHotIocPropagationEntries) {
    lines.push(
      `cost.max_hot_ioc_propagation_entries = ${cost.maxHotIocPropagationEntries}`,
    );
  }
  if (cost.maxInlineAlwaysSeqFields !== def.maxInlineAlwaysSeqFields) {
    lines.push(
      `cost.max_inline_always_seq_fields = ${cost.maxInlineAlwaysSeqFields}`,
    );
  }
  if (cost.maxInlineAlwaysChoiceArms !== def.maxInlineAlwaysChoiceArms) {
    lines.push(
      `cost.max_inline_always_choice_arms = ${cost.maxInlineAlwaysChoiceArms}`,
    );
  }
  if (cost.maxCrossLayerFuseDepth !== def.maxCrossLayerFuseDepth) {
    lines.push(
      `cost.max_cross_layer_fuse_depth = ${cost.maxCrossLayerFuseDepth}`,
    );
  }
  if (cost.maxSroaAnalysisDepth !== def.maxSroaAnalysisDepth) {
    lines.push(`cost.max_sroa_analysis_depth = ${cost.maxSroaAnalysisDepth}`);
  }
  if (cost.maxSroaWrapperDepth !== def.maxSroaWrapperDepth) {
    lines.push(`cost.max_sroa_wrapper_depth = ${cost.maxSroaWrapperDepth}`);
  }
  if (cost.maxAutoSeqOfElemFields !== def.maxAutoSeqOfElemFields) {
    lines.push(
      `cost.max_auto_seq_of_elem_fields = ${cost.maxAutoSeqOfElemFields}`,
    );
  }
  if (cost.maxAutoSeqOfChildDepth !== def.maxAutoSeqOfChildDepth) {
    lines.push(
      `cost.max_auto_seq_of_child_depth = ${cost.maxAutoSeqOfChildDepth}`,
    );
  }
  if (cost.maxAutoChoiceArms !== def.maxAutoChoiceArms) {
    lines.push(`cost.max_auto_choice_arms = ${cost.maxAutoChoiceArms}`);
  }
  if (cost.maxAutoRootEnvelopeDepth !== def.maxAutoRootEnvelopeDepth) {
    lines.push(
      `cost.max_auto_root_envelope_depth = ${cost.maxAutoRootEnvelopeDepth}`,
    );
  }
  if (cost.maxAutoRootStructFields !== def.maxAutoRootStructFields) {
    lines.push(
      `cost.max_auto_root_struct_fields = ${cost.maxAutoRootStructFields}`,
    );
  }
  if (cost.maxAutoRootBodyHops !== def.maxAutoRootBodyHops) {
    lines.push(`cost.max_auto_root_body_hops = ${cost.maxAutoRootBodyHops}`);
  }
  if (cost.maxAutoRootBodyTotalFields !== def.maxAutoRootBodyTotalFields) {
    lines.push(
      `cost.max_auto_root_body_total_fields = ${cost.maxAutoRootBodyTotalFields}`,
    );
  }
  if (
    cost.maxAutoChoiceArmZeroExtFields !== def.maxAutoChoiceArmZeroExtFields
  ) {
    lines.push(
      `cost.max_auto_choice_arm_zero_ext_fields = ${cost.maxAutoChoiceArmZeroExtFields}`,
    );
  }
  if (
    cost.maxAutoFlatContainerChoiceArms !== def.maxAutoFlatContainerChoiceArms
  ) {
    lines.push(
      `cost.max_auto_flat_container_choice_arms = ${cost.maxAutoFlatContainerChoiceArms}`,
    );
  }
  if (cost.maxAutoInlineSeqFields !== def.maxAutoInlineSeqFields) {
    lines.push(
      `cost.max_auto_inline_seq_fields = ${cost.maxAutoInlineSeqFields}`,
    );
  }
  if (cost.maxAutoInlineNonUnitFields !== def.maxAutoInlineNonUnitFields) {
    lines.push(
      `cost.max_auto_inline_non_unit_fields = ${cost.maxAutoInlineNonUnitFields}`,
    );
  }
  if (cost.maxAutoInlineChoiceArms !== def.maxAutoInlineChoiceArms) {
    lines.push(
      `cost.max_auto_inline_choice_arms = ${cost.maxAutoInlineChoiceArms}`,
    );
  }

  return lines.join("\n");
}

function clampInt(
  val: unknown,
  min: number,
  max: number,
  fallback: number,
): number {
  if (typeof val !== "number" || !Number.isFinite(val)) return fallback;
  const rounded = Math.trunc(val);
  return Math.max(min, Math.min(max, rounded));
}

function dedupeNonEmptyStrings(items: string[]): string[] {
  const out: string[] = [];
  for (const raw of items) {
    const trimmed = raw.trim();
    if (trimmed && !out.includes(trimmed)) {
      out.push(trimmed);
    }
  }
  return out;
}

