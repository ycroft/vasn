import {
  type PointerEvent as ReactPointerEvent,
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
  createDefaultBuildProfile,
  createFallbackBuiltinSavedProfile,
  deriveStoragePolicy,
  formatHotTypesText,
  formatPathCapsText,
  MAX_HOT_DEPTH,
  MAX_STATIC_CAP,
  MIN_HOT_DEPTH,
  MIN_STATIC_CAP,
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
import { SplitPane, type SplitPaneItem } from "./SplitPane";
import {
  type VirtualRustJumpTarget,
  VirtualRustViewer,
} from "./VirtualRustViewer";

const COMPILER_H_RATIOS = [0.45, 0.55] as const;
const CONFIG_HEIGHT_STORAGE_KEY = "vasn-compiler-config-height";
const CONFIG_DEFAULT_HEIGHT = 244;
const CONFIG_MIN_HEIGHT = 188;

function loadStoredConfigHeight(): number {
  try {
    const raw = window.localStorage.getItem(CONFIG_HEIGHT_STORAGE_KEY);
    if (raw) {
      const n = Number.parseInt(raw, 10);
      if (Number.isFinite(n) && n >= CONFIG_MIN_HEIGHT && n <= 560) {
        return n;
      }
    }
  } catch {
    // ignore
  }
  return CONFIG_DEFAULT_HEIGHT;
}

interface CompilerStudioProps {
  workspace: WorkspaceLoadedResponse | null;
  rule: EncodingRule;
  selectedRoot: string;
  defaultExportDir?: string | null;
  showBuildConfig?: boolean;
  profilesVersion?: number;
  recompileSeq?: number;
  generateRustSeq?: number;
  addModuleSeq?: number;
  resetLayoutSeq?: number;
  tabRequest?: { tab: "ir" | "rust"; seq: number } | null;
  onToggleBuildConfig?: () => void;
  onRememberDir?: (dir: string | null | undefined) => void;
  onBusyChange?: (state: { compiling: boolean; generatingRust: boolean }) => void;
  onWorkspaceCompiled: (ws: WorkspaceLoadedResponse) => void;
}

type RightTab = "ir" | "rust";
type ProfileInnerTab = "memory" | "optimization" | "json";
type ExplorerFilterPill =
  | "all"
  | "unrolled"
  | "simd"
  | "hot"
  | "blocked"
  | "seqof"
  | "ioc";
type RustTypesFilter = "unrolled" | "hot" | "simd" | "all";

interface CompileBannerStats {
  moduleCount: number;
  typeCount: number;
  iocSetCount: number;
}

interface ExportBannerStatus {
  bytesWritten: number;
  savedPath: string;
}

interface PendingAsnJump {
  line: number;
  file: string;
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
  selectedRoot,
  defaultExportDir = null,
  showBuildConfig = true,
  profilesVersion = 0,
  recompileSeq = 0,
  generateRustSeq = 0,
  addModuleSeq = 0,
  resetLayoutSeq = 0,
  tabRequest = null,
  onToggleBuildConfig,
  onRememberDir,
  onBusyChange,
  onWorkspaceCompiled,
}: CompilerStudioProps) {
  const { t } = useI18n();

  // Left column & drawer height
  const leftColRef = useRef<HTMLElement>(null);
  const asnTextareaRef = useRef<HTMLTextAreaElement>(null);
  const [configHeight, setConfigHeight] = useState<number>(
    loadStoredConfigHeight,
  );
  const [draggingConfigSash, setDraggingConfigSash] = useState(false);
  const resetSeqRef = useRef(resetLayoutSeq);

  // ASN.1 editable source modules
  const [sources, setSources] = useState<SourceFileDto[]>([]);
  const [activeFileIdx, setActiveFileIdx] = useState(0);
  const [addingModule, setAddingModule] = useState(false);
  const [newModuleFilename, setNewModuleFilename] = useState("Custom-Module.asn");
  const [asnJumpNotice, setAsnJumpNotice] = useState<string | null>(null);
  const pendingAsnJumpRef = useRef<PendingAsnJump | null>(null);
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
    useState<ProfileInnerTab>("memory");
  const [pathCapsText, setPathCapsText] = useState("");
  const [pathCapsError, setPathCapsError] = useState<string | null>(null);
  const [hotTypesText, setHotTypesText] = useState("");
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

  // Right Column: Tab 2 (Generated Rust + Optimization Summary + VirtualRustViewer)
  const [rustResult, setRustResult] = useState<GenerateRustResponse | null>(null);
  const [generatingRust, setGeneratingRust] = useState(false);
  const [optSummaryOpen, setOptSummaryOpen] = useState(true);
  const [rustTypesFilter, setRustTypesFilter] =
    useState<RustTypesFilter>("unrolled");
  const [rustJumpTarget, setRustJumpTarget] =
    useState<VirtualRustJumpTarget | null>(null);
  const rustJumpSeqRef = useRef(0);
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
    setCompileError(null);
    setCompileBannerOk(null);
    setRustResult(null);
    setSelectedTypeId(null);
  }, [workspace?.workspaceId]);

  // Execute pending ASN.1 source jump after tab switch renders
  const executeTextareaJump = useCallback((line1Based: number, filename: string) => {
    const ta = asnTextareaRef.current;
    if (!ta) return;
    const text = ta.value;
    const lines = text.split("\n");
    const clampedLine = Math.max(1, Math.min(lines.length, line1Based));
    let startOffset = 0;
    for (let i = 0; i < clampedLine - 1; i++) {
      startOffset += lines[i].length + 1;
    }
    const endOffset = startOffset + (lines[clampedLine - 1]?.length ?? 0);
    ta.focus();
    ta.setSelectionRange(startOffset, endOffset);
    const computedLh = Number.parseFloat(window.getComputedStyle(ta).lineHeight);
    const lineHeightPx = Number.isFinite(computedLh) && computedLh > 0 ? computedLh : 18;
    const targetScroll = Math.max(
      0,
      (clampedLine - 1) * lineHeightPx - ta.clientHeight * 0.35,
    );
    ta.scrollTop = targetScroll;

    setAsnJumpNotice(
      t("compiler.asnJumpIndicator", {
        file: basenameOf(filename),
        line: clampedLine,
      }),
    );
    if (asnNoticeTimerRef.current !== null) {
      window.clearTimeout(asnNoticeTimerRef.current);
    }
    asnNoticeTimerRef.current = window.setTimeout(() => {
      setAsnJumpNotice(null);
      asnNoticeTimerRef.current = null;
    }, 2400);
  }, [t]);

  useEffect(() => {
    const pending = pendingAsnJumpRef.current;
    if (!pending) return;
    pendingAsnJumpRef.current = null;
    const raf = window.requestAnimationFrame(() => {
      executeTextareaJump(pending.line, pending.file);
    });
    return () => window.cancelAnimationFrame(raf);
  }, [activeFileIdx, executeTextareaJump]);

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
      if (hit.idx === activeFileIdx) {
        executeTextareaJump(hit.line, targetFile);
      } else {
        pendingAsnJumpRef.current = { line: hit.line, file: targetFile };
        setActiveFileIdx(hit.idx);
      }
    },
    [sources, activeFileIdx, executeTextareaJump],
  );

  // Live dry-run inspectIr: instant on workspace/rule/root change, debounced 250ms on profile edits
  const profileKey = useMemo(() => serializeBuildProfileJson(profile), [profile]);
  const immediateIrKey = `${workspace?.workspaceId ?? ""}|${rule}|${selectedRoot}`;

  const runInspectIr = useCallback(
    async (
      wsId: string,
      targetRule: EncodingRule,
      targetRoot: string,
      targetProfile: BuildProfileDataDto,
    ) => {
      const reqSeq = ++irReqSeqRef.current;
      setIrLoading(true);
      try {
        const res = await vasnApi.inspectIr({
          workspaceId: wsId,
          rule: targetRule,
          root: targetRoot || undefined,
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
      void runInspectIr(workspace.workspaceId, rule, selectedRoot, profile);
      return;
    }
    const timer = window.setTimeout(() => {
      void runInspectIr(workspace.workspaceId, rule, selectedRoot, profile);
    }, 250);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [workspace?.workspaceId, rule, selectedRoot, profileKey, runInspectIr]);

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

  const handleSaveCurrentProfile = useCallback(async () => {
    if (!selectedSavedProfile || selectedSavedProfile.isBuiltin) return;
    if (jsonError || pathCapsError) return;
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
    pathCapsError,
    profile,
    loadProfiles,
    showProfileNotice,
    t,
  ]);

  const handleSaveAsConfirm = useCallback(async () => {
    const cleanName = saveAsName.trim();
    if (!cleanName || jsonError || pathCapsError) return;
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
    pathCapsError,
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

  // Memory Tab handlers
  const handleMemoryModeChange = useCallback(
    (mode: MemoryStorageMode) => {
      applyProfileState({
        ...profile,
        memory: { ...profile.memory, mode },
      });
    },
    [profile, applyProfileState],
  );

  const handleStaticCapChange = useCallback(
    (raw: string) => {
      const n = Number.parseInt(raw, 10);
      if (!Number.isFinite(n)) return;
      const clamped = Math.max(MIN_STATIC_CAP, Math.min(MAX_STATIC_CAP, n));
      applyProfileState({
        ...profile,
        memory: { ...profile.memory, staticCap: clamped },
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
      applyProfileState({
        ...profile,
        memory: {
          ...profile.memory,
          pathCaps: nextCaps,
        },
      });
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
    if (pathCapsError) {
      setCompileError(new VasnApiError("INVALID_PATH_CAPS", pathCapsError));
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
      const hasCaps = Object.keys(profile.memory.pathCaps).length > 0;
      const ws = await vasnApi.compileSources({
        name: workspace?.name || t("compiler.customWorkspaceName"),
        sources,
        storagePolicy: deriveStoragePolicy(profile.memory),
        pathCaps: hasCaps ? profile.memory.pathCaps : undefined,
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
    if (pathCapsError) {
      setCompileError(new VasnApiError("INVALID_PATH_CAPS", pathCapsError));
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
    setGeneratingRust(true);
    setCompileError(null);
    setExportStatus(null);
    try {
      const roots = selectedRoot ? [selectedRoot] : workspace.rootTypes.slice(0, 1);
      const hasCaps = Object.keys(profile.memory.pathCaps).length > 0;
      const res = await vasnApi.generateRust({
        workspaceId: workspace.workspaceId,
        rule,
        roots,
        profile,
        profileText: buildLegacyProfileText(profile),
        storagePolicy: deriveStoragePolicy(profile.memory),
        pathCaps: hasCaps ? profile.memory.pathCaps : undefined,
      });
      setRustResult(res);
      setRustTypesFilter(res.unrolledCount > 0 ? "unrolled" : "all");
      setRustJumpTarget(null);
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
      const safeName = `${(selectedRoot || "vasn_codec").replace(/[^A-Za-z0-9_-]/g, "_").toLowerCase()}_${rule}.rs`;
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

  // Sync Build menu tab switch requests & layout reset
  useEffect(() => {
    if (tabRequest) {
      setRightTab(tabRequest.tab);
    }
  }, [tabRequest]);

  useEffect(() => {
    if (resetLayoutSeq !== resetSeqRef.current) {
      resetSeqRef.current = resetLayoutSeq;
      setConfigHeight(CONFIG_DEFAULT_HEIGHT);
      try {
        window.localStorage.removeItem(CONFIG_HEIGHT_STORAGE_KEY);
      } catch {
        // ignore
      }
    }
  }, [resetLayoutSeq]);

  const handleResetConfigHeight = useCallback(() => {
    setConfigHeight(CONFIG_DEFAULT_HEIGHT);
    try {
      window.localStorage.removeItem(CONFIG_HEIGHT_STORAGE_KEY);
    } catch {
      // ignore
    }
  }, []);

  const handleConfigSashPointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0 || !showBuildConfig) return;
      e.preventDefault();
      e.stopPropagation();
      const target = e.currentTarget;
      const startY = e.clientY;
      const startHeight = configHeight;
      const colHeight = leftColRef.current?.clientHeight ?? 680;
      const maxHeight = Math.max(260, Math.floor(colHeight * 0.62));
      let latest = startHeight;

      setDraggingConfigSash(true);
      document.body.classList.add("resizing-row");

      const onMove = (moveEvent: PointerEvent) => {
        const deltaUp = startY - moveEvent.clientY;
        latest = Math.min(
          maxHeight,
          Math.max(CONFIG_MIN_HEIGHT, Math.round(startHeight + deltaUp)),
        );
        setConfigHeight(latest);
      };

      const onUp = () => {
        setDraggingConfigSash(false);
        document.body.classList.remove("resizing-row");
        try {
          window.localStorage.setItem(
            CONFIG_HEIGHT_STORAGE_KEY,
            String(latest),
          );
        } catch {
          // ignore
        }
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        window.removeEventListener("pointercancel", onUp);
        if (target.hasPointerCapture(e.pointerId)) {
          try {
            target.releasePointerCapture(e.pointerId);
          } catch {
            // ignore
          }
        }
      };

      try {
        target.setPointerCapture(e.pointerId);
      } catch {
        // ignore
      }
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
      window.addEventListener("pointercancel", onUp);
    },
    [configHeight, showBuildConfig],
  );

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

  // Derived Explorer datasets
  const explorerScopedTypes = useMemo(() => {
    if (!irData) return [];
    return irData.types.filter((entry) => {
      if (reachableOnly && entry.reachable === false) return false;
      return true;
    });
  }, [irData, reachableOnly]);

  const explorerCounts = useMemo(() => {
    let unrolled = 0;
    let simd = 0;
    let hot = 0;
    let blocked = 0;
    let seqof = 0;
    for (const entry of explorerScopedTypes) {
      if (entry.tier === "unrolled") unrolled++;
      if (entry.isSimd || (entry.activeOps && entry.activeOps.length > 0)) simd++;
      if (entry.isHot) hot++;
      if (entry.blockedReason) blocked++;
      if (isSeqOfKind(entry.kind)) seqof++;
    }
    return {
      all: explorerScopedTypes.length,
      unrolled,
      simd,
      hot,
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
      if (explorerFilter === "blocked" && !entry.blockedReason) return false;
      if (explorerFilter === "seqof" && !isSeqOfKind(entry.kind)) return false;

      if (!q) return true;
      return (
        entry.name.toLowerCase().includes(q) ||
        entry.module.toLowerCase().includes(q) ||
        entry.kind.toLowerCase().includes(q) ||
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

  // Derived Optimization Summary + Filtered Types for Tab 2 (Generated Rust)
  const rustSummary = useMemo(
    () => (rustResult ? deriveFallbackSummary(rustResult) : null),
    [rustResult],
  );

  const filteredRustTypes = useMemo(() => {
    if (!rustResult) return [];
    return rustResult.typeTiers.filter((tt) => {
      if (rustTypesFilter === "unrolled") return tt.tier === "unrolled";
      if (rustTypesFilter === "hot") return tt.tier === "unrolled" && tt.isHot;
      if (rustTypesFilter === "simd") return tt.tier === "unrolled" && tt.isSimd;
      return true;
    });
  }, [rustResult, rustTypesFilter]);

  const handleJumpRustLine = useCallback((line?: number | null) => {
    if (!line || line < 1) return;
    rustJumpSeqRef.current += 1;
    setRustJumpTarget({ line, seq: rustJumpSeqRef.current });
  }, []);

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
            onClick={() => setActiveFileIdx(idx)}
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

      {/* Source Code Buffer */}
      <div className="source-editor-section">
        {activeSource ? (
          <textarea
            ref={asnTextareaRef}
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
          <div className="empty-state">{t("compiler.noSources")}</div>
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
            Boolean(pathCapsError)
          }
          onClick={() => void handleSaveCurrentProfile()}
        >
          {t("compiler.profileSave")}
        </button>

        <button
          type="button"
          className={`ui-btn xs ${saveAsOpen ? "active" : ""}`}
          disabled={profileBusy || Boolean(jsonError) || Boolean(pathCapsError)}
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
          aria-selected={profileInnerTab === "memory"}
          className={`profile-inner-tab ${profileInnerTab === "memory" ? "active" : ""}`}
          onClick={() => setProfileInnerTab("memory")}
        >
          {t("compiler.profileTabMemory")}
          {Object.keys(profile.memory.pathCaps).length > 0 && (
            <span className="profile-tab-badge mono">
              {Object.keys(profile.memory.pathCaps).length}
            </span>
          )}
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
        {profileInnerTab === "memory" && (
          <div className="profile-tab-pane">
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
                  aria-checked={profile.memory.mode === "static_cap"}
                  className={`profile-mode-btn ${
                    profile.memory.mode === "static_cap" ? "active" : ""
                  }`}
                  onClick={() => handleMemoryModeChange("static_cap")}
                >
                  {t("compiler.memoryModeStaticCap")}
                </button>
              </div>
              {profile.memory.mode === "static_cap" && (
                <label className="profile-inline-num">
                  <span>{t("compiler.memoryStaticCapLabel")}</span>
                  <input
                    type="number"
                    className="ui-input mono profile-num-input"
                    min={MIN_STATIC_CAP}
                    max={MAX_STATIC_CAP}
                    value={profile.memory.staticCap}
                    onChange={(e) => handleStaticCapChange(e.target.value)}
                  />
                </label>
              )}
            </div>

            <div className="profile-field-col">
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
                className="profile-textarea"
                spellCheck={false}
                placeholder={"S1SetupRequest.protocolIEs = 16"}
                value={pathCapsText}
                onChange={(e) => handlePathCapsTextChange(e.target.value)}
              />
              {pathCapsError && (
                <div className="profile-inline-err">{pathCapsError}</div>
              )}
            </div>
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
            </div>

            <div className="profile-strategy-status">{optStatusSummary}</div>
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
  // Left Column Assembly
  // =========================================================================
  const leftCol = (
    <section
      ref={leftColRef}
      className="compiler-col"
      aria-label={t("compiler.leftAria")}
    >
      {leftTopSourcePane}

      {showBuildConfig && (
        <div
          role="separator"
          tabIndex={0}
          aria-orientation="horizontal"
          aria-label="Resize build profile drawer"
          title="Drag up/down to resize · Double-click to reset"
          className={`split-sash split-sash-vertical ${
            draggingConfigSash ? "is-dragging" : ""
          }`}
          onPointerDown={handleConfigSashPointerDown}
          onDoubleClick={handleResetConfigHeight}
          onKeyDown={(e) => {
            const colHeight = leftColRef.current?.clientHeight ?? 680;
            const maxH = Math.max(260, Math.floor(colHeight * 0.62));
            if (e.key === "ArrowUp") {
              e.preventDefault();
              setConfigHeight((h) => Math.min(maxH, h + 20));
            } else if (e.key === "ArrowDown") {
              e.preventDefault();
              setConfigHeight((h) => Math.max(CONFIG_MIN_HEIGHT, h - 20));
            } else if (e.key === "Home") {
              e.preventDefault();
              handleResetConfigHeight();
            }
          }}
        />
      )}

      <div
        className={`compiler-config-drawer ${showBuildConfig ? "open" : "collapsed"}`}
        style={showBuildConfig ? { height: configHeight } : undefined}
      >
        <div className="compiler-drawer-header">
          <button
            type="button"
            className="compiler-drawer-toggle"
            onClick={() => onToggleBuildConfig?.()}
            aria-expanded={showBuildConfig}
          >
            <span className="compiler-drawer-caret">
              {showBuildConfig ? "▾" : "▸"}
            </span>
            <span className="pane-title">{t("compiler.profilePanelTitle")}</span>
          </button>
          <span className="compiler-drawer-meta mono">
            {rule.toUpperCase()} · {selectedRoot || "—"}
          </span>
        </div>

        {showBuildConfig && leftBottomConfigPane}
      </div>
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
              <label className="explorer-reachable-check">
                <input
                  type="checkbox"
                  checked={reachableOnly}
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
                    <th style={{ width: 126 }}>{t("compiler.colKindBits")}</th>
                    <th style={{ width: 124 }}>{t("compiler.colStrategy")}</th>
                    <th>{t("compiler.colOpsStatus")}</th>
                    <th style={{ width: 108 }}>{t("compiler.colActions")}</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredExplorerTypes.map((entry) => {
                    const isSelected = selectedTypeId === entry.typeId;
                    const isHotPinned = profile.optimization.hotTypes.includes(
                      entry.name,
                    );
                    const isUnrolled = entry.tier === "unrolled";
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
                        className={`explorer-row ${isSelected ? "is-selected" : ""}`}
                        onClick={() =>
                          setSelectedTypeId((cur) =>
                            cur === entry.typeId ? null : entry.typeId,
                          )
                        }
                      >
                        <td>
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
                          <div className="explorer-type-sub mono">
                            <span>{entry.module}</span>
                            {entry.isExtensible && <span>· ext</span>}
                            {entry.staticCap > 0 && (
                              <span>· cap={entry.staticCap}</span>
                            )}
                            {entry.reachable === false && (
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
                          </div>
                        </td>
                        <td>
                          <div className="explorer-ops-cell">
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
                            {ops.length === 0 && !entry.blockedReason && (
                              <span className="muted-cell">—</span>
                            )}
                          </div>
                        </td>
                        <td onClick={(e) => e.stopPropagation()}>
                          <div className="explorer-actions-cell">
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
                <div className="opt-summary-grid">
                  {/* Left: 3-column Summary Table */}
                  <div className="opt-summary-left">
                    <table className="data-table compact-table">
                      <thead>
                        <tr>
                          <th>{t("compiler.optSummaryColItem")}</th>
                          <th style={{ width: 54, textAlign: "right" }}>
                            {t("compiler.optSummaryColCount")}
                          </th>
                          <th>{t("compiler.optSummaryColDesc")}</th>
                        </tr>
                      </thead>
                      <tbody>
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

                  {/* Right: Scrollable Optimized Types Table with Jump-to-Rust-Line */}
                  <div className="opt-summary-right">
                    <div className="opt-types-bar">
                      <div className="opt-types-filters" role="tablist">
                        {(
                          [
                            ["unrolled", t("compiler.filterUnrolled")],
                            ["hot", "HOT"],
                            ["simd", "SIMD"],
                            ["all", t("compiler.filterAll")],
                          ] as const
                        ).map(([id, label]) => (
                          <button
                            key={id}
                            type="button"
                            role="tab"
                            aria-selected={rustTypesFilter === id}
                            className={`explorer-pill xs ${
                              rustTypesFilter === id ? "active" : ""
                            }`}
                            onClick={() => setRustTypesFilter(id)}
                          >
                            {label}
                          </button>
                        ))}
                      </div>
                      <span className="opt-types-hint">
                        {t("compiler.optTypesJumpHint")}
                      </span>
                    </div>

                    <div className="opt-types-scroll">
                      <table className="data-table compact-table">
                        <thead>
                          <tr>
                            <th>{t("compiler.colTypeName")}</th>
                            <th style={{ width: 64 }}>
                              {t("compiler.colStrategy")}
                            </th>
                            <th style={{ width: 74 }}>
                              {t("compiler.optTypesColSource")}
                            </th>
                            <th>{t("compiler.colOpsStatus")}</th>
                          </tr>
                        </thead>
                        <tbody>
                          {filteredRustTypes.map((tt) => {
                            const isUnrolled = tt.tier === "unrolled";
                            const sourceTag = isUnrolled
                              ? tt.isHot && tt.isSimd
                                ? "HOT+SIMD"
                                : tt.isHot
                                  ? "HOT"
                                  : tt.isSimd
                                    ? "SIMD"
                                    : "—"
                              : "—";
                            const sourceCls =
                              tt.isHot && tt.isSimd
                                ? "hot-simd"
                                : tt.isHot
                                  ? "hot"
                                  : "simd";
                            const canJump =
                              typeof tt.codeLine === "number" && tt.codeLine > 0;
                            return (
                              <tr
                                key={`${tt.typeId}-${tt.name}`}
                                className={canJump ? "opt-type-jump-row" : ""}
                                title={
                                  canJump ? `Line ${tt.codeLine}` : undefined
                                }
                                onClick={() => handleJumpRustLine(tt.codeLine)}
                              >
                                <td className="mono strong-cell">
                                  <span>{tt.name}</span>
                                  {canJump && (
                                    <span className="opt-line-tag">
                                      :{tt.codeLine}
                                    </span>
                                  )}
                                </td>
                                <td>
                                  <span
                                    className={`strategy-badge ${
                                      isUnrolled ? "unrolled" : "table"
                                    }`}
                                  >
                                    {isUnrolled
                                      ? t("compiler.badgeUnrolled")
                                      : t("compiler.badgeTable")}
                                  </span>
                                </td>
                                <td>
                                  {sourceTag !== "—" ? (
                                    <span
                                      className={`type-tier-reason ${sourceCls}`}
                                    >
                                      {sourceTag}
                                    </span>
                                  ) : (
                                    <span className="muted-cell">—</span>
                                  )}
                                </td>
                                <td>
                                  <div className="explorer-ops-cell">
                                    {(tt.activeOps ?? []).length > 0 ? (
                                      tt.activeOps.map((op) => (
                                        <span key={op} className="simd-pill">
                                          {op}
                                        </span>
                                      ))
                                    ) : (
                                      <span className="muted-cell">—</span>
                                    )}
                                  </div>
                                </td>
                              </tr>
                            );
                          })}
                          {filteredRustTypes.length === 0 && (
                            <tr>
                              <td colSpan={4} className="table-empty-cell">
                                {t("compiler.optTypesEmpty")}
                              </td>
                            </tr>
                          )}
                        </tbody>
                      </table>
                    </div>
                  </div>
                </div>
              )}
            </div>
          )}

          {/* Virtualized 60fps Rust Code Viewer */}
          <div className="rust-virtual-wrap">
            <VirtualRustViewer
              code={rustResult.code}
              jumpTarget={rustJumpTarget}
            />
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
    </div>
  );
}
