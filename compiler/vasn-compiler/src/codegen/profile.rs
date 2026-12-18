//! Declarative `.vasn-profile` hot-path profile parser and codegen configuration types.
//!
//! Zero external dependencies (`AGENTS.md §7`). Drives the 3-tier hybrid unrolling planner
//! (`AGENTS.md §3.2`) for both APER and UPER Rust code generation backends.

use std::fmt;

use vasn_ir::UnrollTier;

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

/// Declarative `.vasn-profile` configuration controlling the 3-tier hybrid unrolling planner.
///
/// Format example:
/// ```text
/// # Hot 3GPP S1AP paths
/// hot = S1AP-PDU, InitiatingMessage, S1SetupRequest
/// tier1_budget = 64
/// tier1_depth = 2
/// hot_depth = 4
/// # Optional global override for Pareto benchmarking:
/// # force_tier = tier2
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotProfile {
    /// Explicit Tier 2 hot root / inner ASN.1 type names (`hot = TypeA, TypeB`).
    pub hot_types: Vec<String>,
    /// Maximum operation budget per Tier 1 partially-unrolled function (default: `64`).
    pub tier1_budget: usize,
    /// Maximum structural propagation depth for Tier 1 partial unrolling (default: `2`).
    pub tier1_depth: u8,
    /// Maximum propagation depth for Tier 2 hot-path specialization along mandatory/hot paths
    /// (default: `4`). Rare `OPTIONAL` and extension (`...`) branches remain `#[cold]` / Tier 0/1.
    pub hot_depth: u8,
    /// Optional global override forcing every reachable composite type into a single tier
    /// (`tier0`, `tier1`, or `tier2`). Critical for apples-to-apples Pareto benchmarking.
    pub force_tier: Option<UnrollTier>,
}

impl Default for HotProfile {
    fn default() -> Self {
        Self {
            hot_types: Vec::new(),
            tier1_budget: 64,
            tier1_depth: 2,
            hot_depth: 4,
            force_tier: None,
        }
    }
}

impl HotProfile {
    /// Parses a `.vasn-profile` text document into a [`HotProfile`].
    ///
    /// Supports `#`, `//`, and `--` line comments and `key = value` directives:
    /// - `hot = TypeA, TypeB` (repeatable; appends to [`Self::hot_types`])
    /// - `tier1_budget = <usize>`
    /// - `tier1_depth = <u8>`
    /// - `hot_depth = <u8>`
    /// - `force_tier = tier0 | tier1 | tier2`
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
                "hot" => {
                    for item in val.split(',') {
                        let name = item.trim();
                        if !name.is_empty() && !profile.hot_types.iter().any(|s| s == name) {
                            profile.hot_types.push(name.to_owned());
                        }
                    }
                }
                "tier1_budget" => {
                    profile.tier1_budget =
                        val.parse::<usize>().map_err(|_| CodegenError::ProfileParse {
                            line: line_no,
                            message: format!("invalid `tier1_budget` integer `{val}`"),
                        })?;
                }
                "tier1_depth" => {
                    profile.tier1_depth =
                        val.parse::<u8>().map_err(|_| CodegenError::ProfileParse {
                            line: line_no,
                            message: format!("invalid `tier1_depth` u8 `{val}`"),
                        })?;
                }
                "hot_depth" => {
                    profile.hot_depth =
                        val.parse::<u8>().map_err(|_| CodegenError::ProfileParse {
                            line: line_no,
                            message: format!("invalid `hot_depth` u8 `{val}`"),
                        })?;
                }
                "force_tier" => {
                    if val.eq_ignore_ascii_case("none") || val.is_empty() {
                        profile.force_tier = None;
                    } else {
                        profile.force_tier = Some(parse_unroll_tier(val).map_err(|msg| {
                            CodegenError::ProfileParse {
                                line: line_no,
                                message: msg,
                            }
                        })?);
                    }
                }
                other => {
                    return Err(CodegenError::ProfileParse {
                        line: line_no,
                        message: format!(
                            "unknown profile directive `{other}` (expected hot, tier1_budget, tier1_depth, hot_depth, or force_tier)"
                        ),
                    });
                }
            }
        }

        Ok(profile)
    }
}

/// Parses a tier override string (`tier0`, `tier1`, `tier2`, `0`, `1`, `2`).
pub fn parse_unroll_tier(raw: &str) -> Result<UnrollTier, String> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "tier0" | "0" | "tier0table" | "table" => Ok(UnrollTier::Tier0Table),
        "tier1" | "1" | "tier1partial" | "partial" => Ok(UnrollTier::Tier1Partial),
        "tier2" | "2" | "tier2hotfused" | "hot" => Ok(UnrollTier::Tier2HotFused),
        _ => Err(format!(
            "invalid tier `{raw}` (expected `tier0`, `tier1`, or `tier2`)"
        )),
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
    /// 3-tier hybrid unrolling profile.
    pub profile: HotProfile,
    /// Emit `#![no_std]` crate-level header at the top of the generated file.
    pub no_std_header: bool,
}

impl Default for CodegenConfig {
    fn default() -> Self {
        Self {
            rule: CodegenRule::Aper,
            roots: Vec::new(),
            profile: HotProfile::default(),
            no_std_header: true,
        }
    }
}

/// Summary statistics emitted alongside generated Rust source code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodegenStats {
    /// Number of emitted composite/named types assigned to Tier 0 (table-driven).
    pub tier0_count: usize,
    /// Number of emitted composite/named types assigned to Tier 1 (partial unroll).
    pub tier1_count: usize,
    /// Number of emitted composite/named types assigned to Tier 2 (hot-fused).
    pub tier2_count: usize,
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
    /// Emission and 3-tier hybrid planning statistics.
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
