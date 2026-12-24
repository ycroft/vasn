import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  isTauriRuntime,
  parseApiError,
  vasnApi,
  VasnApiError,
} from "../api/transport";
import type {
  BuildProfileDataDto,
  EncodingRule,
  GenerateRustResponse,
  IrInspectResponse,
  IrTypeEntryDto,
  MemoryStorageMode,
  OptimizationSummaryDto,
  SavedProfileDto,
  SourceFileDto,
  WorkspaceLoadedResponse,
} from "../api/types";
import {
  BUILTIN_DEFAULT_PROFILE_ID,
  buildLegacyProfileText,
  cloneBuildProfile,
  COST_MODEL_BOUNDS,
  type CostModelIntFieldKey,
  countCustomizedCostModelFields,
  createDefaultBuildProfile,
  createDefaultCostModel,
  createFallbackBuiltinSavedProfile,
  deriveStoragePolicy,
  formatHotTypesText,
  formatPathCapsText,
  MAX_AUTO_STATIC_THRESHOLD,
  MAX_HOT_DEPTH,
  MIN_AUTO_STATIC_THRESHOLD,
  MIN_HOT_DEPTH,
  normalizeBuildProfile,
  parseBuildProfileJson,
  parseHotTypesText,
  parsePathCapsText,
  type PathCapsParseError,
  profilesEqual,
  serializeBuildProfileJson,
} from "../engine/buildProfile";
import {
  type TranslationKey,
  type TranslationParams,
  useI18n,
} from "../i18n";
import { InfoTip } from "./InfoTip";
import { type RootCandidateMeta, RootPickerModal } from "./RootPickerModal";
import { SplitPane, type SplitPaneItem } from "./SplitPane";
import {
  type VirtualCodeJumpTarget,
  VirtualCodeViewer,
} from "./VirtualCodeViewer";

const COMPILER_H_RATIOS = [0.45, 0.55] as const;
const COMPILER_LEFT_V_RATIOS = [0.5, 0.5] as const;

interface CompilerStudioProps {
  workspace: WorkspaceLoadedResponse | null;
  rule: EncodingRule;
  defaultExportDir?: string | null;
  profilesVersion?: number;
  recompileSeq?: number;
  generateRustSeq?: number;
  addModuleSeq?: number;
  resetLayoutSeq?: number;
  tabRequest?: { tab: "ir" | "rust"; seq: number } | null;
  onRememberDir?: (dir: string | null | undefined) => void;
  onBusyChange?: (state: { compiling: boolean; generatingRust: boolean }) => void;
  onRootsSummaryChange?: (summary: string) => void;
  onWorkspaceCompiled: (ws: WorkspaceLoadedResponse) => void;
}

type RightTab = "ir" | "rust";
type ProfileInnerTab = "structure" | "optimization" | "json";
type ExplorerFilterPill =
  | "all"
  | "unrolled"
  | "simd"
  | "hot"
  | "flattened"
  | "blocked"
  | "seqof"
  | "ioc";

interface CompileBannerStats {
  moduleCount: number;
  typeCount: number;
  iocSetCount: number;
}

interface ExportBannerStatus {
  bytesWritten: number;
  savedPath: string;
}

function formatPathCapsError(
  err: PathCapsParseError,
  t: (key: TranslationKey, params?: TranslationParams) => string,
): string {
  switch (err.kind) {
    case "format":
      return t("compiler.errPathCapsFormat", { line: err.line, text: err.text });
    case "missingKey":
      return t("compiler.errPathCapsMissingKey", { line: err.line });
    case "notInt":
      return t("compiler.errPathCapsNotInt", {
        line: err.line,
        key: err.key,
        val: err.val,
      });
    case "bounds":
      return t("compiler.errPathCapsBounds", {
        line: err.line,
        key: err.key,
        val: err.val,
      });
  }
}

function deriveFallbackSummary(res: GenerateRustResponse): OptimizationSummaryDto {
  if (res.summary) return res.summary;
  let simdOnlyCount = 0;
  let hotOnlyCount = 0;
  let hotAndSimdCount = 0;
  for (const tt of res.typeTiers) {
    if (tt.tier !== "unrolled") continue;
    if (tt.isHot && tt.isSimd) hotAndSimdCount++;
    else if (tt.isHot) hotOnlyCount++;
    else if (tt.isSimd) simdOnlyCount++;
  }
  return {
    totalNominalTypes: res.totalTypes,
    tableCount: res.tableCount,
    unrolledCount: res.unrolledCount,
    simdOnlyCount,
    hotOnlyCount,
    hotAndSimdCount,
    fixedBitWindowCount: 0,
    crossLayerWindowCount: 0,
    batchStructCount: 0,
    sparsePreambleCount: 0,
    batchIntCount: 0,
    blockedSimdCount: 0,
    apiExportedCount: 0,
    flatContainerCount: 0,
    flatExtContainerCount: 0,
    flatEmptyExtCount: 0,
    flatChoiceExtCount: 0,
    flatPduEnvelopeCount: 0,
    flatSingleIeListCount: 0,
    flatSuppressedCount: 0,
  };
}

function isSeqOfKind(kind: string): boolean {
  const k = kind.toLowerCase().replace(/[^a-z]/g, "");
  return k === "sequenceof" || k === "setof";
}

function basenameOf(filePath: string): string {
  const norm = filePath.replace(/\\/g, "/");
  const idx = norm.lastIndexOf("/");
  return idx >= 0 ? norm.slice(idx + 1) : norm;
}

function findSourceIndexAndLine(
  sources: SourceFileDto[],
  sourceFile?: string | null,
  sourceLine?: number | null,
  typeName?: string,
): { idx: number; line: number } | null {
  if (sources.length === 0) return null;
  if (sourceFile) {
    const targetBase = basenameOf(sourceFile).toLowerCase();
    const idx = sources.findIndex((s) => {
      const sBase = basenameOf(s.filename).toLowerCase();
      return (
        s.filename === sourceFile ||
        sBase === targetBase ||
        s.filename.toLowerCase().endsWith(`/${targetBase}`)
      );
    });
    if (idx >= 0) {
      return { idx, line: Math.max(1, sourceLine ?? 1) };
    }
  }
  if (typeName) {
    const pattern = new RegExp(`^\\s*${typeName.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\b[^{]*::=`);
    for (let idx = 0; idx < sources.length; idx++) {
      const lines = sources[idx].content.split(/\r?\n/);
      for (let li = 0; li < lines.length; li++) {
        if (pattern.test(lines[li])) {
          return { idx, line: li + 1 };
        }
      }
    }
  }
  return null;
}

export function CompilerStudio({
  workspace,
  rule,
  defaultExportDir = null,
  profilesVersion = 0,
  recompileSeq = 0,
  generateRustSeq = 0,
  addModuleSeq = 0,
  resetLayoutSeq = 0,
  tabRequest = null,
  onRememberDir,
  onBusyChange,
  onRootsSummaryChange,
  onWorkspaceCompiled,
}: CompilerStudioProps) {
  const { t } = useI18n();

  // ASN.1 source modules & virtualized browse/edit toggle
  const [sources, setSources] = useState<SourceFileDto[]>([]);
  const [activeFileIdx, setActiveFileIdx] = useState(0);
  const [asnEditMode, setAsnEditMode] = useState(false);
  const [asnJumpTarget, setAsnJumpTarget] =
    useState<VirtualCodeJumpTarget | null>(null);
  const asnJumpSeqRef = useRef(0);
  const [addingModule, setAddingModule] = useState(false);
  const [newModuleFilename, setNewModuleFilename] = useState("Custom-Module.asn");
  const [asnJumpNotice, setAsnJumpNotice] = useState<string | null>(null);
  const asnNoticeTimerRef = useRef<number | null>(null);

  // Saved Build Profiles & Active Profile (bidirectionally synced across 3 tabs)
  const fallbackBuiltin = useMemo(
    () =>
      createFallbackBuiltinSavedProfile(
        t("compiler.profileBuiltinDefault"),
        t("compiler.profileBuiltinDesc"),
      ),
    [t],
  );
  const [savedProfiles, setSavedProfiles] = useState<SavedProfileDto[]>([]);
  const [selectedProfileId, setSelectedProfileId] = useState<string>(
    BUILTIN_DEFAULT_PROFILE_ID,
  );
  const [profile, setProfile] = useState<BuildProfileDataDto>(
    createDefaultBuildProfile,
  );
  const [profileInnerTab, setProfileInnerTab] =
    useState<ProfileInnerTab>("structure");
  const [rootPickerOpen, setRootPickerOpen] = useState(false);
  const [pathCapsText, setPathCapsText] = useState("");
  const [pathCapsError, setPathCapsError] = useState<string | null>(null);
  const [hotTypesText, setHotTypesText] = useState("");
  const [costModelOpen, setCostModelOpen] = useState(false);
  const [jsonText, setJsonText] = useState(() =>
    serializeBuildProfileJson(createDefaultBuildProfile()),
  );
  const [jsonError, setJsonError] = useState<string | null>(null);

  // Save As inline UI & Profile action feedback
  const [saveAsOpen, setSaveAsOpen] = useState(false);
  const [saveAsName, setSaveAsName] = useState("");
  const [saveAsDesc, setSaveAsDesc] = useState("");
  const [profileBusy, setProfileBusy] = useState(false);
  const [profileNotice, setProfileNotice] = useState<string | null>(null);
  const [flashedCapPath, setFlashedCapPath] = useState<string | null>(null);

  // Compilation & Codegen states
  const [compiling, setCompiling] = useState(false);
  const [compileError, setCompileError] = useState<VasnApiError | null>(null);
  const [compileBannerOk, setCompileBannerOk] =
    useState<CompileBannerStats | null>(null);

  // Right Column: Tab 1 (Type & Optimization Explorer)
  const [rightTab, setRightTab] = useState<RightTab>("ir");
  const [irData, setIrData] = useState<IrInspectResponse | null>(null);
  const [irLoading, setIrLoading] = useState(false);
  const [explorerSearch, setExplorerSearch] = useState("");
  const [reachableOnly, setReachableOnly] = useState(true);
  const [explorerFilter, setExplorerFilter] =
    useState<ExplorerFilterPill>("all");
  const [selectedTypeId, setSelectedTypeId] = useState<number | null>(null);

  // Right Column: Tab 2 (Generated Rust + Optimization Summary + VirtualCodeViewer)
  const [rustResult, setRustResult] = useState<GenerateRustResponse | null>(null);
  const [generatingRust, setGeneratingRust] = useState(false);
  const [optSummaryOpen, setOptSummaryOpen] = useState(true);
  const [copiedRust, setCopiedRust] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [exportPath, setExportPath] = useState("/tmp/vasn_generated.rs");
  const [exportStatus, setExportStatus] = useState<ExportBannerStatus | null>(
    null,
  );

  // Track internal recompile so we don't reset user profile or banners
  const internalRecompileWsIdRef = useRef<string | null>(null);
  const irReqSeqRef = useRef(0);
  const lastImmediateIrKeyRef = useRef<string>("");

  // Effective profile list always begins with built-in default preset
  const effectiveSavedProfiles = useMemo(() => {
    if (savedProfiles.length === 0) return [fallbackBuiltin];
    const hasBuiltin = savedProfiles.some((p) => p.isBuiltin);
    return hasBuiltin ? savedProfiles : [fallbackBuiltin, ...savedProfiles];
  }, [savedProfiles, fallbackBuiltin]);

  const selectedSavedProfile = useMemo(() => {
    return (
      effectiveSavedProfiles.find((p) => p.id === selectedProfileId) ??
      effectiveSavedProfiles[0]
    );
  }, [effectiveSavedProfiles, selectedProfileId]);

  const isProfileDirty = useMemo(() => {
    if (!selectedSavedProfile) return false;
    return !profilesEqual(
      profile,
      normalizeBuildProfile(selectedSavedProfile.profile),
    );
  }, [profile, selectedSavedProfile]);

  const showProfileNotice = useCallback((msg: string) => {
    setProfileNotice(msg);
    window.setTimeout(() => {
      setProfileNotice((cur) => (cur === msg ? null : cur));
    }, 2600);
  }, []);

  // Apply a canonical BuildProfileDataDto across all 3 synchronized views
  const applyProfileState = useCallback(
    (
      next: BuildProfileDataDto,
      opts?: {
        skipPathCapsText?: boolean;
        skipHotTypesText?: boolean;
        skipJsonText?: boolean;
      },
    ) => {
      const normalized = normalizeBuildProfile(next);
      setProfile(normalized);
      if (!opts?.skipPathCapsText) {
        setPathCapsText(formatPathCapsText(normalized.memory.pathCaps));
        setPathCapsError(null);
      }
      if (!opts?.skipHotTypesText) {
        setHotTypesText(formatHotTypesText(normalized.optimization.hotTypes));
      }
      if (!opts?.skipJsonText) {
        setJsonText(serializeBuildProfileJson(normalized));
        setJsonError(null);
      }
    },
    [],
  );

  // Load saved profiles from ~/.vasn/profiles/
  const loadProfiles = useCallback(async () => {
    try {
      const res = await vasnApi.listProfiles();
      if (Array.isArray(res.profiles) && res.profiles.length > 0) {
        setSavedProfiles(res.profiles);
        setSelectedProfileId((cur) => {
          if (res.profiles.some((p) => p.id === cur)) return cur;
          const builtin = res.profiles.find((p) => p.isBuiltin) ?? res.profiles[0];
          return builtin.id;
        });
      }
    } catch {
      // Fallback to built-in default preset gracefully
    }
  }, []);

  useEffect(() => {
    void loadProfiles();
  }, [loadProfiles, profilesVersion]);

  // Sync ASN.1 buffers when switching to a different external workspace
  useEffect(() => {
    if (!workspace) {
      setSources([]);
      setIrData(null);
      setRustResult(null);
      setSelectedTypeId(null);
      return;
    }
    if (internalRecompileWsIdRef.current === workspace.workspaceId) {
      internalRecompileWsIdRef.current = null;
      return;
    }
    setSources(workspace.sources.map((s) => ({ ...s })));
    setActiveFileIdx(0);
    setAsnEditMode(false);
    setAsnJumpTarget(null);
    setCompileError(null);
    setCompileBannerOk(null);
    setRustResult(null);
    setSelectedTypeId(null);
  }, [workspace?.workspaceId]);

  useEffect(() => {
    return () => {
      if (asnNoticeTimerRef.current !== null) {
        window.clearTimeout(asnNoticeTimerRef.current);
      }
    };
  }, []);

  const handleJumpToAsn = useCallback(
    (entry: IrTypeEntryDto) => {
      const hit = findSourceIndexAndLine(
        sources,
        entry.sourceFile,
        entry.sourceLine,
        entry.name,
      );
      if (!hit) return;
      const targetFile = sources[hit.idx]?.filename ?? entry.sourceFile ?? "";
      setAsnEditMode(false);
      setActiveFileIdx(hit.idx);
      asnJumpSeqRef.current += 1;
      setAsnJumpTarget({ line: hit.line, seq: asnJumpSeqRef.current });

      setAsnJumpNotice(
        t("compiler.asnJumpIndicator", {
          file: basenameOf(targetFile),
          line: hit.line,
        }),
      );
      if (asnNoticeTimerRef.current !== null) {
        window.clearTimeout(asnNoticeTimerRef.current);
      }
      asnNoticeTimerRef.current = window.setTimeout(() => {
        setAsnJumpNotice(null);
        asnNoticeTimerRef.current = null;
      }, 2400);
    },
    [sources, t],
  );

  // Sync configured roots summary up to StatusBar
  useEffect(() => {
    const roots = profile.codegen.roots;
    const summary =
      roots.length === 0
        ? ""
        : roots.length === 1
          ? roots[0]
          : `${roots[0]} +${roots.length - 1}`;
    onRootsSummaryChange?.(summary);
  }, [profile.codegen.roots, onRootsSummaryChange]);

  const configuredRootSet = useMemo(
    () => new Set(profile.codegen.roots),
    [profile.codegen.roots],
  );
  const unknownRootSet = useMemo(
    () => new Set(irData?.unknownRoots ?? []),
    [irData?.unknownRoots],
  );
  const typeMetaMap = useMemo(() => {
    const map = new Map<string, RootCandidateMeta>();
    for (const entry of irData?.types ?? []) {
      if (!map.has(entry.name)) {
        map.set(entry.name, { module: entry.module, kind: entry.kind });
      }
    }
    return map;
  }, [irData?.types]);

  // Live dry-run inspectIr: instant on workspace/rule/roots/codegen-toggle changes, debounced 250ms on text edits
  const profileKey = useMemo(() => serializeBuildProfileJson(profile), [profile]);
  const immediateIrKey = `${workspace?.workspaceId ?? ""}|${rule}|${profile.codegen.roots.join(",")}|${profile.codegen.apiExport}|${profile.codegen.flattenProtocolIe ? 1 : 0}`;

  const runInspectIr = useCallback(
    async (
      wsId: string,
      targetRule: EncodingRule,
      targetProfile: BuildProfileDataDto,
    ) => {
      const reqSeq = ++irReqSeqRef.current;
      setIrLoading(true);
      try {
        const res = await vasnApi.inspectIr({
          workspaceId: wsId,
          rule: targetRule,
          profile: targetProfile,
          limit: 5000,
        });
        if (reqSeq !== irReqSeqRef.current) return;
        setIrData(res);
      } catch (err) {
        if (reqSeq !== irReqSeqRef.current) return;
        setCompileError(parseApiError(err, "INSPECT_IR_ERROR"));
      } finally {
        if (reqSeq === irReqSeqRef.current) {
          setIrLoading(false);
        }
      }
    },
    [],
  );

  useEffect(() => {
    if (!workspace) return;
    const isImmediate = lastImmediateIrKeyRef.current !== immediateIrKey;
    lastImmediateIrKeyRef.current = immediateIrKey;
    if (isImmediate) {
      void runInspectIr(workspace.workspaceId, rule, profile);
      return;
    }
    const timer = window.setTimeout(() => {
      void runInspectIr(workspace.workspaceId, rule, profile);
    }, 250);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [workspace?.workspaceId, rule, profileKey, runInspectIr]);

  // Build Profile Preset Actions
  const handleSelectProfilePreset = useCallback(
    (nextId: string) => {
      setSelectedProfileId(nextId);
      setSaveAsOpen(false);
      const found = effectiveSavedProfiles.find((p) => p.id === nextId);
      if (found) {
        applyProfileState(cloneBuildProfile(found.profile));
      }
    },
    [effectiveSavedProfiles, applyProfileState],
  );

  const effectivePathCapsError =
    profile.memory.mode === "static_hybrid" ? pathCapsError : null;

  const handleSaveCurrentProfile = useCallback(async () => {
    if (!selectedSavedProfile || selectedSavedProfile.isBuiltin) return;
    if (jsonError || effectivePathCapsError) return;
    setProfileBusy(true);
    setCompileError(null);
    try {
      const saved = await vasnApi.saveProfile({
        id: selectedSavedProfile.id,
        name: selectedSavedProfile.name,
        description: selectedSavedProfile.description,
        profile,
      });
      await loadProfiles();
      if (saved?.id) setSelectedProfileId(saved.id);
      showProfileNotice(
        t("compiler.profileSavedNotice", {
          name: saved?.name || selectedSavedProfile.name,
        }),
      );
    } catch (err) {
      setCompileError(parseApiError(err, "PROFILE_SAVE_ERROR"));
    } finally {
      setProfileBusy(false);
    }
  }, [
    selectedSavedProfile,
    jsonError,
    effectivePathCapsError,
    profile,
    loadProfiles,
    showProfileNotice,
    t,
  ]);

  const handleSaveAsConfirm = useCallback(async () => {
    const cleanName = saveAsName.trim();
    if (!cleanName || jsonError || effectivePathCapsError) return;
    setProfileBusy(true);
    setCompileError(null);
    try {
      const saved = await vasnApi.saveProfile({
        name: cleanName,
        description: saveAsDesc.trim(),
        profile,
      });
      await loadProfiles();
      if (saved?.id) setSelectedProfileId(saved.id);
      setSaveAsOpen(false);
      setSaveAsName("");
      setSaveAsDesc("");
      showProfileNotice(
        t("compiler.profileSavedNotice", { name: saved?.name || cleanName }),
      );
    } catch (err) {
      setCompileError(parseApiError(err, "PROFILE_SAVE_ERROR"));
    } finally {
      setProfileBusy(false);
    }
  }, [
    saveAsName,
    saveAsDesc,
    jsonError,
    effectivePathCapsError,
    profile,
    loadProfiles,
    showProfileNotice,
    t,
  ]);

  const handleDeleteCurrentProfile = useCallback(async () => {
    if (!selectedSavedProfile || selectedSavedProfile.isBuiltin) return;
    const deletedName = selectedSavedProfile.name;
    setProfileBusy(true);
    setCompileError(null);
    try {
      await vasnApi.deleteProfile({ id: selectedSavedProfile.id });
      await loadProfiles();
      setSelectedProfileId(BUILTIN_DEFAULT_PROFILE_ID);
      applyProfileState(createDefaultBuildProfile());
      showProfileNotice(
        t("compiler.profileDeletedNotice", { name: deletedName }),
      );
    } catch (err) {
      setCompileError(parseApiError(err, "PROFILE_DELETE_ERROR"));
    } finally {
      setProfileBusy(false);
    }
  }, [
    selectedSavedProfile,
    loadProfiles,
    applyProfileState,
    showProfileNotice,
    t,
  ]);

  // Structure & Codegen Tab handlers (Roots, API Export, 3GPP IE Flattening)
  const handleApplyRoots = useCallback(
    (nextRoots: string[]) => {
      applyProfileState({
        ...profile,
        codegen: { ...profile.codegen, roots: nextRoots },
      });
    },
    [profile, applyProfileState],
  );

  const handleRemoveRoot = useCallback(
    (typeName: string) => {
      applyProfileState({
        ...profile,
        codegen: {
          ...profile.codegen,
          roots: profile.codegen.roots.filter((r) => r !== typeName),
        },
      });
    },
    [profile, applyProfileState],
  );

  const handleToggleRootType = useCallback(
    (typeName: string) => {
      const exists = profile.codegen.roots.includes(typeName);
      const nextRoots = exists
        ? profile.codegen.roots.filter((r) => r !== typeName)
        : [...profile.codegen.roots, typeName];
      applyProfileState({
        ...profile,
        codegen: { ...profile.codegen, roots: nextRoots },
      });
    },
    [profile, applyProfileState],
  );

  const handleClearRoots = useCallback(() => {
    applyProfileState({
      ...profile,
      codegen: { ...profile.codegen, roots: [] },
    });
  }, [profile, applyProfileState]);

  const handleApiExportAllChange = useCallback(
    (checked: boolean) => {
      applyProfileState({
        ...profile,
        codegen: { ...profile.codegen, apiExport: checked ? "all" : "roots" },
      });
    },
    [profile, applyProfileState],
  );

  const handleFlattenProtocolIeChange = useCallback(
    (checked: boolean) => {
      applyProfileState({
        ...profile,
        codegen: { ...profile.codegen, flattenProtocolIe: checked },
      });
    },
    [profile, applyProfileState],
  );

  // Memory Tab handlers
  const handleMemoryModeChange = useCallback(
    (mode: MemoryStorageMode) => {
      applyProfileState(
        {
          ...profile,
          memory: { ...profile.memory, mode },
        },
        { skipPathCapsText: true },
      );
    },
    [profile, applyProfileState],
  );

  const handleAutoStaticThresholdChange = useCallback(
    (raw: string) => {
      const trimmed = raw.trim();
      const n = trimmed === "" ? 0 : Number.parseInt(trimmed, 10);
      if (!Number.isFinite(n)) return;
      const clamped = Math.max(
        MIN_AUTO_STATIC_THRESHOLD,
        Math.min(MAX_AUTO_STATIC_THRESHOLD, n),
      );
      applyProfileState({
        ...profile,
        memory: { ...profile.memory, autoStaticThreshold: clamped },
      });
    },
    [profile, applyProfileState],
  );

  const handlePathCapsTextChange = useCallback(
    (val: string) => {
      setPathCapsText(val);
      const parsed = parsePathCapsText(val);
      if (parsed.error) {
        setPathCapsError(formatPathCapsError(parsed.error, t));
        return;
      }
      setPathCapsError(null);
      applyProfileState(
        {
          ...profile,
          memory: {
            ...profile.memory,
            pathCaps: parsed.pathCaps ?? {},
          },
        },
        { skipPathCapsText: true },
      );
    },
    [profile, applyProfileState, t],
  );

  // Optimization Tab handlers
  const handleSimdAutoChange = useCallback(
    (checked: boolean) => {
      applyProfileState({
        ...profile,
        optimization: { ...profile.optimization, simdAutoUnroll: checked },
      });
    },
    [profile, applyProfileState],
  );

  const handleHotEnabledChange = useCallback(
    (checked: boolean) => {
      applyProfileState({
        ...profile,
        optimization: { ...profile.optimization, hotEnabled: checked },
      });
    },
    [profile, applyProfileState],
  );

  const handleHotTypesTextChange = useCallback(
    (val: string) => {
      setHotTypesText(val);
      const parsed = parseHotTypesText(val);
      applyProfileState(
        {
          ...profile,
          optimization: { ...profile.optimization, hotTypes: parsed },
        },
        { skipHotTypesText: true },
      );
    },
    [profile, applyProfileState],
  );

  const handleHotDepthChange = useCallback(
    (raw: string) => {
      const n = Number.parseInt(raw, 10);
      if (!Number.isFinite(n)) return;
      const clamped = Math.max(MIN_HOT_DEPTH, Math.min(MAX_HOT_DEPTH, n));
      applyProfileState({
        ...profile,
        optimization: { ...profile.optimization, hotDepth: clamped },
      });
    },
    [profile, applyProfileState],
  );

  const customCostCount = useMemo(
    () =>
      countCustomizedCostModelFields(
        profile.optimization.costModel ?? createDefaultCostModel(),
      ),
    [profile.optimization.costModel],
  );

  const handleCostFieldChange = useCallback(
    (field: CostModelIntFieldKey, raw: string) => {
      const n = Number.parseInt(raw, 10);
      if (!Number.isFinite(n)) return;
      const bounds = COST_MODEL_BOUNDS[field];
      const clamped = Math.max(bounds.min, Math.min(bounds.max, n));
      const nextCost = {
        ...(profile.optimization.costModel ?? createDefaultCostModel()),
        [field]: clamped,
      };
      if (field === "minBitWindowCoverageDen") {
        if (nextCost.minBitWindowCoverageNum > clamped) {
          nextCost.minBitWindowCoverageNum = clamped;
        }
      } else if (field === "minBitWindowCoverageNum") {
        nextCost.minBitWindowCoverageNum = Math.min(
          clamped,
          nextCost.minBitWindowCoverageDen,
        );
      }
      applyProfileState({
        ...profile,
        optimization: {
          ...profile.optimization,
          costModel: nextCost,
        },
      });
    },
    [profile, applyProfileState],
  );

  const handleResetCostModel = useCallback(() => {
    applyProfileState({
      ...profile,
      optimization: {
        ...profile.optimization,
        costModel: createDefaultCostModel(),
      },
    });
  }, [profile, applyProfileState]);

  // JSON Tab handler (bidirectional sync)
  const handleJsonTextChange = useCallback(
    (val: string) => {
      setJsonText(val);
      const parsed = parseBuildProfileJson(val);
      if (parsed.error || !parsed.profile) {
        setJsonError(parsed.error || "Invalid JSON");
        return;
      }
      setJsonError(null);
      applyProfileState(parsed.profile, { skipJsonText: true });
    },
    [applyProfileState],
  );

  // Quick-action buttons from Right Explorer table
  const handleToggleHotType = useCallback(
    (typeName: string) => {
      const exists = profile.optimization.hotTypes.includes(typeName);
      const nextHotTypes = exists
        ? profile.optimization.hotTypes.filter((x) => x !== typeName)
        : [...profile.optimization.hotTypes, typeName];
      applyProfileState({
        ...profile,
        optimization: {
          ...profile.optimization,
          hotEnabled: exists ? profile.optimization.hotEnabled : true,
          hotTypes: nextHotTypes,
        },
      });
    },
    [profile, applyProfileState],
  );

  const handleAddSuggestedCap = useCallback(
    (capPath: string) => {
      const nextCaps = { ...profile.memory.pathCaps };
      if (!(capPath in nextCaps)) {
        nextCaps[capPath] = 16;
      }
      const switchingFromPool = profile.memory.mode === "pool";
      applyProfileState({
        ...profile,
        memory: {
          ...profile.memory,
          mode: "static_hybrid",
          autoStaticThreshold: switchingFromPool
            ? 0
            : profile.memory.autoStaticThreshold,
          pathCaps: nextCaps,
        },
      });
      setProfileInnerTab("structure");
      setFlashedCapPath(capPath);
      window.setTimeout(() => {
        setFlashedCapPath((cur) => (cur === capPath ? null : cur));
      }, 1500);
    },
    [profile, applyProfileState],
  );

  // Compile & Generate Rust
  async function handleRecompileSchema() {
    if (sources.length === 0) return;
    if (effectivePathCapsError) {
      setCompileError(
        new VasnApiError("INVALID_PATH_CAPS", effectivePathCapsError),
      );
      return;
    }
    if (jsonError) {
      setCompileError(
        new VasnApiError(
          "INVALID_PROFILE_JSON",
          t("compiler.jsonErrorPrefix", { error: jsonError }),
        ),
      );
      return;
    }
    setCompiling(true);
    setCompileError(null);
    setCompileBannerOk(null);
    try {
      const ws = await vasnApi.compileSources({
        name: workspace?.name || t("compiler.customWorkspaceName"),
        sources,
        storagePolicy: deriveStoragePolicy(profile.memory),
        pathCaps:
          profile.memory.mode === "static_hybrid"
            ? profile.memory.pathCaps
            : {},
      });
      internalRecompileWsIdRef.current = ws.workspaceId;
      onWorkspaceCompiled(ws);
      setCompileBannerOk({
        moduleCount: ws.stats.moduleCount,
        typeCount: ws.stats.typeCount,
        iocSetCount: ws.stats.iocSetCount,
      });
    } catch (err) {
      setCompileError(parseApiError(err, "COMPILE_ERROR"));
    } finally {
      setCompiling(false);
    }
  }

  async function handleGenerateRust() {
    if (!workspace) return;
    if (effectivePathCapsError) {
      setCompileError(
        new VasnApiError("INVALID_PATH_CAPS", effectivePathCapsError),
      );
      return;
    }
    if (jsonError) {
      setCompileError(
        new VasnApiError(
          "INVALID_PROFILE_JSON",
          t("compiler.jsonErrorPrefix", { error: jsonError }),
        ),
      );
      return;
    }
    if (profile.codegen.roots.length === 0) {
      setProfileInnerTab("structure");
      setCompileError(
        new VasnApiError(
          "NO_ROOTS_CONFIGURED",
          t("compiler.errNoRootsConfigured"),
        ),
      );
      return;
    }
    setGeneratingRust(true);
    setCompileError(null);
    setExportStatus(null);
    try {
      const res = await vasnApi.generateRust({
        workspaceId: workspace.workspaceId,
        rule,
        roots: profile.codegen.roots,
        profile,
        profileText: buildLegacyProfileText(profile),
        storagePolicy: deriveStoragePolicy(profile.memory),
        pathCaps:
          profile.memory.mode === "static_hybrid"
            ? profile.memory.pathCaps
            : {},
      });
      setRustResult(res);
      setRightTab("rust");
    } catch (err) {
      setCompileError(parseApiError(err, "CODEGEN_ERROR"));
    } finally {
      setGeneratingRust(false);
    }
  }

  function handleAddModuleConfirm() {
    const clean = newModuleFilename.trim();
    if (!clean) return;
    const modName = clean.replace(/\.asn$/i, "").replace(/[^A-Za-z0-9-]/g, "-");
    const template = `${modName} DEFINITIONS AUTOMATIC TAGS ::=\nBEGIN\n\nMyType ::= SEQUENCE {\n    id INTEGER (0..255)\n}\n\nEND\n`;
    setSources((prev) => {
      const next = [...prev, { filename: clean, content: template }];
      setActiveFileIdx(next.length - 1);
      return next;
    });
    setAsnEditMode(true);
    setAsnJumpTarget(null);
    setAddingModule(false);
    setNewModuleFilename(`Module-${sources.length + 1}.asn`);
  }

  function handleRemoveModule(idx: number) {
    if (sources.length <= 1) return;
    setSources((prev) => {
      const next = prev.filter((_, i) => i !== idx);
      setActiveFileIdx((cur) => Math.min(cur, next.length - 1));
      return next;
    });
  }

  async function handleCopyRust() {
    if (!rustResult) return;
    try {
      await navigator.clipboard.writeText(rustResult.code);
      setCopiedRust(true);
      setTimeout(() => setCopiedRust(false), 1400);
    } catch {
      // ignore
    }
  }

  async function handleExportRust(overridePath?: string) {
    const targetPath = (overridePath ?? exportPath).trim();
    if (!rustResult || !targetPath) return;
    setExportStatus(null);
    try {
      const res = await vasnApi.exportRustFile({
        path: targetPath,
        content: rustResult.code,
      });
      setExportStatus({
        bytesWritten: res.bytesWritten,
        savedPath: res.savedPath,
      });
      setExportOpen(false);
    } catch (err) {
      setCompileError(parseApiError(err, "EXPORT_ERROR"));
    }
  }

  async function handleExportButtonClick() {
    if (!rustResult) return;
    if (!isTauriRuntime()) {
      setExportOpen((v) => !v);
      return;
    }
    try {
      const stem =
        profile.codegen.roots[0] || workspace?.name || "vasn_codec";
      const safeName = `${stem.replace(/[^A-Za-z0-9_-]/g, "_").toLowerCase()}_${rule}.rs`;
      const picked = await vasnApi.pickExportRustPath({
        defaultDir: defaultExportDir || undefined,
        defaultName: safeName,
      });
      if (picked.paths.length > 0) {
        onRememberDir?.(picked.parentDir);
        await handleExportRust(picked.paths[0]);
      }
    } catch (err) {
      setCompileError(parseApiError(err, "EXPORT_ERROR"));
    }
  }

  // Sync Build menu tab switch requests
  useEffect(() => {
    if (tabRequest) {
      setRightTab(tabRequest.tab);
    }
  }, [tabRequest]);

  // Toolbar seq triggers
  const recompileSeqRef = useRef(recompileSeq);
  const generateRustSeqRef = useRef(generateRustSeq);
  const addModuleSeqRef = useRef(addModuleSeq);

  useEffect(() => {
    if (recompileSeq !== recompileSeqRef.current) {
      recompileSeqRef.current = recompileSeq;
      void handleRecompileSchema();
    }
  });

  useEffect(() => {
    if (generateRustSeq !== generateRustSeqRef.current) {
      generateRustSeqRef.current = generateRustSeq;
      void handleGenerateRust();
    }
  });

  useEffect(() => {
    if (addModuleSeq !== addModuleSeqRef.current) {
      addModuleSeqRef.current = addModuleSeq;
      setAddingModule(true);
    }
  }, [addModuleSeq]);

  useEffect(() => {
    onBusyChange?.({ compiling, generatingRust });
  }, [compiling, generatingRust, onBusyChange]);

  const hasValidRoots = useMemo(() => {
    if (!irData) return profile.codegen.roots.length > 0;
    return irData.configuredRoots.length > irData.unknownRoots.length;
  }, [irData, profile.codegen.roots.length]);

  // Derived Explorer datasets
  const explorerScopedTypes = useMemo(() => {
    if (!irData) return [];
    const applyReachable = reachableOnly && hasValidRoots;
    return irData.types.filter((entry) => {
      if (applyReachable && entry.reachable === false) return false;
      return true;
    });
  }, [irData, reachableOnly, hasValidRoots]);

  const explorerCounts = useMemo(() => {
    let unrolled = 0;
    let simd = 0;
    let hot = 0;
    let flattened = 0;
    let blocked = 0;
    let seqof = 0;
    for (const entry of explorerScopedTypes) {
      if (entry.tier === "unrolled") unrolled++;
      if (entry.isSimd || (entry.activeOps && entry.activeOps.length > 0)) simd++;
      if (entry.isHot) hot++;
      if (entry.flatRole || entry.isFlatSuppressed) flattened++;
      if (entry.blockedReason) blocked++;
      if (isSeqOfKind(entry.kind)) seqof++;
    }
    return {
      all: explorerScopedTypes.length,
      unrolled,
      simd,
      hot,
      flattened,
      blocked,
      seqof,
      ioc: irData?.iocSets.length ?? 0,
    };
  }, [explorerScopedTypes, irData?.iocSets.length]);

  const filteredExplorerTypes = useMemo(() => {
    const q = explorerSearch.trim().toLowerCase();
    return explorerScopedTypes.filter((entry) => {
      if (explorerFilter === "unrolled" && entry.tier !== "unrolled") return false;
      if (
        explorerFilter === "simd" &&
        !entry.isSimd &&
        (!entry.activeOps || entry.activeOps.length === 0)
      ) {
        return false;
      }
      if (explorerFilter === "hot" && !entry.isHot) return false;
      if (
        explorerFilter === "flattened" &&
        !entry.flatRole &&
        !entry.isFlatSuppressed
      ) {
        return false;
      }
      if (explorerFilter === "blocked" && !entry.blockedReason) return false;
      if (explorerFilter === "seqof" && !isSeqOfKind(entry.kind)) return false;

      if (!q) return true;
      return (
        entry.name.toLowerCase().includes(q) ||
        entry.module.toLowerCase().includes(q) ||
        entry.kind.toLowerCase().includes(q) ||
        (entry.flatRole ?? "").toLowerCase().includes(q) ||
        (entry.activeOps ?? []).some((op) => op.toLowerCase().includes(q)) ||
        (entry.decisionReason ?? "").toLowerCase().includes(q) ||
        (entry.blockedReason ?? "").toLowerCase().includes(q)
      );
    });
  }, [explorerScopedTypes, explorerFilter, explorerSearch]);

  const filteredIocSets = useMemo(() => {
    if (!irData) return [];
    const q = explorerSearch.trim().toLowerCase();
    if (!q) return irData.iocSets;
    return irData.iocSets.filter(
      (ioc) =>
        ioc.name.toLowerCase().includes(q) ||
        ioc.dispatchKind.toLowerCase().includes(q) ||
        String(ioc.id).includes(q) ||
        ioc.sampleKeys.some((k) => k.toLowerCase().includes(q)),
    );
  }, [irData, explorerSearch]);

  const selectedExplorerType = useMemo(() => {
    if (selectedTypeId === null || !irData) return null;
    return irData.types.find((x) => x.typeId === selectedTypeId) ?? null;
  }, [irData, selectedTypeId]);

  // Derived Optimization Summary for Tab 2 (Generated Rust)
  const rustSummary = useMemo(
    () => (rustResult ? deriveFallbackSummary(rustResult) : null),
    [rustResult],
  );

  // Optimization strategy live status line
  const optStatusSummary = useMemo(() => {
    const simd = profile.optimization.simdAutoUnroll;
    const hotOn = profile.optimization.hotEnabled;
    const hotCount = profile.optimization.hotTypes.length;
    const depth = profile.optimization.hotDepth;
    if (!simd && !hotOn) return t("compiler.optStatusPureTable");
    if (simd && !hotOn) return t("compiler.optStatusSimdOnly");
    if (!simd && hotOn) {
      return hotCount > 0
        ? t("compiler.optStatusHotOnly", { count: hotCount, depth })
        : t("compiler.optStatusHotNoTypes");
    }
    return hotCount > 0
      ? t("compiler.optStatusBoth", { count: hotCount, depth })
      : t("compiler.optStatusSimdHotEmpty");
  }, [profile.optimization, t]);

  const activeSource = sources[activeFileIdx] ?? null;

  // =========================================================================
  // Left Top: ASN.1 Module Editor
  // =========================================================================
  const leftTopSourcePane = (
    <div className="compiler-subpane">
      <div className="pane-header">
        <span className="pane-title">{t("compiler.asnModules")}</span>
        <span className="pane-badge mono">{sources.length}</span>
        {asnJumpNotice && (
          <span className="compiler-jump-badge mono">{asnJumpNotice}</span>
        )}
        <div style={{ flex: 1 }} />
        <button
          type="button"
          className={`ui-btn xs asn-edit-toggle-btn ${asnEditMode ? "tonal active" : ""}`}
          disabled={!activeSource}
          onClick={() => setAsnEditMode((v) => !v)}
        >
          {asnEditMode ? t("compiler.doneEditing") : t("compiler.editSource")}
        </button>
      </div>

      {/* Add Module Inline Bar */}
      {addingModule && (
        <div
          className="pane-toolbar"
          style={{ background: "var(--bg-elevated)" }}
        >
          <input
            type="text"
            className="ui-input mono"
            style={{ flex: 1 }}
            value={newModuleFilename}
            onChange={(e) => setNewModuleFilename(e.target.value)}
            placeholder="NewModule.asn"
            onKeyDown={(e) => {
              if (e.key === "Enter") handleAddModuleConfirm();
              if (e.key === "Escape") setAddingModule(false);
            }}
            autoFocus
          />
          <button
            type="button"
            className="ui-btn xs primary"
            onClick={handleAddModuleConfirm}
          >
            {t("common.add")}
          </button>
          <button
            type="button"
            className="ui-btn xs"
            onClick={() => setAddingModule(false)}
          >
            {t("common.cancel")}
          </button>
        </div>
      )}

      {/* Compile Error / Success Banners */}
      {compileError && (
        <div className="inline-error" role="alert">
          <div
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
            }}
          >
            <span className="inline-error-msg">
              [{compileError.code}] {compileError.message}
            </span>
            <button
              type="button"
              className="ui-btn xs"
              onClick={() => setCompileError(null)}
              aria-label={t("common.dismissError")}
            >
              ×
            </button>
          </div>
          {compileError.detail && (
            <div className="inline-error-detail">{compileError.detail}</div>
          )}
        </div>
      )}
      {compileBannerOk && (
        <div className="compiler-ok-banner mono">
          ✓{" "}
          {t("compiler.compiledBanner", {
            modules: compileBannerOk.moduleCount,
            types: compileBannerOk.typeCount,
            iocSets: compileBannerOk.iocSetCount,
          })}
        </div>
      )}

      {/* Module File Tabs */}
      <div className="file-tabs-bar">
        {sources.map((src, idx) => (
          <div
            key={`${src.filename}-${idx}`}
            className={`file-tab ${idx === activeFileIdx ? "active" : ""}`}
            onClick={() => {
              setActiveFileIdx(idx);
              setAsnJumpTarget(null);
            }}
            role="tab"
            aria-selected={idx === activeFileIdx}
          >
            <span>{src.filename}</span>
            {sources.length > 1 && (
              <button
                type="button"
                className="file-tab-close"
                onClick={(e) => {
                  e.stopPropagation();
                  handleRemoveModule(idx);
                }}
                title={t("compiler.removeModuleTitle")}
              >
                ×
              </button>
            )}
          </div>
        ))}
      </div>

      {/* Source Code Viewer / Editor */}
      <div className="source-editor-section">
        {!activeSource ? (
          <div className="empty-state">{t("compiler.noSources")}</div>
        ) : asnEditMode ? (
          <textarea
            className="payload-textarea"
            spellCheck={false}
            value={activeSource.content}
            onChange={(e) => {
              const val = e.target.value;
              setSources((prev) =>
                prev.map((item, idx) =>
                  idx === activeFileIdx ? { ...item, content: val } : item,
                ),
              );
            }}
            aria-label={t("compiler.sourceEditorAria", {
              filename: activeSource.filename,
            })}
          />
        ) : (
          <VirtualCodeViewer
            key={`${activeFileIdx}-${activeSource.filename}`}
            language="asn1"
            code={activeSource.content}
            jumpTarget={asnJumpTarget}
            searchPlaceholder={t("compiler.asnSearchPlaceholder")}
            searchAriaLabel={t("compiler.asnSearchAria")}
            regionAriaLabel={t("compiler.sourceViewerAria", {
              filename: activeSource.filename,
            })}
          />
        )}
      </div>
    </div>
  );

  // =========================================================================
  // Left Bottom: Build Profile Panel (Outer Preset Bar + 3 Synced Inner Tabs)
  // =========================================================================
  const leftBottomConfigPane = (
    <div className="profile-panel-body">
      {/* Outer Preset Bar */}
      <div className="profile-preset-bar">
        <select
          className="ui-select profile-preset-select"
          aria-label={t("compiler.profileSelectAria")}
          value={selectedSavedProfile?.id ?? BUILTIN_DEFAULT_PROFILE_ID}
          onChange={(e) => handleSelectProfilePreset(e.target.value)}
        >
          {effectiveSavedProfiles.map((p) => (
            <option key={p.id} value={p.id}>
              {p.isBuiltin ? t("compiler.profileBuiltinDefault") : p.name}
            </option>
          ))}
        </select>

        {isProfileDirty && (
          <span
            className="profile-dirty-dot"
            title="Unsaved modifications"
            aria-label="Unsaved modifications"
          />
        )}

        <button
          type="button"
          className="ui-btn xs"
          disabled={
            profileBusy ||
            !selectedSavedProfile ||
            selectedSavedProfile.isBuiltin ||
            Boolean(jsonError) ||
            Boolean(effectivePathCapsError)
          }
          onClick={() => void handleSaveCurrentProfile()}
        >
          {t("compiler.profileSave")}
        </button>

        <button
          type="button"
          className={`ui-btn xs ${saveAsOpen ? "active" : ""}`}
          disabled={
            profileBusy || Boolean(jsonError) || Boolean(effectivePathCapsError)
          }
          onClick={() => {
            setSaveAsOpen((v) => !v);
            if (!saveAsOpen && !saveAsName) {
              setSaveAsName(
                selectedSavedProfile && !selectedSavedProfile.isBuiltin
                  ? `${selectedSavedProfile.name}-copy`
                  : `${workspace?.name || "custom"}-${rule}`,
              );
            }
          }}
        >
          {t("compiler.profileSaveAs")}
        </button>

        {selectedSavedProfile && !selectedSavedProfile.isBuiltin && (
          <button
            type="button"
            className="ui-btn xs danger"
            disabled={profileBusy}
            onClick={() => void handleDeleteCurrentProfile()}
          >
            {t("compiler.profileDelete")}
          </button>
        )}
      </div>

      {/* Save As Compact Inline Bar */}
      {saveAsOpen && (
        <div className="profile-saveas-bar">
          <input
            type="text"
            className="ui-input profile-saveas-name"
            placeholder={t("compiler.profileSaveAsNamePlaceholder")}
            value={saveAsName}
            onChange={(e) => setSaveAsName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void handleSaveAsConfirm();
              if (e.key === "Escape") setSaveAsOpen(false);
            }}
            autoFocus
          />
          <input
            type="text"
            className="ui-input profile-saveas-desc"
            placeholder={t("compiler.profileSaveAsDescPlaceholder")}
            value={saveAsDesc}
            onChange={(e) => setSaveAsDesc(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void handleSaveAsConfirm();
              if (e.key === "Escape") setSaveAsOpen(false);
            }}
          />
          <button
            type="button"
            className="ui-btn xs primary"
            disabled={profileBusy || !saveAsName.trim()}
            onClick={() => void handleSaveAsConfirm()}
          >
            {t("compiler.profileConfirmSave")}
          </button>
          <button
            type="button"
            className="ui-btn xs"
            onClick={() => setSaveAsOpen(false)}
          >
            {t("common.cancel")}
          </button>
        </div>
      )}

      {profileNotice && (
        <div className="profile-notice-bar" role="status">
          ✓ {profileNotice}
        </div>
      )}

      {/* 3 Inner Tabs */}
      <div className="profile-inner-tabs" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={profileInnerTab === "structure"}
          className={`profile-inner-tab ${profileInnerTab === "structure" ? "active" : ""}`}
          onClick={() => setProfileInnerTab("structure")}
        >
          {t("compiler.profileTabStructure")}
          <span
            className={`profile-tab-badge mono ${
              profile.codegen.roots.length === 0 ? "is-empty" : ""
            }`}
          >
            {profile.codegen.roots.length}
          </span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={profileInnerTab === "optimization"}
          className={`profile-inner-tab ${profileInnerTab === "optimization" ? "active" : ""}`}
          onClick={() => setProfileInnerTab("optimization")}
        >
          {t("compiler.profileTabOpt")}
          {profile.optimization.hotEnabled &&
            profile.optimization.hotTypes.length > 0 && (
              <span className="profile-tab-badge mono">
                {profile.optimization.hotTypes.length}
              </span>
            )}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={profileInnerTab === "json"}
          className={`profile-inner-tab ${profileInnerTab === "json" ? "active" : ""}`}
          onClick={() => setProfileInnerTab("json")}
        >
          {t("compiler.profileTabJson")}
          {jsonError && <span className="profile-tab-err-dot" />}
        </button>
      </div>

      {/* Inner Tab Content */}
      <div className="profile-inner-content">
        {profileInnerTab === "structure" && (
          <div className="profile-tab-panel profile-tab-pane">
            {/* Section 1: Compile Entry Roots (Compact Scrollable List + Multi-Select Picker) */}
            <div className="compiler-roots-section">
              <div className="profile-section-head">
                <span className="profile-field-label">
                  {t("compiler.rootsListLabel")}
                  <span
                    className={`profile-count-badge mono ${
                      profile.codegen.roots.length === 0 ? "is-empty" : ""
                    }`}
                  >
                    {profile.codegen.roots.length}
                  </span>
                  <InfoTip
                    title={t("compiler.rootsListTipTitle")}
                    lines={[
                      t("compiler.rootsListTipLine1"),
                      t("compiler.rootsListTipLine2"),
                    ]}
                    width={350}
                  />
                </span>
                <div className="profile-section-actions">
                  {profile.codegen.roots.length > 0 && (
                    <button
                      type="button"
                      className="ui-btn xs"
                      onClick={handleClearRoots}
                    >
                      {t("compiler.rootsClear")}
                    </button>
                  )}
                  <button
                    type="button"
                    className="ui-btn xs tonal"
                    disabled={!workspace}
                    onClick={() => setRootPickerOpen(true)}
                  >
                    + {t("common.add")}
                  </button>
                </div>
              </div>

              <div className="profile-roots-list" role="list">
                {profile.codegen.roots.length === 0 ? (
                  <div className="profile-roots-empty">
                    {t("compiler.rootsEmptyHint")}
                  </div>
                ) : (
                  profile.codegen.roots.map((rootName) => {
                    const isUnknown = unknownRootSet.has(rootName);
                    const meta = typeMetaMap.get(rootName);
                    return (
                      <div
                        key={rootName}
                        role="listitem"
                        className={`profile-root-row ${isUnknown ? "is-unknown" : ""}`}
                      >
                        <button
                          type="button"
                          className="profile-root-name mono"
                          title={rootName}
                          onClick={() => {
                            const entry = irData?.types.find(
                              (x) => x.name === rootName,
                            );
                            if (entry) {
                              setSelectedTypeId(entry.typeId);
                              handleJumpToAsn(entry);
                            }
                          }}
                        >
                          {rootName}
                        </button>
                        {isUnknown ? (
                          <span className="profile-root-unknown-tag">
                            {t("compiler.rootUnknownBadge")}
                          </span>
                        ) : (
                          <span className="profile-root-mod mono">
                            {meta?.module || ""}
                          </span>
                        )}
                        <button
                          type="button"
                          className="profile-root-remove"
                          onClick={() => handleRemoveRoot(rootName)}
                          title={t("compiler.rootRemoveTitle", {
                            name: rootName,
                          })}
                          aria-label={t("compiler.rootRemoveTitle", {
                            name: rootName,
                          })}
                        >
                          ×
                        </button>
                      </div>
                    );
                  })
                )}
              </div>
            </div>

            <div className="profile-divider" />

            {/* Section 2: Code Generation Options (API Export & 3GPP ProtocolIE Flattening) */}
            <div className="profile-codegen-opts">
              <label className="profile-check-row">
                <input
                  type="checkbox"
                  checked={profile.codegen.apiExport === "all"}
                  onChange={(e) => handleApiExportAllChange(e.target.checked)}
                />
                <span>{t("compiler.apiExportAllLabel")}</span>
                <InfoTip
                  title={t("compiler.apiExportAllTipTitle")}
                  lines={[
                    t("compiler.apiExportAllTipLine1"),
                    t("compiler.apiExportAllTipLine2"),
                  ]}
                  width={350}
                />
              </label>

              <label className="profile-check-row">
                <input
                  type="checkbox"
                  checked={profile.codegen.flattenProtocolIe}
                  onChange={(e) =>
                    handleFlattenProtocolIeChange(e.target.checked)
                  }
                />
                <span>{t("compiler.flattenIeLabel")}</span>
                <span className="profile-rule-tag mono">APER</span>
                <InfoTip
                  title={t("compiler.flattenIeTipTitle")}
                  lines={[
                    t("compiler.flattenIeTipLine1"),
                    t("compiler.flattenIeTipLine2"),
                  ]}
                  width={360}
                />
              </label>

              {profile.codegen.flattenProtocolIe && rule === "uper" && (
                <div className="profile-option-note is-muted">
                  {t("compiler.flattenUperNote")}
                </div>
              )}

              {profile.codegen.flattenProtocolIe &&
                rule === "aper" &&
                irData?.flatIeApplied &&
                irData.planSummary && (
                  <div className="profile-option-note mono">
                    {t("compiler.flattenStatsNote", {
                      containers: irData.planSummary.flatContainerCount,
                      exts:
                        irData.planSummary.flatExtContainerCount +
                        irData.planSummary.flatEmptyExtCount,
                      choices: irData.planSummary.flatChoiceExtCount,
                      envelopes: irData.planSummary.flatPduEnvelopeCount,
                      suppressed: irData.planSummary.flatSuppressedCount,
                    })}
                  </div>
                )}
            </div>

            <div className="profile-divider" />

            {/* Section 3: Container Memory Storage Policy */}
            <div className="profile-form-row">
              <span className="profile-field-label">
                {t("compiler.memoryPolicyLabel")}
                <InfoTip
                  title={t("compiler.memoryPolicyTipTitle")}
                  lines={[
                    t("compiler.memoryPolicyTipLine1"),
                    t("compiler.memoryPolicyTipLine2"),
                  ]}
                  width={340}
                />
              </span>
              <div className="profile-mode-group" role="radiogroup">
                <button
                  type="button"
                  role="radio"
                  aria-checked={profile.memory.mode === "pool"}
                  className={`profile-mode-btn ${
                    profile.memory.mode === "pool" ? "active" : ""
                  }`}
                  onClick={() => handleMemoryModeChange("pool")}
                >
                  {t("compiler.memoryModePool")}
                </button>
                <button
                  type="button"
                  role="radio"
                  aria-checked={profile.memory.mode === "static_hybrid"}
                  className={`profile-mode-btn ${
                    profile.memory.mode === "static_hybrid" ? "active" : ""
                  }`}
                  onClick={() => handleMemoryModeChange("static_hybrid")}
                >
                  {t("compiler.memoryModeStaticHybrid")}
                </button>
              </div>
            </div>

            {profile.memory.mode === "pool" ? (
              <div className="profile-pool-card">
                <div className="profile-pool-card-title">
                  {t("compiler.memoryPoolCardTitle")}
                </div>
                <div className="profile-pool-card-desc">
                  {t("compiler.memoryPoolCardDesc")}
                </div>
              </div>
            ) : (
              <>
                <div className="profile-threshold-row">
                  <label
                    className="profile-field-label"
                    htmlFor="vasn-auto-static-threshold"
                  >
                    <span>{t("compiler.memoryAutoThresholdLabel")}</span>
                    <span className="profile-field-sub mono">
                      ({t("compiler.memoryAutoThresholdSub")})
                    </span>
                    <InfoTip
                      title={t("compiler.memoryAutoThresholdTipTitle")}
                      lines={[
                        t("compiler.memoryAutoThresholdTipLine1"),
                        t("compiler.memoryAutoThresholdTipLine2"),
                      ]}
                      width={360}
                    />
                  </label>
                  <div className="profile-threshold-control">
                    <input
                      id="vasn-auto-static-threshold"
                      type="number"
                      className="ui-input mono profile-num-input"
                      min={MIN_AUTO_STATIC_THRESHOLD}
                      max={MAX_AUTO_STATIC_THRESHOLD}
                      value={profile.memory.autoStaticThreshold}
                      onChange={(e) =>
                        handleAutoStaticThresholdChange(e.target.value)
                      }
                    />
                    <span className="profile-threshold-hint">
                      {t("compiler.memoryAutoThresholdHint")}
                    </span>
                  </div>
                </div>

                <div className="profile-field profile-field-col profile-field-grow">
                  <label className="profile-field-label" htmlFor="vasn-path-caps">
                    {t("compiler.pathCapsLabel")}
                    <InfoTip
                      title={t("compiler.pathCapsTipTitle")}
                      lines={[
                        t("compiler.pathCapsTipLine1"),
                        t("compiler.pathCapsTipLine2"),
                        t("compiler.pathCapsTipLine3"),
                      ]}
                      width={360}
                    />
                  </label>
                  <textarea
                    id="vasn-path-caps"
                    className="profile-textarea profile-pathcaps-textarea"
                    spellCheck={false}
                    placeholder={"S1SetupRequest.protocolIEs = 16"}
                    value={pathCapsText}
                    onChange={(e) => handlePathCapsTextChange(e.target.value)}
                  />
                  {pathCapsError && (
                    <div className="profile-inline-err">{pathCapsError}</div>
                  )}
                </div>
              </>
            )}
          </div>
        )}

        {profileInnerTab === "optimization" && (
          <div className="profile-tab-pane">
            <div className="profile-opt-checks">
              <label className="profile-check-row">
                <input
                  type="checkbox"
                  checked={profile.optimization.simdAutoUnroll}
                  onChange={(e) => handleSimdAutoChange(e.target.checked)}
                />
                <span>{t("compiler.optSimdAutoLabel")}</span>
                <InfoTip
                  title={t("compiler.optSimdAutoTipTitle")}
                  lines={[
                    t("compiler.optSimdAutoTipLine1"),
                    t("compiler.optSimdAutoTipLine2"),
                  ]}
                  width={340}
                />
              </label>

              <div className="profile-hot-header-row">
                <label className="profile-check-row">
                  <input
                    type="checkbox"
                    checked={profile.optimization.hotEnabled}
                    onChange={(e) => handleHotEnabledChange(e.target.checked)}
                  />
                  <span>{t("compiler.optHotEnableLabel")}</span>
                  <InfoTip
                    title={t("compiler.optHotTipTitle")}
                    lines={[
                      t("compiler.optHotTipLine1"),
                      t("compiler.optHotTipLine2"),
                    ]}
                    width={340}
                  />
                </label>

                <label
                  className={`profile-inline-num ${
                    profile.optimization.hotEnabled ? "" : "is-muted"
                  }`}
                >
                  <span>{t("compiler.optHotDepthLabel")}</span>
                  <input
                    type="number"
                    className="ui-input mono profile-num-input narrow"
                    min={MIN_HOT_DEPTH}
                    max={MAX_HOT_DEPTH}
                    disabled={!profile.optimization.hotEnabled}
                    value={profile.optimization.hotDepth}
                    onChange={(e) => handleHotDepthChange(e.target.value)}
                  />
                </label>
              </div>
            </div>

            <div
              className={`profile-field-col ${
                profile.optimization.hotEnabled ? "" : "is-muted"
              }`}
            >
              <label className="profile-field-label" htmlFor="vasn-hot-types">
                {t("compiler.optHotTypesLabel")}
              </label>
              <textarea
                id="vasn-hot-types"
                className="profile-textarea compact"
                spellCheck={false}
                disabled={!profile.optimization.hotEnabled}
                placeholder={t("compiler.optHotTypesPlaceholder")}
                value={hotTypesText}
                onChange={(e) => handleHotTypesTextChange(e.target.value)}
              />
              {profile.optimization.hotEnabled &&
                irData &&
                irData.unknownHotTypes &&
                irData.unknownHotTypes.length > 0 && (
                  <div className="profile-inline-warn">
                    {t("compiler.optHotUnknownWarn", {
                      count: irData.unknownHotTypes.length,
                      names: irData.unknownHotTypes.join(", "),
                    })}
                  </div>
                )}
            </div>

            <div className="profile-strategy-status">{optStatusSummary}</div>

            <div className="profile-cost-accordion">
              <div className="profile-cost-header">
                <button
                  type="button"
                  className="profile-cost-toggle"
                  aria-expanded={costModelOpen}
                  onClick={() => setCostModelOpen((open) => !open)}
                >
                  <span className="profile-cost-chevron">
                    {costModelOpen ? "▾" : "▸"}
                  </span>
                  <span>{t("compiler.optCostTitle")}</span>
                  {customCostCount > 0 && (
                    <span className="profile-cost-badge">
                      {t("compiler.optCostCustomizedBadge", {
                        count: customCostCount,
                      })}
                    </span>
                  )}
                </button>
                <button
                  type="button"
                  className="ui-btn xs"
                  disabled={customCostCount === 0}
                  onClick={handleResetCostModel}
                >
                  {t("compiler.optCostResetBtn")}
                </button>
              </div>

              {costModelOpen && (
                <div className="profile-cost-body">
                  {/* Group 1: Cold Auto-Unroll Gate (3) */}
                  <div className="profile-cost-group">
                    <div className="profile-cost-group-title">
                      {t("compiler.optCostGroupColdGate")}
                    </div>
                    <div className="profile-cost-grid">
                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMaxColdRootFields")}</span>
                          <InfoTip
                            title={t("compiler.optCostMaxColdRootFields")}
                            lines={[t("compiler.optCostMaxColdRootFieldsTip")]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxColdUnrollRootFields.min}
                          max={COST_MODEL_BOUNDS.maxColdUnrollRootFields.max}
                          value={
                            profile.optimization.costModel
                              .maxColdUnrollRootFields
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxColdUnrollRootFields",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMinSavedReads")}</span>
                          <InfoTip
                            title={t("compiler.optCostMinSavedReads")}
                            lines={[t("compiler.optCostMinSavedReadsTip")]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.minBitWindowSavedReads.min}
                          max={COST_MODEL_BOUNDS.minBitWindowSavedReads.max}
                          value={
                            profile.optimization.costModel
                              .minBitWindowSavedReads
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "minBitWindowSavedReads",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <div className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMinCoverageRatio")}</span>
                          <InfoTip
                            title={t("compiler.optCostMinCoverageRatio")}
                            lines={[t("compiler.optCostMinCoverageRatioTip")]}
                            width={320}
                          />
                        </span>
                        <span className="profile-cost-ratio">
                          <input
                            type="number"
                            aria-label="Coverage numerator"
                            className="ui-input mono profile-num-input"
                            min={COST_MODEL_BOUNDS.minBitWindowCoverageNum.min}
                            max={
                              profile.optimization.costModel
                                .minBitWindowCoverageDen
                            }
                            value={
                              profile.optimization.costModel
                                .minBitWindowCoverageNum
                            }
                            onChange={(e) =>
                              handleCostFieldChange(
                                "minBitWindowCoverageNum",
                                e.target.value,
                              )
                            }
                          />
                          <span className="profile-cost-slash">/</span>
                          <input
                            type="number"
                            aria-label="Coverage denominator"
                            className="ui-input mono profile-num-input"
                            min={COST_MODEL_BOUNDS.minBitWindowCoverageDen.min}
                            max={COST_MODEL_BOUNDS.minBitWindowCoverageDen.max}
                            value={
                              profile.optimization.costModel
                                .minBitWindowCoverageDen
                            }
                            onChange={(e) =>
                              handleCostFieldChange(
                                "minBitWindowCoverageDen",
                                e.target.value,
                              )
                            }
                          />
                        </span>
                      </div>
                    </div>
                  </div>

                  {/* Group 2: Bit-Window & Sparse Scan (3) */}
                  <div className="profile-cost-group">
                    <div className="profile-cost-group-title">
                      {t("compiler.optCostGroupBitSparse")}
                    </div>
                    <div className="profile-cost-grid">
                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMinSparseRun")}</span>
                          <InfoTip
                            title={t("compiler.optCostMinSparseRun")}
                            lines={[t("compiler.optCostMinSparseRunTip")]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.minSparsePreambleRun.min}
                          max={COST_MODEL_BOUNDS.minSparsePreambleRun.max}
                          value={
                            profile.optimization.costModel.minSparsePreambleRun
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "minSparsePreambleRun",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMaxCrossLayerDepth")}</span>
                          <InfoTip
                            title={t("compiler.optCostMaxCrossLayerDepth")}
                            lines={[t("compiler.optCostMaxCrossLayerDepthTip")]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxCrossLayerFuseDepth.min}
                          max={COST_MODEL_BOUNDS.maxCrossLayerFuseDepth.max}
                          value={
                            profile.optimization.costModel
                              .maxCrossLayerFuseDepth
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxCrossLayerFuseDepth",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMaxHotIocEntries")}</span>
                          <InfoTip
                            title={t("compiler.optCostMaxHotIocEntries")}
                            lines={[t("compiler.optCostMaxHotIocEntriesTip")]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={
                            COST_MODEL_BOUNDS.maxHotIocPropagationEntries.min
                          }
                          max={
                            COST_MODEL_BOUNDS.maxHotIocPropagationEntries.max
                          }
                          value={
                            profile.optimization.costModel
                              .maxHotIocPropagationEntries
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxHotIocPropagationEntries",
                              e.target.value,
                            )
                          }
                        />
                      </label>
                    </div>
                  </div>

                  {/* Group 3: Hot Propagation, Inlining & SROA (4) */}
                  <div className="profile-cost-group">
                    <div className="profile-cost-group-title">
                      {t("compiler.optCostGroupHotInlineSroa")}
                    </div>
                    <div className="profile-cost-grid">
                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMaxInlineSeq")}</span>
                          <InfoTip
                            title={t("compiler.optCostMaxInlineSeq")}
                            lines={[t("compiler.optCostMaxInlineSeqTip")]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxInlineAlwaysSeqFields.min}
                          max={COST_MODEL_BOUNDS.maxInlineAlwaysSeqFields.max}
                          value={
                            profile.optimization.costModel
                              .maxInlineAlwaysSeqFields
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxInlineAlwaysSeqFields",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMaxInlineChoice")}</span>
                          <InfoTip
                            title={t("compiler.optCostMaxInlineChoice")}
                            lines={[t("compiler.optCostMaxInlineChoiceTip")]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxInlineAlwaysChoiceArms.min}
                          max={COST_MODEL_BOUNDS.maxInlineAlwaysChoiceArms.max}
                          value={
                            profile.optimization.costModel
                              .maxInlineAlwaysChoiceArms
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxInlineAlwaysChoiceArms",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMaxSroaDepth")}</span>
                          <InfoTip
                            title={t("compiler.optCostMaxSroaDepth")}
                            lines={[t("compiler.optCostMaxSroaDepthTip")]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxSroaAnalysisDepth.min}
                          max={COST_MODEL_BOUNDS.maxSroaAnalysisDepth.max}
                          value={
                            profile.optimization.costModel.maxSroaAnalysisDepth
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxSroaAnalysisDepth",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxSroaWrapperDepth")}
                          </span>
                          <InfoTip
                            title={t("compiler.optCostMaxSroaWrapperDepth")}
                            lines={[
                              t("compiler.optCostMaxSroaWrapperDepthTip"),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxSroaWrapperDepth.min}
                          max={COST_MODEL_BOUNDS.maxSroaWrapperDepth.max}
                          value={
                            profile.optimization.costModel.maxSroaWrapperDepth
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxSroaWrapperDepth",
                              e.target.value,
                            )
                          }
                        />
                      </label>
                    </div>
                  </div>

                  {/* Group 4: Auto-Unroll Loop Body & CHOICE (P4/P5) (5) */}
                  <div className="profile-cost-group">
                    <div className="profile-cost-group-title">
                      {t("compiler.optCostGroupAutoLoopChoice")}
                    </div>
                    <div className="profile-cost-grid">
                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxAutoSeqOfElemFields")}
                          </span>
                          <InfoTip
                            title={t("compiler.optCostMaxAutoSeqOfElemFields")}
                            lines={[
                              t("compiler.optCostMaxAutoSeqOfElemFieldsTip"),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoSeqOfElemFields.min}
                          max={COST_MODEL_BOUNDS.maxAutoSeqOfElemFields.max}
                          value={
                            profile.optimization.costModel
                              .maxAutoSeqOfElemFields
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoSeqOfElemFields",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxAutoSeqOfChildDepth")}
                          </span>
                          <InfoTip
                            title={t("compiler.optCostMaxAutoSeqOfChildDepth")}
                            lines={[
                              t("compiler.optCostMaxAutoSeqOfChildDepthTip"),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoSeqOfChildDepth.min}
                          max={COST_MODEL_BOUNDS.maxAutoSeqOfChildDepth.max}
                          value={
                            profile.optimization.costModel
                              .maxAutoSeqOfChildDepth
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoSeqOfChildDepth",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>{t("compiler.optCostMaxAutoChoiceArms")}</span>
                          <InfoTip
                            title={t("compiler.optCostMaxAutoChoiceArms")}
                            lines={[t("compiler.optCostMaxAutoChoiceArmsTip")]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoChoiceArms.min}
                          max={COST_MODEL_BOUNDS.maxAutoChoiceArms.max}
                          value={
                            profile.optimization.costModel.maxAutoChoiceArms
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoChoiceArms",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t(
                              "compiler.optCostMaxAutoChoiceArmZeroExtFields",
                            )}
                          </span>
                          <InfoTip
                            title={t(
                              "compiler.optCostMaxAutoChoiceArmZeroExtFields",
                            )}
                            lines={[
                              t(
                                "compiler.optCostMaxAutoChoiceArmZeroExtFieldsTip",
                              ),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={
                            COST_MODEL_BOUNDS.maxAutoChoiceArmZeroExtFields.min
                          }
                          max={
                            COST_MODEL_BOUNDS.maxAutoChoiceArmZeroExtFields.max
                          }
                          value={
                            profile.optimization.costModel
                              .maxAutoChoiceArmZeroExtFields
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoChoiceArmZeroExtFields",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t(
                              "compiler.optCostMaxAutoFlatContainerChoiceArms",
                            )}
                          </span>
                          <InfoTip
                            title={t(
                              "compiler.optCostMaxAutoFlatContainerChoiceArms",
                            )}
                            lines={[
                              t(
                                "compiler.optCostMaxAutoFlatContainerChoiceArmsTip",
                              ),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={
                            COST_MODEL_BOUNDS.maxAutoFlatContainerChoiceArms.min
                          }
                          max={
                            COST_MODEL_BOUNDS.maxAutoFlatContainerChoiceArms.max
                          }
                          value={
                            profile.optimization.costModel
                              .maxAutoFlatContainerChoiceArms
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoFlatContainerChoiceArms",
                              e.target.value,
                            )
                          }
                        />
                      </label>
                    </div>
                  </div>

                  {/* Group 5: Auto-Unroll PDU Root Envelope (P6) (4) */}
                  <div className="profile-cost-group">
                    <div className="profile-cost-group-title">
                      {t("compiler.optCostGroupAutoRootEnvelope")}
                    </div>
                    <div className="profile-cost-grid">
                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxAutoRootEnvelopeDepth")}
                          </span>
                          <InfoTip
                            title={t(
                              "compiler.optCostMaxAutoRootEnvelopeDepth",
                            )}
                            lines={[
                              t("compiler.optCostMaxAutoRootEnvelopeDepthTip"),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoRootEnvelopeDepth.min}
                          max={COST_MODEL_BOUNDS.maxAutoRootEnvelopeDepth.max}
                          value={
                            profile.optimization.costModel
                              .maxAutoRootEnvelopeDepth
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoRootEnvelopeDepth",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxAutoRootStructFields")}
                          </span>
                          <InfoTip
                            title={t("compiler.optCostMaxAutoRootStructFields")}
                            lines={[
                              t("compiler.optCostMaxAutoRootStructFieldsTip"),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoRootStructFields.min}
                          max={COST_MODEL_BOUNDS.maxAutoRootStructFields.max}
                          value={
                            profile.optimization.costModel
                              .maxAutoRootStructFields
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoRootStructFields",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxAutoRootBodyHops")}
                          </span>
                          <InfoTip
                            title={t("compiler.optCostMaxAutoRootBodyHops")}
                            lines={[
                              t("compiler.optCostMaxAutoRootBodyHopsTip"),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoRootBodyHops.min}
                          max={COST_MODEL_BOUNDS.maxAutoRootBodyHops.max}
                          value={
                            profile.optimization.costModel.maxAutoRootBodyHops
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoRootBodyHops",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxAutoRootBodyTotalFields")}
                          </span>
                          <InfoTip
                            title={t(
                              "compiler.optCostMaxAutoRootBodyTotalFields",
                            )}
                            lines={[
                              t(
                                "compiler.optCostMaxAutoRootBodyTotalFieldsTip",
                              ),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoRootBodyTotalFields.min}
                          max={COST_MODEL_BOUNDS.maxAutoRootBodyTotalFields.max}
                          value={
                            profile.optimization.costModel
                              .maxAutoRootBodyTotalFields
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoRootBodyTotalFields",
                              e.target.value,
                            )
                          }
                        />
                      </label>
                    </div>
                  </div>

                  {/* Group 6: Auto-Unroll Inlining Caps (3) */}
                  <div className="profile-cost-group">
                    <div className="profile-cost-group-title">
                      {t("compiler.optCostGroupAutoInline")}
                    </div>
                    <div className="profile-cost-grid">
                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxAutoInlineSeqFields")}
                          </span>
                          <InfoTip
                            title={t("compiler.optCostMaxAutoInlineSeqFields")}
                            lines={[
                              t("compiler.optCostMaxAutoInlineSeqFieldsTip"),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoInlineSeqFields.min}
                          max={COST_MODEL_BOUNDS.maxAutoInlineSeqFields.max}
                          value={
                            profile.optimization.costModel
                              .maxAutoInlineSeqFields
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoInlineSeqFields",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxAutoInlineNonUnitFields")}
                          </span>
                          <InfoTip
                            title={t(
                              "compiler.optCostMaxAutoInlineNonUnitFields",
                            )}
                            lines={[
                              t(
                                "compiler.optCostMaxAutoInlineNonUnitFieldsTip",
                              ),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoInlineNonUnitFields.min}
                          max={COST_MODEL_BOUNDS.maxAutoInlineNonUnitFields.max}
                          value={
                            profile.optimization.costModel
                              .maxAutoInlineNonUnitFields
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoInlineNonUnitFields",
                              e.target.value,
                            )
                          }
                        />
                      </label>

                      <label className="profile-cost-field">
                        <span className="profile-cost-field-label">
                          <span>
                            {t("compiler.optCostMaxAutoInlineChoiceArms")}
                          </span>
                          <InfoTip
                            title={t("compiler.optCostMaxAutoInlineChoiceArms")}
                            lines={[
                              t("compiler.optCostMaxAutoInlineChoiceArmsTip"),
                            ]}
                            width={320}
                          />
                        </span>
                        <input
                          type="number"
                          className="ui-input mono profile-num-input narrow"
                          min={COST_MODEL_BOUNDS.maxAutoInlineChoiceArms.min}
                          max={COST_MODEL_BOUNDS.maxAutoInlineChoiceArms.max}
                          value={
                            profile.optimization.costModel
                              .maxAutoInlineChoiceArms
                          }
                          onChange={(e) =>
                            handleCostFieldChange(
                              "maxAutoInlineChoiceArms",
                              e.target.value,
                            )
                          }
                        />
                      </label>
                    </div>
                  </div>
                </div>
              )}
            </div>
          </div>
        )}

        {profileInnerTab === "json" && (
          <div className="profile-tab-pane profile-json-pane">
            <div className="profile-json-bar">
              {jsonError ? (
                <span className="profile-inline-err">
                  {t("compiler.jsonErrorPrefix", { error: jsonError })}
                </span>
              ) : (
                <span className="profile-json-ok mono">
                  schemaVersion: {profile.schemaVersion} ·{" "}
                  {profile.codegen.roots.length} roots · api=
                  {profile.codegen.apiExport} ·{" "}
                  {deriveStoragePolicy(profile.memory)}
                </span>
              )}
              <button
                type="button"
                className="ui-btn xs"
                disabled={Boolean(jsonError)}
                onClick={() => setJsonText(serializeBuildProfileJson(profile))}
              >
                {t("compiler.jsonFormatBtn")}
              </button>
            </div>
            <textarea
              className="profile-textarea profile-json-editor"
              spellCheck={false}
              value={jsonText}
              onChange={(e) => handleJsonTextChange(e.target.value)}
              aria-label={t("compiler.profileTabJson")}
            />
          </div>
        )}
      </div>
    </div>
  );

  // =========================================================================
  // Left Column Assembly (50% ASN.1 Viewer : 50% Build Profile via SplitPane)
  // =========================================================================
  const leftBottomDrawerPane = (
    <div className="compiler-config-drawer open">
      <div className="compiler-drawer-header">
        <span className="pane-title">{t("compiler.profilePanelTitle")}</span>
        <span
          className={`compiler-drawer-meta mono ${
            profile.codegen.roots.length === 0 ? "is-warn" : ""
          }`}
        >
          {rule.toUpperCase()} · {profile.codegen.roots.length} Root
          {profile.codegen.roots.length === 1 ? "" : "s"} · API:
          {profile.codegen.apiExport}
        </span>
      </div>
      {leftBottomConfigPane}
    </div>
  );

  const leftVerticalPanes: SplitPaneItem[] = [
    { id: "compiler-asn-pane", minSize: 160, content: leftTopSourcePane },
    { id: "compiler-profile-pane", minSize: 200, content: leftBottomDrawerPane },
  ];

  const leftCol = (
    <section className="compiler-col" aria-label={t("compiler.leftAria")}>
      <SplitPane
        direction="vertical"
        storageKey="vasn-split-compiler-left-v3"
        defaultRatios={COMPILER_LEFT_V_RATIOS}
        panes={leftVerticalPanes}
        resetSeq={resetLayoutSeq}
      />
    </section>
  );

  // =========================================================================
  // Right Column: Tab 1 (Type & Optimization Explorer) & Tab 2 (Generated Rust)
  // =========================================================================
  const explorerFilterPills: Array<{
    id: ExplorerFilterPill;
    label: string;
    count?: number;
    warn?: boolean;
  }> = [
    { id: "all", label: t("compiler.filterAll"), count: explorerCounts.all },
    {
      id: "unrolled",
      label: t("compiler.filterUnrolled"),
      count: explorerCounts.unrolled,
    },
    { id: "simd", label: t("compiler.filterSimd"), count: explorerCounts.simd },
    { id: "hot", label: t("compiler.filterHot"), count: explorerCounts.hot },
    ...(irData?.flatIeApplied || explorerCounts.flattened > 0
      ? [
          {
            id: "flattened" as const,
            label: t("compiler.filterFlattened"),
            count: explorerCounts.flattened,
          },
        ]
      : []),
    {
      id: "blocked",
      label: t("compiler.filterBlocked"),
      count: explorerCounts.blocked,
      warn: explorerCounts.blocked > 0,
    },
    {
      id: "seqof",
      label: t("compiler.filterSeqOf"),
      count: explorerCounts.seqof,
    },
    { id: "ioc", label: t("compiler.filterIoc"), count: explorerCounts.ioc },
  ];

  const rightCol = (
    <section className="compiler-col" aria-label={t("compiler.rightAria")}>
      <div className="pane-header pane-header-tabs" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={rightTab === "ir"}
          className={`tab-btn ${rightTab === "ir" ? "active" : ""}`}
          onClick={() => setRightTab("ir")}
        >
          {t("compiler.tabExplorer")}
          {irLoading && <span className="spinner explorer-tab-spinner" />}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={rightTab === "rust"}
          className={`tab-btn ${rightTab === "rust" ? "active" : ""}`}
          onClick={() => setRightTab("rust")}
        >
          {t("compiler.tabRust")}
          {rustResult ? ` · ${rustResult.lineCount.toLocaleString()}L` : ""}
        </button>
      </div>

      {rightTab === "ir" ? (
        <div className="explorer-pane">
          {/* Compact Filter Toolbar */}
          <div className="explorer-toolbar">
            <div className="explorer-search-row">
              <input
                type="text"
                className="ui-input mono explorer-search-input"
                placeholder={t("compiler.explorerSearchPlaceholder")}
                value={explorerSearch}
                onChange={(e) => setExplorerSearch(e.target.value)}
              />
              <label
                className={`explorer-reachable-check ${
                  !hasValidRoots ? "is-muted" : ""
                }`}
              >
                <input
                  type="checkbox"
                  checked={hasValidRoots ? reachableOnly : false}
                  disabled={!hasValidRoots}
                  onChange={(e) => setReachableOnly(e.target.checked)}
                />
                <span>{t("compiler.explorerReachableOnly")}</span>
              </label>
            </div>

            <div className="explorer-pill-row" role="tablist">
              {explorerFilterPills.map((pill) => (
                <button
                  key={pill.id}
                  type="button"
                  role="tab"
                  aria-selected={explorerFilter === pill.id}
                  className={`explorer-pill ${
                    explorerFilter === pill.id ? "active" : ""
                  } ${pill.warn ? "has-warn" : ""}`}
                  onClick={() => setExplorerFilter(pill.id)}
                >
                  <span>{pill.label}</span>
                  {typeof pill.count === "number" && (
                    <span className="explorer-pill-count mono">
                      {pill.count}
                    </span>
                  )}
                </button>
              ))}
            </div>
          </div>

          {/* Guidance banners when roots are empty or partially unknown */}
          {!hasValidRoots && workspace && (
            <div className="explorer-guidance-banner">
              <span>{t("compiler.explorerNoRootsBanner")}</span>
              <button
                type="button"
                className="ui-btn xs tonal"
                onClick={() => setRootPickerOpen(true)}
              >
                + {t("compiler.rootsAddBtn")}
              </button>
            </div>
          )}
          {irData && irData.unknownRoots.length > 0 && (
            <div className="explorer-guidance-banner is-warn">
              <span>
                {t("compiler.explorerUnknownRootsBanner", {
                  count: irData.unknownRoots.length,
                  names: irData.unknownRoots.join(", "),
                })}
              </span>
            </div>
          )}
          {irData &&
            irData.unknownHotTypes &&
            irData.unknownHotTypes.length > 0 && (
              <div className="explorer-guidance-banner is-warn">
                <span>
                  {t("compiler.explorerUnknownHotTypesBanner", {
                    count: irData.unknownHotTypes.length,
                    names: irData.unknownHotTypes.join(", "),
                  })}
                </span>
              </div>
            )}

          {/* Explorer Main Table Body */}
          <div className="ir-scroll-body">
            {!irData ? (
              <div className="empty-state">
                {irLoading ? t("compiler.loadingIr") : t("compiler.emptyIr")}
              </div>
            ) : explorerFilter === "ioc" ? (
              <table className="data-table explorer-table">
                <thead>
                  <tr>
                    <th style={{ width: 52 }}>{t("compiler.colId")}</th>
                    <th>{t("compiler.colName")}</th>
                    <th style={{ width: 112 }}>{t("compiler.colIocDispatch")}</th>
                    <th style={{ width: 68 }}>{t("compiler.colIocCount")}</th>
                    <th style={{ width: 78 }}>{t("compiler.colIocStatus")}</th>
                    <th>{t("compiler.colIocSampleKeys")}</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredIocSets.map((ioc) => (
                    <tr key={ioc.id}>
                      <td className="mono muted-cell">#{ioc.id}</td>
                      <td className="mono strong-cell">{ioc.name}</td>
                      <td>
                        <span className="simd-pill">{ioc.dispatchKind}</span>
                      </td>
                      <td className="mono">{ioc.count}</td>
                      <td>
                        <span className="explorer-sub-pill">
                          {ioc.extensible
                            ? t("compiler.iocExtensible")
                            : t("compiler.iocSealed")}
                        </span>
                      </td>
                      <td
                        className="mono muted-cell explorer-keys-cell"
                        title={ioc.sampleKeys.join(", ")}
                      >
                        {ioc.sampleKeys.join(", ") || "—"}
                      </td>
                    </tr>
                  ))}
                  {filteredIocSets.length === 0 && (
                    <tr>
                      <td colSpan={6} className="table-empty-cell">
                        {t("compiler.noIocMatch")}
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            ) : (
              <table className="data-table explorer-table">
                <thead>
                  <tr>
                    <th>{t("compiler.colTypeName")}</th>
                    <th style={{ width: 120 }}>{t("compiler.colKindBits")}</th>
                    <th style={{ width: 122 }}>{t("compiler.colStrategy")}</th>
                    <th>{t("compiler.colOpsStatus")}</th>
                    <th style={{ width: 158 }}>{t("compiler.colActions")}</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredExplorerTypes.map((entry) => {
                    const isSelected = selectedTypeId === entry.typeId;
                    const isRootPinned = configuredRootSet.has(entry.name);
                    const isNamedType = !entry.name.startsWith("<");
                    const isHotPinned = profile.optimization.hotTypes.includes(
                      entry.name,
                    );
                    const isSuppressed = Boolean(entry.isFlatSuppressed);
                    const isUnrolled = !isSuppressed && entry.tier === "unrolled";
                    const reasonTag = isUnrolled
                      ? entry.isHot && entry.isSimd
                        ? "HOT+SIMD"
                        : entry.isHot
                          ? "HOT"
                          : entry.isSimd
                            ? "SIMD"
                            : null
                      : null;
                    const reasonClass =
                      entry.isHot && entry.isSimd
                        ? "hot-simd"
                        : entry.isHot
                          ? "hot"
                          : "simd";
                    const ops = entry.activeOps ?? [];
                    const bitLabel =
                      entry.fixedBitWidth > 0
                        ? `fixed ${entry.fixedBitWidth}b`
                        : entry.bitWidth > 0
                          ? `${entry.bitWidth}b`
                          : "var";
                    const capPath = entry.suggestedCapPath;
                    const capAlreadySet =
                      Boolean(capPath) && capPath! in profile.memory.pathCaps;
                    const capFlashed =
                      Boolean(capPath) && flashedCapPath === capPath;

                    return (
                      <tr
                        key={entry.typeId}
                        className={`explorer-row ${isSelected ? "is-selected" : ""} ${
                          isSuppressed ? "is-suppressed" : ""
                        }`}
                        onClick={() =>
                          setSelectedTypeId((cur) =>
                            cur === entry.typeId ? null : entry.typeId,
                          )
                        }
                      >
                        <td>
                          <div className="explorer-type-head">
                            <button
                              type="button"
                              className="explorer-type-link mono"
                              title={
                                entry.sourceFile
                                  ? t("compiler.jumpToAsnTitle", {
                                      file: basenameOf(entry.sourceFile),
                                      line: entry.sourceLine ?? 1,
                                    })
                                  : entry.name
                              }
                              onClick={(e) => {
                                e.stopPropagation();
                                setSelectedTypeId(entry.typeId);
                                handleJumpToAsn(entry);
                              }}
                            >
                              {entry.name}
                            </button>
                            {isRootPinned && (
                              <span className="explorer-root-badge mono">
                                ROOT
                              </span>
                            )}
                            {entry.isApiExported && (
                              <span className="explorer-api-badge mono">
                                API
                              </span>
                            )}
                          </div>
                          <div className="explorer-type-sub mono">
                            <span>{entry.module}</span>
                            {entry.isExtensible && <span>· ext</span>}
                            {entry.staticCap > 0 && (
                              <span>· cap={entry.staticCap}</span>
                            )}
                            {hasValidRoots && entry.reachable === false && (
                              <span className="explorer-unreach-tag">
                                · {t("compiler.unreachableTag")}
                              </span>
                            )}
                          </div>
                        </td>
                        <td className="mono">
                          <div>
                            {entry.kind}
                            {entry.memberCount > 0 ? ` · ${entry.memberCount}f` : ""}
                          </div>
                          <div className="explorer-type-sub">{bitLabel}</div>
                        </td>
                        <td>
                          <div className="explorer-strategy-cell">
                            {isSuppressed ? (
                              <span className="strategy-badge suppressed">
                                {t("compiler.badgeSuppressed")}
                              </span>
                            ) : (
                              <>
                                <span
                                  className={`strategy-badge ${
                                    isUnrolled ? "unrolled" : "table"
                                  }`}
                                >
                                  {isUnrolled
                                    ? t("compiler.badgeUnrolled")
                                    : t("compiler.badgeTable")}
                                </span>
                                {reasonTag && (
                                  <span
                                    className={`type-tier-reason ${reasonClass}`}
                                  >
                                    {reasonTag}
                                  </span>
                                )}
                              </>
                            )}
                          </div>
                        </td>
                        <td>
                          <div className="explorer-ops-cell">
                            {entry.flatRole && (
                              <span className="flat-pill">{entry.flatRole}</span>
                            )}
                            {ops.map((op) => (
                              <span key={op} className="simd-pill">
                                {op}
                              </span>
                            ))}
                            {entry.blockedReason && (
                              <span
                                className="blocked-pill"
                                title={entry.blockedReason}
                              >
                                {t("compiler.blockedTag")}
                              </span>
                            )}
                            {!entry.flatRole &&
                              ops.length === 0 &&
                              !entry.blockedReason && (
                                <span className="muted-cell">—</span>
                              )}
                          </div>
                        </td>
                        <td onClick={(e) => e.stopPropagation()}>
                          <div className="explorer-actions-cell">
                            {isNamedType && (
                              <button
                                type="button"
                                className={`ui-btn xs explorer-root-btn ${
                                  isRootPinned ? "is-root" : ""
                                }`}
                                title={
                                  isRootPinned
                                    ? t("compiler.actionRemoveRootTitle", {
                                        name: entry.name,
                                      })
                                    : t("compiler.actionAddRootTitle", {
                                        name: entry.name,
                                      })
                                }
                                aria-pressed={isRootPinned}
                                onClick={() => handleToggleRootType(entry.name)}
                              >
                                {isRootPinned
                                  ? t("compiler.actionRemoveRoot")
                                  : t("compiler.actionAddRoot")}
                              </button>
                            )}
                            <button
                              type="button"
                              className={`explorer-star-btn ${
                                isHotPinned ? "is-hot" : ""
                              }`}
                              title={
                                isHotPinned
                                  ? t("compiler.actionUnpinHot")
                                  : t("compiler.actionPinHot")
                              }
                              aria-label={
                                isHotPinned
                                  ? t("compiler.actionUnpinHot")
                                  : t("compiler.actionPinHot")
                              }
                              aria-pressed={isHotPinned}
                              onClick={() => handleToggleHotType(entry.name)}
                            >
                              {isHotPinned ? "★" : "☆"}
                            </button>
                            {capPath && (
                              <button
                                type="button"
                                className={`ui-btn xs explorer-cap-btn ${
                                  capFlashed || capAlreadySet ? "is-set" : ""
                                }`}
                                title={t("compiler.actionCapSetTitle", {
                                  path: capPath,
                                })}
                                onClick={() => handleAddSuggestedCap(capPath)}
                              >
                                {capFlashed || capAlreadySet
                                  ? t("compiler.actionCapAdded")
                                  : t("compiler.actionSetCap")}
                              </button>
                            )}
                          </div>
                        </td>
                      </tr>
                    );
                  })}
                  {filteredExplorerTypes.length === 0 && (
                    <tr>
                      <td colSpan={5} className="table-empty-cell">
                        {t("compiler.noIrMatch")}
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            )}
          </div>

          {/* Bottom Type Detail Inspector Drawer */}
          {selectedExplorerType && explorerFilter !== "ioc" && (
            <div className="type-detail-drawer">
              <div className="type-detail-head">
                <div className="type-detail-title-group">
                  <span className="pane-title">{t("compiler.detailTitle")}</span>
                  <span className="mono type-detail-name">
                    {selectedExplorerType.name}
                  </span>
                  <span className="mono muted-cell">
                    {selectedExplorerType.module}
                  </span>
                  {selectedExplorerType.sourceFile && (
                    <button
                      type="button"
                      className="ui-btn xs mono"
                      onClick={() => handleJumpToAsn(selectedExplorerType)}
                    >
                      {basenameOf(selectedExplorerType.sourceFile)}:
                      {selectedExplorerType.sourceLine ?? 1}
                    </button>
                  )}
                </div>
                <button
                  type="button"
                  className="ui-btn xs"
                  onClick={() => setSelectedTypeId(null)}
                  aria-label={t("common.dismiss")}
                >
                  ×
                </button>
              </div>

              <div className="type-detail-body">
                {selectedExplorerType.decisionReason && (
                  <div className="type-detail-reason">
                    <span className="type-detail-kv-label">
                      {t("compiler.detailDecision")}:
                    </span>
                    <span>{selectedExplorerType.decisionReason}</span>
                  </div>
                )}
                {selectedExplorerType.blockedReason && (
                  <div className="type-detail-reason is-blocked">
                    <span className="type-detail-kv-label">
                      {t("compiler.detailBlocked")}:
                    </span>
                    <span>{selectedExplorerType.blockedReason}</span>
                  </div>
                )}

                {selectedExplorerType.members &&
                selectedExplorerType.members.length > 0 ? (
                  <div className="type-detail-members">
                    <div className="type-detail-subhead">
                      {t("compiler.detailMembers", {
                        count: selectedExplorerType.members.length,
                      })}
                    </div>
                    <table className="data-table compact-table">
                      <thead>
                        <tr>
                          <th>{t("compiler.colMemberName")}</th>
                          <th>{t("compiler.colMemberType")}</th>
                          <th style={{ width: 92 }}>
                            {t("compiler.colMemberAttrs")}
                          </th>
                          <th style={{ width: 64 }}>
                            {t("compiler.colMemberBits")}
                          </th>
                          <th style={{ width: 120 }}>
                            {t("compiler.colMemberOp")}
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        {selectedExplorerType.members.map((m, idx) => (
                          <tr key={`${m.name}-${idx}`}>
                            <td className="mono strong-cell">{m.name}</td>
                            <td className="mono">
                              {m.typeName}
                              <span className="muted-cell"> ({m.kind})</span>
                            </td>
                            <td className="mono">
                              {m.optional && (
                                <span className="explorer-sub-pill">OPT</span>
                              )}
                              {m.isExtension && (
                                <span className="explorer-sub-pill">EXT</span>
                              )}
                              {!m.optional && !m.isExtension && (
                                <span className="muted-cell">REQ</span>
                              )}
                            </td>
                            <td className="mono">
                              {m.fixedBits > 0 ? `${m.fixedBits}b` : "var"}
                            </td>
                            <td>
                              {m.opTag ? (
                                <span className="simd-pill">{m.opTag}</span>
                              ) : (
                                <span className="muted-cell">—</span>
                              )}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                ) : (
                  <div className="type-detail-empty">
                    {t("compiler.detailNoMembers")}
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      ) : !rustResult ? (
        <div className="empty-state">
          <div className="empty-state-title">
            {t("compiler.rustEmptyTitle")}
          </div>
          <div>
            {t("compiler.rustEmptyHintPrefix")}
            <code>.vasn-profile.json</code>
            {t("compiler.rustEmptyHintMid")}
            <strong>{t("compiler.generateRustPlain")}</strong>
            {t("compiler.rustEmptyHintSuffix")}
          </div>
          <button
            type="button"
            className="ui-btn tonal"
            onClick={() => void handleGenerateRust()}
            disabled={!workspace || generatingRust}
          >
            {t("compiler.generateRustForRule", { rule: rule.toUpperCase() })}
          </button>
        </div>
      ) : (
        <div className="rust-output-pane">
          {/* Concise Top Stats & Export Bar */}
          <div className="rust-top-bar">
            <span className="rust-stats-text mono">
              {t("compiler.rustStats", {
                kb: (rustResult.byteLen / 1024).toFixed(1),
                lines: rustResult.lineCount.toLocaleString(),
                structs: rustResult.structCount,
                choices: rustResult.choiceCount,
              })}
            </span>
            <div style={{ flex: 1 }} />
            <button
              type="button"
              className="ui-btn xs"
              onClick={() => void handleCopyRust()}
            >
              {copiedRust ? t("common.copied") : t("compiler.copyCode")}
            </button>
            <button
              type="button"
              className="ui-btn xs tonal"
              onClick={() => void handleExportButtonClick()}
            >
              {t("compiler.exportRs")}
            </button>
          </div>

          {/* Manual Export Path Bar (HTTP mode) */}
          {exportOpen && (
            <div
              className="pane-toolbar"
              style={{ background: "var(--bg-elevated)" }}
            >
              <span className="ws-label">{t("compiler.outputPath")}</span>
              <input
                type="text"
                className="ui-input mono"
                style={{ flex: 1 }}
                value={exportPath}
                onChange={(e) => setExportPath(e.target.value)}
                placeholder="/path/to/generated_codec.rs"
              />
              <button
                type="button"
                className="ui-btn xs primary"
                onClick={() => void handleExportRust()}
              >
                {t("compiler.writeFile")}
              </button>
              <button
                type="button"
                className="ui-btn xs"
                onClick={() => setExportOpen(false)}
              >
                {t("common.cancel")}
              </button>
            </div>
          )}

          {exportStatus && (
            <div className="compiler-ok-banner mono">
              ✓{" "}
              {t("compiler.exportSaved", {
                bytes: exportStatus.bytesWritten.toLocaleString(),
                path: exportStatus.savedPath,
              })}
            </div>
          )}

          {/* Collapsible Optimization Summary Panel (Default Expanded) */}
          {rustSummary && (
            <div className="opt-summary-panel">
              <button
                type="button"
                className="opt-summary-header"
                aria-expanded={optSummaryOpen}
                onClick={() => setOptSummaryOpen((v) => !v)}
              >
                <span className="opt-summary-caret">
                  {optSummaryOpen ? "▾" : "▸"}
                </span>
                <span className="pane-title">
                  {t("compiler.optSummaryTitle")}
                </span>
                <span className="opt-summary-compact mono">
                  ·{" "}
                  {t("compiler.optSummaryCompact", {
                    total: rustSummary.totalNominalTypes,
                    unrolled: rustSummary.unrolledCount,
                    table: rustSummary.tableCount,
                    simd:
                      rustSummary.simdOnlyCount + rustSummary.hotAndSimdCount,
                  })}
                </span>
              </button>

              {optSummaryOpen && (
                <div className="opt-summary-body">
                  <table className="data-table compact-table">
                    <thead>
                      <tr>
                        <th>{t("compiler.optSummaryColItem")}</th>
                        <th style={{ width: 64, textAlign: "right" }}>
                          {t("compiler.optSummaryColCount")}
                        </th>
                        <th>{t("compiler.optSummaryColDesc")}</th>
                      </tr>
                    </thead>
                    <tbody>
                      <tr>
                        <td className="strong-cell">
                          {t("compiler.optRowRoots")}
                        </td>
                        <td className="mono num-cell">
                          {(rustResult.configuredRoots ?? profile.codegen.roots).length}
                        </td>
                        <td className="muted-cell mono">
                          {(rustResult.configuredRoots ?? profile.codegen.roots).join(", ") || "—"}
                        </td>
                      </tr>
                      <tr>
                        <td className="strong-cell">
                          {t("compiler.optRowApiExport")}
                        </td>
                        <td className="mono num-cell">
                          {rustSummary.apiExportedCount}
                        </td>
                        <td className="muted-cell">
                          {(rustResult.apiExport ?? profile.codegen.apiExport) === "all"
                            ? t("compiler.optRowApiExportAllDesc")
                            : t("compiler.optRowApiExportRootsDesc")}
                        </td>
                      </tr>
                      {rustResult.flatIeApplied && (
                        <tr>
                          <td className="strong-cell">
                            {t("compiler.optRowFlattenIe")}
                          </td>
                          <td className="mono num-cell">
                            {rustSummary.flatContainerCount +
                              rustSummary.flatExtContainerCount +
                              rustSummary.flatEmptyExtCount +
                              rustSummary.flatChoiceExtCount +
                              rustSummary.flatPduEnvelopeCount +
                              rustSummary.flatSingleIeListCount}
                          </td>
                          <td className="muted-cell mono">
                            {t("compiler.optRowFlattenIeDesc", {
                              containers: rustSummary.flatContainerCount,
                              exts: rustSummary.flatExtContainerCount,
                              emptyExts: rustSummary.flatEmptyExtCount,
                              choices: rustSummary.flatChoiceExtCount,
                              envelopes: rustSummary.flatPduEnvelopeCount,
                              suppressed: rustSummary.flatSuppressedCount,
                            })}
                          </td>
                        </tr>
                      )}
                      <tr>
                        <td className="strong-cell">
                          {t("compiler.optRowTable")}
                        </td>
                        <td className="mono num-cell">
                          {rustSummary.tableCount}
                        </td>
                        <td className="muted-cell">
                          {t("compiler.optRowTableDesc")}
                        </td>
                      </tr>
                      <tr>
                        <td className="strong-cell">
                          {t("compiler.optRowUnrolled")}
                        </td>
                        <td className="mono num-cell">
                          {rustSummary.unrolledCount}
                        </td>
                        <td className="muted-cell mono">
                          {t("compiler.optRowUnrolledDesc", {
                            hotOnly: rustSummary.hotOnlyCount,
                            simdOnly: rustSummary.simdOnlyCount,
                            both: rustSummary.hotAndSimdCount,
                          })}
                        </td>
                      </tr>
                      <tr>
                        <td className="mono">{t("compiler.optRowFixedWin")}</td>
                        <td className="mono num-cell">
                          {rustSummary.fixedBitWindowCount}
                        </td>
                        <td className="muted-cell">
                          {t("compiler.optRowFixedWinDesc", {
                            cross: rustSummary.crossLayerWindowCount,
                          })}
                        </td>
                      </tr>
                      <tr>
                        <td className="mono">
                          {t("compiler.optRowBatchStruct")}
                        </td>
                        <td className="mono num-cell">
                          {rustSummary.batchStructCount}
                        </td>
                        <td className="muted-cell">
                          {t("compiler.optRowBatchStructDesc")}
                        </td>
                      </tr>
                      <tr>
                        <td className="mono">
                          {t("compiler.optRowSparsePreamble")}
                        </td>
                        <td className="mono num-cell">
                          {rustSummary.sparsePreambleCount}
                        </td>
                        <td className="muted-cell">
                          {t("compiler.optRowSparsePreambleDesc")}
                        </td>
                      </tr>
                      <tr>
                        <td className="mono">{t("compiler.optRowBatchInt")}</td>
                        <td className="mono num-cell">
                          {rustSummary.batchIntCount}
                        </td>
                        <td className="muted-cell">
                          {t("compiler.optRowBatchIntDesc")}
                        </td>
                      </tr>
                      {rustSummary.blockedSimdCount > 0 && (
                        <tr>
                          <td className="warn-cell">
                            {t("compiler.optRowBlocked")}
                          </td>
                          <td className="mono num-cell warn-cell">
                            {rustSummary.blockedSimdCount}
                          </td>
                          <td className="muted-cell">
                            {t("compiler.optRowBlockedDesc")}
                          </td>
                        </tr>
                      )}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          )}

          {/* Virtualized 60fps Rust Code Viewer */}
          <div className="rust-virtual-wrap">
            <VirtualCodeViewer language="rust" code={rustResult.code} />
          </div>
        </div>
      )}
    </section>
  );

  const horizontalPanes: SplitPaneItem[] = [
    { id: "compiler-left", minSize: 340, content: leftCol },
    { id: "compiler-right", minSize: 400, content: rightCol },
  ];

  return (
    <div className="compiler-studio">
      <SplitPane
        direction="horizontal"
        storageKey="vasn-split-compiler-h-v1"
        defaultRatios={COMPILER_H_RATIOS}
        panes={horizontalPanes}
        resetSeq={resetLayoutSeq}
      />
      <RootPickerModal
        open={rootPickerOpen}
        rootTypes={workspace?.rootTypes ?? []}
        recommendedRoots={workspace?.recommendedRoots ?? []}
        typeMetaMap={typeMetaMap}
        selectedRoots={profile.codegen.roots}
        onApply={handleApplyRoots}
        onClose={() => setRootPickerOpen(false)}
      />
    </div>
  );
}
