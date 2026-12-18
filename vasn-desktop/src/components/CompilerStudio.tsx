import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { parseApiError, vasnApi, VasnApiError } from "../api/transport";
import type {
  EncodingRule,
  GenerateRustResponse,
  IrInspectResponse,
  SourceFileDto,
  UnrollTierName,
  WorkspaceLoadedResponse,
} from "../api/types";

interface CompilerStudioProps {
  workspace: WorkspaceLoadedResponse | null;
  rule: EncodingRule;
  selectedRoot: string;
  onWorkspaceCompiled: (ws: WorkspaceLoadedResponse) => void;
}

type RightTab = "ir" | "rust";
type StorageChoice = "pool" | "static-cap=32" | "custom";

interface PathCapsParseResult {
  caps?: Record<string, number>;
  error?: string;
}

function parsePathCaps(text: string): PathCapsParseResult {
  const result: Record<string, number> = {};
  let count = 0;
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line || line.startsWith("#")) continue;
    const eqIdx = line.indexOf("=");
    if (eqIdx <= 0) {
      return {
        error: `Line ${i + 1}: expected 'Type.field=N' format (got '${line}')`,
      };
    }
    const key = line.slice(0, eqIdx).trim();
    const rawVal = line.slice(eqIdx + 1).trim();
    if (!key) {
      return { error: `Line ${i + 1}: missing type/field path before '='` };
    }
    if (!/^\d+$/.test(rawVal)) {
      return {
        error: `Line ${i + 1} ('${key}'): capacity must be an integer in 1..=65535 (got '${rawVal}')`,
      };
    }
    const val = Number.parseInt(rawVal, 10);
    if (!Number.isSafeInteger(val) || val < 1 || val > 65535) {
      return {
        error: `Line ${i + 1} ('${key}'): capacity ${val} is out of u16 bounds (must be 1..=65535)`,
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
  onWorkspaceCompiled,
}: CompilerStudioProps) {
  // Left column state: editable ASN.1 modules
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
  const [compileBannerOk, setCompileBannerOk] = useState<string | null>(null);

  // Right column state
  const [rightTab, setRightTab] = useState<RightTab>("ir");
  const [irData, setIrData] = useState<IrInspectResponse | null>(null);
  const [irLoading, setIrLoading] = useState(false);
  const [irSearch, setIrSearch] = useState("");
  const [irSimdOnly, setIrSimdOnly] = useState(false);

  const [rustResult, setRustResult] = useState<GenerateRustResponse | null>(null);
  const [generatingRust, setGeneratingRust] = useState(false);
  const [tierFilter, setTierFilter] = useState<UnrollTierName | null>(null);
  const [copiedRust, setCopiedRust] = useState(false);

  const [exportOpen, setExportOpen] = useState(false);
  const [exportPath, setExportPath] = useState("/tmp/vasn_generated.rs");
  const [exportStatus, setExportStatus] = useState<string | null>(null);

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
    const parsedCaps = parsePathCaps(pathCapsText);
    if (parsedCaps.error) {
      setCompileError(new VasnApiError("INVALID_PATH_CAPS", parsedCaps.error));
      return;
    }
    setCompiling(true);
    setCompileError(null);
    setCompileBannerOk(null);
    try {
      const ws = await vasnApi.compileSources({
        name: workspace?.name || "Custom Workspace",
        sources,
        storagePolicy: effectiveStoragePolicy,
        pathCaps: parsedCaps.caps,
      });
      internalRecompileWsIdRef.current = ws.workspaceId;
      onWorkspaceCompiled(ws);
      setCompileBannerOk(
        `Compiled ${ws.stats.moduleCount} modules · ${ws.stats.typeCount} types · ${ws.stats.iocSetCount} IOC sets`,
      );
    } catch (err) {
      setCompileError(parseApiError(err, "COMPILE_ERROR"));
    } finally {
      setCompiling(false);
    }
  }

  async function handleGenerateRust() {
    if (!workspace) return;
    const parsedCaps = parsePathCaps(pathCapsText);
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

  async function handleExportRust() {
    if (!rustResult || !exportPath.trim()) return;
    setExportStatus(null);
    try {
      const res = await vasnApi.exportRustFile({
        path: exportPath.trim(),
        content: rustResult.code,
      });
      setExportStatus(`Saved ${res.bytesWritten.toLocaleString()} bytes to ${res.savedPath}`);
      setExportOpen(false);
    } catch (err) {
      setCompileError(parseApiError(err, "EXPORT_ERROR"));
    }
  }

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
    return rustResult.typeTiers.filter((t) => t.tier === tierFilter);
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

  return (
    <div className="compiler-studio">
      {/* Left Column: ASN.1 Source Buffers + Compiler Policy + Profile */}
      <section className="compiler-col" aria-label="ASN.1 Sources and Compiler Config">
        <div className="pane-toolbar">
          <span className="pane-title">ASN.1 Modules</span>
          <button
            type="button"
            className="ui-btn xs"
            onClick={() => setAddingModule((v) => !v)}
          >
            + Add Module
          </button>
          <div style={{ flex: 1 }} />
          <button
            type="button"
            className="ui-btn xs primary"
            onClick={() => void handleRecompileSchema()}
            disabled={compiling || sources.length === 0}
          >
            {compiling ? "Compiling…" : "Recompile Schema"}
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
              Add
            </button>
            <button
              type="button"
              className="ui-btn xs"
              onClick={() => setAddingModule(false)}
            >
              Cancel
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
            ✓ {compileBannerOk}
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
                  title="Remove module"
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
              aria-label={`ASN.1 source editor for ${activeSource.filename}`}
            />
          ) : (
            <div className="empty-state">No ASN.1 source modules loaded.</div>
          )}
        </div>

        {/* Profile & Codegen Configuration */}
        <div className="compiler-config-panel">
          <div className="config-row">
            <div className="config-field">
              <label className="config-label" htmlFor="vasn-storage-select">
                Storage Policy
              </label>
              <select
                id="vasn-storage-select"
                className="ui-select mono"
                value={storageChoice}
                onChange={(e) => setStorageChoice(e.target.value as StorageChoice)}
              >
                <option value="pool">pool (BumpArena default)</option>
                <option value="static-cap=32">static-cap=32 (FixedVec)</option>
                <option value="custom">Custom policy…</option>
              </select>
            </div>

            {storageChoice === "custom" && (
              <div className="config-field">
                <label className="config-label" htmlFor="vasn-custom-storage">
                  Policy String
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
                Force-Tier Override
              </label>
              <select
                id="vasn-force-tier"
                className="ui-select mono"
                value={forceTier}
                onChange={(e) => setForceTier(e.target.value as UnrollTierName | "")}
              >
                <option value="">Auto Hybrid (3-Tier)</option>
                <option value="tier0">Tier 0 (Pure T/M Table)</option>
                <option value="tier1">Tier 1 (Partial Unroll)</option>
                <option value="tier2">Tier 2 (HotPath Fusion)</option>
              </select>
            </div>
          </div>

          <div className="config-row">
            <div className="config-field">
              <label className="config-label" htmlFor="vasn-profile-editor">
                Hot-Path Profile (.vasn-profile)
              </label>
              <textarea
                id="vasn-profile-editor"
                className="profile-textarea"
                spellCheck={false}
                placeholder="hot_root S1AP-PDU&#10;hot_type S1SetupRequest"
                value={profileText}
                onChange={(e) => setProfileText(e.target.value)}
              />
            </div>

            <div className="config-field">
              <label className="config-label" htmlFor="vasn-caps-editor">
                Per-Path --cap Overrides (Type.field=N)
              </label>
              <textarea
                id="vasn-caps-editor"
                className="profile-textarea"
                spellCheck={false}
                placeholder="# One override per line&#10;ProtocolIE-Container.items=16"
                value={pathCapsText}
                onChange={(e) => setPathCapsText(e.target.value)}
              />
            </div>
          </div>

          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
            <span style={{ fontSize: 11, color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>
              Target: {rule.toUpperCase()} · Root: {selectedRoot || "—"}
            </span>
            <button
              type="button"
              className="ui-btn success"
              onClick={() => void handleGenerateRust()}
              disabled={!workspace || generatingRust}
            >
              {generatingRust ? "Generating Rust…" : "⚡ Generate Rust"}
            </button>
          </div>
        </div>
      </section>

      {/* Right Column: IR & SIMD Inspector | Generated Rust (.rs) */}
      <section className="compiler-col" aria-label="IR and Rust Codegen Output">
        <div className="tab-strip" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={rightTab === "ir"}
            className={`tab-btn ${rightTab === "ir" ? "active" : ""}`}
            onClick={() => setRightTab("ir")}
          >
            IR &amp; SIMD Inspector
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={rightTab === "rust"}
            className={`tab-btn ${rightTab === "rust" ? "active" : ""}`}
            onClick={() => setRightTab("rust")}
          >
            Generated Rust (.rs)
            {rustResult ? ` · ${rustResult.lineCount}L` : ""}
          </button>
        </div>

        {rightTab === "ir" ? (
          <>
            {/* Summary KPI Cards */}
            {stats && (
              <div className="kpi-grid">
                <div className="kpi-card">
                  <span className="kpi-title">Total IR Types</span>
                  <span className="kpi-value">{stats.typeCount}</span>
                  <div className="kpi-breakdown">
                    <span className="kpi-chip">{stats.moduleCount} mods</span>
                    <span className="kpi-chip">{stats.rootTypeCount} roots</span>
                    <span className="kpi-chip">{stats.memberCount} fields</span>
                  </div>
                </div>

                <div className="kpi-card">
                  <span className="kpi-title">IOC Dispatch Sets</span>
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
                  <span className="kpi-title">SIMD Hints ({rule.toUpperCase()})</span>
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
                placeholder="Search TypeId, Name, Kind, Regime, SIMD Hint…"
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
                SIMD only
              </label>
              <button
                type="button"
                className="ui-btn xs"
                onClick={() => void fetchIr(irSearch)}
                disabled={irLoading || !workspace}
              >
                {irLoading ? "…" : "Query IR"}
              </button>
            </div>

            {/* IR Table + IOC Sets */}
            <div className="ir-scroll-body">
              {!irData ? (
                <div className="empty-state">
                  {irLoading ? "Loading IR tables…" : "Compile or load a workspace to inspect IR."}
                </div>
              ) : (
                <>
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>ID</th>
                        <th>Name</th>
                        <th>Kind</th>
                        <th>Regime</th>
                        <th>Bits</th>
                        <th>Storage</th>
                        <th>SIMD Hint</th>
                      </tr>
                    </thead>
                    <tbody>
                      {filteredIrTypes.map((t) => {
                        const hasSimd =
                          t.simdHint && t.simdHint.toLowerCase() !== "none";
                        return (
                          <tr key={t.typeId}>
                            <td style={{ color: "var(--text-muted)" }}>
                              #{t.typeId}
                            </td>
                            <td>
                              <div style={{ fontWeight: 600 }}>{t.name}</div>
                              <div
                                style={{
                                  fontSize: 9.5,
                                  color: "var(--text-muted)",
                                }}
                              >
                                {t.module}
                                {t.memberCount > 0 ? ` · ${t.memberCount}f` : ""}
                                {t.isExtensible ? " · ext" : ""}
                              </div>
                            </td>
                            <td>{t.kind}</td>
                            <td style={{ color: "var(--text-secondary)" }}>
                              {t.regime}
                            </td>
                            <td>
                              {t.fixedBitWidth > 0
                                ? `${t.fixedBitWidth}b`
                                : t.bitWidth > 0
                                  ? `${t.bitWidth}b`
                                  : "var"}
                            </td>
                            <td>
                              {t.staticCap > 0
                                ? `${t.storage}(${t.staticCap})`
                                : t.storage}
                            </td>
                            <td>
                              <span
                                className={`simd-pill ${hasSimd ? "" : "none"}`}
                              >
                                {t.simdHint || "None"}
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
                            No IR types match filter.
                          </td>
                        </tr>
                      )}
                    </tbody>
                  </table>

                  {/* IOC Dispatch Tables List */}
                  {irData.iocSets.length > 0 && (
                    <div className="ioc-section">
                      <div className="pane-title">
                        IOC Dispatch Tables ({irData.iocSets.length})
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
                              {ioc.count} entries
                              {ioc.extensible ? " · extensible" : " · sealed"}
                            </div>
                            {ioc.sampleKeys.length > 0 && (
                              <div
                                className="ioc-keys"
                                title={ioc.sampleKeys.join(", ")}
                              >
                                Keys: {ioc.sampleKeys.join(", ")}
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
            <div className="empty-state-title">No Generated Rust Yet</div>
            <div>
              Configure storage policy / <code>.vasn-profile</code> on the left
              and click <strong>Generate Rust</strong>.
            </div>
            <button
              type="button"
              className="ui-btn success"
              onClick={() => void handleGenerateRust()}
              disabled={!workspace || generatingRust}
            >
              ⚡ Generate Rust ({rule.toUpperCase()})
            </button>
          </div>
        ) : (
          <>
            {/* Tier Breakdown & Export Controls */}
            <div className="tier-summary-bar">
              <button
                type="button"
                className={`tier-pill tier0 ${tierFilter === "tier0" ? "selected" : ""}`}
                onClick={() =>
                  setTierFilter((f) => (f === "tier0" ? null : "tier0"))
                }
              >
                Tier 0 Table: {rustResult.tier0Count}
              </button>
              <button
                type="button"
                className={`tier-pill tier1 ${tierFilter === "tier1" ? "selected" : ""}`}
                onClick={() =>
                  setTierFilter((f) => (f === "tier1" ? null : "tier1"))
                }
              >
                Tier 1 Partial: {rustResult.tier1Count}
              </button>
              <button
                type="button"
                className={`tier-pill tier2 ${tierFilter === "tier2" ? "selected" : ""}`}
                onClick={() =>
                  setTierFilter((f) => (f === "tier2" ? null : "tier2"))
                }
              >
                Tier 2 HotPath: {rustResult.tier2Count}
              </button>

              <span
                style={{
                  fontFamily: "var(--font-mono)",
                  fontSize: 10.5,
                  color: "var(--text-muted)",
                  marginLeft: 4,
                }}
              >
                {(rustResult.byteLen / 1024).toFixed(1)} KB ·{" "}
                {rustResult.lineCount.toLocaleString()} lines ·{" "}
                {rustResult.structCount} structs · {rustResult.choiceCount} choices
              </span>

              <div style={{ flex: 1 }} />

              <button
                type="button"
                className="ui-btn xs"
                onClick={() => void handleCopyRust()}
              >
                {copiedRust ? "Copied ✓" : "Copy Code"}
              </button>
              <button
                type="button"
                className="ui-btn xs primary"
                onClick={() => setExportOpen((v) => !v)}
              >
                Export .rs
              </button>
            </div>

            {/* Export Path Bar */}
            {exportOpen && (
              <div
                className="pane-toolbar"
                style={{ background: "var(--bg-elevated)" }}
              >
                <span className="ws-label">Output Path</span>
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
                  Write File
                </button>
                <button
                  type="button"
                  className="ui-btn xs"
                  onClick={() => setExportOpen(false)}
                >
                  Cancel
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
                ✓ {exportStatus}
              </div>
            )}

            {/* Per-type Tier Badges */}
            {filteredTypeTiers.length > 0 && (
              <div className="type-tier-strip">
                {filteredTypeTiers.map((tt, i) => (
                  <span
                    key={`${tt.name}-${i}`}
                    className={`type-tier-badge ${tt.tier}`}
                    title={`${tt.name} (${tt.kind}) · ${tt.tier.toUpperCase()} · SIMD: ${tt.simdHint}`}
                  >
                    <span>{tt.name}</span>
                    <span style={{ color: "var(--text-muted)" }}>
                      {tt.tier.toUpperCase()}
                    </span>
                  </span>
                ))}
              </div>
            )}

            {/* Scrollable Generated Rust Code Viewer */}
            <div className="rust-code-wrap">
              <pre className="rust-code-pre">{rustResult.code}</pre>
            </div>
          </>
        )}
      </section>
    </div>
  );
}
