//! Thread-safe workspace registry (`AppState`) with LRU eviction, source compilation,
//! preset loading, and bounded local `.asn`/`.asn1` filesystem loading.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use vasn_compiler::{CompiledSchema, CompilerConfig, StoragePolicy, compile_sources};
use vasn_ir::{SimdOpHint, TypeId};
use vasn_tracer::TracerSession;

use crate::core::dto::{
    ApiError, ApiResult, CompileSourcesRequest, EncodingRuleDto, IocKindCountsDto,
    LoadLocalPathsRequest, LoadPresetRequest, SchemaStatsDto, SimdHintCountsDto, SourceFileDto,
    WorkspaceLoadedResponse,
};
use crate::core::presets;

/// Maximum number of compiled workspaces retained in memory (LRU eviction).
const MAX_WORKSPACES: usize = 32;

/// Hard caps for `load_local_paths` and local preset directory loading.
pub const MAX_LOCAL_FILES: usize = 256;
pub const MAX_LOCAL_TOTAL_BYTES: usize = 16 * 1024 * 1024;

/// Hard cap for `compile_sources` total ASN.1 text size.
const MAX_COMPILE_SOURCE_BYTES: usize = 16 * 1024 * 1024;

/// Snapshot of a compiled workspace cloned out of the registry lock for lock-free execution.
#[derive(Clone, Debug)]
pub struct WorkspaceHandle {
    pub id: String,
    pub name: String,
    pub sources: Vec<SourceFileDto>,
    pub session: Arc<TracerSession>,
    pub default_rule: EncodingRuleDto,
    pub default_root: String,
    pub sample_hex: String,
    pub default_profile: String,
}

#[derive(Default)]
struct WorkspaceRegistry {
    next_id: u64,
    /// Ordered oldest (front) to most-recently-used (back).
    entries: Vec<WorkspaceHandle>,
}

/// Shared application state embedded into both Tauri v2 `manage()` and `vasn_web_bridge`.
#[derive(Default)]
pub struct AppState {
    registry: Mutex<WorkspaceRegistry>,
}

impl AppState {
    /// Creates a new empty [`AppState`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Looks up a workspace by ID and updates its LRU recency.
    pub fn get_workspace(&self, workspace_id: &str) -> ApiResult<WorkspaceHandle> {
        let mut reg = self.registry.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "workspace registry mutex poisoned")
        })?;
        let Some(pos) = reg.entries.iter().position(|w| w.id == workspace_id) else {
            return Err(ApiError::new(
                "WORKSPACE_NOT_FOUND",
                format!("workspace `{workspace_id}` not found"),
            ));
        };
        let handle = reg.entries.remove(pos);
        reg.entries.push(handle.clone());
        Ok(handle)
    }

    fn insert_workspace(&self, params: NewWorkspaceParams) -> ApiResult<WorkspaceLoadedResponse> {
        let NewWorkspaceParams {
            name,
            sources,
            schema,
            default_rule,
            default_root,
            sample_hex,
            default_profile,
        } = params;
        let modules = collect_modules(&schema);
        let root_types = collect_root_types(&schema);
        let resolved_root = if !default_root.is_empty()
            && root_types.iter().any(|r| r == &default_root)
        {
            default_root
        } else {
            pick_default_root(&root_types, &schema)
        };
        let stats = compute_schema_stats(&schema, default_rule);
        let session = Arc::new(TracerSession::from_schema(schema));

        let mut reg = self.registry.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "workspace registry mutex poisoned")
        })?;
        reg.next_id += 1;
        let workspace_id = format!("ws-{}", reg.next_id);

        let handle = WorkspaceHandle {
            id: workspace_id.clone(),
            name: name.clone(),
            sources: sources.clone(),
            session,
            default_rule,
            default_root: resolved_root.clone(),
            sample_hex: sample_hex.clone(),
            default_profile: default_profile.clone(),
        };

        if reg.entries.len() >= MAX_WORKSPACES {
            reg.entries.remove(0);
        }
        reg.entries.push(handle);

        Ok(WorkspaceLoadedResponse {
            workspace_id,
            name,
            sources,
            default_rule,
            default_root: resolved_root,
            sample_hex,
            default_profile,
            modules,
            root_types,
            stats,
        })
    }

    /// Loads and compiles a built-in or local 3GPP preset by ID.
    pub fn load_preset(&self, req: LoadPresetRequest) -> ApiResult<WorkspaceLoadedResponse> {
        let preset = presets::load_preset_data(&req.preset_id)?;
        let cfg = CompilerConfig {
            emit_debug_meta: true,
            ..CompilerConfig::default()
        };
        let schema = compile_dto_sources(&preset.sources, &cfg)?;
        self.insert_workspace(NewWorkspaceParams {
            name: preset.summary.name,
            sources: preset.sources,
            schema,
            default_rule: preset.summary.default_rule,
            default_root: preset.summary.default_root,
            sample_hex: preset.summary.sample_hex,
            default_profile: preset.summary.default_profile,
        })
    }

    /// Compiles arbitrary in-memory ASN.1 source files with optional storage policy & path caps.
    pub fn compile_sources(&self, req: CompileSourcesRequest) -> ApiResult<WorkspaceLoadedResponse> {
        if req.sources.is_empty() {
            return Err(ApiError::new(
                "BAD_REQUEST",
                "at least one ASN.1 source file is required",
            ));
        }
        let total_bytes: usize = req.sources.iter().map(|s| s.content.len()).sum();
        if total_bytes > MAX_COMPILE_SOURCE_BYTES {
            return Err(ApiError::new(
                "PAYLOAD_TOO_LARGE",
                format!(
                    "combined ASN.1 source size ({total_bytes} bytes) exceeds 16 MiB limit"
                ),
            ));
        }

        let cfg = build_compiler_config(req.storage_policy.as_deref(), &req.path_caps)?;
        let schema = compile_dto_sources(&req.sources, &cfg)?;

        let modules = collect_modules(&schema);
        let root_types = collect_root_types(&schema);
        let default_rule = infer_default_rule(&req.name, &modules, &root_types);
        let default_root = pick_default_root(&root_types, &schema);
        let default_profile = build_default_profile(&default_root);
        let ws_name = if req.name.trim().is_empty() {
            "Custom Workspace".to_owned()
        } else {
            req.name
        };

        self.insert_workspace(NewWorkspaceParams {
            name: ws_name,
            sources: req.sources,
            schema,
            default_rule,
            default_root,
            sample_hex: String::new(),
            default_profile,
        })
    }

    /// Loads `.asn`/`.asn1` files or directories from disk (capped at 256 files / 16 MiB total)
    /// and compiles them into a new workspace.
    pub fn load_local_paths(&self, req: LoadLocalPathsRequest) -> ApiResult<WorkspaceLoadedResponse> {
        if req.paths.is_empty() {
            return Err(ApiError::new(
                "BAD_REQUEST",
                "at least one file or directory path is required",
            ));
        }

        let mut file_paths: Vec<PathBuf> = Vec::new();
        for raw in &req.paths {
            if raw.contains('\0') {
                return Err(ApiError::new(
                    "INVALID_PATH",
                    "path must not contain NUL bytes",
                ));
            }
            let path = Path::new(raw);
            let meta = fs::symlink_metadata(path).map_err(|_| {
                ApiError::new("INVALID_PATH", format!("path does not exist: `{raw}`"))
            })?;
            let ft = meta.file_type();
            if ft.is_symlink() {
                return Err(ApiError::new(
                    "INVALID_PATH",
                    format!("symlinks are not permitted: `{raw}`"),
                ));
            }
            if ft.is_dir() {
                let rd = fs::read_dir(path).map_err(|e| {
                    ApiError::with_detail(
                        "IO_ERROR",
                        format!("failed to read directory `{raw}`"),
                        e.to_string(),
                    )
                })?;
                let mut dir_files = Vec::new();
                for entry in rd {
                    let entry = entry.map_err(|e| {
                        ApiError::with_detail(
                            "IO_ERROR",
                            format!("failed to read entry in `{raw}`"),
                            e.to_string(),
                        )
                    })?;
                    let ep = entry.path();
                    if !is_asn_file(&ep) {
                        continue;
                    }
                    let emeta = fs::symlink_metadata(&ep).map_err(|e| {
                        ApiError::with_detail(
                            "IO_ERROR",
                            format!("failed to inspect `{}`", ep.display()),
                            e.to_string(),
                        )
                    })?;
                    if emeta.file_type().is_symlink() {
                        return Err(ApiError::new(
                            "INVALID_PATH",
                            format!("symlinks are not permitted: `{}`", ep.display()),
                        ));
                    }
                    if emeta.file_type().is_file() {
                        dir_files.push(ep);
                    }
                }
                dir_files.sort();
                file_paths.extend(dir_files);
            } else if ft.is_file() {
                if !is_asn_file(path) {
                    return Err(ApiError::new(
                        "INVALID_PATH",
                        format!("only .asn and .asn1 files are allowed: `{raw}`"),
                    ));
                }
                file_paths.push(path.to_path_buf());
            } else {
                return Err(ApiError::new(
                    "INVALID_PATH",
                    format!("only regular files and directories are allowed: `{raw}`"),
                ));
            }

            if file_paths.len() > MAX_LOCAL_FILES {
                return Err(ApiError::new(
                    "PAYLOAD_TOO_LARGE",
                    format!("exceeded maximum of {MAX_LOCAL_FILES} ASN.1 files"),
                ));
            }
        }

        if file_paths.is_empty() {
            return Err(ApiError::new(
                "BAD_REQUEST",
                "no .asn or .asn1 files found in the specified paths",
            ));
        }

        let mut remaining_bytes: usize = MAX_LOCAL_TOTAL_BYTES;
        let mut sources = Vec::with_capacity(file_paths.len());
        for fp in &file_paths {
            let content = read_regular_file_bounded(fp, remaining_bytes)?;
            remaining_bytes = remaining_bytes.saturating_sub(content.len());
            let filename = fp
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("module.asn")
                .to_owned();
            sources.push(SourceFileDto { filename, content });
        }

        let first_path = Path::new(&req.paths[0]);
        let ws_name = first_path
            .file_name()
            .and_then(|s| s.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| "ASN.1 Workspace".to_owned());

        let base_dir: Option<&Path> = if first_path.is_dir() {
            Some(first_path)
        } else {
            first_path.parent()
        };

        let sample_hex = base_dir
            .and_then(|d| read_optional_companion_text(&d.join("sample.hex")))
            .map(|raw| {
                raw.lines()
                    .filter(|line| !line.trim_start().starts_with('#'))
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .filter(|c| c.is_ascii_hexdigit())
                    .collect::<String>()
            })
            .unwrap_or_default();

        let cfg = CompilerConfig {
            emit_debug_meta: true,
            ..CompilerConfig::default()
        };
        let schema = compile_dto_sources(&sources, &cfg)?;
        let modules = collect_modules(&schema);
        let root_types = collect_root_types(&schema);
        let default_rule = infer_default_rule(&ws_name, &modules, &root_types);
        let default_root = pick_default_root(&root_types, &schema);
        let default_profile = base_dir
            .and_then(|d| read_optional_companion_text(&d.join("hot.vasn-profile")))
            .unwrap_or_else(|| build_default_profile(&default_root));

        self.insert_workspace(NewWorkspaceParams {
            name: ws_name,
            sources,
            schema,
            default_rule,
            default_root,
            sample_hex,
            default_profile,
        })
    }
}

fn read_optional_companion_text(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    read_regular_file_bounded(path, 64 * 1024).ok()
}

struct NewWorkspaceParams {
    name: String,
    sources: Vec<SourceFileDto>,
    schema: CompiledSchema,
    default_rule: EncodingRuleDto,
    default_root: String,
    sample_hex: String,
    default_profile: String,
}

/// Parses a `storagePolicy` string (`"pool"`, `"static-cap=<N>"`, `"static-cap:<N>"`, etc.).
pub fn parse_storage_policy(raw: &str) -> ApiResult<StoragePolicy> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("pool") {
        return Ok(StoragePolicy::Pool);
    }
    let lowered = trimmed.to_ascii_lowercase();
    for prefix in [
        "static-cap=",
        "static-cap:",
        "static_cap=",
        "static_cap:",
        "static=",
        "static:",
    ] {
        if let Some(rest) = lowered.strip_prefix(prefix) {
            let cap: u16 = rest.trim().parse().map_err(|_| {
                ApiError::new(
                    "INVALID_STORAGE_POLICY",
                    format!("invalid static capacity `{rest}` (expected 0..=65535)"),
                )
            })?;
            return Ok(StoragePolicy::StaticCap(cap));
        }
    }
    Err(ApiError::new(
        "INVALID_STORAGE_POLICY",
        format!("invalid storage policy `{raw}` (expected `pool` or `static-cap=<N>`)"),
    ))
}

/// Builds a [`CompilerConfig`] with `emit_debug_meta = true` from optional storage overrides.
pub fn build_compiler_config(
    storage_policy: Option<&str>,
    path_caps: &BTreeMap<String, u16>,
) -> ApiResult<CompilerConfig> {
    let mut cfg = CompilerConfig {
        emit_debug_meta: true,
        ..CompilerConfig::default()
    };
    if let Some(raw) = storage_policy {
        cfg.default_storage = parse_storage_policy(raw)?;
    }
    for (k, &v) in path_caps {
        let key = k.trim();
        if !key.is_empty() {
            cfg.path_caps.insert(key.to_owned(), v);
        }
    }
    Ok(cfg)
}

/// Compiles [`SourceFileDto`] entries via [`vasn_compiler::compile_sources`].
pub fn compile_dto_sources(
    sources: &[SourceFileDto],
    cfg: &CompilerConfig,
) -> ApiResult<CompiledSchema> {
    let pairs: Vec<(&str, &str)> = sources
        .iter()
        .map(|s| (s.filename.as_str(), s.content.as_str()))
        .collect();
    compile_sources(&pairs, cfg)
        .map_err(|e| ApiError::with_detail("COMPILE_ERROR", "ASN.1 compilation failed", e.to_string()))
}

/// Reads a regular (non-symlink) UTF-8 file using a bounded streaming read (`take(max + 1)`),
/// preventing TOCTOU races and unbounded memory allocation.
pub fn read_regular_file_bounded(path: &Path, max_bytes: usize) -> ApiResult<String> {
    let lmeta = fs::symlink_metadata(path).map_err(|e| {
        ApiError::with_detail(
            "IO_ERROR",
            format!("failed to inspect `{}`", path.display()),
            e.to_string(),
        )
    })?;
    if lmeta.file_type().is_symlink() || !lmeta.file_type().is_file() {
        return Err(ApiError::new(
            "INVALID_PATH",
            format!("expected regular file (not symlink): `{}`", path.display()),
        ));
    }

    let file = File::open(path).map_err(|e| {
        ApiError::with_detail(
            "IO_ERROR",
            format!("failed to open `{}`", path.display()),
            e.to_string(),
        )
    })?;
    let fmeta = file.metadata().map_err(|e| {
        ApiError::with_detail(
            "IO_ERROR",
            format!("failed to stat opened file `{}`", path.display()),
            e.to_string(),
        )
    })?;
    if !fmeta.file_type().is_file() {
        return Err(ApiError::new(
            "INVALID_PATH",
            format!("opened path is not a regular file: `{}`", path.display()),
        ));
    }

    let mut buf = Vec::with_capacity(
        usize::try_from(fmeta.len())
            .unwrap_or(64 * 1024)
            .min(max_bytes)
            .min(64 * 1024),
    );
    file.take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!("failed to read `{}`", path.display()),
                e.to_string(),
            )
        })?;
    if buf.len() > max_bytes {
        return Err(ApiError::new(
            "PAYLOAD_TOO_LARGE",
            "combined local ASN.1 files exceed 16 MiB limit",
        ));
    }
    String::from_utf8(buf).map_err(|e| {
        ApiError::with_detail(
            "IO_ERROR",
            format!("file `{}` is not valid UTF-8", path.display()),
            e.to_string(),
        )
    })
}

fn is_asn_file(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("asn") || ext.eq_ignore_ascii_case("asn1"))
}

fn collect_modules(schema: &CompiledSchema) -> Vec<String> {
    let Some(debug) = schema.tables.debug.as_ref() else {
        return Vec::new();
    };
    let view = debug.as_view();
    let mut seen = BTreeSet::new();
    let mut modules = Vec::new();
    for idx in 0..schema.tables.aper_types.len() {
        if let Some(m) = view.type_module(TypeId::new(idx as u32))
            && seen.insert(m.to_owned())
        {
            modules.push(m.to_owned());
        }
    }
    modules
}

fn collect_root_types(schema: &CompiledSchema) -> Vec<String> {
    let Some(debug) = schema.tables.debug.as_ref() else {
        return Vec::new();
    };
    let view = debug.as_view();
    let mut seen = BTreeSet::new();
    let mut roots = Vec::new();
    for &tid in &schema.tables.root_types {
        if let Some(name) = view.type_name(tid)
            && seen.insert(name.to_owned())
        {
            roots.push(name.to_owned());
        }
    }
    roots
}

fn pick_default_root(root_types: &[String], schema: &CompiledSchema) -> String {
    for preferred in [
        "S1AP-PDU",
        "DL-DCCH-Message",
        "Mini-DL-DCCH-Message",
        "UL-DCCH-Message",
        "Mini-PDU",
    ] {
        if root_types.iter().any(|r| r == preferred) {
            return preferred.to_owned();
        }
    }
    if let Some(first) = root_types.first() {
        return first.clone();
    }
    if let Some(debug) = schema.tables.debug.as_ref()
        && let Some(first) = debug.as_view().type_name(TypeId::new(0))
    {
        return first.to_owned();
    }
    String::new()
}

fn infer_default_rule(name: &str, modules: &[String], root_types: &[String]) -> EncodingRuleDto {
    let upper_name = name.to_ascii_uppercase();
    let is_aper_ran = ["S1AP", "NGAP", "XNAP", "X2AP", "F1AP", "E1AP", "RANAP"]
        .iter()
        .any(|kw| {
            upper_name.contains(kw)
                || modules.iter().any(|m| m.to_ascii_uppercase().contains(kw))
                || root_types
                    .iter()
                    .any(|r| r.to_ascii_uppercase().contains(&format!("{kw}-PDU")))
        });
    if is_aper_ran {
        return EncodingRuleDto::Aper;
    }

    let looks_rrc = upper_name.contains("RRC")
        || modules
            .iter()
            .any(|m| m.to_ascii_uppercase().contains("RRC"))
        || root_types.iter().any(|r| {
            r.contains("DCCH")
                || r.contains("CCCH")
                || r.contains("PCCH")
                || r.contains("BCCH")
                || r.contains("MCCH")
        });
    if looks_rrc {
        EncodingRuleDto::Uper
    } else {
        EncodingRuleDto::Aper
    }
}

fn build_default_profile(default_root: &str) -> String {
    if default_root.is_empty() {
        "# VASN 3-Tier Hybrid Hot Profile\ntier1_budget = 64\ntier1_depth = 2\nhot_depth = 4\n"
            .to_owned()
    } else {
        format!(
            "# VASN 3-Tier Hybrid Hot Profile\nhot = {default_root}\ntier1_budget = 64\ntier1_depth = 2\nhot_depth = 4\n"
        )
    }
}

fn compute_schema_stats(schema: &CompiledSchema, rule: EncodingRuleDto) -> SchemaStatsDto {
    let mut simd = SimdHintCountsDto::default();
    let count_hint = |hint: Option<SimdOpHint>, s: &mut SimdHintCountsDto| match hint {
        Some(SimdOpHint::FixedBitWindow) => s.fixed_bit_window += 1,
        Some(SimdOpHint::BatchConstrainedInt) => s.batch_constrained_int += 1,
        Some(SimdOpHint::UnalignedBitCopy) => s.unaligned_bit_copy += 1,
        Some(SimdOpHint::PreambleScan) => s.preamble_scan += 1,
        Some(SimdOpHint::SimdIocU16) => s.simd_ioc_u16 += 1,
        Some(SimdOpHint::RestrictedStringPack) => s.restricted_string_pack += 1,
        Some(SimdOpHint::None) | None => s.none += 1,
    };

    match rule {
        EncodingRuleDto::Aper => {
            for desc in &schema.tables.aper_types {
                count_hint(desc.simd_hint(), &mut simd);
            }
        }
        EncodingRuleDto::Uper => {
            for desc in &schema.tables.uper_types {
                count_hint(desc.simd_hint(), &mut simd);
            }
        }
    }

    SchemaStatsDto {
        module_count: schema.stats.module_count,
        type_count: schema.stats.type_count,
        root_type_count: schema.stats.root_type_count,
        member_count: schema.stats.member_count,
        ioc_set_count: schema.stats.ioc_set_count,
        ioc_kind_counts: IocKindCountsDto {
            dense_lut: schema.stats.ioc_kinds.dense_lut,
            simd_soa_u16: schema.stats.ioc_kinds.simd_soa_u16,
            sorted_i64: schema.stats.ioc_kinds.sorted_i64,
            empty: schema.stats.ioc_kinds.empty,
        },
        simd_hint_counts: simd,
    }
}
