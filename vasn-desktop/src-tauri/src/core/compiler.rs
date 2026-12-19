//! IR table inspection, 2-tier SIMD-first hybrid Rust code generation, and `.rs` export.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU64, Ordering};

use vasn_compiler::codegen::planner::ioc_entries;
use vasn_compiler::codegen::rust_common::is_nominal_type;
use vasn_compiler::{CodegenConfig, CodegenError, HotProfile, generate_rust as compiler_generate_rust, plan_codegen};
use vasn_ir::{
    AperRegime, DebugMeta, IocDispatchKind, IocSetId, IrTables, NO_PAYLOAD, SimdOpHint,
    StorageRepr, TypeFlags, TypeId, TypeKind, UperRegime, WideRangeId,
};

use crate::core::dto::{
    ApiError, ApiResult, EncodingRuleDto, ExportRustRequest, ExportRustResponse,
    GenerateRustRequest, GenerateRustResponse, InspectIrRequest, IrInspectResponse, IrIocSetDto,
    IrTypeEntryDto, TypeTierDto, UnrollTierDto,
};
use crate::core::workspace::{AppState, build_compiler_config, compile_dto_sources};

/// Default and hard maximum row limits for `inspect_ir`.
const DEFAULT_IR_LIMIT: usize = 500;
const MAX_IR_LIMIT: usize = 10_000;

/// Maximum `.rs` export payload size (32 MiB).
const MAX_EXPORT_BYTES: usize = 32 * 1024 * 1024;

/// Monotonic counter ensuring collision-free temporary export filenames.
static EXPORT_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Inspects compiled APER or UPER `vasn-ir` descriptors and IOC dispatch sets.
pub fn inspect_ir(state: &AppState, req: InspectIrRequest) -> ApiResult<IrInspectResponse> {
    let ws = state.get_workspace(&req.workspace_id)?;
    let tables = ws.session.tables();
    let meta = ws.session.debug_meta().unwrap_or_else(DebugMeta::empty);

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
    let type_count = tables.aper_types.len();

    for idx in 0..type_count {
        let tid = TypeId::new(idx as u32);
        let entry = build_ir_type_entry(&tables, &meta, tid, req.rule);
        if let Some(ref q) = query_lower {
            let matches = entry.name.to_ascii_lowercase().contains(q)
                || entry.module.to_ascii_lowercase().contains(q)
                || entry.kind.to_ascii_lowercase().contains(q)
                || entry.regime.to_ascii_lowercase().contains(q)
                || entry.simd_hint.to_ascii_lowercase().contains(q)
                || entry.storage.to_ascii_lowercase().contains(q);
            if !matches {
                continue;
            }
        }
        matched.push(entry);
    }

    if let Some(ref q) = query_lower {
        matched.sort_by_key(|e| {
            let name_l = e.name.to_ascii_lowercase();
            if name_l == *q {
                0u8
            } else if name_l.starts_with(q) {
                1u8
            } else if name_l.contains(q) {
                2u8
            } else {
                3u8
            }
        });
    }

    let total_types = matched.len();
    matched.truncate(limit);

    let ioc_sets = build_ioc_set_entries(&tables, &meta);

    Ok(IrInspectResponse {
        rule: req.rule,
        total_types,
        types: matched,
        ioc_sets,
    })
}

/// Runs the 2-tier SIMD-first hybrid planner and emits `#![no_std]` APER or UPER Rust source code.
pub fn generate_rust(state: &AppState, req: GenerateRustRequest) -> ApiResult<GenerateRustResponse> {
    let ws = state.get_workspace(&req.workspace_id)?;

    let mut profile = if req.profile_text.trim().is_empty() {
        HotProfile::default()
    } else {
        HotProfile::parse(&req.profile_text).map_err(map_codegen_err)?
    };
    if let Some(forced) = req.force_tier {
        profile.force_tier = Some(forced.into());
    }

    let config = CodegenConfig {
        rule: req.rule.into(),
        roots: req.roots,
        profile,
        no_std_header: true,
    };

    // Recompile in-memory if custom storage policy or path caps were supplied for this codegen run.
    let custom_schema = if req.storage_policy.is_some() || !req.path_caps.is_empty() {
        let comp_cfg = build_compiler_config(req.storage_policy.as_deref(), &req.path_caps)?;
        Some(compile_dto_sources(&ws.sources, &comp_cfg)?)
    } else {
        None
    };

    let tables = match custom_schema.as_ref() {
        Some(s) => s.tables.as_view(),
        None => ws.session.tables(),
    };
    let meta = tables.debug.unwrap_or_else(DebugMeta::empty);

    let plan = plan_codegen(&tables, &config).map_err(map_codegen_err)?;
    let generated = compiler_generate_rust(&tables, &config).map_err(map_codegen_err)?;

    let mut type_tiers = Vec::new();
    for &tid in &plan.reachable {
        if !is_nominal_type(&tables, tid) {
            continue;
        }
        let name = meta
            .type_name(tid)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Type{}", tid.as_u32()));
        let (kind_opt, hint_opt) = match req.rule {
            EncodingRuleDto::Aper => tables
                .aper_type(tid)
                .map(|d| (d.type_kind(), d.simd_hint()))
                .unwrap_or((None, None)),
            EncodingRuleDto::Uper => tables
                .uper_type(tid)
                .map(|d| (d.type_kind(), d.simd_hint()))
                .unwrap_or((None, None)),
        };
        type_tiers.push(TypeTierDto {
            type_id: tid.as_u32(),
            name,
            kind: kind_opt.map(type_kind_name).unwrap_or("Unknown").to_owned(),
            tier: UnrollTierDto::from(plan.tier_of(tid)),
            is_simd: plan.is_simd_unrolled(tid),
            is_hot: plan.is_hot(tid),
            simd_hint: hint_opt.map(simd_hint_name).unwrap_or("None").to_owned(),
        });
    }

    let byte_len = generated.source.len();
    let line_count = generated.source.lines().count();

    Ok(GenerateRustResponse {
        code: generated.source,
        byte_len,
        line_count,
        rule: req.rule,
        total_types: generated.stats.emitted_types,
        struct_count: generated.stats.emitted_structs,
        choice_count: generated.stats.emitted_choices,
        table_count: generated.stats.table_count,
        unrolled_count: generated.stats.unrolled_count,
        simd_unrolled_count: generated.stats.simd_unrolled_count,
        hot_unrolled_count: generated.stats.hot_unrolled_count,
        type_tiers,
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

fn build_ir_type_entry(
    tables: &IrTables<'_>,
    meta: &DebugMeta<'_>,
    tid: TypeId,
    rule: EncodingRuleDto,
) -> IrTypeEntryDto {
    let module = meta.type_module(tid).unwrap_or("").to_owned();
    let name = meta
        .type_name(tid)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("<anon:{}>", tid.as_u32()));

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
                simd_hint: d.simd_hint().map(simd_hint_name).unwrap_or("None").to_owned(),
                preamble_bits: d.preamble_bits,
                is_extensible: d.is_extensible(),
                member_count,
                ioc_set_id,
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
                simd_hint: d.simd_hint().map(simd_hint_name).unwrap_or("None").to_owned(),
                preamble_bits: d.preamble_bits,
                is_extensible: d.is_extensible(),
                member_count,
                ioc_set_id,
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

fn build_ioc_set_entries(tables: &IrTables<'_>, meta: &DebugMeta<'_>) -> Vec<IrIocSetDto> {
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
            let entries = ioc_entries(tables, sid);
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

fn simd_hint_name(h: SimdOpHint) -> &'static str {
    match h {
        SimdOpHint::None => "None",
        SimdOpHint::FixedBitWindow => "FixedBitWindow",
        SimdOpHint::BatchConstrainedInt => "BatchConstrainedInt",
        SimdOpHint::UnalignedBitCopy => "UnalignedBitCopy",
        SimdOpHint::PreambleScan => "PreambleScan",
        SimdOpHint::SimdIocU16 => "SimdIocU16",
        SimdOpHint::RestrictedStringPack => "RestrictedStringPack",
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
        CodegenError::InvalidConfig(msg) => {
            ApiError::with_detail("BAD_REQUEST", "invalid codegen configuration", msg)
        }
        CodegenError::UnknownRootType(name) => {
            ApiError::new("TYPE_NOT_FOUND", format!("unknown root ASN.1 type `{name}`"))
        }
        CodegenError::InvalidIr(msg) => {
            ApiError::with_detail("CODEGEN_ERROR", "invalid IR table input", msg)
        }
    }
}
