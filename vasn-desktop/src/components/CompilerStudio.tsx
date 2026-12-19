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
  EncodingRule,
  GenerateRustResponse,
  IrInspectResponse,
  SourceFileDto,
  UnrollTierName,
  WorkspaceLoadedResponse,
} from "../api/types";

import {
  type TranslationKey,
  type TranslationParams,
  useI18n,
} from "../i18n";
import { SplitPane, type SplitPaneItem } from "./SplitPane";

const COMPILER_H_RATIOS = [0.46, 0.54] as const;
const CONFIG_HEIGHT_STORAGE_KEY = "vasn-compiler-config-height";
const CONFIG_DEFAULT_HEIGHT = 196;
const CONFIG_MIN_HEIGHT = 156;

function loadStoredConfigHeight(): number {
  try {
    const raw = window.localStorage.getItem(CONFIG_HEIGHT_STORAGE_KEY);
    if (raw) {
      const n = Number.parseInt(raw, 10);
      if (Number.isFinite(n) && n >= CONFIG_MIN_HEIGHT && n <= 520) {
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
type StorageChoice = "pool" | "static-cap=32" | "custom";
type TierFilterKind = "table" | "unrolled" | "simd" | "hot" | null;

interface PathCapsParseResult {
  caps?: Record<string, number>;
  error?: string;
}

interface CompileBannerStats {
  moduleCount: number;
  typeCount: number;
  iocSetCount: number;
}

interface ExportBannerStatus {
  bytesWritten: number;
  savedPath: string;
}

function parsePathCaps(
  text: string,
  t: (key: TranslationKey, params?: TranslationParams) => string,
): PathCapsParseResult {
  const result: Record<string, number> = {};
  let count = 0;
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line || line.startsWith("#")) continue;
    const eqIdx = line.indexOf("=");
    if (eqIdx <= 0) {
      return {
        error: t("compiler.errPathCapsFormat", { line: i + 1, text: line }),
      };
    }
    const key = line.slice(0, eqIdx).trim();
    const rawVal = line.slice(eqIdx + 1).trim();
    if (!key) {
      return { error: t("compiler.errPathCapsMissingKey", { line: i + 1 }) };
    }
    if (!/^\d+$/.test(rawVal)) {
      return {
        error: t("compiler.errPathCapsNotInt", {
          line: i + 1,
          key,
          val: rawVal,
        }),
      };
    }
    const val = Number.parseInt(rawVal, 10);
    if (!Number.isSafeInteger(val) || val < 1 || val > 65535) {
      return {
        error: t("compiler.errPathCapsBounds", { line: i + 1, key, val }),
      };
    }
    result[key] = val;
    count++;
  }
  return { caps: count > 0 ? result : undefined };
}

export function CompilerStudio({
  workspace,
  rule,
  selectedRoot,
  defaultExportDir = null,
  showBuildConfig = true,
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
  // Left column state: editable ASN.1 modules + bottom fixed-pixel config drawer
  const leftColRef = useRef<HTMLElement>(null);
  const [configHeight, setConfigHeight] = useState<number>(
    loadStoredConfigHeight,
  );
  const [draggingConfigSash, setDraggingConfigSash] = useState(false);
  const resetSeqRef = useRef(resetLayoutSeq);

  const [sources, setSources] = useState<SourceFileDto[]>([]);
  const [activeFileIdx, setActiveFileIdx] = useState(0);
  const [addingModule, setAddingModule] = useState(false);
  const [newModuleFilename, setNewModuleFilename] = useState("Custom-Module.asn");

  // Profile & compilation policy controls
  const [profileText, setProfileText] = useState("");
  const [storageChoice, setStorageChoice] = useState<StorageChoice>("pool");
  const [customStoragePolicy, setCustomStoragePolicy] = useState("pool");
  const [pathCapsText, setPathCapsText] = useState("");
  const [forceTier, setForceTier] = useState<UnrollTierName | "">("");

  // Compilation / codegen states
  const [compiling, setCompiling] = useState(false);
  const [compileError, setCompileError] = useState<VasnApiError | null>(null);
  const [compileBannerOk, setCompileBannerOk] =
    useState<CompileBannerStats | null>(null);

  // Right column state
  const [rightTab, setRightTab] = useState<RightTab>("ir");
  const [irData, setIrData] = useState<IrInspectResponse | null>(null);
  const [irLoading, setIrLoading] = useState(false);
  const [irSearch, setIrSearch] = useState("");
  const [irSimdOnly, setIrSimdOnly] = useState(false);

  const [rustResult, setRustResult] = useState<GenerateRustResponse | null>(null);
  const [generatingRust, setGeneratingRust] = useState(false);
  const [tierFilter, setTierFilter] = useState<TierFilterKind>(null);
  const [copiedRust, setCopiedRust] = useState(false);

  const [exportOpen, setExportOpen] = useState(false);
  const [exportPath, setExportPath] = useState("/tmp/vasn_generated.rs");
  const [exportStatus, setExportStatus] = useState<ExportBannerStatus | null>(
    null,
  );

  // Track internal recompile so we don't clobber profileText or compileBannerOk
  const internalRecompileWsIdRef = useRef<string | null>(null);

  // Sync buffers when switching to a different external workspace/preset
  useEffect(() => {
    if (!workspace) {
      setSources([]);
      setProfileText("");
      setIrData(null);
      setRustResult(null);
      return;
    }
    if (internalRecompileWsIdRef.current === workspace.workspaceId) {
      internalRecompileWsIdRef.current = null;
      return;
    }
    setSources(workspace.sources.map((s) => ({ ...s })));
    setActiveFileIdx(0);
    setProfileText(workspace.defaultProfile || "");
    setCompileError(null);
    setCompileBannerOk(null);
    setRustResult(null);
  }, [workspace?.workspaceId]);

  const effectiveStoragePolicy =
    storageChoice === "custom" ? customStoragePolicy.trim() || "pool" : storageChoice;

  // Fetch IR whenever workspaceId or rule changes
  const fetchIr = useCallback(
    async (query?: string) => {
      if (!workspace) return;
      setIrLoading(true);
      try {
        const trimmed = query?.trim();
        const res = await vasnApi.inspectIr({
          workspaceId: workspace.workspaceId,
          rule,
          query: trimmed || undefined,
          limit: trimmed ? 500 : 5000,
        });
        setIrData(res);
      } catch (err) {
        setCompileError(parseApiError(err, "INSPECT_IR_ERROR"));
      } finally {
        setIrLoading(false);
      }
    },
    [workspace, rule],
  );

  useEffect(() => {
    if (workspace) {
      void fetchIr();
    }
  }, [workspace?.workspaceId, rule, fetchIr]);

  async function handleRecompileSchema() {
    if (sources.length === 0) return;
    const parsedCaps = parsePathCaps(pathCapsText, t);
    if (parsedCaps.error) {
      setCompileError(new VasnApiError("INVALID_PATH_CAPS", parsedCaps.error));
      return;
    }
    setCompiling(true);
    setCompileError(null);
    setCompileBannerOk(null);
    try {
      const ws = await vasnApi.compileSources({
        name: workspace?.name || t("compiler.customWorkspaceName"),
        sources,
        storagePolicy: effectiveStoragePolicy,
        pathCaps: parsedCaps.caps,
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
    const parsedCaps = parsePathCaps(pathCapsText, t);
    if (parsedCaps.error) {
      setCompileError(new VasnApiError("INVALID_PATH_CAPS", parsedCaps.error));
      return;
    }
    setGeneratingRust(true);
    setCompileError(null);
    setExportStatus(null);
    try {
      const roots = selectedRoot ? [selectedRoot] : workspace.rootTypes.slice(0, 1);
      const res = await vasnApi.generateRust({
        workspaceId: workspace.workspaceId,
        rule,
        roots,
        profileText,
        storagePolicy: effectiveStoragePolicy,
        pathCaps: parsedCaps.caps,
        forceTier: forceTier === "" ? null : forceTier,
      });
      setRustResult(res);
      setTierFilter(null);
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

  // Sync Build menu tab switch requests
  useEffect(() => {
    if (tabRequest) {
      setRightTab(tabRequest.tab);
    }
  }, [tabRequest]);

  // Reset bottom config drawer height on View -> Reset Panel Layout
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
      const maxHeight = Math.max(220, Math.floor(colHeight * 0.55));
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

  const activeSource = sources[activeFileIdx] ?? null;

  const filteredIrTypes = useMemo(() => {
    if (!irData) return [];
    const q = irSearch.trim().toLowerCase();
    return irData.types.filter((t) => {
      if (irSimdOnly && (!t.simdHint || t.simdHint.toLowerCase() === "none")) {
        return false;
      }
      if (!q) return true;
      return (
        t.name.toLowerCase().includes(q) ||
        t.kind.toLowerCase().includes(q) ||
        t.module.toLowerCase().includes(q) ||
        t.simdHint.toLowerCase().includes(q) ||
        t.regime.toLowerCase().includes(q)
      );
    });
  }, [irData, irSearch, irSimdOnly]);

  const filteredTypeTiers = useMemo(() => {
    if (!rustResult) return [];
    if (!tierFilter) return rustResult.typeTiers;
    if (tierFilter === "table") {
      return rustResult.typeTiers.filter((item) => item.tier === "table");
    }
    if (tierFilter === "unrolled") {
      return rustResult.typeTiers.filter((item) => item.tier === "unrolled");
    }
    if (tierFilter === "simd") {
      return rustResult.typeTiers.filter(
        (item) => item.tier === "unrolled" && item.isSimd,
      );
    }
    return rustResult.typeTiers.filter(
      (item) => item.tier === "unrolled" && item.isHot,
    );
  }, [rustResult, tierFilter]);

  const stats = workspace?.stats;
  // Compute live rule-aware SIMD hint counts directly from irData.types when available
  const liveSimdCounts = useMemo(() => {
    if (irData && irData.rule === rule) {
      const counts = {
        none: 0,
        fixedBitWindow: 0,
        batchConstrainedInt: 0,
        unalignedBitCopy: 0,
        preambleScan: 0,
        simdIocU16: 0,
        restrictedStringPack: 0,
      };
      for (const t of irData.types) {
        const h = (t.simdHint || "").toLowerCase().replace(/[^a-z0-9]/g, "");
        if (!h || h === "none") counts.none++;
        else if (h.includes("fixedbitwindow")) counts.fixedBitWindow++;
        else if (h.includes("batchconstrainedint") || h.includes("batchint"))
          counts.batchConstrainedInt++;
        else if (h.includes("unalignedbitcopy") || h.includes("bitcopy"))
          counts.unalignedBitCopy++;
        else if (h.includes("preamblescan") || h.includes("preamble"))
          counts.preambleScan++;
        else if (h.includes("simdiocu16") || h.includes("iocu16"))
          counts.simdIocU16++;
        else if (h.includes("restrictedstringpack") || h.includes("charstr"))
          counts.restrictedStringPack++;
      }
      return counts;
    }
    return stats?.simdHintCounts ?? null;
  }, [irData, rule, stats]);

  const simdTotal = liveSimdCounts
    ? liveSimdCounts.fixedBitWindow +
      liveSimdCounts.batchConstrainedInt +
      liveSimdCounts.unalignedBitCopy +
      liveSimdCounts.preambleScan +
      liveSimdCounts.simdIocU16 +
      liveSimdCounts.restrictedStringPack
    : 0;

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

  const leftTopSourcePane = (
    <div className="compiler-subpane">
      <div className="pane-header">
        <span className="pane-title">{t("compiler.asnModules")}</span>
        <span className="pane-badge mono">{sources.length}</span>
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
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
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
          <div
            style={{
              padding: "5px 10px",
              background: "var(--ok-bg)",
              borderBottom: "1px solid var(--ok-border)",
              color: "var(--ok)",
              fontFamily: "var(--font-mono)",
              fontSize: 11,
            }}
          >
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

  const leftBottomConfigPane = (
    <div className="compiler-config-panel">
          <div className="config-row">
            <div className="config-field">
              <label className="config-label" htmlFor="vasn-storage-select">
                {t("compiler.storagePolicy")}
              </label>
              <select
                id="vasn-storage-select"
                className="ui-select mono"
                value={storageChoice}
                onChange={(e) => setStorageChoice(e.target.value as StorageChoice)}
              >
                <option value="pool">{t("compiler.storagePool")}</option>
                <option value="static-cap=32">
                  {t("compiler.storageStaticCap32")}
                </option>
                <option value="custom">{t("compiler.storageCustom")}</option>
              </select>
            </div>

            {storageChoice === "custom" && (
              <div className="config-field">
                <label className="config-label" htmlFor="vasn-custom-storage">
                  {t("compiler.policyString")}
                </label>
                <input
                  id="vasn-custom-storage"
                  type="text"
                  className="ui-input mono"
                  value={customStoragePolicy}
                  onChange={(e) => setCustomStoragePolicy(e.target.value)}
                  placeholder="static-cap=64"
                />
              </div>
            )}

            <div className="config-field">
              <label className="config-label" htmlFor="vasn-force-tier">
                {t("compiler.forceTier")}
              </label>
              <select
                id="vasn-force-tier"
                className="ui-select mono"
                value={forceTier}
                onChange={(e) => setForceTier(e.target.value as UnrollTierName | "")}
              >
                <option value="">{t("compiler.tierAuto")}</option>
                <option value="table">{t("compiler.tierTableOpt")}</option>
                <option value="unrolled">{t("compiler.tierUnrolledOpt")}</option>
              </select>
            </div>
          </div>

          <div className="config-row config-row-grow">
            <div className="config-field">
              <label className="config-label" htmlFor="vasn-profile-editor">
                {t("compiler.hotPathProfile")}
              </label>
              <textarea
                id="vasn-profile-editor"
                className="profile-textarea"
                spellCheck={false}
                placeholder={"hot = S1AP-PDU\nhot_depth = 4\nsimd_auto_unroll = true"}
                value={profileText}
                onChange={(e) => setProfileText(e.target.value)}
              />
            </div>

            <div className="config-field">
              <label className="config-label" htmlFor="vasn-caps-editor">
                {t("compiler.pathCaps")}
              </label>
              <textarea
                id="vasn-caps-editor"
                className="profile-textarea"
                spellCheck={false}
                placeholder={t("compiler.pathCapsPlaceholder")}
                value={pathCapsText}
                onChange={(e) => setPathCapsText(e.target.value)}
              />
            </div>
          </div>
        </div>
  );

  const leftCol = (
    <section
      ref={leftColRef}
      className="compiler-col"
      aria-label={t("compiler.leftAria")}
    >
      {/* Top ASN.1 Source Editor takes all remaining height */}
      {leftTopSourcePane}

      {/* Horizontal drag sash above the Build Config drawer */}
      {showBuildConfig && (
        <div
          role="separator"
          tabIndex={0}
          aria-orientation="horizontal"
          aria-label="Resize build configuration drawer"
          title="Drag up/down to resize · Double-click to reset"
          className={`split-sash split-sash-vertical ${
            draggingConfigSash ? "is-dragging" : ""
          }`}
          onPointerDown={handleConfigSashPointerDown}
          onDoubleClick={handleResetConfigHeight}
          onKeyDown={(e) => {
            const colHeight = leftColRef.current?.clientHeight ?? 680;
            const maxH = Math.max(220, Math.floor(colHeight * 0.55));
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

      {/* Bottom Compact Fixed-Pixel Collapsible Build Configuration Drawer */}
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
            <span className="pane-title">{t("compiler.configDrawerTitle")}</span>
          </button>
          <span className="compiler-drawer-meta mono">
            {rule.toUpperCase()} · {selectedRoot || "—"}
          </span>
        </div>

        {showBuildConfig && leftBottomConfigPane}
      </div>
    </section>
  );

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
            {t("compiler.tabIr")}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={rightTab === "rust"}
            className={`tab-btn ${rightTab === "rust" ? "active" : ""}`}
            onClick={() => setRightTab("rust")}
          >
            {t("compiler.tabRust")}
            {rustResult ? ` · ${rustResult.lineCount}L` : ""}
          </button>
        </div>

        {rightTab === "ir" ? (
          <>
            {/* Summary KPI Cards */}
            {stats && (
              <div className="kpi-grid">
                <div className="kpi-card">
                  <span className="kpi-title">{t("compiler.kpiTypes")}</span>
                  <span className="kpi-value">{stats.typeCount}</span>
                  <div className="kpi-breakdown">
                    <span className="kpi-chip">
                      {t("compiler.kpiMods", { count: stats.moduleCount })}
                    </span>
                    <span className="kpi-chip">
                      {t("compiler.kpiRoots", { count: stats.rootTypeCount })}
                    </span>
                    <span className="kpi-chip">
                      {t("compiler.kpiFields", { count: stats.memberCount })}
                    </span>
                  </div>
                </div>

                <div className="kpi-card">
                  <span className="kpi-title">{t("compiler.kpiIocSets")}</span>
                  <span className="kpi-value">{stats.iocSetCount}</span>
                  <div className="kpi-breakdown">
                    <span className="kpi-chip">
                      SimdSoaU16: {stats.iocKindCounts.simdSoaU16}
                    </span>
                    <span className="kpi-chip">
                      DenseLut: {stats.iocKindCounts.denseLut}
                    </span>
                    {stats.iocKindCounts.sortedI64 > 0 && (
                      <span className="kpi-chip">
                        SortedI64: {stats.iocKindCounts.sortedI64}
                      </span>
                    )}
                  </div>
                </div>

                <div className="kpi-card">
                  <span className="kpi-title">
                    {t("compiler.kpiSimdHints", { rule: rule.toUpperCase() })}
                  </span>
                  <span className="kpi-value">{simdTotal}</span>
                  {liveSimdCounts && (
                    <div className="kpi-breakdown">
                      <span className="kpi-chip">
                        FixedWin: {liveSimdCounts.fixedBitWindow}
                      </span>
                      <span className="kpi-chip">
                        BatchInt: {liveSimdCounts.batchConstrainedInt}
                      </span>
                      <span className="kpi-chip">
                        BitCopy: {liveSimdCounts.unalignedBitCopy}
                      </span>
                      <span className="kpi-chip">
                        CharStr: {liveSimdCounts.restrictedStringPack}
                      </span>
                      <span className="kpi-chip">
                        Preamble: {liveSimdCounts.preambleScan}
                      </span>
                      {liveSimdCounts.simdIocU16 > 0 && (
                        <span className="kpi-chip">
                          IocU16: {liveSimdCounts.simdIocU16}
                        </span>
                      )}
                    </div>
                  )}
                </div>
              </div>
            )}

            {/* IR Filter Toolbar */}
            <div className="pane-toolbar">
              <input
                type="text"
                className="ui-input mono"
                style={{ flex: 1 }}
                placeholder={t("compiler.irSearchPlaceholder")}
                value={irSearch}
                onChange={(e) => setIrSearch(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    void fetchIr(irSearch);
                  }
                }}
              />
              <label
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 4,
                  fontSize: 11,
                  color: "var(--text-secondary)",
                  cursor: "pointer",
                  userSelect: "none",
                }}
              >
                <input
                  type="checkbox"
                  checked={irSimdOnly}
                  onChange={(e) => setIrSimdOnly(e.target.checked)}
                />
                {t("compiler.simdOnly")}
              </label>
              <button
                type="button"
                className="ui-btn xs"
                onClick={() => void fetchIr(irSearch)}
                disabled={irLoading || !workspace}
              >
                {irLoading ? "…" : t("compiler.queryIr")}
              </button>
            </div>

            {/* IR Table + IOC Sets */}
            <div className="ir-scroll-body">
              {!irData ? (
                <div className="empty-state">
                  {irLoading ? t("compiler.loadingIr") : t("compiler.emptyIr")}
                </div>
              ) : (
                <>
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>{t("compiler.colId")}</th>
                        <th>{t("compiler.colName")}</th>
                        <th>{t("compiler.colKind")}</th>
                        <th>{t("compiler.colRegime")}</th>
                        <th>{t("compiler.colBits")}</th>
                        <th>{t("compiler.colStorage")}</th>
                        <th>{t("compiler.colSimdHint")}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {filteredIrTypes.map((tEntry) => {
                        const hasSimd =
                          tEntry.simdHint &&
                          tEntry.simdHint.toLowerCase() !== "none";
                        return (
                          <tr key={tEntry.typeId}>
                            <td style={{ color: "var(--text-muted)" }}>
                              #{tEntry.typeId}
                            </td>
                            <td>
                              <div style={{ fontWeight: 600 }}>
                                {tEntry.name}
                              </div>
                              <div
                                style={{
                                  fontSize: 9.5,
                                  color: "var(--text-muted)",
                                }}
                              >
                                {tEntry.module}
                                {tEntry.memberCount > 0
                                  ? ` · ${tEntry.memberCount}f`
                                  : ""}
                                {tEntry.isExtensible ? " · ext" : ""}
                              </div>
                            </td>
                            <td>{tEntry.kind}</td>
                            <td style={{ color: "var(--text-secondary)" }}>
                              {tEntry.regime}
                            </td>
                            <td>
                              {tEntry.fixedBitWidth > 0
                                ? `${tEntry.fixedBitWidth}b`
                                : tEntry.bitWidth > 0
                                  ? `${tEntry.bitWidth}b`
                                  : "var"}
                            </td>
                            <td>
                              {tEntry.staticCap > 0
                                ? `${tEntry.storage}(${tEntry.staticCap})`
                                : tEntry.storage}
                            </td>
                            <td>
                              <span
                                className={`simd-pill ${hasSimd ? "" : "none"}`}
                              >
                                {tEntry.simdHint || "None"}
                              </span>
                            </td>
                          </tr>
                        );
                      })}
                      {filteredIrTypes.length === 0 && (
                        <tr>
                          <td
                            colSpan={7}
                            style={{
                              textAlign: "center",
                              padding: 16,
                              color: "var(--text-muted)",
                            }}
                          >
                            {t("compiler.noIrMatch")}
                          </td>
                        </tr>
                      )}
                    </tbody>
                  </table>

                  {/* IOC Dispatch Tables List */}
                  {irData.iocSets.length > 0 && (
                    <div className="ioc-section">
                      <div className="pane-title">
                        {t("compiler.iocTablesTitle", {
                          count: irData.iocSets.length,
                        })}
                      </div>
                      <div className="ioc-grid">
                        {irData.iocSets.map((ioc) => (
                          <div key={ioc.id} className="ioc-card">
                            <div className="ioc-card-head">
                              <span>
                                #{ioc.id} {ioc.name}
                              </span>
                              <span className="simd-pill">
                                {ioc.dispatchKind}
                              </span>
                            </div>
                            <div
                              style={{
                                fontSize: 10.5,
                                color: "var(--text-secondary)",
                                fontFamily: "var(--font-mono)",
                              }}
                            >
                              {t("compiler.iocEntries", {
                                count: ioc.count,
                                status: ioc.extensible
                                  ? t("compiler.iocExtensible")
                                  : t("compiler.iocSealed"),
                              })}
                            </div>
                            {ioc.sampleKeys.length > 0 && (
                              <div
                                className="ioc-keys"
                                title={ioc.sampleKeys.join(", ")}
                              >
                                {t("compiler.iocKeys", {
                                  keys: ioc.sampleKeys.join(", "),
                                })}
                              </div>
                            )}
                          </div>
                        ))}
                      </div>
                    </div>
                  )}
                </>
              )}
            </div>
          </>
        ) : !rustResult ? (
          <div className="empty-state">
            <div className="empty-state-title">
              {t("compiler.rustEmptyTitle")}
            </div>
            <div>
              {t("compiler.rustEmptyHintPrefix")}
              <code>.vasn-profile</code>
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
          <>
            {/* Tier Breakdown & Export Controls */}
            <div className="tier-summary-bar">
              <button
                type="button"
                className={`tier-pill table ${tierFilter === "table" ? "selected" : ""}`}
                aria-pressed={tierFilter === "table"}
                onClick={() =>
                  setTierFilter((f) => (f === "table" ? null : "table"))
                }
              >
                {t("compiler.tablePill", { count: rustResult.tableCount })}
              </button>
              <button
                type="button"
                className={`tier-pill unrolled ${tierFilter === "unrolled" ? "selected" : ""}`}
                aria-pressed={tierFilter === "unrolled"}
                onClick={() =>
                  setTierFilter((f) => (f === "unrolled" ? null : "unrolled"))
                }
              >
                {t("compiler.unrolledPill", { count: rustResult.unrolledCount })}
              </button>
              <button
                type="button"
                className={`tier-pill simd ${tierFilter === "simd" ? "selected" : ""}`}
                aria-pressed={tierFilter === "simd"}
                onClick={() =>
                  setTierFilter((f) => (f === "simd" ? null : "simd"))
                }
              >
                {t("compiler.simdPill", { count: rustResult.simdUnrolledCount })}
              </button>
              <button
                type="button"
                className={`tier-pill hot ${tierFilter === "hot" ? "selected" : ""}`}
                aria-pressed={tierFilter === "hot"}
                onClick={() =>
                  setTierFilter((f) => (f === "hot" ? null : "hot"))
                }
              >
                {t("compiler.hotPill", { count: rustResult.hotUnrolledCount })}
              </button>

              <span
                style={{
                  fontFamily: "var(--font-mono)",
                  fontSize: 10.5,
                  color: "var(--text-muted)",
                  marginLeft: 4,
                }}
              >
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

            {/* Export Path Bar */}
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
              <div
                style={{
                  padding: "5px 10px",
                  background: "var(--ok-bg)",
                  borderBottom: "1px solid var(--ok-border)",
                  color: "var(--ok)",
                  fontFamily: "var(--font-mono)",
                  fontSize: 11,
                }}
              >
                ✓{" "}
                {t("compiler.exportSaved", {
                  bytes: exportStatus.bytesWritten.toLocaleString(),
                  path: exportStatus.savedPath,
                })}
              </div>
            )}

            {/* Per-type Tier Badges */}
            {filteredTypeTiers.length > 0 && (
              <div className="type-tier-strip">
                {filteredTypeTiers.map((tt) => {
                  const isUnrolled = tt.tier === "unrolled";
                  const tierLabel = isUnrolled
                    ? t("compiler.badgeUnrolled")
                    : t("compiler.badgeTable");
                  const reasonTag = isUnrolled
                    ? tt.isHot && tt.isSimd
                      ? "HOT+SIMD"
                      : tt.isHot
                        ? "HOT"
                        : tt.isSimd
                          ? "SIMD"
                          : null
                    : null;
                  const reasonClass =
                    tt.isHot && tt.isSimd
                      ? "hot-simd"
                      : tt.isHot
                        ? "hot"
                        : "simd";
                  const badgeModifier = !isUnrolled
                    ? "table"
                    : tt.isHot && tt.isSimd
                      ? "unrolled"
                      : tt.isHot
                        ? "unrolled hot"
                        : tt.isSimd
                          ? "unrolled simd"
                          : "unrolled";
                  const titleText = `#${tt.typeId} ${tt.name} · ${tierLabel}${
                    reasonTag ? ` (${reasonTag})` : ""
                  }`;
                  return (
                    <span
                      key={`${tt.typeId}-${tt.name}`}
                      className={`type-tier-badge ${badgeModifier}`}
                      title={titleText}
                    >
                      <span>{tt.name}</span>
                      <span className="type-tier-tag">{tierLabel}</span>
                      {reasonTag && (
                        <span className={`type-tier-reason ${reasonClass}`}>
                          {reasonTag}
                        </span>
                      )}
                    </span>
                  );
                })}
              </div>
            )}

            {/* Scrollable Generated Rust Code Viewer */}
            <div className="rust-code-wrap">
              <pre className="rust-code-pre">{rustResult.code}</pre>
            </div>
          </>
        )}
    </section>
  );

  const horizontalPanes: SplitPaneItem[] = [
    { id: "compiler-left", minSize: 320, content: leftCol },
    { id: "compiler-right", minSize: 360, content: rightCol },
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
