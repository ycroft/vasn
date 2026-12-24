//! IPC & HTTP Bridge DTOs shared identically by Tauri v2 commands and `vasn_web_bridge`.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use vasn_compiler::{ApiExportPolicy, CodegenRule, CostModel};
use vasn_tracer::{DecodeDiagnostic, DecodeMode, DecodeStatus, EncodingRule, OutputFormat};
use vasn_value::SpanRole;

/// Structured error payload returned by both Tauri v2 commands and `vasn_web_bridge`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ApiError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Populated on `COMPILE_ERROR` when one or more imported ASN.1 modules are missing
    /// from the selected file set so the UI can guide the user to append them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_modules: Option<Vec<String>>,
}

impl ApiError {
    /// Creates an [`ApiError`] without extra detail.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            detail: None,
            missing_modules: None,
        }
    }

    /// Creates an [`ApiError`] with structured diagnostic detail.
    pub fn with_detail(
        code: impl Into<String>,
        message: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            detail: Some(detail.into()),
            missing_modules: None,
        }
    }

    /// Creates an [`ApiError`] with diagnostic detail and missing ASN.1 module names.
    pub fn with_missing_modules(
        code: impl Into<String>,
        message: impl Into<String>,
        detail: impl Into<String>,
        missing_modules: Vec<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            detail: Some(detail.into()),
            missing_modules: if missing_modules.is_empty() {
                None
            } else {
                Some(missing_modules)
            },
        }
    }

    /// Maps logical error codes onto HTTP status codes for `vasn_web_bridge`.
    pub fn http_status(&self) -> u16 {
        match self.code.as_str() {
            "BAD_REQUEST" | "INVALID_HEX" | "INVALID_PATH" | "INVALID_STORAGE_POLICY"
            | "INVALID_JSON" | "INVALID_PROFILE" | "INVALID_HOT_TYPE" => 400,
            "FORBIDDEN_ORIGIN" | "FORBIDDEN_HOST" | "PATH_TRAVERSAL" | "LOCAL_FS_DISABLED" => 403,
            "NOT_FOUND" | "WORKSPACE_NOT_FOUND" | "PROTOCOL_NOT_FOUND" | "PROFILE_NOT_FOUND"
            | "TYPE_NOT_FOUND" => 404,
            "PROTOCOL_EXISTS" => 409,
            "PAYLOAD_TOO_LARGE" => 413,
            "COMPILE_ERROR" | "DECODE_ERROR" | "ENCODE_ERROR" | "FORMAT_ERROR"
            | "CODEGEN_ERROR" | "PROFILE_ERROR" | "NO_ROOTS_CONFIGURED" => 422,
            "HEADERS_TOO_LARGE" => 431,
            "NOT_IMPLEMENTED" => 501,
            "SERVICE_UNAVAILABLE" => 503,
            _ => 500,
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.detail {
            Some(d) => write!(f, "[{}] {}: {}", self.code, self.message, d),
            None => write!(f, "[{}] {}", self.code, self.message),
        }
    }
}

impl std::error::Error for ApiError {}

/// Convenience result alias for desktop backend operations.
pub type ApiResult<T> = Result<T, ApiError>;

/// Target ITU-T X.691 encoding rule (`"aper"` or `"uper"`).
#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum EncodingRuleDto {
    Aper,
    Uper,
}

impl From<EncodingRuleDto> for EncodingRule {
    fn from(value: EncodingRuleDto) -> Self {
        match value {
            EncodingRuleDto::Aper => Self::Aper,
            EncodingRuleDto::Uper => Self::Uper,
        }
    }
}

impl From<EncodingRule> for EncodingRuleDto {
    fn from(value: EncodingRule) -> Self {
        match value {
            EncodingRule::Aper => Self::Aper,
            EncodingRule::Uper => Self::Uper,
        }
    }
}

impl From<EncodingRuleDto> for CodegenRule {
    fn from(value: EncodingRuleDto) -> Self {
        match value {
            EncodingRuleDto::Aper => Self::Aper,
            EncodingRuleDto::Uper => Self::Uper,
        }
    }
}

/// Editable human-readable payload format (`"json"`, `"xml"`, or `"asn1"`).
#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum PayloadFormatDto {
    Json,
    Xml,
    Asn1,
}

impl From<PayloadFormatDto> for OutputFormat {
    fn from(value: PayloadFormatDto) -> Self {
        match value {
            PayloadFormatDto::Json => Self::Json,
            PayloadFormatDto::Xml => Self::Xml,
            PayloadFormatDto::Asn1 => Self::Asn1,
        }
    }
}

/// 2-tier hybrid unrolling tier name (`"table"` or `"unrolled"`).
#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum UnrollTierDto {
    Table,
    Unrolled,
}

impl From<vasn_compiler::ExecTier> for UnrollTierDto {
    fn from(value: vasn_compiler::ExecTier) -> Self {
        match value {
            vasn_compiler::ExecTier::Unrolled => Self::Unrolled,
            vasn_compiler::ExecTier::TableVm | vasn_compiler::ExecTier::ColdGen => Self::Table,
        }
    }
}

/// Canonical snake_case atomic bit-span role (`SpanRole::as_str()`).
#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum SpanRoleDto {
    #[serde(rename = "value")]
    Value,
    #[serde(rename = "opt_bitmap")]
    OptBitmap,
    #[serde(rename = "ext_marker")]
    ExtMarker,
    #[serde(rename = "ext_bitmap_length")]
    ExtBitmapLength,
    #[serde(rename = "ext_bitmap")]
    ExtBitmap,
    #[serde(rename = "choice_index")]
    ChoiceIndex,
    #[serde(rename = "length")]
    Length,
    #[serde(rename = "align_pad")]
    AlignPad,
    #[serde(rename = "open_type_length")]
    OpenTypeLength,
    #[serde(rename = "fragment_length")]
    FragmentLength,
    #[serde(rename = "pdu_pad")]
    PduPad,
}

impl From<SpanRole> for SpanRoleDto {
    fn from(value: SpanRole) -> Self {
        match value {
            SpanRole::Value => Self::Value,
            SpanRole::PreambleBitmap => Self::OptBitmap,
            SpanRole::ExtensionMarker => Self::ExtMarker,
            SpanRole::ExtBitmapLength => Self::ExtBitmapLength,
            SpanRole::ExtBitmap => Self::ExtBitmap,
            SpanRole::ChoiceIndex => Self::ChoiceIndex,
            SpanRole::LengthDeterminant => Self::Length,
            SpanRole::AlignmentPadding => Self::AlignPad,
            SpanRole::OpenTypeLength => Self::OpenTypeLength,
            SpanRole::FragmentLength => Self::FragmentLength,
            SpanRole::TrailingPduPadding => Self::PduPad,
        }
    }
}

/// High-level semantic color group for bit-grid visualization.
#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum SpanRoleGroupDto {
    Value,
    Preamble,
    Extension,
    Choice,
    Length,
    Padding,
}

/// Single ASN.1 source module file in a workspace.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourceFileDto {
    pub filename: String,
    pub content: String,
}

/// Provenance of a protocol registered in `~/.vasn/protocols/`.
#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ProtocolSourceKindDto {
    Builtin,
    Custom,
}

/// Summary descriptor for a built-in (3GPP Rel-17) or user-saved custom protocol.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolEntryDto {
    pub id: String,
    pub name: String,
    pub spec: String,
    pub description: String,
    pub source_kind: ProtocolSourceKindDto,
    pub default_rule: EncodingRuleDto,
    pub default_root: String,
    pub file_count: usize,
    pub files: Vec<String>,
    pub dir_path: String,
}

/// Response listing all protocols stored in `~/.vasn/protocols/` plus user paths.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolListResponse {
    pub user_dir: String,
    pub protocols_dir: String,
    /// Active signaling streams directory (defaults to `~/.vasn/streams`, customizable in config).
    pub streams_dir: String,
    /// Default built-in signaling streams directory (`~/.vasn/streams`).
    pub default_streams_dir: String,
    /// Active build profiles directory (defaults to `~/.vasn/profiles`, customizable in config).
    pub profiles_dir: String,
    /// Default built-in build profiles directory (`~/.vasn/profiles`).
    pub default_profiles_dir: String,
    pub protocols: Vec<ProtocolEntryDto>,
}

fn default_palette() -> String {
    "nordic".to_owned()
}

/// Persisted user-level settings in `~/.vasn/config.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UserConfigDto {
    pub locale: String,
    pub theme: String,
    #[serde(default = "default_palette")]
    pub palette: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streams_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profiles_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_asn_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hex_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_export_dir: Option<String>,
}

impl Default for UserConfigDto {
    fn default() -> Self {
        Self {
            locale: "zh".to_owned(),
            theme: "light".to_owned(),
            palette: default_palette(),
            streams_dir: None,
            profiles_dir: None,
            last_asn_dir: None,
            last_hex_dir: None,
            last_export_dir: None,
        }
    }
}

/// Memory storage mode for variable-length ASN.1 collections (`"pool"` or `"static_hybrid"`).
#[derive(Copy, Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum MemoryStorageModeDto {
    #[default]
    #[serde(rename = "pool")]
    Pool,
    #[serde(rename = "static_hybrid", alias = "static_cap")]
    StaticHybrid,
}

fn default_auto_static_threshold() -> u16 {
    16
}

/// Structured memory storage policy in a build profile.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BuildProfileMemoryDto {
    #[serde(default)]
    pub mode: MemoryStorageModeDto,
    #[serde(default = "default_auto_static_threshold", alias = "staticCap")]
    pub auto_static_threshold: u16,
    #[serde(default)]
    pub path_caps: BTreeMap<String, u16>,
}

impl Default for BuildProfileMemoryDto {
    fn default() -> Self {
        Self {
            mode: MemoryStorageModeDto::Pool,
            auto_static_threshold: default_auto_static_threshold(),
            path_caps: BTreeMap::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_hot_depth() -> u8 {
    4
}

fn default_max_cold_unroll_root_fields() -> u32 {
    24
}

fn default_min_bit_window_saved_reads() -> u32 {
    2
}

fn default_min_bit_window_coverage_num() -> u32 {
    1
}

fn default_min_bit_window_coverage_den() -> u32 {
    3
}

fn default_min_sparse_preamble_run() -> u32 {
    8
}

fn default_max_hot_ioc_propagation_entries() -> u32 {
    16
}

fn default_max_inline_always_seq_fields() -> u32 {
    8
}

fn default_max_inline_always_choice_arms() -> u32 {
    4
}

fn default_max_cross_layer_fuse_depth() -> u32 {
    4
}

fn default_max_sroa_analysis_depth() -> u32 {
    8
}

fn default_max_sroa_wrapper_depth() -> u32 {
    4
}

fn default_max_auto_seq_of_elem_fields() -> u32 {
    12
}

fn default_max_auto_seq_of_child_depth() -> u32 {
    2
}

fn default_max_auto_choice_arms() -> u32 {
    16
}

fn default_max_auto_root_envelope_depth() -> u32 {
    6
}

fn default_max_auto_root_struct_fields() -> u32 {
    12
}

fn default_max_auto_root_body_hops() -> u32 {
    2
}

fn default_max_auto_root_body_total_fields() -> u32 {
    32
}

fn default_max_auto_choice_arm_zero_ext_fields() -> u32 {
    6
}

fn default_max_auto_flat_container_choice_arms() -> u32 {
    8
}

fn default_max_auto_inline_seq_fields() -> u32 {
    12
}

fn default_max_auto_inline_non_unit_fields() -> u32 {
    4
}

fn default_max_auto_inline_choice_arms() -> u32 {
    2
}

/// Centralized Phase 2 `CostModel` heuristic thresholds persisted in a build profile.
#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BuildProfileCostModelDto {
    #[serde(default = "default_max_cold_unroll_root_fields")]
    pub max_cold_unroll_root_fields: u32,
    #[serde(default = "default_min_bit_window_saved_reads")]
    pub min_bit_window_saved_reads: u32,
    #[serde(default = "default_min_bit_window_coverage_num")]
    pub min_bit_window_coverage_num: u32,
    #[serde(default = "default_min_bit_window_coverage_den")]
    pub min_bit_window_coverage_den: u32,
    #[serde(default = "default_min_sparse_preamble_run")]
    pub min_sparse_preamble_run: u32,
    #[serde(default = "default_max_hot_ioc_propagation_entries")]
    pub max_hot_ioc_propagation_entries: u32,
    #[serde(default = "default_max_inline_always_seq_fields")]
    pub max_inline_always_seq_fields: u32,
    #[serde(default = "default_max_inline_always_choice_arms")]
    pub max_inline_always_choice_arms: u32,
    #[serde(default = "default_max_cross_layer_fuse_depth")]
    pub max_cross_layer_fuse_depth: u32,
    #[serde(default = "default_max_sroa_analysis_depth")]
    pub max_sroa_analysis_depth: u32,
    #[serde(default = "default_max_sroa_wrapper_depth")]
    pub max_sroa_wrapper_depth: u32,
    #[serde(default = "default_max_auto_seq_of_elem_fields")]
    pub max_auto_seq_of_elem_fields: u32,
    #[serde(default = "default_max_auto_seq_of_child_depth")]
    pub max_auto_seq_of_child_depth: u32,
    #[serde(default = "default_max_auto_choice_arms")]
    pub max_auto_choice_arms: u32,
    #[serde(default = "default_max_auto_root_envelope_depth")]
    pub max_auto_root_envelope_depth: u32,
    #[serde(default = "default_max_auto_root_struct_fields")]
    pub max_auto_root_struct_fields: u32,
    #[serde(default = "default_max_auto_root_body_hops")]
    pub max_auto_root_body_hops: u32,
    #[serde(default = "default_max_auto_root_body_total_fields")]
    pub max_auto_root_body_total_fields: u32,
    #[serde(default = "default_max_auto_choice_arm_zero_ext_fields")]
    pub max_auto_choice_arm_zero_ext_fields: u32,
    #[serde(default = "default_max_auto_flat_container_choice_arms")]
    pub max_auto_flat_container_choice_arms: u32,
    #[serde(default = "default_max_auto_inline_seq_fields")]
    pub max_auto_inline_seq_fields: u32,
    #[serde(default = "default_max_auto_inline_non_unit_fields")]
    pub max_auto_inline_non_unit_fields: u32,
    #[serde(default = "default_max_auto_inline_choice_arms")]
    pub max_auto_inline_choice_arms: u32,
}

impl Default for BuildProfileCostModelDto {
    fn default() -> Self {
        Self {
            max_cold_unroll_root_fields: default_max_cold_unroll_root_fields(),
            min_bit_window_saved_reads: default_min_bit_window_saved_reads(),
            min_bit_window_coverage_num: default_min_bit_window_coverage_num(),
            min_bit_window_coverage_den: default_min_bit_window_coverage_den(),
            min_sparse_preamble_run: default_min_sparse_preamble_run(),
            max_hot_ioc_propagation_entries: default_max_hot_ioc_propagation_entries(),
            max_inline_always_seq_fields: default_max_inline_always_seq_fields(),
            max_inline_always_choice_arms: default_max_inline_always_choice_arms(),
            max_cross_layer_fuse_depth: default_max_cross_layer_fuse_depth(),
            max_sroa_analysis_depth: default_max_sroa_analysis_depth(),
            max_sroa_wrapper_depth: default_max_sroa_wrapper_depth(),
            max_auto_seq_of_elem_fields: default_max_auto_seq_of_elem_fields(),
            max_auto_seq_of_child_depth: default_max_auto_seq_of_child_depth(),
            max_auto_choice_arms: default_max_auto_choice_arms(),
            max_auto_root_envelope_depth: default_max_auto_root_envelope_depth(),
            max_auto_root_struct_fields: default_max_auto_root_struct_fields(),
            max_auto_root_body_hops: default_max_auto_root_body_hops(),
            max_auto_root_body_total_fields: default_max_auto_root_body_total_fields(),
            max_auto_choice_arm_zero_ext_fields: default_max_auto_choice_arm_zero_ext_fields(),
            max_auto_flat_container_choice_arms: default_max_auto_flat_container_choice_arms(),
            max_auto_inline_seq_fields: default_max_auto_inline_seq_fields(),
            max_auto_inline_non_unit_fields: default_max_auto_inline_non_unit_fields(),
            max_auto_inline_choice_arms: default_max_auto_inline_choice_arms(),
        }
    }
}

impl BuildProfileCostModelDto {
    /// Converts this DTO into the compiler's Phase 2 [`CostModel`].
    pub fn to_cost_model(&self) -> CostModel {
        CostModel {
            max_cold_unroll_root_fields: self.max_cold_unroll_root_fields as usize,
            min_bit_window_saved_reads: self.min_bit_window_saved_reads as usize,
            min_bit_window_coverage_ratio: (
                self.min_bit_window_coverage_num as usize,
                self.min_bit_window_coverage_den as usize,
            ),
            min_sparse_preamble_run: self.min_sparse_preamble_run as usize,
            max_hot_ioc_propagation_entries: self.max_hot_ioc_propagation_entries as usize,
            max_inline_always_seq_fields: self.max_inline_always_seq_fields as usize,
            max_inline_always_choice_arms: self.max_inline_always_choice_arms as usize,
            max_cross_layer_fuse_depth: self.max_cross_layer_fuse_depth as usize,
            max_sroa_analysis_depth: self.max_sroa_analysis_depth as usize,
            max_sroa_wrapper_depth: self.max_sroa_wrapper_depth as usize,
            max_auto_seq_of_elem_fields: self.max_auto_seq_of_elem_fields as usize,
            max_auto_seq_of_child_depth: self.max_auto_seq_of_child_depth as usize,
            max_auto_choice_arms: self.max_auto_choice_arms as usize,
            max_auto_root_envelope_depth: self.max_auto_root_envelope_depth as usize,
            max_auto_root_struct_fields: self.max_auto_root_struct_fields as usize,
            max_auto_root_body_hops: self.max_auto_root_body_hops as usize,
            max_auto_root_body_total_fields: self.max_auto_root_body_total_fields as usize,
            max_auto_choice_arm_zero_ext_fields: self.max_auto_choice_arm_zero_ext_fields as usize,
            max_auto_flat_container_choice_arms: self.max_auto_flat_container_choice_arms as usize,
            max_auto_inline_seq_fields: self.max_auto_inline_seq_fields as usize,
            max_auto_inline_non_unit_fields: self.max_auto_inline_non_unit_fields as usize,
            max_auto_inline_choice_arms: self.max_auto_inline_choice_arms as usize,
        }
    }
}

/// Structured 2-tier SIMD-first optimization policy in a build profile.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BuildProfileOptimizationDto {
    #[serde(default = "default_true")]
    pub simd_auto_unroll: bool,
    #[serde(default)]
    pub hot_enabled: bool,
    #[serde(default)]
    pub hot_types: Vec<String>,
    #[serde(default = "default_hot_depth")]
    pub hot_depth: u8,
    #[serde(default)]
    pub cost_model: BuildProfileCostModelDto,
}

impl Default for BuildProfileOptimizationDto {
    fn default() -> Self {
        Self {
            simd_auto_unroll: true,
            hot_enabled: false,
            hot_types: Vec::new(),
            hot_depth: default_hot_depth(),
            cost_model: BuildProfileCostModelDto::default(),
        }
    }
}

fn default_profile_schema_version() -> u32 {
    1
}

/// Public Rust codec API export scope (`"roots"` default, or `"all"`).
#[derive(Copy, Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ApiExportModeDto {
    #[default]
    Roots,
    All,
}

impl From<ApiExportModeDto> for ApiExportPolicy {
    fn from(value: ApiExportModeDto) -> Self {
        match value {
            ApiExportModeDto::Roots => Self::Roots,
            ApiExportModeDto::All => Self::All,
        }
    }
}

impl From<ApiExportPolicy> for ApiExportModeDto {
    fn from(value: ApiExportPolicy) -> Self {
        match value {
            ApiExportPolicy::Roots => Self::Roots,
            ApiExportPolicy::All => Self::All,
        }
    }
}

/// Codegen entry roots, public API scope, and 3GPP structural flattening options in a build profile.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BuildProfileCodegenDto {
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub api_export: ApiExportModeDto,
    #[serde(default)]
    pub flatten_protocol_ie: bool,
}

/// Versioned structured Build Profile persisted as `*.vasn-profile.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BuildProfileDataDto {
    #[serde(default = "default_profile_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub codegen: BuildProfileCodegenDto,
    #[serde(default)]
    pub memory: BuildProfileMemoryDto,
    #[serde(default)]
    pub optimization: BuildProfileOptimizationDto,
}

impl Default for BuildProfileDataDto {
    fn default() -> Self {
        Self {
            schema_version: default_profile_schema_version(),
            codegen: BuildProfileCodegenDto::default(),
            memory: BuildProfileMemoryDto::default(),
            optimization: BuildProfileOptimizationDto::default(),
        }
    }
}

/// Saved build profile descriptor (built-in default preset or user `.vasn-profile.json` file).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SavedProfileDto {
    pub id: String,
    pub name: String,
    pub description: String,
    pub is_builtin: bool,
    pub file_path: Option<String>,
    pub profile: BuildProfileDataDto,
}

/// Response listing all build profiles in `~/.vasn/profiles/` (always starting with `default`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileListResponse {
    pub profiles_dir: String,
    pub default_profiles_dir: String,
    pub profiles: Vec<SavedProfileDto>,
}

/// Request to create or update a user build profile in `~/.vasn/profiles/`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SaveProfileRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub profile: BuildProfileDataDto,
}

/// Request to delete a user build profile by ID.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeleteProfileRequest {
    pub id: String,
}

/// Response for `delete_profile`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeleteProfileResponse {
    pub deleted: bool,
    pub id: String,
}

/// Breakdown of Information Object Set dispatch strategies in compiled IR.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IocKindCountsDto {
    pub dense_lut: usize,
    #[serde(rename = "simdSoaU16")]
    pub simd_soa_u16: usize,
    #[serde(rename = "sortedI64")]
    pub sorted_i64: usize,
    pub empty: usize,
}

/// Summary compilation statistics for a loaded workspace.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SchemaStatsDto {
    pub module_count: usize,
    pub type_count: usize,
    pub root_type_count: usize,
    pub member_count: usize,
    pub ioc_set_count: usize,
    pub ioc_kind_counts: IocKindCountsDto,
}

/// Response returned after loading a built-in/custom protocol, compiling sources, or loading local `.asn` files.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLoadedResponse {
    pub workspace_id: String,
    pub name: String,
    pub sources: Vec<SourceFileDto>,
    /// Local disk paths that created this workspace (if opened from local `.asn` files).
    #[serde(default)]
    pub source_paths: Vec<String>,
    pub default_rule: EncodingRuleDto,
    pub default_root: String,
    /// Graph-ranked top-level entry types (`in_degree == 0` + reachability descending).
    pub recommended_roots: Vec<String>,
    pub default_profile: String,
    pub modules: Vec<String>,
    pub root_types: Vec<String>,
    pub stats: SchemaStatsDto,
}

/// Flattened protocol tree node indexed 1:1 by `NodeId` (`id == array index`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopTreeNode {
    pub id: u32,
    pub parent: Option<u32>,
    pub depth: u32,
    pub field_name: String,
    pub type_name: String,
    pub kind: String,
    pub summary: String,
    pub start_bit: u32,
    pub bit_len: u32,
    pub children: Vec<u32>,
    pub own_span_indices: Vec<usize>,
    pub is_extension: bool,
    pub is_open_type: bool,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diag_index: Option<u32>,
}

/// Atomic bit-span provenance record aligned with `ValueTree::spans()`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopBitSpan {
    pub index: usize,
    pub start_bit: u32,
    pub bit_len: u32,
    pub node_id: u32,
    pub role: SpanRoleDto,
    pub role_group: SpanRoleGroupDto,
    pub role_label: String,
    #[serde(rename = "x691Clause")]
    pub x691_clause: String,
}

/// All four canonical serialized representations of a traced PDU.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TraceFormatsDto {
    pub json: String,
    pub json_spans: String,
    pub xml: String,
    pub asn1: String,
}

/// Full bit-level decode / encode-and-trace response (including partial trees and diagnostics).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TraceResponse {
    pub workspace_id: String,
    pub rule: EncodingRuleDto,
    pub root_type: String,
    pub status: DecodeStatus,
    pub mode: DecodeMode,
    pub hex: String,
    pub bytes: Vec<u8>,
    pub consumed_bits: u32,
    pub total_bits: u32,
    pub has_complete_coverage: bool,
    pub root_node_id: u32,
    pub nodes: Vec<DesktopTreeNode>,
    pub spans: Vec<DesktopBitSpan>,
    pub formats: TraceFormatsDto,
    pub diff_byte_indices: Vec<usize>,
    #[serde(default)]
    pub diagnostics: Vec<DecodeDiagnostic>,
}

/// Unified 2-tier SIMD-first planner optimization summary shared by `inspect_ir` and `generate_rust`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OptimizationSummaryDto {
    pub total_nominal_types: usize,
    pub table_count: usize,
    pub unrolled_count: usize,
    pub simd_only_count: usize,
    pub hot_only_count: usize,
    pub hot_and_simd_count: usize,
    pub fixed_bit_window_count: usize,
    pub cross_layer_window_count: usize,
    pub batch_struct_count: usize,
    pub sparse_preamble_count: usize,
    pub batch_int_count: usize,
    pub blocked_simd_count: usize,
    #[serde(default)]
    pub api_exported_count: usize,
    #[serde(default)]
    pub flat_container_count: usize,
    #[serde(default)]
    pub flat_ext_container_count: usize,
    #[serde(default)]
    pub flat_empty_ext_count: usize,
    #[serde(default)]
    pub flat_choice_ext_count: usize,
    #[serde(default)]
    pub flat_pdu_envelope_count: usize,
    #[serde(default)]
    pub flat_single_ie_list_count: usize,
    #[serde(default)]
    pub flat_suppressed_count: usize,
}

/// Lightweight member preview inside an inspected `SEQUENCE`/`SET`/`CHOICE` IR descriptor.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IrMemberPreviewDto {
    pub name: String,
    pub type_name: String,
    pub kind: String,
    pub optional: bool,
    pub is_extension: bool,
    pub fixed_bits: u16,
    pub op_tag: Option<String>,
}

/// Single `vasn-ir` type descriptor entry for the IR Inspector tab (with live dry-run plan data).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IrTypeEntryDto {
    pub type_id: u32,
    pub module: String,
    pub name: String,
    pub kind: String,
    pub regime: String,
    pub bit_width: u8,
    pub fixed_bit_width: u16,
    pub lb: String,
    pub ub: String,
    pub storage: String,
    pub static_cap: u16,
    pub preamble_bits: u8,
    pub is_extensible: bool,
    pub member_count: u32,
    pub ioc_set_id: Option<u32>,
    pub reachable: bool,
    pub tier: UnrollTierDto,
    pub is_simd: bool,
    pub is_hot: bool,
    #[serde(default)]
    pub is_root: bool,
    #[serde(default)]
    pub is_api_exported: bool,
    #[serde(default)]
    pub is_flat_suppressed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flat_role: Option<String>,
    pub active_ops: Vec<String>,
    pub blocked_reason: Option<String>,
    pub decision_reason: String,
    pub suggested_cap_path: Option<String>,
    pub source_file: Option<String>,
    pub source_line: Option<usize>,
    pub members: Vec<IrMemberPreviewDto>,
}

/// Single Information Object Set dispatch entry for the IR Inspector tab.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IrIocSetDto {
    pub id: u32,
    pub name: String,
    pub dispatch_kind: String,
    pub count: u32,
    pub extensible: bool,
    pub sample_keys: Vec<String>,
}

/// Response for `inspect_ir`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IrInspectResponse {
    pub rule: EncodingRuleDto,
    pub total_types: usize,
    pub types: Vec<IrTypeEntryDto>,
    pub ioc_sets: Vec<IrIocSetDto>,
    pub plan_summary: OptimizationSummaryDto,
    pub configured_roots: Vec<String>,
    pub unknown_roots: Vec<String>,
    #[serde(default)]
    pub unknown_hot_types: Vec<String>,
    pub flat_ie_applied: bool,
}

/// Per-type 2-tier (`Table` / `Unrolled`) + SIMD-first hybrid unrolling assignment summary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TypeTierDto {
    pub type_id: u32,
    pub name: String,
    pub kind: String,
    pub tier: UnrollTierDto,
    pub is_simd: bool,
    pub is_hot: bool,
    #[serde(default)]
    pub is_root: bool,
    #[serde(default)]
    pub is_api_exported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flat_role: Option<String>,
    pub active_ops: Vec<String>,
    pub code_line: Option<usize>,
}

/// Response for `generate_rust`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GenerateRustResponse {
    pub code: String,
    pub byte_len: usize,
    pub line_count: usize,
    pub rule: EncodingRuleDto,
    pub configured_roots: Vec<String>,
    pub api_export: ApiExportModeDto,
    pub flat_ie_applied: bool,
    pub total_types: usize,
    pub struct_count: usize,
    pub choice_count: usize,
    pub table_count: usize,
    pub unrolled_count: usize,
    pub simd_unrolled_count: usize,
    pub hot_unrolled_count: usize,
    pub type_tiers: Vec<TypeTierDto>,
    pub summary: OptimizationSummaryDto,
}

/// Response for `export_rust_file`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExportRustResponse {
    pub saved_path: String,
    pub bytes_written: usize,
}

/// Response for `read_hex_file` (supports `.hex`, `.txt`, `.bin`, `.per`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReadHexFileResponse {
    pub path: String,
    pub filename: String,
    pub hex: String,
    pub byte_len: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint_protocol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint_rule: Option<EncodingRuleDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint_description: Option<String>,
}

/// Response for `save_hex_file`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SaveHexFileResponse {
    pub saved_path: String,
    pub bytes_written: usize,
    pub hex_byte_len: usize,
}

// =========================================================================
// Request Shapes
// =========================================================================

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LoadProtocolRequest {
    pub protocol_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AddCustomProtocolRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default_rule: Option<EncodingRuleDto>,
    #[serde(default)]
    pub default_root: Option<String>,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeleteCustomProtocolRequest {
    pub protocol_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReadHexFileRequest {
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SaveHexFileRequest {
    pub path: String,
    pub hex: String,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub rule: Option<EncodingRuleDto>,
    #[serde(default)]
    pub root_type: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CompileSourcesRequest {
    pub name: String,
    pub sources: Vec<SourceFileDto>,
    #[serde(default)]
    pub storage_policy: Option<String>,
    #[serde(default)]
    pub path_caps: BTreeMap<String, u16>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LoadLocalPathsRequest {
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DecodePduRequest {
    pub workspace_id: String,
    pub rule: EncodingRuleDto,
    pub root_type: String,
    pub hex: String,
    #[serde(default)]
    pub tolerant: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EncodeAndTraceRequest {
    pub workspace_id: String,
    pub rule: EncodingRuleDto,
    pub root_type: String,
    pub input_format: PayloadFormatDto,
    pub payload: String,
    #[serde(default)]
    pub prev_hex: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InspectIrRequest {
    pub workspace_id: String,
    pub rule: EncodingRuleDto,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub profile: Option<BuildProfileDataDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GenerateRustRequest {
    pub workspace_id: String,
    pub rule: EncodingRuleDto,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub profile: Option<BuildProfileDataDto>,
    #[serde(default)]
    pub profile_text: String,
    #[serde(default)]
    pub storage_policy: Option<String>,
    #[serde(default)]
    pub path_caps: BTreeMap<String, u16>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExportRustRequest {
    pub path: String,
    pub content: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PickDialogRequest {
    #[serde(default)]
    pub default_dir: Option<String>,
    #[serde(default)]
    pub default_name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PickDialogResponse {
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_dir: Option<String>,
}
