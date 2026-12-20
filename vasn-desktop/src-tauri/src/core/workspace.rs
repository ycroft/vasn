//! Thread-safe workspace registry (`AppState`) with LRU eviction, `~/.vasn/` protocol
//! store integration, graph-based top-level ROOT ranking, missing-module diagnostics,
//! and bounded local `.asn`/`.asn1` filesystem loading.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use vasn_compiler::{CompiledSchema, CompilerConfig, StoragePolicy, compile_sources};
use vasn_ir::{NO_PAYLOAD, SimdOpHint, TypeId, TypeKind};
use vasn_tracer::TracerSession;

use crate::core::dto::{
    AddCustomProtocolRequest, ApiError, ApiResult, CompileSourcesRequest,
    DeleteCustomProtocolRequest, DeleteProfileRequest, DeleteProfileResponse, EncodingRuleDto,
    IocKindCountsDto, LoadLocalPathsRequest, LoadProtocolRequest, ProfileListResponse,
    ProtocolEntryDto, ProtocolListResponse, SaveProfileRequest, SavedProfileDto, SchemaStatsDto,
    SimdHintCountsDto, SourceFileDto, UserConfigDto, WorkspaceLoadedResponse,
};
use crate::core::user_store::UserStore;

/// Maximum number of compiled workspaces retained in memory (LRU eviction).
const MAX_WORKSPACES: usize = 32;

/// Hard caps for `load_local_paths` and protocol directory loading.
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
    pub source_paths: Vec<String>,
    pub session: Arc<TracerSession>,
    pub default_rule: EncodingRuleDto,
    pub default_root: String,
    pub recommended_roots: Vec<String>,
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
    user_store: Mutex<UserStore>,
}

impl AppState {
    /// Creates a new [`AppState`] backed by `~/.vasn/`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an [`AppState`] backed by an explicit user directory (for isolated tests).
    pub fn with_user_dir(user_dir: PathBuf, resource_dir: Option<PathBuf>) -> Self {
        Self {
            registry: Mutex::new(WorkspaceRegistry::default()),
            user_store: Mutex::new(UserStore::new_with_dirs(user_dir, resource_dir)),
        }
    }

    /// Configures the Tauri `resource_dir` hint and seeds `~/.vasn/` immediately at startup.
    pub fn init_user_store(&self, resource_dir: Option<PathBuf>) -> ApiResult<()> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.set_resource_dir(resource_dir);
        store.ensure_initialized()
    }

    /// Lists all built-in 3GPP and user-added custom protocols from `~/.vasn/protocols/`.
    pub fn list_protocols(&self) -> ApiResult<ProtocolListResponse> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.list_protocols()
    }

    /// Adds a custom protocol by compiling & copying local `.asn`/`.asn1` files into `~/.vasn/protocols/custom/`.
    pub fn add_custom_protocol(
        &self,
        req: AddCustomProtocolRequest,
    ) -> ApiResult<ProtocolEntryDto> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.add_custom_protocol(req)
    }

    /// Deletes a user custom protocol from `~/.vasn/protocols/custom/`.
    pub fn delete_custom_protocol(
        &self,
        req: DeleteCustomProtocolRequest,
    ) -> ApiResult<ProtocolListResponse> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.delete_custom_protocol(&req.protocol_id)
    }

    /// Re-seeds all 6 built-in 3GPP protocols from bundled resources while preserving custom protocols.
    pub fn reset_builtin_protocols(&self) -> ApiResult<ProtocolListResponse> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.reset_builtin_protocols()
    }

    /// Reads `~/.vasn/config.json`.
    pub fn get_user_config(&self) -> ApiResult<UserConfigDto> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.get_user_config()
    }

    /// Persists `~/.vasn/config.json`.
    pub fn save_user_config(&self, cfg: UserConfigDto) -> ApiResult<UserConfigDto> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.save_user_config(cfg)
    }

    /// Returns the active signaling streams directory (user override or `~/.vasn/streams`).
    pub fn effective_streams_dir(&self) -> PathBuf {
        if let Ok(mut store) = self.user_store.lock() {
            let _ = store.ensure_initialized();
            return store.effective_streams_dir();
        }
        crate::core::resolve_user_dir().join("streams")
    }

    /// Returns the active build profiles directory (user override or `~/.vasn/profiles`).
    pub fn effective_profiles_dir(&self) -> PathBuf {
        if let Ok(mut store) = self.user_store.lock() {
            let _ = store.ensure_initialized();
            return store.effective_profiles_dir();
        }
        crate::core::resolve_user_dir().join("profiles")
    }

    /// Lists built-in `default` preset + user `*.vasn-profile.json` profiles.
    pub fn list_profiles(&self) -> ApiResult<ProfileListResponse> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.list_profiles()
    }

    /// Validates and saves (creates or updates) a user build profile `.vasn-profile.json`.
    pub fn save_profile(&self, req: SaveProfileRequest) -> ApiResult<SavedProfileDto> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.save_profile(req)
    }

    /// Deletes a user build profile by ID.
    pub fn delete_profile(&self, req: DeleteProfileRequest) -> ApiResult<DeleteProfileResponse> {
        let mut store = self.user_store.lock().map_err(|_| {
            ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
        })?;
        store.delete_profile(&req.id)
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
            source_paths,
            schema,
            default_rule,
            preferred_root,
            default_profile,
        } = params;

        let modules = collect_modules(&schema);
        let root_types = collect_root_types(&schema);
        let mut recommended_roots = compute_recommended_roots(&schema);

        let resolved_root = if let Some(pref) = preferred_root
            .as_deref()
            .filter(|r| !r.is_empty() && root_types.iter().any(|x| x == r))
        {
            // Ensure the protocol's configured default root appears first in recommended_roots
            if let Some(pos) = recommended_roots.iter().position(|r| r == pref) {
                recommended_roots.remove(pos);
            }
            recommended_roots.insert(0, pref.to_owned());
            pref.to_owned()
        } else if let Some(top) = recommended_roots.first() {
            top.clone()
        } else if let Some(first) = root_types.first() {
            first.clone()
        } else if let Some(debug) = schema.tables.debug.as_ref()
            && let Some(first) = debug.as_view().type_name(TypeId::new(0))
        {
            first.to_owned()
        } else {
            String::new()
        };

        let profile = if default_profile.trim().is_empty() {
            build_default_profile(&resolved_root)
        } else {
            default_profile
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
            source_paths: source_paths.clone(),
            session,
            default_rule,
            default_root: resolved_root.clone(),
            recommended_roots: recommended_roots.clone(),
            default_profile: profile.clone(),
        };

        if reg.entries.len() >= MAX_WORKSPACES {
            reg.entries.remove(0);
        }
        reg.entries.push(handle);

        Ok(WorkspaceLoadedResponse {
            workspace_id,
            name,
            sources,
            source_paths,
            default_rule,
            default_root: resolved_root,
            recommended_roots,
            default_profile: profile,
            modules,
            root_types,
            stats,
        })
    }

    /// Loads and compiles a built-in 3GPP or user-saved custom protocol from `~/.vasn/protocols/`.
    pub fn load_protocol(&self, req: LoadProtocolRequest) -> ApiResult<WorkspaceLoadedResponse> {
        let (entry, sources) = {
            let mut store = self.user_store.lock().map_err(|_| {
                ApiError::new("INTERNAL_ERROR", "user store mutex poisoned")
            })?;
            store.load_protocol_sources(&req.protocol_id)?
        };

        let cfg = CompilerConfig {
            emit_debug_meta: true,
            ..CompilerConfig::default()
        };
        let schema = compile_dto_sources(&sources, &cfg)?;
        let preferred_root = if entry.default_root.is_empty() {
            None
        } else {
            Some(entry.default_root.clone())
        };
        let default_profile = build_default_profile(&entry.default_root);

        self.insert_workspace(NewWorkspaceParams {
            name: entry.name,
            sources,
            source_paths: Vec::new(),
            schema,
            default_rule: entry.default_rule,
            preferred_root,
            default_profile,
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
        let ws_name = if req.name.trim().is_empty() {
            "Custom Workspace".to_owned()
        } else {
            req.name
        };

        self.insert_workspace(NewWorkspaceParams {
            name: ws_name,
            sources: req.sources,
            source_paths: Vec::new(),
            schema,
            default_rule,
            preferred_root: None,
            default_profile: String::new(),
        })
    }

    /// Loads one or more local `.asn`/`.asn1` files (capped at 256 files / 16 MiB total)
    /// and compiles them into a new workspace. Never prefills demo hex payloads.
    pub fn load_local_paths(&self, req: LoadLocalPathsRequest) -> ApiResult<WorkspaceLoadedResponse> {
        if req.paths.is_empty() {
            return Err(ApiError::new(
                "BAD_REQUEST",
                "at least one .asn/.asn1 file path is required",
            ));
        }

        let mut file_paths: Vec<PathBuf> = Vec::new();
        let mut seen_canon = BTreeSet::new();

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
                for ep in dir_files {
                    let canon = fs::canonicalize(&ep).unwrap_or_else(|_| ep.clone());
                    if seen_canon.insert(canon) {
                        file_paths.push(ep);
                    }
                }
            } else if ft.is_file() {
                if !is_asn_file(path) {
                    return Err(ApiError::new(
                        "INVALID_PATH",
                        format!("only .asn and .asn1 files are allowed: `{raw}`"),
                    ));
                }
                let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                if seen_canon.insert(canon) {
                    file_paths.push(path.to_path_buf());
                }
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
        let mut source_paths = Vec::with_capacity(file_paths.len());
        for fp in &file_paths {
            let content = read_regular_file_bounded(fp, remaining_bytes)?;
            remaining_bytes = remaining_bytes.saturating_sub(content.len());
            let filename = fp
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("module.asn")
                .to_owned();
            sources.push(SourceFileDto { filename, content });
            source_paths.push(fp.to_string_lossy().into_owned());
        }

        let ws_name = derive_workspace_name(&file_paths);
        let cfg = CompilerConfig {
            emit_debug_meta: true,
            ..CompilerConfig::default()
        };
        let schema = compile_dto_sources(&sources, &cfg)?;
        let modules = collect_modules(&schema);
        let root_types = collect_root_types(&schema);
        let default_rule = infer_default_rule(&ws_name, &modules, &root_types);

        self.insert_workspace(NewWorkspaceParams {
            name: ws_name,
            sources,
            source_paths,
            schema,
            default_rule,
            preferred_root: None,
            default_profile: String::new(),
        })
    }
}

fn derive_workspace_name(file_paths: &[PathBuf]) -> String {
    if file_paths.len() == 1 {
        return file_paths[0]
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("ASN.1 Schema")
            .to_owned();
    }
    if let Some(first) = file_paths.first()
        && let Some(parent) = first.parent()
        && let Some(dir_name) = parent.file_name().and_then(|s| s.to_str())
        && !dir_name.is_empty()
    {
        return format!("{dir_name} ({} files)", file_paths.len());
    }
    format!("ASN.1 Schema ({} files)", file_paths.len())
}

struct NewWorkspaceParams {
    name: String,
    sources: Vec<SourceFileDto>,
    source_paths: Vec<String>,
    schema: CompiledSchema,
    default_rule: EncodingRuleDto,
    preferred_root: Option<String>,
    default_profile: String,
}

/// Parses a `storagePolicy` string (`"pool"`, `"static-hybrid=<N>"`, `"static-cap=<N>"`, etc.).
pub fn parse_storage_policy(raw: &str) -> ApiResult<StoragePolicy> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("pool") {
        return Ok(StoragePolicy::Pool);
    }
    let lowered = trimmed.to_ascii_lowercase();
    for prefix in [
        "static-hybrid=",
        "static-hybrid:",
        "static_hybrid=",
        "static_hybrid:",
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
                    format!("invalid static-hybrid threshold `{rest}` (expected 0..=65535)"),
                )
            })?;
            return Ok(StoragePolicy::StaticCap(cap));
        }
    }
    Err(ApiError::new(
        "INVALID_STORAGE_POLICY",
        format!(
            "invalid storage policy `{raw}` (expected `pool`, `static-hybrid=<N>`, or `static-cap=<N>`)"
        ),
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

/// Compiles [`SourceFileDto`] entries via [`vasn_compiler::compile_sources`], enriching
/// missing-module import errors with the full list of missing imported module names.
pub fn compile_dto_sources(
    sources: &[SourceFileDto],
    cfg: &CompilerConfig,
) -> ApiResult<CompiledSchema> {
    let pairs: Vec<(&str, &str)> = sources
        .iter()
        .map(|s| (s.filename.as_str(), s.content.as_str()))
        .collect();
    compile_sources(&pairs, cfg).map_err(|e| {
        let detail = e.to_string();
        let missing = detect_missing_modules(sources, &detail);
        if missing.is_empty() {
            ApiError::with_detail("COMPILE_ERROR", "ASN.1 compilation failed", detail)
        } else {
            let list = missing.join(", ");
            ApiError::with_missing_modules(
                "COMPILE_ERROR",
                format!(
                    "Missing imported ASN.1 module(s): {list}. Please select all related .asn module files together."
                ),
                detail,
                missing,
            )
        }
    })
}

/// Detects missing imported ASN.1 module names from both the compiler diagnostic and
/// lightweight `IMPORTS ... FROM <Module>` scanning across the provided source files.
pub fn detect_missing_modules(sources: &[SourceFileDto], err_detail: &str) -> Vec<String> {
    let mut missing = BTreeSet::new();

    // 1) Extract explicit module names from compiler error message:
    //    `from '<Module>'` or `source module '<Module>' not found`
    for marker in ["from '", "source module '"] {
        let mut rest = err_detail;
        while let Some(pos) = rest.find(marker) {
            let after = &rest[pos + marker.len()..];
            if let Some(end) = after.find('\'') {
                let candidate = after[..end].trim();
                if is_asn_module_ident(candidate) {
                    missing.insert(candidate.to_owned());
                }
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
    }

    // 2) If the error involves unresolved imports/modules/types, also scan all `FROM <Mod>`
    //    clauses across the provided files and subtract modules actually defined in `sources`.
    let looks_like_missing_module = !missing.is_empty()
        || err_detail.contains("unresolved import")
        || err_detail.contains("not found")
        || err_detail.contains("unknown type");

    if looks_like_missing_module {
        let mut defined_mods = BTreeSet::new();
        let mut imported_mods = BTreeSet::new();
        for src in sources {
            let clean = strip_asn_comments(&src.content);
            if let Some(def_mod) = scan_defined_module_name(&clean) {
                defined_mods.insert(def_mod);
            }
            for imp in scan_imported_module_names(&clean) {
                imported_mods.insert(imp);
            }
        }
        for imp in imported_mods {
            if !defined_mods.contains(&imp) {
                missing.insert(imp);
            }
        }
    }

    missing.into_iter().collect()
}

fn strip_asn_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '-' && chars.peek() == Some(&'-') {
            chars.next();
            while let Some(c) = chars.next() {
                if c == '\n' {
                    out.push('\n');
                    break;
                }
                if c == '-' && chars.peek() == Some(&'-') {
                    chars.next();
                    break;
                }
            }
            out.push(' ');
        } else if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut depth = 1usize;
            while depth > 0 {
                let Some(c) = chars.next() else { break };
                if c == '/' && chars.peek() == Some(&'*') {
                    chars.next();
                    depth += 1;
                } else if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    depth -= 1;
                }
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn scan_defined_module_name(clean: &str) -> Option<String> {
    let tokens: Vec<&str> = clean.split_whitespace().collect();
    for (idx, tok) in tokens.iter().enumerate() {
        if *tok == "DEFINITIONS" {
            // Walk back skipping optional `{ ... }` OID block before DEFINITIONS
            let mut i = idx;
            while i > 0 {
                i -= 1;
                let t = tokens[i].trim_matches(|c: char| c == '{' || c == '}' || c == ';');
                if t == "}" || t.ends_with('}') {
                    // Skip backwards until '{'
                    while i > 0 && !tokens[i].contains('{') {
                        i -= 1;
                    }
                    continue;
                }
                if is_asn_module_ident(t) {
                    return Some(t.to_owned());
                }
            }
        }
    }
    None
}

fn scan_imported_module_names(clean: &str) -> Vec<String> {
    let mut result = Vec::new();
    let Some(imp_pos) = clean.find("IMPORTS") else {
        return result;
    };
    let after = &clean[imp_pos + "IMPORTS".len()..];
    let Some(semi) = after.find(';') else {
        return result;
    };
    let block = &after[..semi];
    let tokens: Vec<&str> = block.split_whitespace().collect();
    for i in 0..tokens.len() {
        if tokens[i] == "FROM"
            && let Some(next) = tokens.get(i + 1)
        {
            let mod_name = next.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
            if is_asn_module_ident(mod_name) {
                result.push(mod_name.to_owned());
            }
        }
    }
    result
}

fn is_asn_module_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase()
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !matches!(
            s,
            "DEFINITIONS" | "AUTOMATIC" | "IMPLICIT" | "EXPLICIT" | "TAGS" | "BEGIN" | "END" | "IMPORTS" | "EXPORTS" | "FROM"
        )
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

pub fn is_asn_file(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("asn") || ext.eq_ignore_ascii_case("asn1"))
}

pub fn collect_modules(schema: &CompiledSchema) -> Vec<String> {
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

pub fn collect_root_types(schema: &CompiledSchema) -> Vec<String> {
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

/// Protocol-agnostic Graph-Based ROOT Ranking:
/// 1. Constructs the directed type-reference graph across `SEQUENCE`/`SET`/`CHOICE` members,
///    `SEQUENCE OF`/`SET OF`/`Alias` targets, `CONTAINING` targets, and `OpenType` IOC sets.
/// 2. Computes `in_degree` for every type and transitive reachable type count via BFS.
/// 3. Ranks exported composite types with `in_degree == 0` by reachable subgraph size descending,
///    naturally placing top-level PDUs (`S1AP-PDU`, `NGAP-PDU`, `X2AP-PDU`, `XnAP-PDU`) at #1 and
///    all RRC top-level channels (`DL-DCCH-Message`, `UL-CCCH-Message`, `BCCH-BCH-Message`, ...)
///    in the recommended group without any hardcoded protocol names.
pub fn compute_recommended_roots(schema: &CompiledSchema) -> Vec<String> {
    let Some(debug) = schema.tables.debug.as_ref() else {
        return Vec::new();
    };
    let view = debug.as_view();
    let n = schema.tables.aper_types.len();
    if n == 0 {
        return Vec::new();
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree: Vec<u32> = vec![0; n];

    for (u, desc) in schema.tables.aper_types.iter().enumerate() {
        let Some(kind) = desc.type_kind() else {
            continue;
        };
        let mut add_edge = |target_raw: u32| {
            if target_raw == NO_PAYLOAD {
                return;
            }
            let v = target_raw as usize;
            if v < n && v != u {
                adj[u].push(v);
            }
        };

        match kind {
            TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                if desc.payload_start != NO_PAYLOAD {
                    let start = desc.payload_start as usize;
                    let count = (desc.payload_count as usize) + (desc.ext_count as usize);
                    let end = start.saturating_add(count).min(schema.tables.members.len());
                    for m in &schema.tables.members[start..end] {
                        if m.type_id.is_valid() {
                            add_edge(m.type_id.index() as u32);
                        }
                    }
                }
            }
            TypeKind::SequenceOf
            | TypeKind::SetOf
            | TypeKind::Alias
            | TypeKind::BitString
            | TypeKind::OctetString => {
                add_edge(desc.payload_start);
            }
            TypeKind::OpenType => {
                if desc.payload_start != NO_PAYLOAD
                    && let Some(set) = schema.tables.ioc.sets.get(desc.payload_start as usize)
                {
                    let start = set.types_start as usize;
                    let end = start
                        .saturating_add(set.count as usize)
                        .min(schema.tables.ioc.types.len());
                    for &tid in &schema.tables.ioc.types[start..end] {
                        if tid.is_valid() {
                            add_edge(tid.index() as u32);
                        }
                    }
                }
            }
            _ => {}
        }

        adj[u].sort_unstable();
        adj[u].dedup();
        for &v in &adj[u] {
            in_degree[v] = in_degree[v].saturating_add(1);
        }
    }

    // Collect unique exported root TypeIds
    let mut seen_names = BTreeSet::new();
    let mut candidates: Vec<(usize, String, TypeKind)> = Vec::new();
    for &tid in &schema.tables.root_types {
        if !tid.is_valid() {
            continue;
        }
        let idx = tid.index();
        if idx >= n {
            continue;
        }
        let Some(name) = view.type_name(tid) else {
            continue;
        };
        if !seen_names.insert(name.to_owned()) {
            continue;
        }
        if let Some(kind) = schema.tables.aper_types[idx].type_kind() {
            candidates.push((idx, name.to_owned(), kind));
        }
    }

    if candidates.is_empty() {
        return Vec::new();
    }

    let is_composite = |k: TypeKind| {
        matches!(
            k,
            TypeKind::Choice
                | TypeKind::Sequence
                | TypeKind::Set
                | TypeKind::SequenceOf
                | TypeKind::SetOf
                | TypeKind::Alias
        )
    };
    let kind_priority = |k: TypeKind| -> u8 {
        match k {
            TypeKind::Choice => 0,
            TypeKind::Sequence | TypeKind::Set => 1,
            TypeKind::SequenceOf | TypeKind::SetOf => 2,
            TypeKind::Alias => 3,
            _ => 4,
        }
    };

    // Fast timestamped BFS to compute transitive reachable count for each candidate
    let mut visited_stamp: Vec<u32> = vec![0; n];
    let mut stamp: u32 = 0;
    let mut queue: VecDeque<usize> = VecDeque::new();

    #[derive(Clone)]
    struct RankedRoot {
        idx: usize,
        name: String,
        is_zero_in: bool,
        is_composite: bool,
        reach: usize,
        kind_prio: u8,
    }

    let mut ranked: Vec<RankedRoot> = Vec::with_capacity(candidates.len());
    let mut idx_to_ranked: BTreeMap<usize, usize> = BTreeMap::new();
    for (start_idx, name, kind) in candidates {
        stamp = stamp.wrapping_add(1);
        if stamp == 0 {
            visited_stamp.fill(0);
            stamp = 1;
        }
        visited_stamp[start_idx] = stamp;
        queue.clear();
        queue.push_back(start_idx);
        let mut reach = 0usize;
        while let Some(u) = queue.pop_front() {
            reach += 1;
            for &v in &adj[u] {
                if visited_stamp[v] != stamp {
                    visited_stamp[v] = stamp;
                    queue.push_back(v);
                }
            }
        }
        ranked.push(RankedRoot {
            idx: start_idx,
            name,
            is_zero_in: in_degree[start_idx] == 0,
            is_composite: is_composite(kind),
            reach,
            kind_prio: kind_priority(kind),
        });
    }

    // Prefer zero-in-degree composite entries with largest transitive coverage.
    ranked.sort_by(|a, b| {
        b.is_zero_in
            .cmp(&a.is_zero_in)
            .then_with(|| b.is_composite.cmp(&a.is_composite))
            .then_with(|| b.reach.cmp(&a.reach))
            .then_with(|| a.kind_prio.cmp(&b.kind_prio))
            .then_with(|| a.name.cmp(&b.name))
    });
    for (pos, r) in ranked.iter().enumerate() {
        idx_to_ranked.insert(r.idx, pos);
    }

    let zero_in_composites: Vec<&RankedRoot> = ranked
        .iter()
        .filter(|r| r.is_zero_in && r.is_composite)
        .collect();

    let max_reach = zero_in_composites
        .first()
        .map(|r| r.reach)
        .unwrap_or(0);

    let mut out: Vec<String> = Vec::new();
    if let Some(top) = zero_in_composites.first() {
        if top.kind_prio == 0 && top.name.ends_with("-Root-PDU") {
            // Top-level umbrella CHOICE aggregator (e.g. NR-RRC-Root-PDU / LTE-RRC-Root-PDU):
            // place it #1 for one-shot full Rust codegen, followed by its top logical channel
            // & Inter-Node message children (preferring *-Message PDUs) for quick Trace selection.
            out.push(top.name.clone());
            let mut direct_children: Vec<&RankedRoot> = adj[top.idx]
                .iter()
                .filter_map(|v| idx_to_ranked.get(v).map(|&pos| &ranked[pos]))
                .filter(|r| r.is_composite)
                .collect();
            direct_children.sort_by(|a, b| {
                let a_msg = a.name.ends_with("-Message") || a.name.contains("-Message-");
                let b_msg = b.name.ends_with("-Message") || b.name.contains("-Message-");
                b_msg
                    .cmp(&a_msg)
                    .then_with(|| b.reach.cmp(&a.reach))
                    .then_with(|| a.name.cmp(&b.name))
            });
            for child in direct_children {
                if !out.iter().any(|existing| existing == &child.name) {
                    out.push(child.name.clone());
                    if out.len() >= 12 {
                        break;
                    }
                }
            }
        } else {
            // Keep substantial top-level entries (reach >= 3 when max_reach >= 6; else keep all).
            let min_reach = if max_reach >= 6 { 3 } else { 1 };
            for r in &zero_in_composites {
                if r.reach >= min_reach {
                    out.push(r.name.clone());
                    if out.len() >= 12 {
                        break;
                    }
                }
            }
        }
    }

    if out.is_empty() {
        for r in ranked.iter().take(8) {
            out.push(r.name.clone());
        }
    }
    out
}

pub fn infer_default_rule(name: &str, modules: &[String], root_types: &[String]) -> EncodingRuleDto {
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

fn build_default_profile(_default_root: &str) -> String {
    "# VASN 2-Tier SIMD-First Profile\nhot_depth = 4\nsimd_auto_unroll = true\n".to_owned()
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
