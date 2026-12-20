//! Phase 2 semantic analysis, X.681/X.682/X.683 lowering, and dual APER/UPER `vasn-ir`
//! table emission for `vasn-compiler`.

pub mod constraints;
pub mod error;
pub mod ioc_eval;
pub mod lower;
pub mod monomorph;
pub mod resolver;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use vasn_ir::OwnedIrTables;

use crate::ast::ModuleDef;
use crate::parser::parse_modules;

pub use error::SemaError;

/// Variable-length container storage policy recorded into `vasn-ir` (`AGENTS.md §4.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StoragePolicy {
    /// Default: `BumpArena` / memory pool slices (`StorageRepr::PooledSlice`, `static_cap = 0`).
    #[default]
    Pool,
    /// Static Hybrid auto-staticization threshold (`max_inline_ub`): automatically staticizes
    /// non-extensible `SEQUENCE OF` / `SET OF` whose finite `SIZE` upper bound satisfies
    /// `1 <= ub <= max_inline_ub` to `FixedVec<T, ub>` (`StorageRepr::StaticCapVec`,
    /// `static_cap = ub`). Setting `0` disables the automatic threshold so only explicit
    /// `CompilerConfig::path_caps` overrides staticize; lists with `ub > max_inline_ub`,
    /// unbounded, extensible, or `ub == 0` fall back to `StorageRepr::PooledSlice`.
    StaticCap(u16),
}

/// Compiler configuration controlling storage representation, per-path capacity overrides,
/// debug reflection emission, and strictness flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompilerConfig {
    /// Global default storage policy for variable-length `SEQUENCE OF` / `SET OF`.
    pub default_storage: StoragePolicy,
    /// Explicit per-type or per-field-path static capacity overrides
    /// (e.g. `"S1SetupRequest.protocolIEs" -> 16`, `"SupportedTAs" -> 64`).
    pub path_caps: BTreeMap<String, u16>,
    /// Whether to populate cold [`vasn_ir::OwnedDebugMeta`] reflection names (default `true`).
    pub emit_debug_meta: bool,
    /// Whether to error on unused symbols in `IMPORTS` that are absent from an existing module
    /// (default `false`: tolerates Wireshark v4.2.2's unused commented-out `SetupRelease` import
    /// with a warning while still rejecting any referenced missing import or missing module).
    pub strict_unused_imports: bool,
    /// Whether to fall back with a warning to a uniquely exported symbol from another loaded
    /// module when omitted from `IMPORTS` (default `true`: handles Wireshark's commented-out
    /// `MobilityInformation` in `S1AP-SonTransfer-IEs.asn` while still rejecting missing modules,
    /// unexported symbols, and undefined symbols).
    pub implicit_cross_module_fallback: bool,
}

impl Default for CompilerConfig {
    fn default() -> Self {
        Self {
            default_storage: StoragePolicy::Pool,
            path_caps: BTreeMap::new(),
            emit_debug_meta: true,
            strict_unused_imports: false,
            implicit_cross_module_fallback: true,
        }
    }
}

/// Breakdown of emitted Information Object Class dispatch strategies across `ioc.sets`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IocKindStats {
    /// O(1) direct-indexed LUTs (e.g. S1AP `ProcedureCode` tables).
    pub dense_lut: usize,
    /// Contiguous sorted `u16` SoA tables for SIMD IE-ID matching (e.g. `S1SetupRequestIEs`).
    pub simd_soa_u16: usize,
    /// General sorted `i64` binary-search tables.
    pub sorted_i64: usize,
    /// Empty object sets (e.g. extensible `{ ... }` extension containers).
    pub empty: usize,
}

/// High-level compilation metrics collected alongside [`CompiledSchema::tables`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompileStats {
    /// Number of ASN.1 modules compiled.
    pub module_count: usize,
    /// Total number of lowered `vasn-ir` type descriptors (APER == UPER).
    pub type_count: usize,
    /// Total number of flat member / alternative entries in `members`.
    pub member_count: usize,
    /// Total number of `[[ ... ]]` extension addition groups in `ext_groups`.
    pub ext_group_count: usize,
    /// Total number of `ENUMERATED` value entries in `enum_values`.
    pub enum_value_count: usize,
    /// Total number of `> 32-bit` wide integer range entries in `wide_ranges`.
    pub wide_range_count: usize,
    /// Total number of custom `FROM(...)` permitted alphabets in `alphabets`.
    pub alphabet_count: usize,
    /// Total number of Information Object Set dispatch descriptors in `ioc.sets`.
    pub ioc_set_count: usize,
    /// Breakdown of IOC sets by dispatch strategy.
    pub ioc_kinds: IocKindStats,
    /// Number of exported / root PDU types in `root_types`.
    pub root_type_count: usize,
    /// Non-fatal compiler warnings (e.g., unused missing imports from existing modules).
    pub warnings: Vec<String>,
}

/// Verified in-memory compilation output containing dual APER/UPER [`OwnedIrTables`] and stats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledSchema {
    /// `IrValidator`-verified owned `vasn-ir` tables.
    pub tables: OwnedIrTables,
    /// Summary statistics and non-fatal diagnostics.
    pub stats: CompileStats,
}

/// Compiles a slice of already-parsed [`ModuleDef`]s into an `IrValidator`-verified [`CompiledSchema`].
pub fn compile_modules(
    modules: &[ModuleDef],
    config: &CompilerConfig,
) -> Result<CompiledSchema, SemaError> {
    let symtab = resolver::SymbolTable::build(
        modules,
        config.strict_unused_imports,
        config.implicit_cross_module_fallback,
    )?;
    lower::lower_to_ir(&symtab, config)
}

/// Parses and compiles a collection of `(filename, source)` ASN.1 inputs into a verified [`CompiledSchema`].
pub fn compile_sources(
    sources: &[(&str, &str)],
    config: &CompilerConfig,
) -> Result<CompiledSchema, SemaError> {
    let modules = parse_modules(sources)?;
    compile_modules(&modules, config)
}

/// Reads, parses, and compiles ASN.1 source files from disk into a verified [`CompiledSchema`].
pub fn compile_files<P: AsRef<Path>>(
    paths: &[P],
    config: &CompilerConfig,
) -> Result<CompiledSchema, SemaError> {
    let mut owned_sources: Vec<(String, String)> = Vec::with_capacity(paths.len());
    for p in paths {
        let path = p.as_ref();
        let display = path.display().to_string();
        let content = fs::read_to_string(path).map_err(|e| SemaError::Io {
            path: display.clone(),
            message: e.to_string(),
        })?;
        owned_sources.push((display, content));
    }
    let borrowed: Vec<(&str, &str)> = owned_sources
        .iter()
        .map(|(name, src)| (name.as_str(), src.as_str()))
        .collect();
    compile_sources(&borrowed, config)
}
