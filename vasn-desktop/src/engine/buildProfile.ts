import type {
  ApiExportMode,
  BuildProfileCodegenDto,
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

  return {
    schemaVersion:
      typeof input.schemaVersion === "number" &&
      Number.isInteger(input.schemaVersion) &&
      input.schemaVersion >= 1
        ? input.schemaVersion
        : BUILD_PROFILE_SCHEMA_VERSION,
    codegen: { roots, apiExport, flattenProtocolIe },
    memory: { mode, autoStaticThreshold, pathCaps },
    optimization: { simdAutoUnroll, hotEnabled, hotTypes, hotDepth },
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
    a.optimization.hotDepth !== b.optimization.hotDepth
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
      },
    },
  };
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
