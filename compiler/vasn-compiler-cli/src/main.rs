//! `vasn-compiler-cli`: Zero-dependency command-line driver for [`vasn_compiler`].
//!
//! Subcommands:
//! - `check <files...> [--storage pool|static-hybrid=<N>] [--cap <Path>=<N>]`
//! - `stats <files...> [--storage pool|static-hybrid=<N>] [--cap <Path>=<N>]`
//! - `dump-ir <files...> [--rule aper|uper] [--type <Name>] [--storage ...] [--cap ...]`
//! - `gen-rust <files...> --rule aper|uper --out <file.rs> [--root <Type>]... [--profile <file>] [--unroll none|auto|all] [--hot <Type>]... [--api-roots-only] [--api <Type>]... [--storage ...] [--cap ...]`

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::mem::size_of;
use std::process::ExitCode;

use vasn_compiler::{
    ApiExportPolicy, CodegenConfig, CodegenProfile, CodegenRule, CompiledSchema, CompilerConfig,
    StoragePolicy, UnrollPolicy, compile_files, generate_rust,
};
use vasn_ir::{
    AlphabetEntry, AperTypeDesc, EnumValueEntry, ExtGroupEntry, IocDispatchKind, IocSetEntry,
    IocSetId, IrTables, MemberEntry, MemberFlags, NO_DEFAULT_OR_IOC, NO_EXT_GROUP, NO_PAYLOAD,
    SimdOpHint, StorageRepr, StrSpan, TypeFlags, TypeId, TypeKind, UperTypeDesc, WideRangeEntry,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleKind {
    Aper,
    Uper,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Banner,
    Help,
    Check {
        files: Vec<String>,
        config: CompilerConfig,
    },
    Stats {
        files: Vec<String>,
        config: CompilerConfig,
    },
    DumpIr {
        files: Vec<String>,
        config: CompilerConfig,
        rule: RuleKind,
        type_filter: Option<String>,
    },
    GenRust {
        files: Vec<String>,
        config: CompilerConfig,
        rule: CodegenRule,
        out_path: String,
        roots: Vec<String>,
        profile_path: Option<String>,
        hot_types: Vec<String>,
        unroll_override: Option<UnrollPolicy>,
        api_roots_only: bool,
        api_types: Vec<String>,
        flatten_protocol_ie: bool,
    },
}

/// Returns the formatted CLI banner string referencing the linked compiler metadata.
fn banner() -> String {
    format!(
        "vasn-compiler-cli (ir={}, parser={})",
        vasn_compiler::TARGET_IR_SCHEMA_VERSION,
        vasn_compiler::FRONTEND_PARSER_ENGINE,
    )
}

fn usage() -> String {
    format!(
        "{}\n\n\
         USAGE:\n  \
           vasn-compiler-cli check    <files...> [--storage pool|static-hybrid=<N>] [--cap <Path>=<N>]\n  \
           vasn-compiler-cli stats    <files...> [--storage pool|static-hybrid=<N>] [--cap <Path>=<N>]\n  \
           vasn-compiler-cli dump-ir  <files...> [--rule aper|uper] [--type <Name>] [--storage ...] [--cap ...]\n  \
           vasn-compiler-cli gen-rust <files...> --rule aper|uper --out <file.rs> [--root <Type>]... [--profile <file>] [--unroll none|auto|all] [--hot <Type>]... [--api-roots-only] [--api <Type>]... [--flatten-protocol-ie] [--storage ...] [--cap ...]\n\n\
         UNROLL OPTIONS (orthogonal to --hot / --profile):\n  \
           --unroll none               Pure Table: 100% table-driven (smallest BIN; table engine still uses runtime SIMD)\n  \
           --unroll auto               Auto-Unroll: table-driven base + automatic high-ROI unrolling (default)\n  \
           --unroll all                Full-Unroll: blanket unrolling across all reachable types\n  \
           --hot <Type>                Hot-Guided overlay: specialize <Type> along mandatory paths (composes with none|auto)\n\n\
         API & 3GPP OPTIONS:\n  \
           --api-roots-only            Emit public encode/decode/encode_pdu/decode_pdu ONLY on --root types (faster rustc)\n  \
           --api <Type>                Add ASN.1 type name(s) (repeatable, comma-separated) to the public API allowlist\n  \
           --flatten-protocol-ie       Opt-in 3GPP ProtocolIE/SingleContainer/ExtensionContainer flattening (APER)\n\n\
         STORAGE OPTIONS:\n  \
           --storage pool              All SEQUENCE OF / SET OF use BumpArena slices (default)\n  \
           --storage static-hybrid=<N> Auto-staticize non-extensible lists with 1 <= SIZE upper bound <= <N> to FixedVec<T, ub>\n  \
                                       (alias: static-cap=<N>; N=0 disables auto-threshold so only --cap overrides staticize)\n  \
           --cap <Path>=<N>            Manual per-type/field StaticCap override (priority over auto threshold)\n",
        banner()
    )
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Ok(Command::Banner);
    };
    if matches!(sub, "-h" | "--help" | "help") {
        return Ok(Command::Help);
    }
    if matches!(sub, "-V" | "--version") {
        return Ok(Command::Banner);
    }

    let mut files = Vec::new();
    let mut config = CompilerConfig::default();
    let mut rule = RuleKind::Aper;
    let mut rule_explicit = false;
    let mut type_filter: Option<String> = None;
    let mut out_path: Option<String> = None;
    let mut roots: Vec<String> = Vec::new();
    let mut profile_path: Option<String> = None;
    let mut hot_types: Vec<String> = Vec::new();
    let mut unroll_override: Option<UnrollPolicy> = None;
    let mut api_roots_only = false;
    let mut api_types: Vec<String> = Vec::new();
    let mut flatten_protocol_ie = false;

    let mut i = 1usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--storage" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing value after `--storage`".to_owned())?;
                config.default_storage = parse_storage_policy(val)?;
            }
            s if s.starts_with("--storage=") => {
                config.default_storage = parse_storage_policy(&s["--storage=".len()..])?;
            }
            "--cap" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing `<Path>=<N>` after `--cap`".to_owned())?;
                let (path, cap) = parse_cap_override(val)?;
                config.path_caps.insert(path, cap);
            }
            s if s.starts_with("--cap=") => {
                let (path, cap) = parse_cap_override(&s["--cap=".len()..])?;
                config.path_caps.insert(path, cap);
            }
            "--rule" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing `aper|uper` after `--rule`".to_owned())?;
                rule = parse_rule(val)?;
                rule_explicit = true;
            }
            s if s.starts_with("--rule=") => {
                rule = parse_rule(&s["--rule=".len()..])?;
                rule_explicit = true;
            }
            "--type" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing type name after `--type`".to_owned())?;
                type_filter = Some(val.clone());
            }
            s if s.starts_with("--type=") => {
                type_filter = Some(s["--type=".len()..].to_owned());
            }
            "--out" | "-o" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing output path after `--out`".to_owned())?;
                out_path = Some(val.clone());
            }
            s if s.starts_with("--out=") => {
                out_path = Some(s["--out=".len()..].to_owned());
            }
            "--root" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing type name after `--root`".to_owned())?;
                roots.push(val.clone());
            }
            s if s.starts_with("--root=") => {
                roots.push(s["--root=".len()..].to_owned());
            }
            "--profile" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing file path after `--profile`".to_owned())?;
                profile_path = Some(val.clone());
            }
            s if s.starts_with("--profile=") => {
                profile_path = Some(s["--profile=".len()..].to_owned());
            }
            "--hot" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing type name after `--hot`".to_owned())?;
                hot_types.push(val.clone());
            }
            s if s.starts_with("--hot=") => {
                hot_types.push(s["--hot=".len()..].to_owned());
            }
            "--unroll" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing `none|auto|all` after `--unroll`".to_owned())?;
                unroll_override = Some(UnrollPolicy::parse(val).map_err(|e| e.to_string())?);
            }
            s if s.starts_with("--unroll=") => {
                let val = &s["--unroll=".len()..];
                unroll_override = Some(UnrollPolicy::parse(val).map_err(|e| e.to_string())?);
            }
            "--api-roots-only" => {
                api_roots_only = true;
            }
            "--api" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing type name after `--api`".to_owned())?;
                for item in val.split(',') {
                    let name = item.trim();
                    if !name.is_empty() && !api_types.iter().any(|s| s == name) {
                        api_types.push(name.to_owned());
                    }
                }
            }
            s if s.starts_with("--api=") => {
                for item in s["--api=".len()..].split(',') {
                    let name = item.trim();
                    if !name.is_empty() && !api_types.iter().any(|s| s == name) {
                        api_types.push(name.to_owned());
                    }
                }
            }
            "--flatten-protocol-ie" => {
                flatten_protocol_ie = true;
            }
            "--strict-imports" => {
                config.strict_unused_imports = true;
                config.implicit_cross_module_fallback = false;
            }
            "-h" | "--help" => return Ok(Command::Help),
            s if s.starts_with('-') => {
                return Err(format!("unknown option `{s}`"));
            }
            file => files.push(file.to_owned()),
        }
        i += 1;
    }

    if files.is_empty() {
        return Err(format!("subcommand `{sub}` requires at least one `.asn` file"));
    }

    match sub {
        "check" => Ok(Command::Check { files, config }),
        "stats" => Ok(Command::Stats { files, config }),
        "dump-ir" => Ok(Command::DumpIr {
            files,
            config,
            rule,
            type_filter,
        }),
        "gen-rust" => {
            if !rule_explicit {
                return Err("`gen-rust` requires `--rule aper|uper`".to_owned());
            }
            let out = out_path.ok_or_else(|| "`gen-rust` requires `--out <file.rs>`".to_owned())?;
            let codegen_rule = match rule {
                RuleKind::Aper => CodegenRule::Aper,
                RuleKind::Uper => CodegenRule::Uper,
            };
            Ok(Command::GenRust {
                files,
                config,
                rule: codegen_rule,
                out_path: out,
                roots,
                profile_path,
                hot_types,
                unroll_override,
                api_roots_only,
                api_types,
                flatten_protocol_ie,
            })
        }
        other => Err(format!(
            "unknown subcommand `{other}` (expected check, stats, dump-ir, or gen-rust)"
        )),
    }
}

fn parse_storage_policy(raw: &str) -> Result<StoragePolicy, String> {
    if raw == "pool" {
        Ok(StoragePolicy::Pool)
    } else if let Some(n_str) = raw
        .strip_prefix("static-hybrid=")
        .or_else(|| raw.strip_prefix("static-cap="))
    {
        let cap: u16 = n_str.parse().map_err(|_| {
            format!("invalid static-hybrid threshold `{n_str}` (expected 0..=65535)")
        })?;
        Ok(StoragePolicy::StaticCap(cap))
    } else {
        Err(format!(
            "invalid `--storage` value `{raw}` (expected `pool`, `static-hybrid=<N>`, or `static-cap=<N>`)"
        ))
    }
}

fn parse_cap_override(raw: &str) -> Result<(String, u16), String> {
    let Some((path, cap_str)) = raw.split_once('=') else {
        return Err(format!("invalid `--cap` value `{raw}` (expected `<Path>=<N>`)"));
    };
    if path.is_empty() {
        return Err("empty path in `--cap <Path>=<N>`".to_owned());
    }
    let cap: u16 = cap_str
        .parse()
        .map_err(|_| format!("invalid capacity `{cap_str}` in `--cap {raw}`"))?;
    Ok((path.to_owned(), cap))
}

fn parse_rule(raw: &str) -> Result<RuleKind, String> {
    match raw {
        "aper" | "APER" => Ok(RuleKind::Aper),
        "uper" | "UPER" => Ok(RuleKind::Uper),
        other => Err(format!("invalid `--rule` value `{other}` (expected `aper` or `uper`)")),
    }
}

fn format_check_summary(schema: &CompiledSchema) -> String {
    let s = &schema.stats;
    let mut out = format!(
        "OK: {} modules, {} types, {} members, {} ext-groups, {} IOC sets (DenseLut={}, SimdSoaU16={}, SortedI64={}, Empty={}) [IrValidator: PASS]",
        s.module_count,
        s.type_count,
        s.member_count,
        s.ext_group_count,
        s.ioc_set_count,
        s.ioc_kinds.dense_lut,
        s.ioc_kinds.simd_soa_u16,
        s.ioc_kinds.sorted_i64,
        s.ioc_kinds.empty,
    );
    if !s.warnings.is_empty() {
        let _ = write!(out, " ({} warnings)", s.warnings.len());
    }
    out
}

fn format_stats(schema: &CompiledSchema) -> String {
    let s = &schema.stats;
    let t = &schema.tables;

    let aper_bytes = t.aper_types.len() * size_of::<AperTypeDesc>();
    let uper_bytes = t.uper_types.len() * size_of::<UperTypeDesc>();
    let members_bytes = t.members.len() * size_of::<MemberEntry>();
    let ext_groups_bytes = t.ext_groups.len() * size_of::<ExtGroupEntry>();
    let enums_bytes = t.enum_values.len() * size_of::<EnumValueEntry>();
    let wide_bytes = t.wide_ranges.len() * size_of::<WideRangeEntry>();
    let alpha_bytes =
        t.alphabets.len() * size_of::<AlphabetEntry>() + t.alphabet_chars.len() * size_of::<u32>();
    let ioc_bytes = t.ioc.sets.len() * size_of::<IocSetEntry>()
        + t.ioc.keys_u16.len() * size_of::<u16>()
        + t.ioc.keys_i64.len() * size_of::<i64>()
        + t.ioc.types.len() * size_of::<TypeId>()
        + t.ioc.criticalities.len();
    let total_hot = aper_bytes
        + uper_bytes
        + members_bytes
        + ext_groups_bytes
        + enums_bytes
        + wide_bytes
        + alpha_bytes
        + ioc_bytes;

    let cold_bytes = t.debug.as_ref().map_or(0, |d| {
        d.strings.len()
            + d.str_spans.len() * size_of::<StrSpan>()
            + (d.type_names.len()
                + d.type_modules.len()
                + d.member_names.len()
                + d.enum_names.len()
                + d.ioc_set_names.len())
                * size_of::<vasn_ir::StrId>()
    });

    let mut storage_counts = [0usize; 5];
    let mut aper_simd_counts = [0usize; 7];
    let mut uper_simd_counts = [0usize; 7];

    for desc in &t.aper_types {
        if let Some(sr) = desc.storage() {
            storage_counts[sr.as_u8() as usize] += 1;
        }
        if let Some(h) = desc.simd_hint() {
            aper_simd_counts[h.as_u8() as usize] += 1;
        }
    }
    for desc in &t.uper_types {
        if let Some(h) = desc.simd_hint() {
            uper_simd_counts[h.as_u8() as usize] += 1;
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "=== vasn-ir Schema Statistics ===");
    let _ = writeln!(
        out,
        "Modules: {} | Root types: {} | Total types: {}",
        s.module_count, s.root_type_count, s.type_count
    );
    let _ = writeln!(
        out,
        "Members: {} | ExtGroups: {} | EnumValues: {} | WideRanges: {} | Alphabets: {}",
        s.member_count, s.ext_group_count, s.enum_value_count, s.wide_range_count, s.alphabet_count
    );
    let _ = writeln!(
        out,
        "IOC Sets: {} (DenseLut={}, SimdSoaU16={}, SortedI64={}, Empty={})",
        s.ioc_set_count,
        s.ioc_kinds.dense_lut,
        s.ioc_kinds.simd_soa_u16,
        s.ioc_kinds.sorted_i64,
        s.ioc_kinds.empty
    );
    let _ = writeln!(
        out,
        "Hot Table Bytes: {} total (APER={}, UPER={}, Members={}, ExtGroups={}, Enums={}, Wide={}, Alpha={}, IOC={})",
        total_hot,
        aper_bytes,
        uper_bytes,
        members_bytes,
        ext_groups_bytes,
        enums_bytes,
        wide_bytes,
        alpha_bytes,
        ioc_bytes
    );
    let _ = writeln!(out, "Cold DebugMeta Bytes: {cold_bytes}");
    let _ = writeln!(
        out,
        "StorageRepr: InlineScalar={}, InlineBytes={}, BorrowedSlice={}, PooledSlice={}, StaticCapVec={}",
        storage_counts[StorageRepr::InlineScalar.as_u8() as usize],
        storage_counts[StorageRepr::InlineBytes.as_u8() as usize],
        storage_counts[StorageRepr::BorrowedSlice.as_u8() as usize],
        storage_counts[StorageRepr::PooledSlice.as_u8() as usize],
        storage_counts[StorageRepr::StaticCapVec.as_u8() as usize],
    );
    let _ = writeln!(
        out,
        "SimdOpHint (APER): None={}, FixedBitWindow={}, BatchConstrainedInt={}, UnalignedBitCopy={}, PreambleScan={}, SimdIocU16={}, RestrictedStringPack={}",
        aper_simd_counts[SimdOpHint::None.as_u8() as usize],
        aper_simd_counts[SimdOpHint::FixedBitWindow.as_u8() as usize],
        aper_simd_counts[SimdOpHint::BatchConstrainedInt.as_u8() as usize],
        aper_simd_counts[SimdOpHint::UnalignedBitCopy.as_u8() as usize],
        aper_simd_counts[SimdOpHint::PreambleScan.as_u8() as usize],
        aper_simd_counts[SimdOpHint::SimdIocU16.as_u8() as usize],
        aper_simd_counts[SimdOpHint::RestrictedStringPack.as_u8() as usize],
    );
    let _ = writeln!(
        out,
        "SimdOpHint (UPER): None={}, FixedBitWindow={}, BatchConstrainedInt={}, UnalignedBitCopy={}, PreambleScan={}, SimdIocU16={}, RestrictedStringPack={}",
        uper_simd_counts[SimdOpHint::None.as_u8() as usize],
        uper_simd_counts[SimdOpHint::FixedBitWindow.as_u8() as usize],
        uper_simd_counts[SimdOpHint::BatchConstrainedInt.as_u8() as usize],
        uper_simd_counts[SimdOpHint::UnalignedBitCopy.as_u8() as usize],
        uper_simd_counts[SimdOpHint::PreambleScan.as_u8() as usize],
        uper_simd_counts[SimdOpHint::SimdIocU16.as_u8() as usize],
        uper_simd_counts[SimdOpHint::RestrictedStringPack.as_u8() as usize],
    );
    if !s.warnings.is_empty() {
        let _ = writeln!(out, "Warnings ({}):", s.warnings.len());
        for w in &s.warnings {
            let _ = writeln!(out, "  - {w}");
        }
    }
    out
}

fn format_dump_ir(
    tables: &IrTables<'_>,
    rule: RuleKind,
    type_filter: Option<&str>,
) -> Result<String, String> {
    let mut out = String::new();
    let rule_name = match rule {
        RuleKind::Aper => "APER",
        RuleKind::Uper => "UPER",
    };

    let mut matched_types: Vec<TypeId> = Vec::new();
    for idx in 0..tables.aper_types.len() {
        let tid = TypeId::new(idx as u32);
        let name = tables
            .debug
            .and_then(|d| d.type_name(tid))
            .unwrap_or("<anon>");
        if let Some(filter) = type_filter {
            if name == filter {
                matched_types.push(tid);
            }
        } else {
            matched_types.push(tid);
        }
    }

    if let Some(filter) = type_filter {
        if matched_types.is_empty() {
            // Also allow substring/suffix match if exact name wasn't found (e.g., `macroENB-ID`).
            for idx in 0..tables.aper_types.len() {
                let tid = TypeId::new(idx as u32);
                if let Some(name) = tables.debug.and_then(|d| d.type_name(tid)) {
                    if name.ends_with(&format!(".{filter}")) || name.contains(filter) {
                        matched_types.push(tid);
                    }
                }
            }
        }
        if matched_types.is_empty() {
            return Err(format!("type `{filter}` not found in compiled IR"));
        }
    }

    let _ = writeln!(
        out,
        "=== vasn-ir Dump ({rule_name}, {} matching types) ===",
        matched_types.len()
    );

    let mut ioc_sets_to_show: Vec<IocSetId> = Vec::new();
    for tid in matched_types {
        dump_single_type(tables, tid, rule, &mut out, &mut ioc_sets_to_show);
    }

    // If no type filter was given, also dump all IOC sets; if filtered, dump any IOC sets
    // referenced by the dumped type(s) or whose name matches the filter!
    if type_filter.is_none() {
        for idx in 0..tables.ioc.sets.len() {
            let sid = IocSetId::new(idx as u32);
            if !ioc_sets_to_show.contains(&sid) {
                ioc_sets_to_show.push(sid);
            }
        }
    } else if let Some(filter) = type_filter {
        for idx in 0..tables.ioc.sets.len() {
            let sid = IocSetId::new(idx as u32);
            if let Some(name) = tables.debug.and_then(|d| d.ioc_set_name(sid)) {
                if (name == filter || name.starts_with(&format!("{filter}.")))
                    && !ioc_sets_to_show.contains(&sid)
                {
                    ioc_sets_to_show.push(sid);
                }
            }
        }
    }

    if !ioc_sets_to_show.is_empty() {
        let _ = writeln!(out, "\n--- IOC Dispatch Tables ({}) ---", ioc_sets_to_show.len());
        for sid in ioc_sets_to_show {
            dump_ioc_set(tables, sid, &mut out);
        }
    }

    Ok(out)
}

fn dump_single_type(
    tables: &IrTables<'_>,
    tid: TypeId,
    rule: RuleKind,
    out: &mut String,
    ioc_sets: &mut Vec<IocSetId>,
) {
    let name = tables
        .debug
        .and_then(|d| d.type_name(tid))
        .unwrap_or("<anon>");
    let module = tables
        .debug
        .and_then(|d| d.type_module(tid))
        .unwrap_or("<unknown>");

    let aper = tables.aper_types[tid.index()];
    let uper = tables.uper_types[tid.index()];
    let kind = aper.type_kind().unwrap_or(TypeKind::Null);

    match rule {
        RuleKind::Aper => {
            let _ = writeln!(
                out,
                "[{tid}] {module}.{name}: kind={kind:?} regime={:?} bits={} fixed_bits={} lb={} range_or_ub={} storage={:?} cap={} simd={:?} flags=[{}] preamble={}",
                aper.regime().unwrap(),
                aper.bit_width,
                aper.fixed_bit_width,
                aper.lb_or_aux,
                aper.range_or_ub,
                aper.storage().unwrap(),
                aper.static_cap,
                aper.simd_hint().unwrap(),
                format_type_flags(aper.flags),
                aper.preamble_bits,
            );
        }
        RuleKind::Uper => {
            let _ = writeln!(
                out,
                "[{tid}] {module}.{name}: kind={kind:?} regime={:?} bits={} fixed_bits={} lb={} range_or_ub={} storage={:?} cap={} simd={:?} flags=[{}] preamble={}",
                uper.regime().unwrap(),
                uper.bit_width,
                uper.fixed_bit_width,
                uper.lb_or_aux,
                uper.range_or_ub,
                uper.storage().unwrap(),
                uper.static_cap,
                uper.simd_hint().unwrap(),
                format_type_flags(uper.flags),
                uper.preamble_bits,
            );
        }
    }

    match kind {
        TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
            let start = aper.payload_start as usize;
            let total = usize::from(aper.payload_count) + usize::from(aper.ext_count);
            for offset in 0..total {
                let mid = vasn_ir::MemberId::new((start + offset) as u32);
                let m = tables.members[start + offset];
                let mname = tables
                    .debug
                    .and_then(|d| d.member_name(mid))
                    .unwrap_or("<field>");
                let target_name = tables
                    .debug
                    .and_then(|d| d.type_name(m.type_id))
                    .unwrap_or("<anon>");
                let target_desc_aper = tables.aper_types[m.type_id.index()];
                let (target_kind, target_storage, target_fixed_bits) = match rule {
                    RuleKind::Aper => (
                        target_desc_aper.type_kind().unwrap(),
                        target_desc_aper.storage().unwrap(),
                        target_desc_aper.fixed_bit_width,
                    ),
                    RuleKind::Uper => {
                        let d = tables.uper_types[m.type_id.index()];
                        (d.type_kind().unwrap(), d.storage().unwrap(), d.fixed_bit_width)
                    }
                };
                let _ = write!(
                    out,
                    "    member[{offset}] {mname}: {} ({target_name}, {target_kind:?}, storage={target_storage:?}, fixed_bits={target_fixed_bits}) tag=0x{:08X} flags=[{}]",
                    m.type_id,
                    m.tag_canonical,
                    format_member_flags(m.flags),
                );
                let target_desc = target_desc_aper;
                if m.ext_group_idx != NO_EXT_GROUP {
                    let g = tables.ext_groups[usize::from(m.ext_group_idx)];
                    let _ = write!(
                        out,
                        " ext_group=#{}(ver={}, count={}, preamble={})",
                        m.ext_group_idx, g.version, g.member_count, g.preamble_bits
                    );
                }
                if m.default_or_ioc != NO_DEFAULT_OR_IOC {
                    if MemberFlags::has(m.flags, MemberFlags::OPEN_TYPE) {
                        let sid = IocSetId::new(m.default_or_ioc);
                        let sname = tables
                            .debug
                            .and_then(|d| d.ioc_set_name(sid))
                            .unwrap_or("<ioc>");
                        let _ = write!(out, " ioc={sid}({sname})");
                        if !ioc_sets.contains(&sid) {
                            ioc_sets.push(sid);
                        }
                    } else if MemberFlags::has(m.flags, MemberFlags::CONTAINING) {
                        let inner = TypeId::new(m.default_or_ioc);
                        let iname = tables
                            .debug
                            .and_then(|d| d.type_name(inner))
                            .unwrap_or("<inner>");
                        let _ = write!(out, " containing={inner}({iname})");
                    }
                }
                out.push('\n');

                // Also follow child OpenType members inside immediate child SEQUENCEs (e.g.
                // S1AP-PDU -> InitiatingMessage -> value -> S1AP-ELEMENTARY-PROCEDURES).
                if matches!(target_desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set)) {
                    let c_start = target_desc.payload_start as usize;
                    let c_total =
                        usize::from(target_desc.payload_count) + usize::from(target_desc.ext_count);
                    for c_off in 0..c_total {
                        let cm = tables.members[c_start + c_off];
                        if cm.default_or_ioc != NO_DEFAULT_OR_IOC
                            && MemberFlags::has(cm.flags, MemberFlags::OPEN_TYPE)
                        {
                            let sid = IocSetId::new(cm.default_or_ioc);
                            if !ioc_sets.contains(&sid) {
                                ioc_sets.push(sid);
                            }
                        }
                    }
                }
            }
        }
        TypeKind::SequenceOf | TypeKind::SetOf | TypeKind::Alias => {
            let elem = TypeId::new(aper.payload_start);
            let ename = tables
                .debug
                .and_then(|d| d.type_name(elem))
                .unwrap_or("<elem>");
            let _ = writeln!(out, "    target: {elem} ({ename})");
        }
        TypeKind::Enumerated => {
            let start = aper.payload_start as usize;
            let total = usize::from(aper.payload_count) + usize::from(aper.ext_count);
            for offset in 0..total {
                let ev = tables.enum_values[start + offset];
                let ename = tables
                    .debug
                    .and_then(|d| d.enum_name(start + offset))
                    .unwrap_or("<item>");
                let _ = writeln!(
                    out,
                    "    enum[{offset}] {ename} = {} (wire_index={}, ext={})",
                    ev.value, ev.wire_index, ev.is_extension
                );
            }
        }
        TypeKind::Integer if aper.payload_start != NO_PAYLOAD => {
            let w = tables.wide_ranges[aper.payload_start as usize];
            let _ = writeln!(
                out,
                "    wide_range: {}..{} (uper_bits={}, aper_max_octets={})",
                w.lb,
                w.ub,
                w.uper_bit_width(),
                w.aper_max_octets()
            );
        }
        TypeKind::OpenType if aper.payload_start != NO_PAYLOAD => {
            let sid = IocSetId::new(aper.payload_start);
            let sname = tables
                .debug
                .and_then(|d| d.ioc_set_name(sid))
                .unwrap_or("<ioc>");
            let _ = writeln!(out, "    ioc_set: {sid} ({sname})");
            if !ioc_sets.contains(&sid) {
                ioc_sets.push(sid);
            }
        }
        TypeKind::BitString | TypeKind::OctetString if aper.payload_start != NO_PAYLOAD => {
            let inner = TypeId::new(aper.payload_start);
            let iname = tables
                .debug
                .and_then(|d| d.type_name(inner))
                .unwrap_or("<inner>");
            let _ = writeln!(out, "    containing: {inner} ({iname})");
        }
        k if k.is_known_multiplier_string() && aper.payload_start != NO_PAYLOAD => {
            let a = tables.alphabets[aper.payload_start as usize];
            let _ = writeln!(
                out,
                "    alphabet: count={} b_A={} b_U={} max_code={} aper_compact={} uper_compact={}",
                a.char_count,
                a.aper_bits,
                a.uper_bits,
                a.max_code,
                a.is_aper_compacted(),
                a.is_uper_compacted()
            );
        }
        _ => {}
    }
}

fn dump_ioc_set(tables: &IrTables<'_>, sid: IocSetId, out: &mut String) {
    let Some(set) = tables.ioc.set(sid) else {
        return;
    };
    let name = tables
        .debug
        .and_then(|d| d.ioc_set_name(sid))
        .unwrap_or("<ioc>");
    let kind = set.dispatch_kind().unwrap_or(IocDispatchKind::Empty);
    let _ = writeln!(
        out,
        "[{sid}] {name}: kind={kind:?} count={} extensible={} key_member_offset={} has_crits={}",
        set.count,
        set.is_extensible(),
        set.key_member_offset,
        set.has_criticalities()
    );

    let types = tables.ioc.types_slice(sid).unwrap_or(&[]);
    let crits = tables.ioc.criticalities_slice(sid);

    match kind {
        IocDispatchKind::Empty => {}
        IocDispatchKind::DenseLut => {
            let base = set.base_or_keys_start;
            for (i, &tid) in types.iter().enumerate() {
                if !tid.is_valid() {
                    continue;
                }
                let tname = tables
                    .debug
                    .and_then(|d| d.type_name(tid))
                    .unwrap_or("<type>");
                if let Some(c) = crits.and_then(|s| s.get(i)) {
                    let _ = writeln!(out, "    key={} -> {tid} ({tname}) crit={c}", base + i as u32);
                } else {
                    let _ = writeln!(out, "    key={} -> {tid} ({tname})", base + i as u32);
                }
            }
        }
        IocDispatchKind::SimdSoaU16 => {
            let keys = tables.ioc.keys_u16_slice(sid).unwrap_or(&[]);
            for (i, (&k, &tid)) in keys.iter().zip(types.iter()).enumerate() {
                let tname = tables
                    .debug
                    .and_then(|d| d.type_name(tid))
                    .unwrap_or("<type>");
                if let Some(c) = crits.and_then(|s| s.get(i)) {
                    let _ = writeln!(out, "    key={k} -> {tid} ({tname}) crit={c}");
                } else {
                    let _ = writeln!(out, "    key={k} -> {tid} ({tname})");
                }
            }
        }
        IocDispatchKind::SortedI64 => {
            let keys = tables.ioc.keys_i64_slice(sid).unwrap_or(&[]);
            for (i, (&k, &tid)) in keys.iter().zip(types.iter()).enumerate() {
                let tname = tables
                    .debug
                    .and_then(|d| d.type_name(tid))
                    .unwrap_or("<type>");
                if let Some(c) = crits.and_then(|s| s.get(i)) {
                    let _ = writeln!(out, "    key={k} -> {tid} ({tname}) crit={c}");
                } else {
                    let _ = writeln!(out, "    key={k} -> {tid} ({tname})");
                }
            }
        }
    }
}

fn format_type_flags(flags: u8) -> String {
    let mut parts = Vec::new();
    if TypeFlags::has(flags, TypeFlags::EXTENSIBLE) {
        parts.push("EXT");
    }
    if TypeFlags::has(flags, TypeFlags::ALIGN_BEFORE) {
        parts.push("ALIGN_BEFORE");
    }
    if TypeFlags::has(flags, TypeFlags::ALIGN_PAYLOAD) {
        parts.push("ALIGN_PAYLOAD");
    }
    if TypeFlags::has(flags, TypeFlags::HAS_SIZE_CONSTRAINT) {
        parts.push("SIZE");
    }
    if TypeFlags::has(flags, TypeFlags::COMPACT_ALPHA) {
        parts.push("COMPACT");
    }
    if TypeFlags::has(flags, TypeFlags::HAS_NAMED_BITS) {
        parts.push("NAMED_BITS");
    }
    if TypeFlags::has(flags, TypeFlags::CONTAINING_BITSTR) {
        parts.push("CONTAINING_BITSTR");
    }
    if TypeFlags::has(flags, TypeFlags::IS_EMPTY_PDU) {
        parts.push("EMPTY_PDU");
    }
    parts.join("|")
}

fn format_member_flags(flags: u16) -> String {
    let mut parts = Vec::new();
    if MemberFlags::has(flags, MemberFlags::OPTIONAL) {
        parts.push("OPT");
    }
    if MemberFlags::has(flags, MemberFlags::DEFAULT) {
        parts.push("DEF");
    }
    if MemberFlags::has(flags, MemberFlags::EXT_ADDITION) {
        parts.push("EXT");
    }
    if MemberFlags::has(flags, MemberFlags::EXT_GROUP_START) {
        parts.push("GRP_START");
    }
    if MemberFlags::has(flags, MemberFlags::OPEN_TYPE) {
        parts.push("OPEN");
    }
    if MemberFlags::has(flags, MemberFlags::UNIQUE) {
        parts.push("UNIQUE");
    }
    if MemberFlags::has(flags, MemberFlags::CONTAINING) {
        parts.push("CONTAINING");
    }
    if MemberFlags::has(flags, MemberFlags::IMPLICIT_TAG) {
        parts.push("IMPLICIT");
    }
    parts.join("|")
}

fn run(args: &[String]) -> Result<String, String> {
    match parse_args(args)? {
        Command::Banner => Ok(banner()),
        Command::Help => Ok(usage()),
        Command::Check { files, config } => {
            let schema = compile_files(&files, &config).map_err(|e| format!("error: {e}"))?;
            Ok(format_check_summary(&schema))
        }
        Command::Stats { files, config } => {
            let schema = compile_files(&files, &config).map_err(|e| format!("error: {e}"))?;
            Ok(format_stats(&schema))
        }
        Command::DumpIr {
            files,
            config,
            rule,
            type_filter,
        } => {
            let schema = compile_files(&files, &config).map_err(|e| format!("error: {e}"))?;
            format_dump_ir(&schema.tables.as_view(), rule, type_filter.as_deref())
        }
        Command::GenRust {
            files,
            config,
            rule,
            out_path,
            roots,
            profile_path,
            hot_types,
            unroll_override,
            api_roots_only,
            api_types,
            flatten_protocol_ie,
        } => {
            let mut profile = if let Some(path) = profile_path {
                let raw = fs::read_to_string(&path)
                    .map_err(|e| format!("failed to read profile `{path}`: {e}"))?;
                CodegenProfile::parse(&raw).map_err(|e| format!("error: {e}"))?
            } else {
                CodegenProfile::default()
            };
            for h in hot_types {
                if !profile.hot_types.iter().any(|existing| existing == &h) {
                    profile.hot_types.push(h);
                }
            }
            if let Some(unroll) = unroll_override {
                profile.unroll = unroll;
            }
            if flatten_protocol_ie {
                profile.flatten_protocol_ie = true;
            }
            if api_roots_only || !api_types.is_empty() {
                let (include_roots, existing_types) = match &mut profile.api_export {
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
                if api_roots_only {
                    *include_roots = true;
                }
                for t in api_types {
                    if !existing_types.iter().any(|s| s == &t) {
                        existing_types.push(t);
                    }
                }
            }

            let schema = compile_files(&files, &config).map_err(|e| format!("error: {e}"))?;
            let cg_cfg = CodegenConfig {
                rule,
                roots,
                profile,
                no_std_header: true,
            };
            let generated = generate_rust(&schema.tables.as_view(), &cg_cfg)
                .map_err(|e| format!("error: {e}"))?;
            fs::write(&out_path, &generated.source)
                .map_err(|e| format!("failed to write `{out_path}`: {e}"))?;
            let st = &generated.stats;
            Ok(format!(
                "OK: generated `{out_path}` (rule={}, types={}, structs={}, choices={}, table={}, unrolled={} [auto={}, hot={}], bytes={})",
                rule.as_str(),
                st.emitted_types,
                st.emitted_structs,
                st.emitted_choices,
                st.table_count,
                st.unrolled_count,
                st.auto_unrolled_count,
                st.hot_unrolled_count,
                generated.source.len(),
            ))
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_reports_compiler_wiring() {
        assert_eq!(banner(), "vasn-compiler-cli (ir=2, parser=vasn-peg)");
    }

    #[test]
    fn cli_arg_parser_handles_storage_cap_and_dump_options() {
        let args: Vec<String> = [
            "check",
            "a.asn",
            "b.asn",
            "--storage",
            "static-cap=32",
            "--cap",
            "S1SetupRequest.protocolIEs=16",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let cmd = parse_args(&args).expect("parse check args");
        match cmd {
            Command::Check { files, config } => {
                assert_eq!(files, vec!["a.asn", "b.asn"]);
                assert_eq!(config.default_storage, StoragePolicy::StaticCap(32));
                assert_eq!(config.path_caps.get("S1SetupRequest.protocolIEs"), Some(&16));
            }
            other => panic!("expected Check, got {other:?}"),
        }

        let hybrid_args: Vec<String> = [
            "check",
            "a.asn",
            "--storage=static-hybrid=16",
            "--cap",
            "SmallList=4",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        match parse_args(&hybrid_args).expect("parse static-hybrid args") {
            Command::Check { config, .. } => {
                assert_eq!(config.default_storage, StoragePolicy::StaticCap(16));
                assert_eq!(config.path_caps.get("SmallList"), Some(&4));
            }
            other => panic!("expected Check, got {other:?}"),
        }

        let zero_hybrid_args: Vec<String> = ["check", "a.asn", "--storage", "static-hybrid=0"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        match parse_args(&zero_hybrid_args).expect("parse static-hybrid=0 args") {
            Command::Check { config, .. } => {
                assert_eq!(config.default_storage, StoragePolicy::StaticCap(0));
            }
            other => panic!("expected Check, got {other:?}"),
        }

        let dump_args: Vec<String> = ["dump-ir", "x.asn", "--rule=uper", "--type", "UL-CCCH-Message"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let cmd2 = parse_args(&dump_args).expect("parse dump-ir args");
        match cmd2 {
            Command::DumpIr {
                files,
                rule,
                type_filter,
                ..
            } => {
                assert_eq!(files, vec!["x.asn"]);
                assert_eq!(rule, RuleKind::Uper);
                assert_eq!(type_filter.as_deref(), Some("UL-CCCH-Message"));
            }
            other => panic!("expected DumpIr, got {other:?}"),
        }
    }

    #[test]
    fn dump_ir_uper_shows_uper_member_fixed_bits() {
        let src = r#"
            Cli-Uper-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            Pdu ::= SEQUENCE {
                code INTEGER (0..255)
            }
            END
        "#;
        let schema = vasn_compiler::compile_sources(&[("t.asn", src)], &CompilerConfig::default())
            .expect("compile test schema");
        let aper_dump = format_dump_ir(&schema.tables.as_view(), RuleKind::Aper, Some("Pdu"))
            .expect("dump APER");
        let uper_dump = format_dump_ir(&schema.tables.as_view(), RuleKind::Uper, Some("Pdu"))
            .expect("dump UPER");

        // INTEGER (0..255) is OneOctetAligned in APER (fixed_bits=0 due to alignment padding)
        // vs 8 unaligned fixed bits in UPER (fixed_bits=8)!
        assert!(
            aper_dump.contains("member[0] code:") && aper_dump.contains("fixed_bits=0"),
            "APER dump should show fixed_bits=0 on aligned octet integer:\n{aper_dump}"
        );
        assert!(
            uper_dump.contains("member[0] code:") && uper_dump.contains("fixed_bits=8"),
            "UPER dump should show fixed_bits=8 on unaligned 8-bit integer:\n{uper_dump}"
        );
    }

    #[test]
    fn cli_arg_parser_handles_gen_rust_options() {
        let args: Vec<String> = [
            "gen-rust",
            "s1ap.asn",
            "--rule",
            "aper",
            "--out",
            "/tmp/out.rs",
            "--root",
            "S1AP-PDU",
            "--hot",
            "S1SetupRequest",
            "--unroll",
            "none",
            "--api-roots-only",
            "--api",
            "S1SetupRequest,Global-ENB-ID",
            "--cap",
            "S1SetupRequest.protocolIEs=16",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let cmd = parse_args(&args).expect("parse gen-rust args");
        match cmd {
            Command::GenRust {
                files,
                config,
                rule,
                out_path,
                roots,
                hot_types,
                unroll_override,
                api_roots_only,
                api_types,
                ..
            } => {
                assert_eq!(files, vec!["s1ap.asn"]);
                assert_eq!(rule, CodegenRule::Aper);
                assert_eq!(out_path, "/tmp/out.rs");
                assert_eq!(roots, vec!["S1AP-PDU"]);
                assert_eq!(hot_types, vec!["S1SetupRequest"]);
                assert_eq!(unroll_override, Some(UnrollPolicy::None));
                assert!(api_roots_only);
                assert_eq!(api_types, vec!["S1SetupRequest", "Global-ENB-ID"]);
                assert_eq!(config.path_caps.get("S1SetupRequest.protocolIEs"), Some(&16));
            }
            other => panic!("expected GenRust, got {other:?}"),
        }

        // `--unroll=all` syntax also works cleanly.
        let all_args: Vec<String> = [
            "gen-rust",
            "s1ap.asn",
            "--rule",
            "aper",
            "--out",
            "/tmp/out.rs",
            "--unroll=all",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        match parse_args(&all_args).expect("parse --unroll=all") {
            Command::GenRust {
                unroll_override, ..
            } => assert_eq!(unroll_override, Some(UnrollPolicy::All)),
            other => panic!("expected GenRust, got {other:?}"),
        }

        // Legacy flags (`--force-tier`, `--no-simd-auto-unroll`, `--unroll-all`) must be rejected.
        for legacy in ["--force-tier", "--no-simd-auto-unroll", "--unroll-all"] {
            let legacy_args: Vec<String> = [
                "gen-rust",
                "s1ap.asn",
                "--rule",
                "aper",
                "--out",
                "/tmp/out.rs",
                legacy,
            ]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
            assert!(
                parse_args(&legacy_args).is_err(),
                "expected legacy flag `{legacy}` to be rejected"
            );
        }
    }
}
