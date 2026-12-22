//! Cross-platform `~/.vasn/` user directory manager, bundled 3GPP protocol seeder,
//! custom protocol registry CRUD, user config persistence, and `.hex`/`.bin` file loader.

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use vasn_compiler::CompilerConfig;

use crate::core::dto::{
    AddCustomProtocolRequest, ApiError, ApiResult, BuildProfileDataDto, DeleteProfileResponse,
    EncodingRuleDto, ProfileListResponse, ProtocolEntryDto, ProtocolListResponse,
    ProtocolSourceKindDto, ReadHexFileResponse, SaveHexFileRequest, SaveHexFileResponse,
    SaveProfileRequest, SavedProfileDto, SourceFileDto, UserConfigDto,
};
use crate::core::workspace::{
    MAX_LOCAL_FILES, MAX_LOCAL_TOTAL_BYTES, collect_modules, collect_root_types,
    compile_dto_sources, compute_recommended_roots, infer_default_rule, is_asn_file,
    read_regular_file_bounded,
};

/// Schema version for built-in 3GPP protocol seeding under `~/.vasn/protocols/builtin/`.
const BUILTIN_SEED_VERSION: u32 = 3;

/// Deprecated synthetic umbrella root modules removed in seed version 3; deleted on upgrade.
const DEPRECATED_BUILTIN_FILES: &[(&str, &str)] = &[
    ("lte-rrc", "LTE-RRC-Root.asn"),
    ("nr-rrc", "NR-RRC-Root.asn"),
];

/// Maximum size for a single `.hex` / `.bin` signaling file (4 MiB).
const MAX_HEX_FILE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum size for a single `.vasn-profile.json` file (1 MiB).
const MAX_PROFILE_FILE_BYTES: usize = 1024 * 1024;

/// Canonical filename suffix for persisted user build profiles.
const PROFILE_FILE_SUFFIX: &str = ".vasn-profile.json";

/// Monotonic counter ensuring collision-free temporary profile filenames.
static PROFILE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Copy, Clone)]
struct BuiltinProtocolSpec {
    id: &'static str,
    name: &'static str,
    spec: &'static str,
    description: &'static str,
    default_rule: EncodingRuleDto,
    default_root: &'static str,
}

const BUILTIN_PROTOCOLS: &[BuiltinProtocolSpec] = &[
    BuiltinProtocolSpec {
        id: "s1ap",
        name: "S1AP",
        spec: "3GPP TS 36.413 V17.5.0",
        description: "4G LTE S1 Application Protocol (eNB <-> MME, APER)",
        default_rule: EncodingRuleDto::Aper,
        default_root: "S1AP-PDU",
    },
    BuiltinProtocolSpec {
        id: "x2ap",
        name: "X2AP",
        spec: "3GPP TS 36.423 V17.5.0",
        description: "4G LTE X2 Application Protocol (eNB <-> eNB, APER)",
        default_rule: EncodingRuleDto::Aper,
        default_root: "X2AP-PDU",
    },
    BuiltinProtocolSpec {
        id: "ngap",
        name: "NGAP",
        spec: "3GPP TS 38.413 V17.5.0",
        description: "5G NR NG Application Protocol (gNB <-> AMF, APER)",
        default_rule: EncodingRuleDto::Aper,
        default_root: "NGAP-PDU",
    },
    BuiltinProtocolSpec {
        id: "xnap",
        name: "XnAP",
        spec: "3GPP TS 38.423 V17.5.0",
        description: "5G NR Xn Application Protocol (gNB <-> gNB, APER)",
        default_rule: EncodingRuleDto::Aper,
        default_root: "XnAP-PDU",
    },
    BuiltinProtocolSpec {
        id: "lte-rrc",
        name: "LTE RRC",
        spec: "3GPP TS 36.331 V17.5.0",
        description: "4G E-UTRA Radio Resource Control (UE <-> eNB, UPER)",
        default_rule: EncodingRuleDto::Uper,
        default_root: "UL-CCCH-Message",
    },
    BuiltinProtocolSpec {
        id: "nr-rrc",
        name: "NR RRC",
        spec: "3GPP TS 38.331 V17.5.0",
        description: "5G NR Radio Resource Control (UE <-> gNB, UPER)",
        default_rule: EncodingRuleDto::Uper,
        default_root: "UL-CCCH-Message",
    },
];

/// On-disk JSON manifest stored at `~/.vasn/protocols/registry.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProtocolRegistryFile {
    builtin_seed_version: u32,
    #[serde(default)]
    custom_protocols: Vec<CustomProtocolRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CustomProtocolRecord {
    id: String,
    name: String,
    description: String,
    default_rule: EncodingRuleDto,
    default_root: String,
    files: Vec<String>,
}

/// On-disk JSON payload stored at `<profiles_dir>/<id>.vasn-profile.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedProfileFile {
    #[serde(default)]
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    profile: BuildProfileDataDto,
}

/// Manages `~/.vasn/` seeding (protocols + streams), registry persistence, and user config.
#[derive(Clone, Debug)]
pub struct UserStore {
    user_dir: PathBuf,
    bundled_protocols_dir: Option<PathBuf>,
    bundled_streams_dir: Option<PathBuf>,
    initialized: bool,
}

impl Default for UserStore {
    fn default() -> Self {
        Self::new(None)
    }
}

impl UserStore {
    /// Creates a new [`UserStore`] rooted at `~/.vasn` (or `$VASN_HOME` when set).
    pub fn new(resource_dir: Option<PathBuf>) -> Self {
        Self::new_with_dirs(resolve_user_dir(), resource_dir)
    }

    /// Creates a [`UserStore`] rooted at an explicit directory (used by isolated tests).
    pub fn new_with_dirs(user_dir: PathBuf, resource_dir: Option<PathBuf>) -> Self {
        let bundled_protocols_dir = resolve_bundled_protocols_dir(resource_dir.as_deref());
        let bundled_streams_dir = resolve_bundled_streams_dir(resource_dir.as_deref());
        Self {
            user_dir,
            bundled_protocols_dir,
            bundled_streams_dir,
            initialized: false,
        }
    }

    /// Updates the Tauri `resource_dir` hint (e.g. from `.setup()`) and re-seeds if needed.
    pub fn set_resource_dir(&mut self, resource_dir: Option<PathBuf>) {
        if let Some(found) = resolve_bundled_protocols_dir(resource_dir.as_deref()) {
            self.bundled_protocols_dir = Some(found);
        }
        if let Some(found) = resolve_bundled_streams_dir(resource_dir.as_deref()) {
            self.bundled_streams_dir = Some(found);
        }
        self.initialized = false;
    }

    pub fn user_dir(&self) -> &Path {
        &self.user_dir
    }

    pub fn protocols_dir(&self) -> PathBuf {
        self.user_dir.join("protocols")
    }

    pub fn builtin_dir(&self) -> PathBuf {
        self.protocols_dir().join("builtin")
    }

    pub fn custom_dir(&self) -> PathBuf {
        self.protocols_dir().join("custom")
    }

    pub fn default_streams_dir(&self) -> PathBuf {
        self.user_dir.join("streams")
    }

    /// Returns the active signaling streams directory (user override from `config.json`, or `~/.vasn/streams`).
    pub fn effective_streams_dir(&self) -> PathBuf {
        if let Ok(raw) = fs::read_to_string(self.config_path())
            && let Ok(cfg) = serde_json::from_str::<UserConfigDto>(&raw)
            && let Some(custom) = cfg.streams_dir.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            return PathBuf::from(custom);
        }
        self.default_streams_dir()
    }

    pub fn default_profiles_dir(&self) -> PathBuf {
        self.user_dir.join("profiles")
    }

    /// Returns the active build profiles directory (user override from `config.json`, or `~/.vasn/profiles`).
    pub fn effective_profiles_dir(&self) -> PathBuf {
        if let Ok(raw) = fs::read_to_string(self.config_path())
            && let Ok(cfg) = serde_json::from_str::<UserConfigDto>(&raw)
            && let Some(custom) = cfg.profiles_dir.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            return PathBuf::from(custom);
        }
        self.default_profiles_dir()
    }

    fn registry_path(&self) -> PathBuf {
        self.protocols_dir().join("registry.json")
    }

    fn config_path(&self) -> PathBuf {
        self.user_dir.join("config.json")
    }

    /// Ensures `~/.vasn/`, `config.json`, `protocols/builtin/`, `protocols/custom/`, `streams/`, and `profiles/`
    /// exist and seeds bundled 3GPP protocol modules & signaling `.hex` streams without overwriting user files.
    pub fn ensure_initialized(&mut self) -> ApiResult<()> {
        if self.initialized
            && self.registry_path().is_file()
            && self.default_streams_dir().is_dir()
            && self.default_profiles_dir().is_dir()
        {
            return Ok(());
        }

        fs::create_dir_all(self.builtin_dir()).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!(
                    "failed to initialize user protocol directory `{}`",
                    self.builtin_dir().display()
                ),
                e.to_string(),
            )
        })?;
        fs::create_dir_all(self.custom_dir()).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!(
                    "failed to initialize custom protocol directory `{}`",
                    self.custom_dir().display()
                ),
                e.to_string(),
            )
        })?;
        fs::create_dir_all(self.default_streams_dir()).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!(
                    "failed to initialize user streams directory `{}`",
                    self.default_streams_dir().display()
                ),
                e.to_string(),
            )
        })?;
        fs::create_dir_all(self.default_profiles_dir()).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!(
                    "failed to initialize user profiles directory `{}`",
                    self.default_profiles_dir().display()
                ),
                e.to_string(),
            )
        })?;

        if !self.config_path().exists() {
            let _ = write_json_file(&self.config_path(), &UserConfigDto::default());
        }

        let mut reg = self.load_registry_file();
        let needs_proto_seed = reg.builtin_seed_version < BUILTIN_SEED_VERSION
            || BUILTIN_PROTOCOLS.iter().any(|spec| {
                let target = self.builtin_dir().join(spec.id);
                list_asn_files_in_dir(&target).is_empty()
            });

        if needs_proto_seed {
            self.seed_builtin_files(false)?;
            reg.builtin_seed_version = BUILTIN_SEED_VERSION;
            write_json_file(&self.registry_path(), &reg)?;
        } else if !self.registry_path().exists() {
            reg.builtin_seed_version = BUILTIN_SEED_VERSION;
            write_json_file(&self.registry_path(), &reg)?;
        }

        // Seed bundled pre-stored 3GPP signaling .hex streams into ~/.vasn/streams/ when absent
        self.seed_builtin_streams(false)?;

        self.initialized = true;
        Ok(())
    }

    fn seed_builtin_files(&self, force_overwrite: bool) -> ApiResult<()> {
        let Some(src_root) = self.bundled_protocols_dir.as_ref() else {
            return Ok(());
        };
        for spec in BUILTIN_PROTOCOLS {
            let src_dir = src_root.join(spec.id);
            if !src_dir.is_dir() {
                continue;
            }
            let dst_dir = self.builtin_dir().join(spec.id);
            if force_overwrite && dst_dir.exists() {
                let _ = fs::remove_dir_all(&dst_dir);
            }
            fs::create_dir_all(&dst_dir).map_err(|e| {
                ApiError::with_detail(
                    "IO_ERROR",
                    format!("failed to create `{}`", dst_dir.display()),
                    e.to_string(),
                )
            })?;
            for &(dep_proto, dep_file) in DEPRECATED_BUILTIN_FILES {
                if dep_proto == spec.id {
                    let stale = dst_dir.join(dep_file);
                    if stale.is_file() {
                        let _ = fs::remove_file(&stale);
                    }
                }
            }
            for src_file in list_asn_files_in_dir(&src_dir) {
                if let Some(name) = src_file.file_name() {
                    let dst_file = dst_dir.join(name);
                    if force_overwrite || !dst_file.is_file() {
                        fs::copy(&src_file, &dst_file).map_err(|e| {
                            ApiError::with_detail(
                                "IO_ERROR",
                                format!(
                                    "failed to seed bundled protocol file `{}`",
                                    dst_file.display()
                                ),
                                e.to_string(),
                            )
                        })?;
                    }
                }
            }
        }
        Ok(())
    }

    fn seed_builtin_streams(&self, force_overwrite: bool) -> ApiResult<()> {
        let Some(src_root) = self.bundled_streams_dir.as_ref() else {
            return Ok(());
        };
        for spec in BUILTIN_PROTOCOLS {
            let src_dir = src_root.join(spec.id);
            if !src_dir.is_dir() {
                continue;
            }
            let dst_dir = self.default_streams_dir().join(spec.id);
            fs::create_dir_all(&dst_dir).map_err(|e| {
                ApiError::with_detail(
                    "IO_ERROR",
                    format!("failed to create `{}`", dst_dir.display()),
                    e.to_string(),
                )
            })?;
            for src_file in list_hex_files_in_dir(&src_dir) {
                if let Some(name) = src_file.file_name() {
                    let dst_file = dst_dir.join(name);
                    if force_overwrite || !dst_file.is_file() {
                        fs::copy(&src_file, &dst_file).map_err(|e| {
                            ApiError::with_detail(
                                "IO_ERROR",
                                format!(
                                    "failed to seed bundled stream file `{}`",
                                    dst_file.display()
                                ),
                                e.to_string(),
                            )
                        })?;
                    }
                }
            }
        }
        Ok(())
    }

    fn load_registry_file(&self) -> ProtocolRegistryFile {
        let path = self.registry_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return ProtocolRegistryFile::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Re-copies all 6 built-in 3GPP protocols & missing pre-stored streams without touching `custom/` or user streams.
    pub fn reset_builtin_protocols(&mut self) -> ApiResult<ProtocolListResponse> {
        self.initialized = false;
        self.ensure_initialized()?;
        self.seed_builtin_files(true)?;
        self.seed_builtin_streams(false)?;
        let mut reg = self.load_registry_file();
        reg.builtin_seed_version = BUILTIN_SEED_VERSION;
        write_json_file(&self.registry_path(), &reg)?;
        self.list_protocols()
    }

    /// Lists all built-in 3GPP protocols and user-added custom protocols in `~/.vasn/protocols/`.
    pub fn list_protocols(&mut self) -> ApiResult<ProtocolListResponse> {
        self.ensure_initialized()?;
        let reg = self.load_registry_file();
        let mut protocols = Vec::new();

        for spec in BUILTIN_PROTOCOLS {
            let dir = self.builtin_dir().join(spec.id);
            let files: Vec<String> = list_asn_files_in_dir(&dir)
                .into_iter()
                .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(ToOwned::to_owned))
                .collect();
            if files.is_empty() {
                continue;
            }
            protocols.push(ProtocolEntryDto {
                id: spec.id.to_owned(),
                name: spec.name.to_owned(),
                spec: spec.spec.to_owned(),
                description: spec.description.to_owned(),
                source_kind: ProtocolSourceKindDto::Builtin,
                default_rule: spec.default_rule,
                default_root: spec.default_root.to_owned(),
                file_count: files.len(),
                files,
                dir_path: dir.to_string_lossy().into_owned(),
            });
        }

        for rec in &reg.custom_protocols {
            let dir = self.custom_dir().join(&rec.id);
            let files: Vec<String> = list_asn_files_in_dir(&dir)
                .into_iter()
                .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(ToOwned::to_owned))
                .collect();
            if files.is_empty() {
                continue;
            }
            protocols.push(ProtocolEntryDto {
                id: rec.id.clone(),
                name: rec.name.clone(),
                spec: "Custom".to_owned(),
                description: rec.description.clone(),
                source_kind: ProtocolSourceKindDto::Custom,
                default_rule: rec.default_rule,
                default_root: rec.default_root.clone(),
                file_count: files.len(),
                files,
                dir_path: dir.to_string_lossy().into_owned(),
            });
        }

        Ok(ProtocolListResponse {
            user_dir: self.user_dir.to_string_lossy().into_owned(),
            protocols_dir: self.protocols_dir().to_string_lossy().into_owned(),
            streams_dir: self.effective_streams_dir().to_string_lossy().into_owned(),
            default_streams_dir: self.default_streams_dir().to_string_lossy().into_owned(),
            profiles_dir: self.effective_profiles_dir().to_string_lossy().into_owned(),
            default_profiles_dir: self.default_profiles_dir().to_string_lossy().into_owned(),
            protocols,
        })
    }

    /// Loads the ASN.1 source files and metadata of a registered protocol by ID.
    pub fn load_protocol_sources(
        &mut self,
        protocol_id: &str,
    ) -> ApiResult<(ProtocolEntryDto, Vec<SourceFileDto>)> {
        let list = self.list_protocols()?;
        let entry = list
            .protocols
            .into_iter()
            .find(|p| p.id == protocol_id)
            .ok_or_else(|| {
                ApiError::new(
                    "PROTOCOL_NOT_FOUND",
                    format!("protocol `{protocol_id}` not found in ~/.vasn/protocols"),
                )
            })?;

        let dir = PathBuf::from(&entry.dir_path);
        let asn_files = list_asn_files_in_dir(&dir);
        if asn_files.is_empty() {
            return Err(ApiError::new(
                "PROTOCOL_NOT_FOUND",
                format!("no .asn files found for protocol `{protocol_id}`"),
            ));
        }

        let mut remaining = MAX_LOCAL_TOTAL_BYTES;
        let mut sources = Vec::with_capacity(asn_files.len());
        for fp in asn_files.into_iter().take(MAX_LOCAL_FILES) {
            let content = read_regular_file_bounded(&fp, remaining)?;
            remaining = remaining.saturating_sub(content.len());
            let filename = fp
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("module.asn")
                .to_owned();
            sources.push(SourceFileDto { filename, content });
        }
        Ok((entry, sources))
    }

    /// Validates, compiles, copies `.asn` files into `~/.vasn/protocols/custom/<id>/`,
    /// and registers a new user custom protocol.
    pub fn add_custom_protocol(
        &mut self,
        req: AddCustomProtocolRequest,
    ) -> ApiResult<ProtocolEntryDto> {
        self.ensure_initialized()?;
        let name = req.name.trim();
        if name.is_empty() {
            return Err(ApiError::new("BAD_REQUEST", "protocol name must not be empty"));
        }
        if req.paths.is_empty() {
            return Err(ApiError::new(
                "BAD_REQUEST",
                "at least one .asn/.asn1 file path is required",
            ));
        }

        let mut remaining = MAX_LOCAL_TOTAL_BYTES;
        let mut sources: Vec<SourceFileDto> = Vec::with_capacity(req.paths.len());
        let mut seen_names = std::collections::BTreeSet::new();
        for raw in &req.paths {
            if raw.contains('\0') {
                return Err(ApiError::new("INVALID_PATH", "path must not contain NUL bytes"));
            }
            let p = Path::new(raw);
            if !is_asn_file(p) {
                return Err(ApiError::new(
                    "INVALID_PATH",
                    format!("only .asn and .asn1 files are allowed: `{raw}`"),
                ));
            }
            let content = read_regular_file_bounded(p, remaining)?;
            remaining = remaining.saturating_sub(content.len());
            let base = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("module.asn")
                .to_owned();
            let mut unique_name = base.clone();
            let mut suffix = 2usize;
            while !seen_names.insert(unique_name.clone()) {
                let stem = Path::new(&base)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("module");
                let ext = Path::new(&base)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("asn");
                unique_name = format!("{stem}_{suffix}.{ext}");
                suffix += 1;
            }
            sources.push(SourceFileDto {
                filename: unique_name,
                content,
            });
            if sources.len() > MAX_LOCAL_FILES {
                return Err(ApiError::new(
                    "PAYLOAD_TOO_LARGE",
                    format!("exceeded maximum of {MAX_LOCAL_FILES} ASN.1 files"),
                ));
            }
        }

        // Compile before saving so incomplete/broken schemas report exact diagnostics first!
        let cfg = CompilerConfig {
            emit_debug_meta: true,
            ..CompilerConfig::default()
        };
        let schema = compile_dto_sources(&sources, &cfg)?;
        let modules = collect_modules(&schema);
        let root_types = collect_root_types(&schema);
        let recommended = compute_recommended_roots(&schema);

        let default_rule = req
            .default_rule
            .unwrap_or_else(|| infer_default_rule(name, &modules, &root_types));
        let default_root = req
            .default_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && root_types.iter().any(|r| r == s))
            .map(ToOwned::to_owned)
            .or_else(|| recommended.first().cloned())
            .or_else(|| root_types.first().cloned())
            .unwrap_or_default();

        let mut reg = self.load_registry_file();
        let base_slug = slugify_id(name);
        let mut id = format!("custom-{base_slug}");
        let mut idx = 2usize;
        while reg.custom_protocols.iter().any(|p| p.id == id)
            || BUILTIN_PROTOCOLS.iter().any(|b| b.id == id)
            || self.custom_dir().join(&id).exists()
        {
            id = format!("custom-{base_slug}-{idx}");
            idx += 1;
        }

        let target_dir = self.custom_dir().join(&id);
        fs::create_dir_all(&target_dir).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!("failed to create `{}`", target_dir.display()),
                e.to_string(),
            )
        })?;

        let mut filenames = Vec::with_capacity(sources.len());
        for src in &sources {
            let dst = target_dir.join(&src.filename);
            if let Err(e) = fs::write(&dst, &src.content) {
                let _ = fs::remove_dir_all(&target_dir);
                return Err(ApiError::with_detail(
                    "IO_ERROR",
                    format!("failed to copy `{}`", dst.display()),
                    e.to_string(),
                ));
            }
            filenames.push(src.filename.clone());
        }
        filenames.sort();

        let description = if req.description.trim().is_empty() {
            format!("{} ({} ASN.1 files)", name, filenames.len())
        } else {
            req.description.trim().to_owned()
        };

        reg.custom_protocols.push(CustomProtocolRecord {
            id: id.clone(),
            name: name.to_owned(),
            description: description.clone(),
            default_rule,
            default_root: default_root.clone(),
            files: filenames.clone(),
        });
        write_json_file(&self.registry_path(), &reg)?;

        Ok(ProtocolEntryDto {
            id,
            name: name.to_owned(),
            spec: "Custom".to_owned(),
            description,
            source_kind: ProtocolSourceKindDto::Custom,
            default_rule,
            default_root,
            file_count: filenames.len(),
            files: filenames,
            dir_path: target_dir.to_string_lossy().into_owned(),
        })
    }

    /// Removes a user-added custom protocol from `~/.vasn/protocols/custom/` and `registry.json`.
    pub fn delete_custom_protocol(&mut self, protocol_id: &str) -> ApiResult<ProtocolListResponse> {
        self.ensure_initialized()?;
        if BUILTIN_PROTOCOLS.iter().any(|b| b.id == protocol_id) {
            return Err(ApiError::new(
                "BAD_REQUEST",
                format!("built-in protocol `{protocol_id}` cannot be deleted"),
            ));
        }
        let mut reg = self.load_registry_file();
        let before = reg.custom_protocols.len();
        reg.custom_protocols.retain(|p| p.id != protocol_id);
        if reg.custom_protocols.len() == before {
            return Err(ApiError::new(
                "PROTOCOL_NOT_FOUND",
                format!("custom protocol `{protocol_id}` not found"),
            ));
        }
        let target_dir = self.custom_dir().join(protocol_id);
        if target_dir.exists() {
            let _ = fs::remove_dir_all(&target_dir);
        }
        write_json_file(&self.registry_path(), &reg)?;
        self.list_protocols()
    }

    /// Reads `~/.vasn/config.json` (returning defaults if absent or invalid).
    pub fn get_user_config(&mut self) -> ApiResult<UserConfigDto> {
        self.ensure_initialized()?;
        let path = self.config_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return Ok(UserConfigDto::default());
        };
        let mut cfg: UserConfigDto = serde_json::from_str(&raw).unwrap_or_default();
        if !matches!(cfg.palette.as_str(), "nordic" | "warm" | "swiss") {
            cfg.palette = "nordic".to_owned();
        }
        Ok(cfg)
    }

    /// Persists user settings to `~/.vasn/config.json`.
    pub fn save_user_config(&mut self, mut cfg: UserConfigDto) -> ApiResult<UserConfigDto> {
        self.ensure_initialized()?;
        if !matches!(cfg.palette.as_str(), "nordic" | "warm" | "swiss") {
            cfg.palette = "nordic".to_owned();
        }
        cfg.streams_dir = normalize_optional_dir(cfg.streams_dir, "streamsDir")?;
        cfg.profiles_dir = normalize_optional_dir(cfg.profiles_dir, "profilesDir")?;
        write_json_file(&self.config_path(), &cfg)?;
        Ok(cfg)
    }

    /// Lists the single built-in `default` preset followed by all user `*.vasn-profile.json`
    /// files in the effective profiles directory (`~/.vasn/profiles` or user override).
    pub fn list_profiles(&mut self) -> ApiResult<ProfileListResponse> {
        self.ensure_initialized()?;
        let profiles_dir = self.effective_profiles_dir();
        let default_profiles_dir = self.default_profiles_dir();

        let mut profiles = vec![SavedProfileDto {
            id: "default".to_owned(),
            name: "Default".to_owned(),
            description: "Memory pool · No list caps · No hot types · SIMD auto-unroll ON"
                .to_owned(),
            is_builtin: true,
            file_path: None,
            profile: BuildProfileDataDto::default(),
        }];

        let mut user_profiles: Vec<SavedProfileDto> = Vec::new();
        if let Ok(rd) = fs::read_dir(&profiles_dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Some(slug) = fname.strip_suffix(PROFILE_FILE_SUFFIX) else {
                    continue;
                };
                if slug.eq_ignore_ascii_case("default") || !is_valid_profile_slug(slug) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                    continue;
                }
                let Ok(raw) = read_regular_file_bounded(&path, MAX_PROFILE_FILE_BYTES) else {
                    continue;
                };
                let Ok(parsed) = serde_json::from_str::<SavedProfileFile>(&raw) else {
                    continue;
                };
                let name = parsed.name.trim();
                let display_name = if name.is_empty() {
                    slug.to_owned()
                } else {
                    name.to_owned()
                };
                user_profiles.push(SavedProfileDto {
                    id: slug.to_owned(),
                    name: display_name,
                    description: parsed.description.trim().to_owned(),
                    is_builtin: false,
                    file_path: Some(path.to_string_lossy().into_owned()),
                    profile: parsed.profile,
                });
            }
        }

        user_profiles.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        profiles.extend(user_profiles);

        Ok(ProfileListResponse {
            profiles_dir: profiles_dir.to_string_lossy().into_owned(),
            default_profiles_dir: default_profiles_dir.to_string_lossy().into_owned(),
            profiles,
        })
    }

    /// Validates and atomically saves (creates or updates) a structured user build profile
    /// `<id>.vasn-profile.json` under the effective profiles directory.
    pub fn save_profile(&mut self, req: SaveProfileRequest) -> ApiResult<SavedProfileDto> {
        self.ensure_initialized()?;

        let name = req.name.trim();
        if name.is_empty() {
            return Err(ApiError::new(
                "INVALID_PROFILE",
                "profile name must not be empty",
            ));
        }
        let description = req.description.trim().to_owned();
        let profile = validate_and_normalize_profile(req.profile)?;

        let profiles_dir = self.effective_profiles_dir();
        fs::create_dir_all(&profiles_dir).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!(
                    "failed to initialize profiles directory `{}`",
                    profiles_dir.display()
                ),
                e.to_string(),
            )
        })?;

        let id = if let Some(raw_id) = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if raw_id.eq_ignore_ascii_case("default") {
                return Err(ApiError::new(
                    "BAD_REQUEST",
                    "built-in `default` profile is read-only and cannot be overwritten",
                ));
            }
            if !is_valid_profile_slug(raw_id) {
                return Err(ApiError::new(
                    "INVALID_PATH",
                    format!(
                        "invalid profile id `{raw_id}` (use ASCII letters, digits, `-`, or `_`)"
                    ),
                ));
            }
            raw_id.to_owned()
        } else {
            let mut base = slugify_profile_id(name);
            if base.eq_ignore_ascii_case("default") {
                base = "custom-default".to_owned();
            }
            let mut candidate = base.clone();
            let mut idx = 2usize;
            while profiles_dir
                .join(format!("{candidate}{PROFILE_FILE_SUFFIX}"))
                .exists()
            {
                candidate = format!("{base}-{idx}");
                idx += 1;
            }
            candidate
        };

        let target_path = profiles_dir.join(format!("{id}{PROFILE_FILE_SUFFIX}"));
        if let Ok(meta) = fs::symlink_metadata(&target_path)
            && (meta.file_type().is_symlink() || !meta.file_type().is_file())
        {
            return Err(ApiError::new(
                "INVALID_PATH",
                format!(
                    "profile target must be a regular file (not symlink): `{}`",
                    target_path.display()
                ),
            ));
        }

        let payload = SavedProfileFile {
            id: id.clone(),
            name: name.to_owned(),
            description: description.clone(),
            profile: profile.clone(),
        };
        write_json_file_atomic(&target_path, &payload)?;

        Ok(SavedProfileDto {
            id,
            name: name.to_owned(),
            description,
            is_builtin: false,
            file_path: Some(target_path.to_string_lossy().into_owned()),
            profile,
        })
    }

    /// Deletes a user build profile `<id>.vasn-profile.json` from the effective profiles directory.
    pub fn delete_profile(&mut self, id: &str) -> ApiResult<DeleteProfileResponse> {
        self.ensure_initialized()?;
        let trimmed = id.trim();
        if trimmed.eq_ignore_ascii_case("default") {
            return Err(ApiError::new(
                "BAD_REQUEST",
                "built-in `default` profile cannot be deleted",
            ));
        }
        if !is_valid_profile_slug(trimmed) {
            return Err(ApiError::new(
                "INVALID_PATH",
                format!("invalid profile id `{trimmed}`"),
            ));
        }

        let target_path = self
            .effective_profiles_dir()
            .join(format!("{trimmed}{PROFILE_FILE_SUFFIX}"));
        match fs::symlink_metadata(&target_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                    return Err(ApiError::new(
                        "INVALID_PATH",
                        format!(
                            "refusing to delete non-regular profile path `{}`",
                            target_path.display()
                        ),
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ApiError::new(
                    "PROFILE_NOT_FOUND",
                    format!("build profile `{trimmed}` not found"),
                ));
            }
            Err(e) => {
                return Err(ApiError::with_detail(
                    "IO_ERROR",
                    format!("failed to inspect `{}`", target_path.display()),
                    e.to_string(),
                ));
            }
        }

        fs::remove_file(&target_path).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!("failed to delete profile `{}`", target_path.display()),
                e.to_string(),
            )
        })?;

        Ok(DeleteProfileResponse {
            deleted: true,
            id: trimmed.to_owned(),
        })
    }
}

/// Reads a local `.hex`, `.txt`, `.bin`, or `.per` signaling file and returns clean
/// uppercase hex pairs along with optional `# Protocol / Rule / Root / Description` hints.
pub fn read_hex_file(raw_path: &str) -> ApiResult<ReadHexFileResponse> {
    if raw_path.trim().is_empty() || raw_path.contains('\0') {
        return Err(ApiError::new("INVALID_PATH", "hex file path is invalid"));
    }
    let path = Path::new(raw_path.trim());
    let lmeta = fs::symlink_metadata(path).map_err(|_| {
        ApiError::new("INVALID_PATH", format!("hex file does not exist: `{raw_path}`"))
    })?;
    if lmeta.file_type().is_symlink() || !lmeta.file_type().is_file() {
        return Err(ApiError::new(
            "INVALID_PATH",
            format!("expected regular file (not symlink): `{raw_path}`"),
        ));
    }

    let file = File::open(path).map_err(|e| {
        ApiError::with_detail(
            "IO_ERROR",
            format!("failed to open `{}`", path.display()),
            e.to_string(),
        )
    })?;
    let mut raw_bytes = Vec::new();
    file.take((MAX_HEX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut raw_bytes)
        .map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!("failed to read `{}`", path.display()),
                e.to_string(),
            )
        })?;
    if raw_bytes.len() > MAX_HEX_FILE_BYTES {
        return Err(ApiError::new(
            "PAYLOAD_TOO_LARGE",
            "signaling file exceeds 4 MiB limit",
        ));
    }

    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("payload.hex")
        .to_owned();
    let is_binary_ext = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bin") || ext.eq_ignore_ascii_case("per"));

    if is_binary_ext {
        if raw_bytes.is_empty() {
            return Err(ApiError::new("INVALID_HEX", "binary payload file is empty"));
        }
        return Ok(ReadHexFileResponse {
            path: path.to_string_lossy().into_owned(),
            filename,
            hex: format_hex_bytes(&raw_bytes),
            byte_len: raw_bytes.len(),
            hint_protocol: None,
            hint_rule: None,
            hint_root: None,
            hint_description: None,
        });
    }

    match String::from_utf8(raw_bytes.clone()) {
        Ok(text) => parse_hex_text(path, filename, &text),
        Err(_) => {
            if raw_bytes.is_empty() {
                return Err(ApiError::new("INVALID_HEX", "payload file is empty"));
            }
            Ok(ReadHexFileResponse {
                path: path.to_string_lossy().into_owned(),
                filename,
                hex: format_hex_bytes(&raw_bytes),
                byte_len: raw_bytes.len(),
                hint_protocol: None,
                hint_rule: None,
                hint_root: None,
                hint_description: None,
            })
        }
    }
}

fn parse_hex_text(path: &Path, filename: String, text: &str) -> ApiResult<ReadHexFileResponse> {
    let mut hint_protocol = None;
    let mut hint_rule = None;
    let mut hint_root = None;
    let mut hint_description = None;
    let mut digits = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(comment) = trimmed
            .strip_prefix('#')
            .or_else(|| trimmed.strip_prefix("//"))
            .or_else(|| trimmed.strip_prefix("--"))
        {
            let c = comment.trim();
            if let Some(rest) = strip_header_key(c, "protocol") {
                hint_protocol = Some(rest.to_owned());
            } else if let Some(rest) = strip_header_key(c, "rule") {
                if rest.eq_ignore_ascii_case("aper") {
                    hint_rule = Some(EncodingRuleDto::Aper);
                } else if rest.eq_ignore_ascii_case("uper") {
                    hint_rule = Some(EncodingRuleDto::Uper);
                }
            } else if let Some(rest) = strip_header_key(c, "root") {
                hint_root = Some(rest.to_owned());
            } else if let Some(rest) = strip_header_key(c, "description") {
                hint_description = Some(rest.to_owned());
            }
            continue;
        }

        // Strip trailing inline comments after '#' or '//'
        let data_part = trimmed
            .split('#')
            .next()
            .unwrap_or(trimmed)
            .split("//")
            .next()
            .unwrap_or(trimmed);

        for token in data_part.split(|c: char| {
            c.is_ascii_whitespace() || c == ':' || c == ',' || c == '-' || c == '_'
        }) {
            let tok = token
                .strip_prefix("0x")
                .or_else(|| token.strip_prefix("0X"))
                .unwrap_or(token);
            for ch in tok.chars() {
                if ch.is_ascii_hexdigit() {
                    digits.push(ch.to_ascii_uppercase());
                } else {
                    return Err(ApiError::new(
                        "INVALID_HEX",
                        format!("unexpected character `{ch}` in hex file `{filename}`"),
                    ));
                }
            }
        }
    }

    if digits.is_empty() {
        return Err(ApiError::new(
            "INVALID_HEX",
            format!("no hexadecimal bytes found in `{filename}`"),
        ));
    }
    if !digits.len().is_multiple_of(2) {
        return Err(ApiError::new(
            "INVALID_HEX",
            format!(
                "odd number of hexadecimal digits ({}) in `{filename}`",
                digits.len()
            ),
        ));
    }

    let byte_len = digits.len() / 2;
    let mut spaced = String::with_capacity(digits.len() + byte_len);
    for (i, chunk) in digits.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        if i > 0 {
            spaced.push(' ');
        }
        spaced.push(chunk[0] as char);
        spaced.push(chunk[1] as char);
    }

    Ok(ReadHexFileResponse {
        path: path.to_string_lossy().into_owned(),
        filename,
        hex: spaced,
        byte_len,
        hint_protocol,
        hint_rule,
        hint_root,
        hint_description,
    })
}

fn strip_header_key<'a>(comment: &'a str, key: &str) -> Option<&'a str> {
    let (k, v) = comment.split_once(':')?;
    if k.trim().eq_ignore_ascii_case(key) {
        let val = v.trim();
        if !val.is_empty() {
            return Some(val);
        }
    }
    None
}

fn format_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

/// Resolves `~/.vasn` (`$VASN_HOME` override -> `$USERPROFILE/.vasn` or `$HOME/.vasn`).
pub fn resolve_user_dir() -> PathBuf {
    if let Some(custom) = env::var_os("VASN_HOME") {
        let p = PathBuf::from(custom);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    if let Some(home) = env::var_os("HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(home).join(".vasn");
    }
    if let Some(profile) = env::var_os("USERPROFILE").filter(|s| !s.is_empty()) {
        return PathBuf::from(profile).join(".vasn");
    }
    if let (Some(drive), Some(path)) = (env::var_os("HOMEDRIVE"), env::var_os("HOMEPATH")) {
        let mut combined = drive;
        combined.push(path);
        if !combined.is_empty() {
            return PathBuf::from(combined).join(".vasn");
        }
    }
    env::temp_dir().join(".vasn")
}

/// Resolves the bundled 3GPP protocols directory across both installed Tauri bundles and dev checkouts.
pub fn resolve_bundled_protocols_dir(resource_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(res) = resource_dir {
        for cand in [res.join("resources").join("protocols"), res.join("protocols")] {
            if is_valid_protocols_root(&cand) {
                return Some(cand);
            }
        }
    }

    let mut seeds = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        seeds.push(cwd);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(parent) = exe.parent()
    {
        seeds.push(parent.to_path_buf());
    }
    // Compile-time fallback for cargo test / dev runs inside the workspace
    seeds.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));

    for seed in seeds {
        let mut cur = seed.as_path();
        for _ in 0..8 {
            for rel in [
                "resources/protocols",
                "src-tauri/resources/protocols",
                "vasn-desktop/src-tauri/resources/protocols",
            ] {
                let cand = cur.join(rel);
                if is_valid_protocols_root(&cand) {
                    return Some(cand);
                }
            }
            match cur.parent() {
                Some(parent) => cur = parent,
                None => break,
            }
        }
    }
    None
}

/// Saves a signaling hex payload as a clean `.hex` file with `# Protocol / Rule / Root` header metadata.
pub fn save_hex_file(req: SaveHexFileRequest) -> ApiResult<SaveHexFileResponse> {
    let raw_path = req.path.trim();
    if raw_path.is_empty() || raw_path.contains('\0') {
        return Err(ApiError::new("INVALID_PATH", "output path is invalid"));
    }
    let path = Path::new(raw_path);
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(ApiError::new(
            "INVALID_PATH",
            format!("refusing to overwrite symlink: `{raw_path}`"),
        ));
    }

    let digits: String = req
        .hex
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if digits.is_empty() {
        return Err(ApiError::new(
            "INVALID_HEX",
            "cannot save empty hexadecimal stream",
        ));
    }
    if !digits.len().is_multiple_of(2) {
        return Err(ApiError::new(
            "INVALID_HEX",
            format!("odd number of hexadecimal digits ({})", digits.len()),
        ));
    }

    let hex_byte_len = digits.len() / 2;
    let mut out = String::new();
    if let Some(proto) = req.protocol.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("# Protocol: {proto}\n"));
    }
    if let Some(rule) = req.rule {
        let label = match rule {
            EncodingRuleDto::Aper => "APER",
            EncodingRuleDto::Uper => "UPER",
        };
        out.push_str(&format!("# Rule: {label}\n"));
    }
    if let Some(root) = req.root_type.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("# Root: {root}\n"));
    }
    if let Some(desc) = req.description.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("# Description: {desc}\n"));
    }

    let pairs: Vec<String> = digits
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| format!("{}{}", c[0] as char, c[1] as char))
        .collect();
    for line_chunk in pairs.chunks(16) {
        out.push_str(&line_chunk.join(" "));
        out.push('\n');
    }

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!("failed to create directory `{}`", parent.display()),
                e.to_string(),
            )
        })?;
    }
    fs::write(path, &out).map_err(|e| {
        ApiError::with_detail(
            "IO_ERROR",
            format!("failed to save hex stream `{}`", path.display()),
            e.to_string(),
        )
    })?;

    Ok(SaveHexFileResponse {
        saved_path: path.to_string_lossy().into_owned(),
        bytes_written: out.len(),
        hex_byte_len,
    })
}

/// Resolves the bundled 3GPP signaling streams directory across both installed Tauri bundles and dev checkouts.
pub fn resolve_bundled_streams_dir(resource_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(res) = resource_dir {
        for cand in [res.join("resources").join("streams"), res.join("streams")] {
            if is_valid_protocols_root(&cand) {
                return Some(cand);
            }
        }
    }

    let mut seeds = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        seeds.push(cwd);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(parent) = exe.parent()
    {
        seeds.push(parent.to_path_buf());
    }
    seeds.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));

    for seed in seeds {
        let mut cur = seed.as_path();
        for _ in 0..8 {
            for rel in [
                "resources/streams",
                "src-tauri/resources/streams",
                "vasn-desktop/src-tauri/resources/streams",
            ] {
                let cand = cur.join(rel);
                if is_valid_protocols_root(&cand) {
                    return Some(cand);
                }
            }
            match cur.parent() {
                Some(parent) => cur = parent,
                None => break,
            }
        }
    }
    None
}

fn is_valid_protocols_root(dir: &Path) -> bool {
    dir.is_dir() && dir.join("s1ap").is_dir() && dir.join("nr-rrc").is_dir()
}

fn list_hex_files_in_dir(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let is_hex = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("hex")
                    || ext.eq_ignore_ascii_case("txt")
                    || ext.eq_ignore_ascii_case("bin")
                    || ext.eq_ignore_ascii_case("per")
            });
        if !is_hex {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&path)
            && !meta.file_type().is_symlink()
            && meta.file_type().is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn list_asn_files_in_dir(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !is_asn_file(&path) {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&path)
            && !meta.file_type().is_symlink()
            && meta.file_type().is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn write_json_file<T: Serialize>(path: &Path, val: &T) -> ApiResult<()> {
    let content = serde_json::to_string_pretty(val).map_err(|e| {
        ApiError::with_detail("INTERNAL_ERROR", "failed to serialize JSON state", e.to_string())
    })?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!("failed to create directory `{}`", parent.display()),
                e.to_string(),
            )
        })?;
    }
    fs::write(path, content).map_err(|e| {
        ApiError::with_detail(
            "IO_ERROR",
            format!("failed to write `{}`", path.display()),
            e.to_string(),
        )
    })
}

fn write_json_file_atomic<T: Serialize>(path: &Path, val: &T) -> ApiResult<()> {
    let content = serde_json::to_string_pretty(val).map_err(|e| {
        ApiError::with_detail("INTERNAL_ERROR", "failed to serialize JSON state", e.to_string())
    })?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir).map_err(|e| {
            ApiError::with_detail(
                "IO_ERROR",
                format!("failed to create directory `{}`", dir.display()),
                e.to_string(),
            )
        })?;
    }
    let seq = PROFILE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.vasn-tmp-{}-{seq}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("profile.json"),
        std::process::id()
    );
    let tmp_path = match parent {
        Some(dir) => dir.join(tmp_name),
        None => PathBuf::from(tmp_name),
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
    if let Err(e) = tmp_file
        .write_all(content.as_bytes())
        .and_then(|()| tmp_file.flush())
    {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(ApiError::with_detail(
            "IO_ERROR",
            format!("failed to write temporary file `{}`", tmp_path.display()),
            e.to_string(),
        ));
    }
    drop(tmp_file);
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ApiError::with_detail(
            "IO_ERROR",
            format!("failed to commit `{}`", path.display()),
            e.to_string(),
        ));
    }
    Ok(())
}

fn normalize_optional_dir(dir: Option<String>, field: &str) -> ApiResult<Option<String>> {
    let Some(raw) = dir else {
        return Ok(None);
    };
    if raw.contains('\0') {
        return Err(ApiError::new(
            "INVALID_PATH",
            format!("{field} must not contain NUL bytes"),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_owned()))
    }
}

fn validate_and_normalize_profile(mut profile: BuildProfileDataDto) -> ApiResult<BuildProfileDataDto> {
    if profile.schema_version == 0 {
        profile.schema_version = 1;
    }
    // Note: `auto_static_threshold == 0` is valid (disables auto threshold; manual pathCaps only).
    if !(1..=32).contains(&profile.optimization.hot_depth) {
        return Err(ApiError::new(
            "INVALID_PROFILE",
            format!(
                "optimization.hotDepth must be between 1 and 32 (got {})",
                profile.optimization.hot_depth
            ),
        ));
    }
    if let Err(msg) = profile.optimization.cost_model.to_cost_model().validate() {
        return Err(ApiError::new("INVALID_PROFILE", msg));
    }
    let mut clean_caps = BTreeMap::new();
    for (k, v) in profile.memory.path_caps {
        let key = k.trim();
        if key.is_empty() {
            return Err(ApiError::new(
                "INVALID_PROFILE",
                "memory.pathCaps keys must not be empty",
            ));
        }
        if v == 0 {
            return Err(ApiError::new(
                "INVALID_PROFILE",
                format!("memory.pathCaps[`{key}`] must be between 1 and 65535"),
            ));
        }
        clean_caps.insert(key.to_owned(), v);
    }
    profile.memory.path_caps = clean_caps;

    let mut clean_roots = Vec::new();
    for r in profile.codegen.roots {
        let trimmed = r.trim();
        if !trimmed.is_empty() && !clean_roots.iter().any(|x| x == trimmed) {
            clean_roots.push(trimmed.to_owned());
        }
    }
    profile.codegen.roots = clean_roots;

    let mut clean_hot = Vec::new();
    for t in profile.optimization.hot_types {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !clean_hot.iter().any(|x| x == trimmed) {
            clean_hot.push(trimmed.to_owned());
        }
    }
    profile.optimization.hot_types = clean_hot;
    Ok(profile)
}

fn is_valid_profile_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 64
        && !slug.contains("..")
        && !slug.contains('/')
        && !slug.contains('\\')
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn slugify_profile_id(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "profile".to_owned()
    } else {
        trimmed.chars().take(48).collect()
    }
}

fn slugify_id(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "protocol".to_owned()
    } else {
        trimmed.chars().take(36).collect()
    }
}
