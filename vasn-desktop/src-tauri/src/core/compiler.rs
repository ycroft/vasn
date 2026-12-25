//! IR table inspection, 2-tier SIMD-first hybrid Rust code generation, and `.rs` export.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU64, Ordering};

use vasn_compiler::codegen::rust_common::NameRegistry;
use vasn_compiler::codegen::{
    CodegenPlan, DecisionConfig, ExecTier, FusedBitField, FusedBitKind, LogicalType, ModelConfig,
    OptDelivery, OptDiagnosticKind, RuleIrView, SeqOfDecision, build_data_model, decide_codegen,
};
use vasn_compiler::{
    CodegenConfig, CodegenError, CodegenProfile, CompilerConfig, DEFAULT_ARENA_REF_OPT_BYTES,
    StoragePolicy, UnrollPolicy, generate_rust as compiler_generate_rust, plan_codegen,
};
use vasn_ir::{
    AperRegime, DebugMeta, IocDispatchKind, IocSetId, IrTables, MemberId, NO_PAYLOAD, StorageRepr,
    TypeFlags, TypeId, TypeKind, UperRegime, WideRangeId,
};

use crate::core::dto::{
    ApiError, ApiExportModeDto, ApiResult, BuildProfileDataDto, EncodingRuleDto, ExportRustRequest,
    ExportRustResponse, GenerateRustRequest, GenerateRustResponse, InspectIrRequest,
    IrInspectResponse, IrIocSetDto, IrMemberPreviewDto, IrTypeEntryDto, MemoryStorageModeDto,
    OptimizationSummaryDto, SourceFileDto, TypeTierDto, UnrollTierDto,
};
use crate::core::workspace::{AppState, build_compiler_config, compile_dto_sources};

/// Default and hard maximum row limits for `inspect_ir`.
const DEFAULT_IR_LIMIT: usize = 500;
const MAX_IR_LIMIT: usize = 10_000;

/// Maximum `.rs` export payload size (32 MiB).
const MAX_EXPORT_BYTES: usize = 32 * 1024 * 1024;

/// Monotonic counter ensuring collision-free temporary export filenames.
static EXPORT_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Deduplicates and merges profile roots followed by request roots (preserving order).
fn merge_roots(profile_roots: &[String], req_roots: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in profile_roots.iter().chain(req_roots.iter()) {
        let name = raw.trim();
        if !name.is_empty() && !out.iter().any(|x| x == name) {
            out.push(name.to_owned());
        }
    }
    out
}

/// Resolves structured `BuildProfileDataDto` (or legacy text/storage/cap fallback) into a
/// [`CodegenProfile`] and an optional in-memory [`CompilerConfig`] (only returned when non-default
/// storage policy or path caps require recompiling the workspace IR).
fn resolve_profile_and_compiler_config(
    profile: Option<&BuildProfileDataDto>,
    fallback_text: &str,
    fallback_storage: Option<&str>,
    fallback_caps: &BTreeMap<String, u16>,
) -> ApiResult<(CodegenProfile, Option<CompilerConfig>)> {
    if let Some(p) = profile {
        let roots = merge_roots(&p.codegen.roots, &[]);
        let hot_types = if p.optimization.hot_enabled {
            let mut deduped = Vec::new();
            for raw in &p.optimization.hot_types {
                let name = raw.trim();
                if !name.is_empty() && !deduped.iter().any(|x| x == name) {
                    deduped.push(name.to_owned());
                }
            }
            deduped
        } else {
            Vec::new()
        };

        let cost = p.optimization.cost_model.to_cost_model();
        if let Err(msg) = cost.validate() {
            return Err(ApiError::new("INVALID_PROFILE", msg));
        }

        let codegen_profile = CodegenProfile {
            roots,
            unroll: if p.optimization.simd_auto_unroll {
                UnrollPolicy::Auto
            } else {
                UnrollPolicy::None
            },
            hot_types,
            hot_depth: p.optimization.hot_depth.clamp(1, 32),
            api_export: p.codegen.api_export.into(),
            flatten_protocol_ie: p.codegen.flatten_protocol_ie,
            arena_ref_opt_bytes: DEFAULT_ARENA_REF_OPT_BYTES,
            cost,
        };

        let comp_cfg = match p.memory.mode {
            // Mode 1 (Pool): every SEQUENCE OF / SET OF uses BumpArena slices;
            // NEVER apply saved path_caps or auto_static_threshold when in Pool mode.
            MemoryStorageModeDto::Pool => None,
            // Mode 2 (StaticHybrid): Priority 1 manual path_caps > Priority 2 auto threshold.
            MemoryStorageModeDto::StaticHybrid => {
                let mut clean_caps = BTreeMap::new();
                for (k, &v) in &p.memory.path_caps {
                    let key = k.trim();
                    if !key.is_empty() {
                        clean_caps.insert(key.to_owned(), v.max(1));
                    }
                }
                if p.memory.auto_static_threshold == 0 && clean_caps.is_empty() {
                    None
                } else {
                    Some(CompilerConfig {
                        emit_debug_meta: true,
                        default_storage: StoragePolicy::StaticCap(p.memory.auto_static_threshold),
                        path_caps: clean_caps,
                        ..CompilerConfig::default()
                    })
                }
            }
        };

        return Ok((codegen_profile, comp_cfg));
    }

    let codegen_profile = if fallback_text.trim().is_empty() {
        CodegenProfile::default()
    } else {
        CodegenProfile::parse(fallback_text).map_err(map_codegen_err)?
    };
    let comp_cfg = if fallback_storage.is_some() || !fallback_caps.is_empty() {
        Some(build_compiler_config(fallback_storage, fallback_caps)?)
    } else {
        None
    };
    Ok((codegen_profile, comp_cfg))
}

/// Inspects compiled APER or UPER `vasn-ir` descriptors, IOC dispatch sets, and live dry-run
/// planner decisions for the configured entry roots & build profile.
///
/// When no valid roots are configured yet, returns all schema types with `reachable = false` and
/// an empty `plan_summary` so the user can browse, search, and pick entry roots cleanly.
pub fn inspect_ir(state: &AppState, req: InspectIrRequest) -> ApiResult<IrInspectResponse> {
    let ws = state.get_workspace(&req.workspace_id)?;

    let empty_caps = BTreeMap::new();
    let (hot_profile, custom_comp_cfg) =
        resolve_profile_and_compiler_config(req.profile.as_ref(), "", None, &empty_caps)?;
    let simd_auto_unroll = hot_profile.unroll != UnrollPolicy::None;

    let custom_schema = match custom_comp_cfg.as_ref() {
        Some(cfg) => Some(compile_dto_sources(&ws.sources, cfg)?),
        None => None,
    };

    let tables = match custom_schema.as_ref() {
        Some(s) => s.tables.as_view(),
        None => ws.session.tables(),
    };
    let meta = tables.debug.unwrap_or_else(DebugMeta::empty);

    let configured_roots = merge_roots(&hot_profile.roots, &req.roots);
    let type_count = tables.aper_types.len();
    let known_names: HashSet<&str> = (0..type_count)
        .filter_map(|idx| meta.type_name(TypeId::new(idx as u32)))
        .collect();

    let mut valid_roots = Vec::new();
    let mut unknown_roots = Vec::new();
    for root in &configured_roots {
        if known_names.contains(root.as_str()) {
            valid_roots.push(root.clone());
        } else {
            unknown_roots.push(root.clone());
        }
    }

    let flatten_enabled = hot_profile.flatten_protocol_ie;
    let ir_view = RuleIrView::new(&tables, req.rule.into());
    let mut unknown_hot_types = Vec::new();
    let plan = if valid_roots.is_empty() {
        for hot in &hot_profile.hot_types {
            if !known_names.contains(hot.as_str()) {
                unknown_hot_types.push(hot.clone());
            }
        }
        None
    } else {
        let model_cfg = ModelConfig {
            rule: req.rule.into(),
            roots: valid_roots,
            flatten_protocol_ie: flatten_enabled,
            arena_ref_opt_bytes: hot_profile.arena_ref_opt_bytes,
        };
        let model = build_data_model(&tables, &model_cfg).map_err(map_codegen_err)?;
        let reachable_names: HashSet<&str> = model
            .reachable
            .iter()
            .filter_map(|&tid| meta.type_name(tid))
            .collect();
        let mut valid_hot_types = Vec::new();
        for hot in &hot_profile.hot_types {
            if reachable_names.contains(hot.as_str()) {
                valid_hot_types.push(hot.clone());
            } else {
                unknown_hot_types.push(hot.clone());
            }
        }
        let filtered_cfg = CodegenConfig {
            rule: req.rule.into(),
            roots: Vec::new(),
            profile: CodegenProfile {
                roots: Vec::new(),
                hot_types: valid_hot_types,
                ..hot_profile
            },
            no_std_header: true,
        };
        let decision_cfg = DecisionConfig::from_codegen_config(&filtered_cfg);
        let decisions =
            decide_codegen(&model, &ir_view, &decision_cfg).map_err(map_codegen_err)?;
        Some(CodegenPlan {
            rule: req.rule.into(),
            model,
            decisions,
        })
    };

    let plan_summary = plan
        .as_ref()
        .map(build_optimization_summary)
        .unwrap_or_default();
    let flat_ie_applied =
        plan.is_some() && req.rule == EncodingRuleDto::Aper && flatten_enabled;

    let root_set: HashSet<TypeId> = plan
        .as_ref()
        .map(|p| p.model.roots.iter().copied().collect())
        .unwrap_or_default();
    let reachable_set: HashSet<TypeId> = plan
        .as_ref()
        .map(|p| p.model.reachable.iter().copied().collect())
        .unwrap_or_default();
    let source_locs = build_source_location_index(&ws.sources);
    let suggested_caps = build_suggested_cap_paths(&tables, &ir_view, &meta);

    let query_lower = req
        .query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let limit = req
        .limit
        .unwrap_or(DEFAULT_IR_LIMIT)
        .clamp(1, MAX_IR_LIMIT);

    let mut matched = Vec::new();
    let has_valid_roots = plan.is_some();

    for idx in 0..type_count {
        let tid = TypeId::new(idx as u32);
        let entry = build_ir_type_entry(
            &tables,
            &ir_view,
            &meta,
            plan.as_ref(),
            &root_set,
            &reachable_set,
            &source_locs,
            &suggested_caps,
            tid,
            req.rule,
            simd_auto_unroll,
            has_valid_roots,
        );
        if let Some(ref q) = query_lower {
            let matches = entry.name.to_ascii_lowercase().contains(q)
                || entry.module.to_ascii_lowercase().contains(q)
                || entry.kind.to_ascii_lowercase().contains(q)
                || entry.regime.to_ascii_lowercase().contains(q)
                || entry.storage.to_ascii_lowercase().contains(q)
                || entry
                    .flat_role
                    .as_deref()
                    .is_some_and(|r| r.to_ascii_lowercase().contains(q))
                || entry
                    .active_ops
                    .iter()
                    .any(|op| op.to_ascii_lowercase().contains(q))
                || entry.decision_reason.to_ascii_lowercase().contains(q)
                || entry
                    .blocked_reason
                    .as_deref()
                    .is_some_and(|r| r.to_ascii_lowercase().contains(q))
                || entry
                    .suggested_cap_path
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains(q));
            if !matches {
                continue;
            }
        }
        matched.push(entry);
    }

    if let Some(ref q) = query_lower {
        matched.sort_by_key(|e| {
            let name_l = e.name.to_ascii_lowercase();
            let rank = if name_l == *q {
                0u8
            } else if name_l.starts_with(q) {
                1u8
            } else if name_l.contains(q) {
                2u8
            } else {
                3u8
            };
            (rank, !e.is_root, !e.reachable, e.is_flat_suppressed, e.type_id)
        });
    } else {
        matched.sort_by_key(|e| (!e.is_root, !e.reachable, e.is_flat_suppressed, e.type_id));
    }

    let total_types = matched.len();
    matched.truncate(limit);

    let ioc_sets = build_ioc_set_entries(&tables, &ir_view, &meta);

    Ok(IrInspectResponse {
        rule: req.rule,
        total_types,
        types: matched,
        ioc_sets,
        plan_summary,
        configured_roots,
        unknown_roots,
        unknown_hot_types,
        flat_ie_applied,
    })
}

/// Runs the 2-tier SIMD-first hybrid planner and emits `#![no_std]` APER or UPER Rust source code.
pub fn generate_rust(state: &AppState, req: GenerateRustRequest) -> ApiResult<GenerateRustResponse> {
    let ws = state.get_workspace(&req.workspace_id)?;

    let (profile, custom_comp_cfg) = resolve_profile_and_compiler_config(
        req.profile.as_ref(),
        &req.profile_text,
        req.storage_policy.as_deref(),
        &req.path_caps,
    )?;

    let configured_roots = merge_roots(&profile.roots, &req.roots);
    if configured_roots.is_empty() {
        return Err(ApiError::new(
            "NO_ROOTS_CONFIGURED",
            "at least one entry root ASN.1 type must be configured before generating Rust code",
        ));
    }

    let api_export = ApiExportModeDto::from(profile.api_export);
    let config = CodegenConfig {
        rule: req.rule.into(),
        roots: configured_roots.clone(),
        profile: CodegenProfile {
            roots: Vec::new(),
            ..profile
        },
        no_std_header: true,
    };

    // Recompile in-memory if custom storage policy or path caps were supplied for this codegen run.
    let custom_schema = match custom_comp_cfg.as_ref() {
        Some(cfg) => Some(compile_dto_sources(&ws.sources, cfg)?),
        None => None,
    };

    let tables = match custom_schema.as_ref() {
        Some(s) => s.tables.as_view(),
        None => ws.session.tables(),
    };
    let meta = tables.debug.unwrap_or_else(DebugMeta::empty);
    let ir_view = RuleIrView::new(&tables, config.rule);

    let plan = plan_codegen(&tables, &config).map_err(map_codegen_err)?;
    let generated = compiler_generate_rust(&tables, &config).map_err(map_codegen_err)?;
    let summary = build_optimization_summary(&plan);
    let flat_ie_applied =
        req.rule == EncodingRuleDto::Aper && config.profile.flatten_protocol_ie;
    let root_set: HashSet<TypeId> = plan.model.roots.iter().copied().collect();
    let names = NameRegistry::build(&ir_view, &plan.model);
    let code_lines = build_code_line_index(&generated.source);

    let mut type_tiers = Vec::new();
    for &tid in &plan.model.reachable {
        if plan.model.is_flat_suppressed(tid) || !plan.model.is_nominal(tid) {
            continue;
        }
        let name = meta
            .type_name(tid)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Type{}", tid.as_u32()));
        let kind_opt = match req.rule {
            EncodingRuleDto::Aper => tables.aper_type(tid).and_then(|d| d.type_kind()),
            EncodingRuleDto::Uper => tables.uper_type(tid).and_then(|d| d.type_kind()),
        };
        let rust_name = names.type_name(tid);
        let code_line = code_lines.get(rust_name).copied();
        let active_ops = collect_active_ops(&ir_view, &plan, tid);
        let flat_role = flat_role_of(&plan, tid).map(str::to_owned);

        type_tiers.push(TypeTierDto {
            type_id: tid.as_u32(),
            name,
            kind: kind_opt.map(type_kind_name).unwrap_or("Unknown").to_owned(),
            tier: UnrollTierDto::from(plan.decisions.tier_of(tid)),
            is_simd: plan.decisions.is_auto_unrolled(tid),
            is_hot: plan.decisions.is_hot(tid),
            is_root: root_set.contains(&tid),
            is_api_exported: plan.decisions.is_api_exported(tid),
            flat_role,
            active_ops,
            code_line,
        });
    }

    let byte_len = generated.source.len();
    let line_count = generated.source.lines().count();

    Ok(GenerateRustResponse {
        code: generated.source,
        byte_len,
        line_count,
        rule: req.rule,
        configured_roots,
        api_export,
        flat_ie_applied,
        total_types: generated.stats.emitted_types,
        struct_count: generated.stats.emitted_structs,
        choice_count: generated.stats.emitted_choices,
        table_count: generated.stats.table_count,
        unrolled_count: generated.stats.unrolled_count,
        simd_unrolled_count: generated.stats.auto_unrolled_count,
        hot_unrolled_count: generated.stats.hot_unrolled_count,
        type_tiers,
        summary,
    })
}

/// Validates and writes generated Rust source code to a `.rs` file on disk.
pub fn export_rust_file(req: ExportRustRequest) -> ApiResult<ExportRustResponse> {
    let trimmed = req.path.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new("INVALID_PATH", "export path cannot be empty"));
    }
    if trimmed.contains('\0') {
        return Err(ApiError::new(
            "INVALID_PATH",
            "export path must not contain NUL bytes",
        ));
    }
    if req.content.len() > MAX_EXPORT_BYTES {
        return Err(ApiError::new(
            "PAYLOAD_TOO_LARGE",
            "generated Rust file exceeds 32 MiB export cap",
        ));
    }

    let target = Path::new(trimmed);
    if target
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(ApiError::new(
            "INVALID_PATH",
            format!("export path must not contain `..`: `{trimmed}`"),
        ));
    }

    let is_rs = target
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"));
    if !is_rs {
        return Err(ApiError::new(
            "INVALID_PATH",
            format!("export path must end with `.rs`: `{trimmed}`"),
        ));
    }

    // Reject symlinks and non-regular files at the target path (never follow symlinks).
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(ApiError::new(
                    "INVALID_PATH",
                    format!("export target must be a regular file (not symlink or directory): `{trimmed}`"),
                ));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(ApiError::with_detail(
                "IO_ERROR",
                format!("failed to inspect export target `{trimmed}`"),
                e.to_string(),
            ));
        }
    }

    let parent = target.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(ApiError::new(
                    "INVALID_PATH",
                    format!("parent directory must not be a symlink: `{}`", dir.display()),
                ));
            }
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(ApiError::new(
                    "INVALID_PATH",
                    format!("parent path is not a directory: `{}`", dir.display()),
                ));
            }
            Err(_) => {
                return Err(ApiError::new(
                    "INVALID_PATH",
                    format!("parent directory does not exist: `{}`", dir.display()),
                ));
            }
        }
    }

    // Create a unique temporary file atomically (`create_new(true)` refuses symlinks & collisions).
    let seq = EXPORT_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.vasn-tmp-{}-{seq}",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("codec.rs"),
        std::process::id(),
    );
    let tmp_path = match parent {
        Some(dir) => dir.join(tmp_name),
        None => Path::new(&tmp_name).to_path_buf(),
    };

    let mut tmp_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!("failed to create temporary file `{}`", tmp_path.display()),
                e.to_string(),
            )
        })?;

    if let Err(e) = tmp_file.write_all(req.content.as_bytes()).and_then(|()| tmp_file.flush()) {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(ApiError::with_detail(
            "IO_ERROR",
            format!("failed to write temporary file `{}`", tmp_path.display()),
            e.to_string(),
        ));
    }
    drop(tmp_file);

    if let Err(e) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ApiError::with_detail(
            "IO_ERROR",
            format!("failed to move exported file to `{}`", target.display()),
            e.to_string(),
        ));
    }

    Ok(ExportRustResponse {
        saved_path: target.display().to_string(),
        bytes_written: req.content.len(),
    })
}

fn run_is_cross_layer(fields: &[FusedBitField]) -> bool {
    fields
        .iter()
        .any(|f| matches!(f.kind, FusedBitKind::NestedSeq { .. }))
}

fn flat_role_of(plan: &CodegenPlan, tid: TypeId) -> Option<&'static str> {
    match plan.model.logical_type(tid)? {
        LogicalType::FlatPduEnvelope(_) => Some("FlatPduEnvelope"),
        LogicalType::FlatChoiceExt(_) => Some("FlatChoiceExt"),
        LogicalType::FlatIeContainer(c) => Some(if c.is_ext_container {
            "FlatExtContainer"
        } else {
            "FlatContainer"
        }),
        LogicalType::FlatEmptyExt => Some("FlatEmptyExt"),
        LogicalType::FlatSingleIeList(_) => Some("FlatSingleIeList"),
        _ => None,
    }
}

fn build_optimization_summary(plan: &CodegenPlan) -> OptimizationSummaryDto {
    let mut summary = OptimizationSummaryDto::default();
    let root_set: HashSet<TypeId> = plan.model.roots.iter().copied().collect();

    for &tid in &plan.model.reachable {
        if plan.model.is_flat_suppressed(tid) {
            continue;
        }
        let is_nom = plan.model.is_nominal(tid);
        if is_nom {
            summary.total_nominal_types += 1;
            match plan.decisions.tier_of(tid) {
                ExecTier::TableVm | ExecTier::ColdGen => {
                    summary.table_count += 1;
                }
                ExecTier::Unrolled => {
                    summary.unrolled_count += 1;
                    match (
                        plan.decisions.is_auto_unrolled(tid),
                        plan.decisions.is_hot(tid),
                    ) {
                        (true, true) => summary.hot_and_simd_count += 1,
                        (true, false) => summary.simd_only_count += 1,
                        (false, true) => summary.hot_only_count += 1,
                        (false, false) => {}
                    }
                }
            }
        }
        if (is_nom || root_set.contains(&tid)) && plan.decisions.is_api_exported(tid) {
            summary.api_exported_count += 1;
        }
    }

    let fstats = plan.model.flat_stats();
    summary.flat_container_count = fstats.container_count;
    summary.flat_ext_container_count = fstats.ext_container_count;
    summary.flat_empty_ext_count = fstats.empty_ext_count;
    summary.flat_choice_ext_count = fstats.choice_ext_count;
    summary.flat_pdu_envelope_count = fstats.pdu_envelope_count;
    summary.flat_single_ie_list_count = fstats.single_ie_list_count;
    summary.flat_suppressed_count = fstats.suppressed_count;

    summary.batch_int_count = plan
        .decisions
        .seq_of_decisions()
        .filter(|(_, d)| matches!(d, SeqOfDecision::BatchInt(_)))
        .count();

    for td in plan.decisions.types.values() {
        for run in td.fused_bit_windows() {
            summary.fixed_bit_window_count += 1;
            if run_is_cross_layer(&run.fields) {
                summary.cross_layer_window_count += 1;
            }
        }
        summary.sparse_preamble_count += td.sparse_preambles().count();
    }
    summary.batch_struct_count = plan
        .decisions
        .seq_of_decisions()
        .filter(|(_, d)| matches!(d, SeqOfDecision::BatchStruct(_)))
        .count();

    let mut blocked_anchors = BTreeSet::new();
    for m in plan.decisions.diagnostics() {
        if m.delivery == OptDelivery::CodegenOnly
            && !m.required_unroll.is_empty()
            && !m.passes_cold_gain_gate
            && plan.decisions.tier_of(m.anchor) != ExecTier::Unrolled
        {
            blocked_anchors.insert(m.anchor);
        }
    }
    summary.blocked_simd_count = blocked_anchors.len();

    summary
}

fn collect_active_ops(
    ir: &RuleIrView<'_>,
    plan: &CodegenPlan,
    tid: TypeId,
) -> Vec<String> {
    let mut ops = Vec::new();
    if let Some(td) = plan.decisions.decision(tid) {
        if td.fused_bit_windows().next().is_some() {
            ops.push("FixedBitWindow".to_owned());
            if td
                .fused_bit_windows()
                .any(|run| run_is_cross_layer(&run.fields))
            {
                ops.push("CrossLayerWindow".to_owned());
            }
        } else if td.tier == ExecTier::TableVm && !td.table_bit_windows().is_empty() {
            ops.push("TableBitWindow".to_owned());
        }
        if matches!(
            plan.decisions.seq_of_decision(ir, tid),
            SeqOfDecision::BatchStruct(_)
        ) || td.emit_bit_window_methods().is_some()
        {
            ops.push("BatchStruct".to_owned());
        }
        if td.sparse_preambles().next().is_some() {
            ops.push("SparsePreamble".to_owned());
        }
    } else if matches!(
        plan.decisions.seq_of_decision(ir, tid),
        SeqOfDecision::BatchStruct(_)
    ) {
        ops.push("BatchStruct".to_owned());
    }
    match plan.decisions.seq_of_decision(ir, tid) {
        SeqOfDecision::BatchBool(_) => ops.push("BatchBool".to_owned()),
        SeqOfDecision::BatchInt(_) => ops.push("BatchInt".to_owned()),
        _ => {}
    }
    ops
}

fn build_blocked_reason(
    plan: &CodegenPlan,
    tid: TypeId,
    simd_auto_unroll: bool,
) -> Option<String> {
    if plan.decisions.tier_of(tid) == ExecTier::Unrolled {
        return None;
    }
    let mut parts = Vec::new();
    for m in plan.decisions.diagnostics() {
        if m.anchor != tid || m.delivery != OptDelivery::CodegenOnly || m.required_unroll.is_empty()
        {
            continue;
        }
        let suffix = if !m.passes_cold_gain_gate {
            "below auto-unroll gain gate"
        } else if !simd_auto_unroll {
            "disabled (simd_auto_unroll = false)"
        } else {
            continue;
        };
        let desc = match &m.kind {
            OptDiagnosticKind::FixedBitWindow {
                fused_fields,
                fused_leaf_fields,
                saved_reads,
                root_cnt,
                is_cross_layer,
                ..
            } => {
                let read_word = if *saved_reads == 1 { "read" } else { "reads" };
                if *is_cross_layer {
                    format!(
                        "FixedBitWindow (cross-layer): {fused_fields}/{root_cnt} fields ({fused_leaf_fields} leaves, saved {saved_reads} {read_word}), {suffix}"
                    )
                } else {
                    format!(
                        "FixedBitWindow: {fused_fields}/{root_cnt} fields (saved {saved_reads} {read_word}), {suffix}"
                    )
                }
            }
            OptDiagnosticKind::BatchStruct { stride_bits, .. } => {
                format!("BatchStruct ({stride_bits}-bit stride): {suffix}")
            }
            OptDiagnosticKind::SparsePreamble {
                covered_fields,
                opt_count,
                root_cnt,
                ..
            } => {
                format!(
                    "SparsePreamble: {covered_fields}/{root_cnt} fields ({opt_count} opt bits), {suffix}"
                )
            }
            _ => continue,
        };
        parts.push(desc);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}

#[allow(clippy::too_many_arguments)]
fn build_decision_reason(
    has_valid_roots: bool,
    reachable: bool,
    is_flat_suppressed: bool,
    flat_role: Option<&str>,
    tier: UnrollTierDto,
    is_simd: bool,
    is_hot: bool,
    active_ops: &[String],
    blocked_reason: Option<&str>,
) -> String {
    if !has_valid_roots {
        return "No entry roots configured".to_owned();
    }
    if !reachable {
        return "Unreachable from configured roots".to_owned();
    }
    if is_flat_suppressed {
        return "Suppressed by 3GPP ProtocolIE flattening".to_owned();
    }
    let mut tags: Vec<&str> = Vec::new();
    if let Some(role) = flat_role {
        tags.push(role);
    }
    for op in active_ops {
        tags.push(op.as_str());
    }
    match tier {
        UnrollTierDto::Unrolled => {
            let base = match (is_hot, is_simd) {
                (true, true) => "Hot + SIMD Unrolled",
                (false, true) => "SIMD Auto-Unrolled",
                (true, false) => "Hot-path Unrolled",
                (false, false) => "Unrolled",
            };
            if tags.is_empty() {
                base.to_owned()
            } else {
                format!("{base} ({})", tags.join(", "))
            }
        }
        UnrollTierDto::Table => {
            if let Some(reason) = blocked_reason {
                if reason.contains("simd_auto_unroll = false") {
                    "Table (SIMD auto-unroll disabled)".to_owned()
                } else {
                    "Table (SIMD candidate below gain gate)".to_owned()
                }
            } else if !tags.is_empty() {
                format!("Table ({})", tags.join(", "))
            } else {
                "Table (compact IR engine)".to_owned()
            }
        }
    }
}

struct SourceLocationIndex {
    by_module_and_name: HashMap<(String, String), (String, usize)>,
    by_name: HashMap<String, (String, usize)>,
}

impl SourceLocationIndex {
    fn get(&self, module: &str, name: &str) -> Option<&(String, usize)> {
        if !module.is_empty()
            && let Some(hit) = self
                .by_module_and_name
                .get(&(module.to_owned(), name.to_owned()))
        {
            return Some(hit);
        }
        self.by_name.get(name)
    }
}

fn is_asn_type_ref(tok: &str) -> bool {
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase()
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !matches!(
            tok,
            "DEFINITIONS"
                | "BEGIN"
                | "END"
                | "IMPORTS"
                | "EXPORTS"
                | "FROM"
                | "AUTOMATIC"
                | "IMPLICIT"
                | "EXPLICIT"
                | "TAGS"
        )
}

fn strip_asn_line_comments(line: &str, block_depth: &mut usize) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if *block_depth > 0 {
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                *block_depth += 1;
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                *block_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            *block_depth += 1;
            out.push(' ');
            i += 2;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'-' {
            // ASN.1 `--` ends at another `--` on the same line or at end of line.
            i += 2;
            while i < bytes.len() {
                if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'-' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if let Some(ch) = line[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn build_source_location_index(sources: &[SourceFileDto]) -> SourceLocationIndex {
    let mut by_module_and_name: HashMap<(String, String), (String, usize)> = HashMap::new();
    let mut by_name: HashMap<String, (String, usize)> = HashMap::new();

    for src in sources {
        let mut block_depth = 0usize;
        let mut current_module: Option<String> = None;

        for (idx, raw_line) in src.content.lines().enumerate() {
            let line_no = idx + 1;
            let clean = strip_asn_line_comments(raw_line, &mut block_depth);
            let trimmed = clean.trim();
            if trimmed.is_empty() {
                continue;
            }

            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            if let Some(def_pos) = tokens.iter().position(|&t| t == "DEFINITIONS")
                && def_pos > 0
            {
                let mut i = def_pos;
                while i > 0 {
                    i -= 1;
                    let candidate = tokens[i].trim_matches(|c: char| c == '{' || c == '}' || c == ';');
                    if candidate == "}" || candidate.ends_with('}') {
                        while i > 0 && !tokens[i].contains('{') {
                            i -= 1;
                        }
                        continue;
                    }
                    if is_asn_type_ref(candidate) {
                        current_module = Some(candidate.to_owned());
                        break;
                    }
                }
                continue;
            }

            if let Some(assign_pos) = trimmed.find("::=") {
                let before = trimmed[..assign_pos].trim();
                if before.is_empty() || before.contains("DEFINITIONS") {
                    continue;
                }
                let lhs_tokens: Vec<&str> = before.split_whitespace().collect();
                let Some(&first_tok) = lhs_tokens.first() else {
                    continue;
                };
                if !is_asn_type_ref(first_tok) {
                    continue;
                }
                // Accept `TypeName ::=` and parameterized `TypeName { ... } ::=`,
                // while rejecting value assignments (`foo TypeName ::=`) or class bindings.
                let is_type_def = lhs_tokens.len() == 1
                    || lhs_tokens.get(1).is_some_and(|t| t.starts_with('{'));
                if !is_type_def {
                    continue;
                }
                if let Some(ref m) = current_module {
                    by_module_and_name
                        .entry((m.clone(), first_tok.to_owned()))
                        .or_insert_with(|| (src.filename.clone(), line_no));
                }
                by_name
                    .entry(first_tok.to_owned())
                    .or_insert_with(|| (src.filename.clone(), line_no));
            }
        }
    }

    SourceLocationIndex {
        by_module_and_name,
        by_name,
    }
}

fn build_suggested_cap_paths(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    meta: &DebugMeta<'_>,
) -> HashMap<TypeId, String> {
    let root_set: HashSet<TypeId> = tables.root_types.iter().copied().collect();
    let mut parent_member_map: HashMap<TypeId, String> = HashMap::new();

    for (idx, desc) in tables.aper_types.iter().enumerate() {
        if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set)) {
            continue;
        }
        if desc.payload_start == NO_PAYLOAD {
            continue;
        }
        let parent_tid = TypeId::new(idx as u32);
        let Some(parent_name) = meta.type_name(parent_tid) else {
            continue;
        };
        if parent_name.is_empty() || parent_name.starts_with('<') {
            continue;
        }
        let start = desc.payload_start as usize;
        let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
        let end = start.saturating_add(total).min(tables.members.len());
        for (offset, m) in tables.members[start..end].iter().enumerate() {
            if !m.type_id.is_valid() {
                continue;
            }
            let resolved = ir.resolve_alias(m.type_id);
            let is_seq_of = tables
                .aper_type(resolved)
                .is_some_and(|d| matches!(d.type_kind(), Some(TypeKind::SequenceOf | TypeKind::SetOf)));
            if !is_seq_of {
                continue;
            }
            let mid = MemberId::new((start + offset) as u32);
            if let Some(mname) = meta.member_name(mid)
                && !mname.is_empty()
            {
                let path = format!("{parent_name}.{mname}");
                parent_member_map
                    .entry(m.type_id)
                    .or_insert_with(|| path.clone());
                if resolved != m.type_id {
                    parent_member_map.entry(resolved).or_insert(path);
                }
            }
        }
    }

    let mut out = HashMap::new();
    for (idx, desc) in tables.aper_types.iter().enumerate() {
        if !matches!(desc.type_kind(), Some(TypeKind::SequenceOf | TypeKind::SetOf)) {
            continue;
        }
        let tid = TypeId::new(idx as u32);
        let raw_name = meta.type_name(tid).unwrap_or("");
        let clean_name = (!raw_name.is_empty() && !raw_name.starts_with('<')).then_some(raw_name);
        let chosen = if root_set.contains(&tid) {
            clean_name
                .map(str::to_owned)
                .or_else(|| parent_member_map.get(&tid).cloned())
        } else if let Some(n) = clean_name.filter(|s| s.contains('.')) {
            Some(n.to_owned())
        } else if let Some(derived) = parent_member_map.get(&tid) {
            Some(derived.clone())
        } else {
            clean_name.map(str::to_owned)
        };
        if let Some(path) = chosen {
            out.insert(tid, path);
        }
    }
    out
}

fn build_member_previews(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    meta: &DebugMeta<'_>,
    plan: Option<&CodegenPlan>,
    tid: TypeId,
    rule: EncodingRuleDto,
    reachable: bool,
) -> Vec<IrMemberPreviewDto> {
    let Some(aper_desc) = tables.aper_type(tid) else {
        return Vec::new();
    };
    if !matches!(
        aper_desc.type_kind(),
        Some(TypeKind::Sequence | TypeKind::Set | TypeKind::Choice)
    ) || aper_desc.payload_start == NO_PAYLOAD
    {
        return Vec::new();
    }

    let start = aper_desc.payload_start as usize;
    let total = usize::from(aper_desc.payload_count) + usize::from(aper_desc.ext_count);
    let end = start.saturating_add(total).min(tables.members.len());
    let fused_runs: Vec<_> = match (plan, reachable) {
        (Some(p), true) => p
            .decisions
            .decision(tid)
            .map(|d| d.fused_bit_windows().collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let sparse_runs: Vec<_> = match (plan, reachable) {
        (Some(p), true) => p
            .decisions
            .decision(tid)
            .map(|d| d.sparse_preambles().collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };

    let mut members = Vec::with_capacity(end.saturating_sub(start));
    for (offset, m) in tables.members[start..end].iter().enumerate() {
        let mid = MemberId::new((start + offset) as u32);
        let name = meta
            .member_name(mid)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("field_{offset}"));
        let type_name = meta
            .type_name(m.type_id)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("<anon:{}>", m.type_id.as_u32()));
        let concrete = ir.resolve_alias(m.type_id);
        let (kind_opt, fixed_bits) = match rule {
            EncodingRuleDto::Aper => tables
                .aper_type(concrete)
                .map(|d| (d.type_kind(), d.fixed_bit_width))
                .unwrap_or((None, 0)),
            EncodingRuleDto::Uper => tables
                .uper_type(concrete)
                .map(|d| (d.type_kind(), d.fixed_bit_width))
                .unwrap_or((None, 0)),
        };

        let mut op_tag = None;
        for (run_idx, run) in fused_runs.iter().enumerate() {
            if run.fields.iter().any(|f| f.member_offset == offset) {
                op_tag = Some(format!("FixedBitWindow #{}", run_idx + 1));
                break;
            }
        }
        if op_tag.is_none() {
            for (run_idx, srun) in sparse_runs.iter().enumerate() {
                if offset >= srun.member_start && offset < srun.member_start + srun.member_count {
                    op_tag = Some(if sparse_runs.len() > 1 {
                        format!("SparsePreamble #{}", run_idx + 1)
                    } else {
                        "SparsePreamble".to_owned()
                    });
                    break;
                }
            }
        }

        members.push(IrMemberPreviewDto {
            name,
            type_name,
            kind: kind_opt.map(type_kind_name).unwrap_or("Unknown").to_owned(),
            optional: m.has_preamble_bit(),
            is_extension: m.is_extension(),
            fixed_bits,
            op_tag,
        });
    }
    members
}

fn build_code_line_index(source: &str) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for (idx, line) in source.lines().enumerate() {
        let trimmed = line.trim_start();
        let rest = trimmed
            .strip_prefix("pub struct ")
            .or_else(|| trimmed.strip_prefix("pub enum "))
            .or_else(|| trimmed.strip_prefix("pub type "));
        if let Some(after) = rest {
            let ident: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !ident.is_empty() {
                map.entry(ident).or_insert(idx + 1);
            }
        }
    }
    map
}

#[allow(clippy::too_many_arguments)]
fn build_ir_type_entry(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    meta: &DebugMeta<'_>,
    plan: Option<&CodegenPlan>,
    root_set: &HashSet<TypeId>,
    reachable_set: &HashSet<TypeId>,
    source_locs: &SourceLocationIndex,
    suggested_caps: &HashMap<TypeId, String>,
    tid: TypeId,
    rule: EncodingRuleDto,
    simd_auto_unroll: bool,
    has_valid_roots: bool,
) -> IrTypeEntryDto {
    let module = meta.type_module(tid).unwrap_or("").to_owned();
    let name = meta
        .type_name(tid)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("<anon:{}>", tid.as_u32()));
    let reachable = reachable_set.contains(&tid);
    let is_root = root_set.contains(&tid);
    let is_flat_suppressed =
        reachable && plan.is_some_and(|p| p.model.is_flat_suppressed(tid));
    let flat_role = if reachable && !is_flat_suppressed {
        plan.and_then(|p| flat_role_of(p, tid)).map(str::to_owned)
    } else {
        None
    };
    let is_api_exported = reachable
        && !is_flat_suppressed
        && plan.is_some_and(|p| p.decisions.is_api_exported(tid));
    let tier = match (plan, reachable && !is_flat_suppressed) {
        (Some(p), true) => UnrollTierDto::from(p.decisions.tier_of(tid)),
        _ => UnrollTierDto::Table,
    };
    let is_simd = reachable
        && !is_flat_suppressed
        && plan.is_some_and(|p| p.decisions.is_auto_unrolled(tid));
    let is_hot = reachable
        && !is_flat_suppressed
        && plan.is_some_and(|p| p.decisions.is_hot(tid));
    let active_ops = match (plan, reachable && !is_flat_suppressed) {
        (Some(p), true) => collect_active_ops(ir, p, tid),
        _ => Vec::new(),
    };
    let blocked_reason = match (plan, reachable && !is_flat_suppressed) {
        (Some(p), true) => build_blocked_reason(p, tid, simd_auto_unroll),
        _ => None,
    };
    let decision_reason = build_decision_reason(
        has_valid_roots,
        reachable,
        is_flat_suppressed,
        flat_role.as_deref(),
        tier,
        is_simd,
        is_hot,
        &active_ops,
        blocked_reason.as_deref(),
    );
    let suggested_cap_path = suggested_caps.get(&tid).cloned();
    let (source_file, source_line) = match source_locs.get(&module, &name) {
        Some((file, line)) => (Some(file.clone()), Some(*line)),
        None => (None, None),
    };
    let members = build_member_previews(tables, ir, meta, plan, tid, rule, reachable);

    match rule {
        EncodingRuleDto::Aper => {
            let d = tables.aper_types[tid.index()];
            let kind = d.type_kind();
            let regime = d.regime();
            let (lb, ub) = format_bounds(
                tables,
                kind,
                d.flags,
                d.lb_or_aux,
                d.range_or_ub,
                d.payload_start,
                matches!(regime, Some(AperRegime::SemiConstrained)),
                matches!(regime, Some(AperRegime::Unconstrained)),
            );
            let member_count = count_members(kind, d.payload_count, d.ext_count);
            let ioc_set_id = if kind == Some(TypeKind::OpenType) && d.payload_start != NO_PAYLOAD {
                Some(d.payload_start)
            } else {
                None
            };
            IrTypeEntryDto {
                type_id: tid.as_u32(),
                module,
                name,
                kind: kind.map(type_kind_name).unwrap_or("Unknown").to_owned(),
                regime: regime.map(aper_regime_name).unwrap_or("Unknown").to_owned(),
                bit_width: d.bit_width,
                fixed_bit_width: d.fixed_bit_width,
                lb,
                ub,
                storage: d.storage().map(storage_repr_name).unwrap_or("Unknown").to_owned(),
                static_cap: d.static_cap,
                preamble_bits: d.preamble_bits,
                is_extensible: d.is_extensible(),
                member_count,
                ioc_set_id,
                reachable,
                tier,
                is_simd,
                is_hot,
                is_root,
                is_api_exported,
                is_flat_suppressed,
                flat_role,
                active_ops,
                blocked_reason,
                decision_reason,
                suggested_cap_path,
                source_file,
                source_line,
                members,
            }
        }
        EncodingRuleDto::Uper => {
            let d = tables.uper_types[tid.index()];
            let kind = d.type_kind();
            let regime = d.regime();
            let (lb, ub) = format_bounds(
                tables,
                kind,
                d.flags,
                d.lb_or_aux,
                d.range_or_ub,
                d.payload_start,
                matches!(regime, Some(UperRegime::SemiConstrained)),
                matches!(regime, Some(UperRegime::Unconstrained)),
            );
            let member_count = count_members(kind, d.payload_count, d.ext_count);
            let ioc_set_id = if kind == Some(TypeKind::OpenType) && d.payload_start != NO_PAYLOAD {
                Some(d.payload_start)
            } else {
                None
            };
            IrTypeEntryDto {
                type_id: tid.as_u32(),
                module,
                name,
                kind: kind.map(type_kind_name).unwrap_or("Unknown").to_owned(),
                regime: regime.map(uper_regime_name).unwrap_or("Unknown").to_owned(),
                bit_width: d.bit_width,
                fixed_bit_width: d.fixed_bit_width,
                lb,
                ub,
                storage: d.storage().map(storage_repr_name).unwrap_or("Unknown").to_owned(),
                static_cap: d.static_cap,
                preamble_bits: d.preamble_bits,
                is_extensible: d.is_extensible(),
                member_count,
                ioc_set_id,
                reachable,
                tier,
                is_simd,
                is_hot,
                is_root,
                is_api_exported,
                is_flat_suppressed,
                flat_role,
                active_ops,
                blocked_reason,
                decision_reason,
                suggested_cap_path,
                source_file,
                source_line,
                members,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn format_bounds(
    tables: &IrTables<'_>,
    kind: Option<TypeKind>,
    flags: u8,
    lb_or_aux: i64,
    range_or_ub: u32,
    payload_start: u32,
    is_semi: bool,
    is_unconstrained: bool,
) -> (String, String) {
    match kind {
        Some(TypeKind::Integer) => {
            if payload_start != NO_PAYLOAD
                && let Some(wr) = tables.wide_range(WideRangeId::new(payload_start))
            {
                return (wr.lb.to_string(), wr.ub.to_string());
            }
            if is_unconstrained {
                ("MIN".to_owned(), "MAX".to_owned())
            } else if is_semi {
                (lb_or_aux.to_string(), "MAX".to_owned())
            } else if range_or_ub != u32::MAX && range_or_ub > 0 {
                let ub = i128::from(lb_or_aux) + i128::from(range_or_ub) - 1;
                (lb_or_aux.to_string(), ub.to_string())
            } else {
                ("MIN".to_owned(), "MAX".to_owned())
            }
        }
        Some(
            TypeKind::SequenceOf
            | TypeKind::SetOf
            | TypeKind::BitString
            | TypeKind::OctetString
            | TypeKind::NumericString
            | TypeKind::PrintableString
            | TypeKind::VisibleString
            | TypeKind::IA5String
            | TypeKind::BmpString
            | TypeKind::UniversalString
            | TypeKind::Utf8String
            | TypeKind::OtherString,
        ) => {
            if TypeFlags::has(flags, TypeFlags::HAS_SIZE_CONSTRAINT) {
                let lb = lb_or_aux.to_string();
                let ub = if range_or_ub == u32::MAX {
                    "MAX".to_owned()
                } else {
                    range_or_ub.to_string()
                };
                (lb, ub)
            } else {
                ("-".to_owned(), "-".to_owned())
            }
        }
        _ => ("-".to_owned(), "-".to_owned()),
    }
}

fn count_members(kind: Option<TypeKind>, payload_count: u16, ext_count: u16) -> u32 {
    match kind {
        Some(TypeKind::Sequence | TypeKind::Set | TypeKind::Choice | TypeKind::Enumerated) => {
            u32::from(payload_count) + u32::from(ext_count)
        }
        _ => 0,
    }
}

fn build_ioc_set_entries(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    meta: &DebugMeta<'_>,
) -> Vec<IrIocSetDto> {
    tables
        .ioc
        .sets
        .iter()
        .enumerate()
        .map(|(idx, set)| {
            let sid = IocSetId::new(idx as u32);
            let name = meta
                .ioc_set_name(sid)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("IocSet#{idx}"));
            let dispatch_kind = set
                .dispatch_kind()
                .map(ioc_kind_name)
                .unwrap_or("Unknown")
                .to_owned();
            let entries = ir.ioc_entries(sid);
            let sample_keys = entries
                .iter()
                .take(8)
                .map(|&(k, tid)| {
                    let tname = meta.type_name(tid).unwrap_or("?");
                    format!("{k} -> {tname}")
                })
                .collect();
            IrIocSetDto {
                id: idx as u32,
                name,
                dispatch_kind,
                count: entries.len() as u32,
                extensible: set.is_extensible(),
                sample_keys,
            }
        })
        .collect()
}

fn type_kind_name(k: TypeKind) -> &'static str {
    match k {
        TypeKind::Boolean => "Boolean",
        TypeKind::Integer => "Integer",
        TypeKind::Enumerated => "Enumerated",
        TypeKind::BitString => "BitString",
        TypeKind::OctetString => "OctetString",
        TypeKind::Null => "Null",
        TypeKind::ObjectIdentifier => "ObjectIdentifier",
        TypeKind::RelativeOid => "RelativeOid",
        TypeKind::Sequence => "Sequence",
        TypeKind::Set => "Set",
        TypeKind::SequenceOf => "SequenceOf",
        TypeKind::SetOf => "SetOf",
        TypeKind::Choice => "Choice",
        TypeKind::OpenType => "OpenType",
        TypeKind::NumericString => "NumericString",
        TypeKind::PrintableString => "PrintableString",
        TypeKind::VisibleString => "VisibleString",
        TypeKind::IA5String => "IA5String",
        TypeKind::BmpString => "BmpString",
        TypeKind::UniversalString => "UniversalString",
        TypeKind::Utf8String => "Utf8String",
        TypeKind::OtherString => "OtherString",
        TypeKind::Real => "Real",
        TypeKind::External => "External",
        TypeKind::Alias => "Alias",
    }
}

fn aper_regime_name(r: AperRegime) -> &'static str {
    match r {
        AperRegime::None => "None",
        AperRegime::ZeroBits => "ZeroBits",
        AperRegime::ConstrainedBitField => "ConstrainedBitField",
        AperRegime::OneOctetAligned => "OneOctetAligned",
        AperRegime::TwoOctetAligned => "TwoOctetAligned",
        AperRegime::IndefiniteAligned => "IndefiniteAligned",
        AperRegime::SemiConstrained => "SemiConstrained",
        AperRegime::Unconstrained => "Unconstrained",
        AperRegime::NormallySmall => "NormallySmall",
        AperRegime::FixedUnaligned => "FixedUnaligned",
        AperRegime::FixedAligned => "FixedAligned",
        AperRegime::VariableConstrained => "VariableConstrained",
        AperRegime::VariableUnconstrained => "VariableUnconstrained",
    }
}

fn uper_regime_name(r: UperRegime) -> &'static str {
    match r {
        UperRegime::None => "None",
        UperRegime::ZeroBits => "ZeroBits",
        UperRegime::ConstrainedBitField => "ConstrainedBitField",
        UperRegime::SemiConstrained => "SemiConstrained",
        UperRegime::Unconstrained => "Unconstrained",
        UperRegime::NormallySmall => "NormallySmall",
        UperRegime::FixedSize => "FixedSize",
        UperRegime::VariableConstrained => "VariableConstrained",
        UperRegime::VariableUnconstrained => "VariableUnconstrained",
        UperRegime::ContainingBitString => "ContainingBitString",
    }
}

fn storage_repr_name(s: StorageRepr) -> &'static str {
    match s {
        StorageRepr::InlineScalar => "InlineScalar",
        StorageRepr::InlineBytes => "InlineBytes",
        StorageRepr::BorrowedSlice => "BorrowedSlice",
        StorageRepr::PooledSlice => "PooledSlice",
        StorageRepr::StaticCapVec => "StaticCapVec",
    }
}

fn ioc_kind_name(k: IocDispatchKind) -> &'static str {
    match k {
        IocDispatchKind::DenseLut => "DenseLut",
        IocDispatchKind::SimdSoaU16 => "SimdSoaU16",
        IocDispatchKind::SortedI64 => "SortedI64",
        IocDispatchKind::Empty => "Empty",
    }
}

fn map_codegen_err(err: CodegenError) -> ApiError {
    match err {
        CodegenError::ProfileParse { line, message } => ApiError::with_detail(
            "PROFILE_ERROR",
            format!("profile syntax error on line {line}"),
            message,
        ),
        CodegenError::EmptyRoots => ApiError::new(
            "NO_ROOTS_CONFIGURED",
            "at least one entry root ASN.1 type must be configured before generating Rust code",
        ),
        CodegenError::InvalidConfig(msg) => {
            ApiError::with_detail("BAD_REQUEST", "invalid codegen configuration", msg)
        }
        CodegenError::UnknownRootType(name) => {
            ApiError::new("TYPE_NOT_FOUND", format!("unknown root ASN.1 type `{name}`"))
        }
        CodegenError::UnknownHotType(name) => ApiError::new(
            "INVALID_HOT_TYPE",
            format!(
                "unknown or unreachable hot ASN.1 type `{name}` (not found in schema or unreachable from configured roots)"
            ),
        ),
        CodegenError::InvalidIr(msg) => {
            ApiError::with_detail("CODEGEN_ERROR", "invalid IR table input", msg)
        }
    }
}
