//! Declarative `.vasn-profile` configuration parser and codegen configuration types.
//!
//! Zero external dependencies (`AGENTS.md §7`). Drives the orthogonal `Table` / `Unrolled`
//! codegen planner (`UnrollPolicy` + `--hot` overlay, `AGENTS.md §3.2`) for both APER and
//! UPER Rust code generation backends.

use std::fmt;

use crate::codegen::decide::CostModel;

/// Target ITU-T X.691 PER encoding rule for code generation.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum CodegenRule {
    /// Aligned PER (`vasn-codec-aper`).
    Aper,
    /// Unaligned PER (`vasn-codec-uper`).
    Uper,
}

impl CodegenRule {
    /// Parses `"aper"` or `"uper"` (case-insensitive).
    pub fn parse(raw: &str) -> Result<Self, CodegenError> {
        if raw.eq_ignore_ascii_case("aper") {
            Ok(Self::Aper)
        } else if raw.eq_ignore_ascii_case("uper") {
            Ok(Self::Uper)
        } else {
            Err(CodegenError::InvalidConfig(format!(
                "invalid encoding rule `{raw}` (expected `aper` or `uper`)"
            )))
        }
    }

    /// Returns the canonical lowercase name (`"aper"` or `"uper"`).
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aper => "aper",
            Self::Uper => "uper",
        }
    }
}

/// Global codegen unrolling policy (`unroll = none | auto | all`).
///
/// Orthogonal to explicit hot-path overrides (`hot = TypeA, TypeB`):
/// - [`Self::None`] (**Pure Table**): 100% table-driven unless `hot_types` is non-empty;
/// - [`Self::Auto`] (**Auto-Unroll**, default): table-driven base plus compiler heuristic
///   unrolling (`UnrollReason::AUTO`) for high-ROI patterns passing the cold gain gate;
/// - [`Self::All`] (**Full-Unroll**): blanket unrolling across all reachable types.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum UnrollPolicy {
    /// Pure Table: zero automatic unrolling (runtime table engine still uses SIMD operators).
    None,
    /// Auto-Unroll: table-driven base + automatic high-ROI unrolling (default).
    #[default]
    Auto,
    /// Full-Unroll: blanket unrolling across every reachable type.
    All,
}

impl UnrollPolicy {
    /// Parses `"none"`, `"auto"`, or `"all"` (case-insensitive).
    pub fn parse(raw: &str) -> Result<Self, CodegenError> {
        match raw.to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "auto" => Ok(Self::Auto),
            "all" => Ok(Self::All),
            _ => Err(CodegenError::InvalidConfig(format!(
                "invalid unroll policy `{raw}` (expected `none`, `auto`, or `all`)"
            ))),
        }
    }

    /// Returns the canonical lowercase name (`"none"`, `"auto"`, or `"all"`).
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Auto => "auto",
            Self::All => "all",
        }
    }
}

/// Controls which reachable nominal types emit public `decode` / `encode` / `decode_pdu` /
/// `encode_pdu` APIs.
///
/// Defaults to [`Self::Roots`]: only configured `--root` entry types emit public codec APIs,
/// while internal table-driven sub-types omit redundant `impl` blocks to speed up `rustc`
/// compilation and shrink `.rlib` size. Use [`Self::All`] to emit public codec APIs on every
/// reachable nominal type.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ApiExportPolicy {
    /// Emit public codec APIs ONLY on configured `--root` entry types (default).
    #[default]
    Roots,
    /// Emit public `decode` / `encode` / `decode_pdu` / `encode_pdu` on all reachable nominal types.
    All,
}

impl ApiExportPolicy {
    /// Parses `"roots"` or `"all"` (case-insensitive).
    pub fn parse(raw: &str) -> Result<Self, CodegenError> {
        match raw.to_ascii_lowercase().as_str() {
            "roots" => Ok(Self::Roots),
            "all" => Ok(Self::All),
            _ => Err(CodegenError::InvalidConfig(format!(
                "invalid `api` policy `{raw}` (expected `roots` or `all`)"
            ))),
        }
    }

    /// Returns the canonical lowercase name (`"roots"` or `"all"`).
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Roots => "roots",
            Self::All => "all",
        }
    }
}

/// Default optional/extension composite size threshold (bytes) at or above which
/// `SEQUENCE`/`SET` optional/extension `Struct`/`Choice` members auto-box into an 8-byte
/// `Option<&'a T>` (`EdgeStorage::ArenaRef`). Set to `0` to disable general auto-boxing.
pub const DEFAULT_ARENA_REF_OPT_BYTES: usize = 64;

/// Declarative `.vasn-profile` configuration controlling `Table` vs `Unrolled` code generation.
///
/// Orthogonal axes:
/// - `roots`: optional list of root ASN.1 entry type names (`roots = TypeA, TypeB`);
/// - `unroll`: global policy (`none` = Pure Table, `auto` = Auto-Unroll, `all` = Full-Unroll);
/// - `hot_types` + `hot_depth`: optional **Hot-Guided** overlay (`UnrollReason::HOT`) that
///   composes cleanly on top of either `unroll = none` or `unroll = auto`;
/// - `api_export`: public `encode`/`decode` API export policy (`roots` default, or `all`);
/// - `flatten_protocol_ie`: opt-in 3GPP ProtocolIE structural flattening (APER);
/// - `arena_ref_opt_bytes`: Phase 1 ABI threshold (default `64`, `0` disables) for auto-boxing
///   optional/extension composite fields into `Option<&'a T>`.
///
/// Format example:
/// ```text
/// # Hot-Guided 3GPP S1AP paths on top of Auto-Unroll (or `unroll = none` for pure-table + hot)
/// roots = S1AP-PDU
/// unroll = auto
/// hot = S1AP-PDU, InitiatingMessage, S1SetupRequest
/// hot_depth = 4
/// api = roots
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodegenProfile {
    /// Optional root ASN.1 type names (`roots = TypeA, TypeB`; merged with `CodegenConfig::roots`).
    pub roots: Vec<String>,
    /// Global unrolling policy (`none`, `auto`, or `all`; default: [`UnrollPolicy::Auto`]).
    pub unroll: UnrollPolicy,
    /// Explicit hot root / inner ASN.1 type names (`hot = TypeA, TypeB`).
    pub hot_types: Vec<String>,
    /// Maximum propagation depth for hot-path specialization along mandatory/hot paths
    /// (default: `4`). Rare `OPTIONAL` and extension (`...`) branches remain `#[cold]` / `Table`.
    pub hot_depth: u8,
    /// Public `encode` / `decode` / `encode_pdu` / `decode_pdu` API export policy
    /// (default: [`ApiExportPolicy::Roots`]).
    pub api_export: ApiExportPolicy,
    /// Opt-in 3GPP ProtocolIE / SingleContainer / ProtocolExtensionContainer structural
    /// flattening for APER codegen (default: `false`, preserving pure ASN.1 transfer-syntax types).
    pub flatten_protocol_ie: bool,
    /// Phase 1 ABI byte-size threshold (`>= threshold`) for auto-boxing optional/extension
    /// composite fields (`SEQUENCE`/`SET`/`CHOICE`) into 8-byte `Option<&'a T>`
    /// (default: [`DEFAULT_ARENA_REF_OPT_BYTES`] = `64`; `0` disables general auto-boxing).
    pub arena_ref_opt_bytes: usize,
    /// Centralized Phase 2 optimization & inlining cost thresholds (`cost.<field> = <value>`).
    pub cost: CostModel,
}

impl Default for CodegenProfile {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            unroll: UnrollPolicy::Auto,
            hot_types: Vec::new(),
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            flatten_protocol_ie: false,
            arena_ref_opt_bytes: DEFAULT_ARENA_REF_OPT_BYTES,
            cost: CostModel::default(),
        }
    }
}

impl CodegenProfile {
    /// Returns a Pure Table profile (`unroll = none`, `hot_types = []`), disabling automatic and
    /// hot-path unrolling so every table-eligible type executes in `ExecTier::TableVm`.
    #[inline]
    pub fn pure_table() -> Self {
        Self {
            unroll: UnrollPolicy::None,
            ..Self::default()
        }
    }

    /// Returns an Auto-Unroll profile (`unroll = auto`, `hot_types = []`).
    #[inline]
    pub fn auto_unroll() -> Self {
        Self::default()
    }

    /// Returns a Full-Unroll profile (`unroll = all`) for Pareto benchmarking.
    #[inline]
    pub fn full_unroll() -> Self {
        Self {
            unroll: UnrollPolicy::All,
            ..Self::default()
        }
    }

    /// Returns `true` if neither automatic unrolling nor explicit hot paths are enabled.
    #[inline]
    pub fn is_pure_table(&self) -> bool {
        self.unroll == UnrollPolicy::None && self.hot_types.is_empty()
    }

    /// Parses a `.vasn-profile` text document into a [`CodegenProfile`].
    ///
    /// Supports `#`, `//`, and `--` line comments and `key = value` directives:
    /// - `roots = TypeA, TypeB` (repeatable; appends to [`Self::roots`])
    /// - `unroll = none | auto | all`
    /// - `hot = TypeA, TypeB` (repeatable; appends to [`Self::hot_types`])
    /// - `hot_depth = <u8>`
    /// - `api = roots | all` (default: `roots`)
    /// - `flatten_protocol_ie = true | false`
    /// - `cost.<field> = <value>` (overrides individual [`CostModel`] thresholds)
    pub fn parse(src: &str) -> Result<Self, CodegenError> {
        let mut profile = Self::default();

        for (idx, raw_line) in src.lines().enumerate() {
            let line_no = idx + 1;
            let stripped = strip_line_comment(raw_line).trim();
            if stripped.is_empty() {
                continue;
            }

            let Some((raw_key, raw_val)) = stripped.split_once('=') else {
                return Err(CodegenError::ProfileParse {
                    line: line_no,
                    message: format!("expected `key = value`, found `{stripped}`"),
                });
            };
            let key = raw_key.trim();
            let val = raw_val.trim();

            match key {
                "roots" => {
                    for item in val.split(',') {
                        let name = item.trim();
                        if !name.is_empty() && !profile.roots.iter().any(|s| s == name) {
                            profile.roots.push(name.to_owned());
                        }
                    }
                }
                "unroll" => {
                    profile.unroll =
                        UnrollPolicy::parse(val).map_err(|_| CodegenError::ProfileParse {
                            line: line_no,
                            message: format!(
                                "invalid `unroll` policy `{val}` (expected none, auto, or all)"
                            ),
                        })?;
                }
                "hot" => {
                    for item in val.split(',') {
                        let name = item.trim();
                        if !name.is_empty() && !profile.hot_types.iter().any(|s| s == name) {
                            profile.hot_types.push(name.to_owned());
                        }
                    }
                }
                "hot_depth" => {
                    profile.hot_depth =
                        val.parse::<u8>().map_err(|_| CodegenError::ProfileParse {
                            line: line_no,
                            message: format!("invalid `hot_depth` u8 `{val}`"),
                        })?;
                }
                "api" => {
                    profile.api_export =
                        ApiExportPolicy::parse(val).map_err(|_| CodegenError::ProfileParse {
                            line: line_no,
                            message: format!(
                                "invalid `api` policy `{val}` (expected roots or all)"
                            ),
                        })?;
                }
                "flatten_protocol_ie" => {
                    profile.flatten_protocol_ie = match val.to_ascii_lowercase().as_str() {
                        "true" | "1" | "yes" | "on" => true,
                        "false" | "0" | "no" | "off" => false,
                        _ => {
                            return Err(CodegenError::ProfileParse {
                                line: line_no,
                                message: format!(
                                    "invalid `flatten_protocol_ie` bool `{val}` (expected true or false)"
                                ),
                            });
                        }
                    };
                }
                "arena_ref_opt_bytes" => {
                    let parsed =
                        val.parse::<usize>().map_err(|_| CodegenError::ProfileParse {
                            line: line_no,
                            message: format!("invalid `arena_ref_opt_bytes` integer `{val}`"),
                        })?;
                    if parsed > 4096 {
                        return Err(CodegenError::ProfileParse {
                            line: line_no,
                            message: format!(
                                "`arena_ref_opt_bytes` must be in 0..=4096 (got {parsed})"
                            ),
                        });
                    }
                    profile.arena_ref_opt_bytes = parsed;
                }
                k if k.starts_with("cost.") => {
                    let field = &k["cost.".len()..];
                    profile
                        .cost
                        .set_field(field, val)
                        .map_err(|message| CodegenError::ProfileParse {
                            line: line_no,
                            message,
                        })?;
                }
                other => {
                    return Err(CodegenError::ProfileParse {
                        line: line_no,
                        message: format!(
                            "unknown profile directive `{other}` (expected roots, unroll, hot, hot_depth, api, flatten_protocol_ie, arena_ref_opt_bytes, or cost.<field>)"
                        ),
                    });
                }
            }
        }

        Ok(profile)
    }
}

/// Strips trailing `#`, `//`, or `--` comments from a `.vasn-profile` line.
fn strip_line_comment(line: &str) -> &str {
    let mut end = line.len();
    for marker in ["#", "//", "--"] {
        if let Some(pos) = line.find(marker) {
            if pos < end {
                end = pos;
            }
        }
    }
    &line[..end]
}

/// Configuration for ahead-of-time Rust code generation from `vasn-ir`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodegenConfig {
    /// Target encoding rule (`Aper` or `Uper`).
    pub rule: CodegenRule,
    /// Root ASN.1 type names to generate (merged with `profile.roots`; at least one root is required).
    pub roots: Vec<String>,
    /// Orthogonal `Table` / `Unrolled` codegen profile (`unroll` policy + optional `--hot` overlay).
    pub profile: CodegenProfile,
    /// Emit `#![no_std]` crate-level header at the top of the generated file.
    pub no_std_header: bool,
}

impl Default for CodegenConfig {
    fn default() -> Self {
        Self {
            rule: CodegenRule::Aper,
            roots: Vec::new(),
            profile: CodegenProfile::default(),
            no_std_header: true,
        }
    }
}

/// Summary statistics emitted alongside generated Rust source code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodegenStats {
    /// Number of emitted nominal types executing in table-driven or cold-generated tiers (non-`Unrolled`).
    pub table_count: usize,
    /// Number of emitted nominal types assigned to `ExecTier::Unrolled`.
    pub unrolled_count: usize,
    /// Number of emitted nominal types with `UnrollReason::AUTO` (may overlap with `hot_unrolled_count`).
    pub auto_unrolled_count: usize,
    /// Number of emitted nominal types with `UnrollReason::HOT` (may overlap with `auto_unrolled_count`).
    pub hot_unrolled_count: usize,
    /// Total number of emitted Rust type definitions (structs, choices, enums, open-type enums, aliases).
    pub emitted_types: usize,
    /// Number of emitted Rust `struct` definitions (`SEQUENCE` / `SET`).
    pub emitted_structs: usize,
    /// Number of emitted Rust `CHOICE` `enum` definitions.
    pub emitted_choices: usize,
}

/// Output artifact produced by [`crate::codegen::generate_rust`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedCode {
    /// Complete, warning-free, `#![no_std]`-compatible Rust module source code.
    pub source: String,
    /// Emission and unrolling planning statistics.
    pub stats: CodegenStats,
}

/// Errors that may occur during profile parsing, planning, or Rust code generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodegenError {
    /// Error parsing a `.vasn-profile` file.
    ProfileParse {
        /// 1-based line number.
        line: usize,
        /// Human-readable error message.
        message: String,
    },
    /// Invalid configuration parameter.
    InvalidConfig(String),
    /// Code generation was requested with zero root ASN.1 types.
    EmptyRoots,
    /// Requested root ASN.1 type name was not found in `IrTables`.
    UnknownRootType(String),
    /// Requested `--hot` ASN.1 type name was not found or is unreachable from the configured roots.
    UnknownHotType(String),
    /// Underlying `IrTables` failed structural consistency checks.
    InvalidIr(String),
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProfileParse { line, message } => {
                write!(f, "profile parse error at line {line}: {message}")
            }
            Self::InvalidConfig(msg) => write!(f, "invalid codegen config: {msg}"),
            Self::EmptyRoots => write!(
                f,
                "at least one root ASN.1 type must be specified (`--root <Type>` or profile `roots = ...`)"
            ),
            Self::UnknownRootType(name) => write!(f, "unknown root ASN.1 type `{name}`"),
            Self::UnknownHotType(name) => write!(
                f,
                "unknown or unreachable hot ASN.1 type `{name}` (not found in schema or unreachable from configured roots)"
            ),
            Self::InvalidIr(msg) => write!(f, "invalid vasn-ir input: {msg}"),
        }
    }
}

impl std::error::Error for CodegenError {}
