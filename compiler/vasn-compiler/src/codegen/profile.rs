//! Declarative `.vasn-profile` configuration parser and codegen configuration types.
//!
//! Zero external dependencies (`AGENTS.md §7`). Drives the orthogonal `Table` / `Unrolled`
//! codegen planner (`UnrollPolicy` + `--hot` overlay, `AGENTS.md §3.2`) for both APER and
//! UPER Rust code generation backends.

use std::fmt;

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
/// Defaults to [`Self::All`] (preserving the existing behavior where every reachable nominal
/// type emits public codec APIs). When set to [`Self::Allowlist`], only allowlisted types emit
/// public codec APIs; internal table-driven sub-types not called by unrolled or custom codecs
/// omit their `impl` blocks completely to speed up `rustc` compilation and shrink `.rlib` size.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ApiExportPolicy {
    /// Emit public `decode` / `encode` / `decode_pdu` / `encode_pdu` on all reachable nominal types (default).
    #[default]
    All,
    /// Emit public codec APIs ONLY on allowlisted types (optionally including all `--root` types).
    Allowlist {
        /// Automatically include all resolved `--root` types in the allowlist.
        include_roots: bool,
        /// Explicit ASN.1 type names permitted to emit public codec APIs.
        types: Vec<String>,
    },
}

impl ApiExportPolicy {
    /// Convenience constructor allowing only resolved `--root` types to emit public codec APIs.
    #[inline]
    pub fn roots_only() -> Self {
        Self::Allowlist {
            include_roots: true,
            types: Vec::new(),
        }
    }

    /// Convenience constructor allowing only the given explicit ASN.1 type names.
    #[inline]
    pub fn only<I, S>(types: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::Allowlist {
            include_roots: false,
            types: types.into_iter().map(Into::into).collect(),
        }
    }
}

/// Declarative `.vasn-profile` configuration controlling `Table` vs `Unrolled` code generation.
///
/// Orthogonal axes:
/// - `unroll`: global policy (`none` = Pure Table, `auto` = Auto-Unroll, `all` = Full-Unroll);
/// - `hot_types` + `hot_depth`: optional **Hot-Guided** overlay (`UnrollReason::HOT`) that
///   composes cleanly on top of either `unroll = none` or `unroll = auto`;
/// - `api_export`: optional public `encode`/`decode` API allowlist (`all`, `roots`, or type names).
///
/// Format example:
/// ```text
/// # Hot-Guided 3GPP S1AP paths on top of Auto-Unroll (or `unroll = none` for pure-table + hot)
/// unroll = auto
/// hot = S1AP-PDU, InitiatingMessage, S1SetupRequest
/// hot_depth = 4
/// # Optional public API allowlist to speed up rustc builds:
/// # api = roots
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodegenProfile {
    /// Global unrolling policy (`none`, `auto`, or `all`; default: [`UnrollPolicy::Auto`]).
    pub unroll: UnrollPolicy,
    /// Explicit hot root / inner ASN.1 type names (`hot = TypeA, TypeB`).
    pub hot_types: Vec<String>,
    /// Maximum propagation depth for hot-path specialization along mandatory/hot paths
    /// (default: `4`). Rare `OPTIONAL` and extension (`...`) branches remain `#[cold]` / `Table`.
    pub hot_depth: u8,
    /// Public `encode` / `decode` / `encode_pdu` / `decode_pdu` API export allowlist
    /// (default: [`ApiExportPolicy::All`]).
    pub api_export: ApiExportPolicy,
    /// Opt-in 3GPP ProtocolIE / SingleContainer / ProtocolExtensionContainer structural
    /// flattening for APER codegen (default: `false`, preserving pure ASN.1 transfer-syntax types).
    pub flatten_protocol_ie: bool,
}

impl Default for CodegenProfile {
    fn default() -> Self {
        Self {
            unroll: UnrollPolicy::Auto,
            hot_types: Vec::new(),
            hot_depth: 4,
            api_export: ApiExportPolicy::All,
            flatten_protocol_ie: false,
        }
    }
}

impl CodegenProfile {
    /// Returns a Pure Table profile (`unroll = none`, `hot_types = []`), assigning every
    /// reachable type to `EmitMode::Table`.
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
    /// - `unroll = none | auto | all`
    /// - `hot = TypeA, TypeB` (repeatable; appends to [`Self::hot_types`])
    /// - `hot_depth = <u8>`
    /// - `api = all | roots | TypeA, TypeB` (repeatable; configures [`Self::api_export`])
    /// - `flatten_protocol_ie = true | false`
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
                    if val.eq_ignore_ascii_case("all") {
                        profile.api_export = ApiExportPolicy::All;
                    } else {
                        let (include_roots, types) = match &mut profile.api_export {
                            ApiExportPolicy::Allowlist {
                                include_roots,
                                types,
                            } => (include_roots, types),
                            ApiExportPolicy::All => {
                                profile.api_export = ApiExportPolicy::Allowlist {
                                    include_roots: false,
                                    types: Vec::new(),
                                };
                                match &mut profile.api_export {
                                    ApiExportPolicy::Allowlist {
                                        include_roots,
                                        types,
                                    } => (include_roots, types),
                                    ApiExportPolicy::All => unreachable!(),
                                }
                            }
                        };
                        let mut saw_item = false;
                        for item in val.split(',') {
                            let name = item.trim();
                            if name.is_empty() {
                                continue;
                            }
                            saw_item = true;
                            if name.eq_ignore_ascii_case("roots") {
                                *include_roots = true;
                            } else if !types.iter().any(|s| s == name) {
                                types.push(name.to_owned());
                            }
                        }
                        if !saw_item {
                            return Err(CodegenError::ProfileParse {
                                line: line_no,
                                message: "empty `api` allowlist (expected `all`, `roots`, or ASN.1 type names)".to_owned(),
                            });
                        }
                    }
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
                other => {
                    return Err(CodegenError::ProfileParse {
                        line: line_no,
                        message: format!(
                            "unknown profile directive `{other}` (expected unroll, hot, hot_depth, api, or flatten_protocol_ie)"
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
    /// Root ASN.1 type names to generate (all exported/named root types if empty).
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
    /// Number of emitted nominal types assigned to `EmitMode::Table`.
    pub table_count: usize,
    /// Number of emitted nominal types assigned to `EmitMode::Unrolled`.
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
    /// Requested root ASN.1 type name was not found in `IrTables`.
    UnknownRootType(String),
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
            Self::UnknownRootType(name) => write!(f, "unknown root ASN.1 type `{name}`"),
            Self::InvalidIr(msg) => write!(f, "invalid vasn-ir input: {msg}"),
        }
    }
}

impl std::error::Error for CodegenError {}
