//! `vasn-tracer-cli`: Command-line driver for [`vasn_tracer`].
//!
//! Supports rapid APER/UPER bitstream decoding, encoding, bit-exact roundtrip verification, and
//! cross-format conversion between `VASN-JSON v1`, `vasn-json/v1+spans`, XER XML, and ASN.1 Value
//! Notation without ahead-of-time code generation.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use vasn_tracer::{
    DecodeDiagnostic, DecodeMode, DecodeOptions, DecodeReport, DecodeStatus, DiagnosticSeverity,
    EncodingRule, OutputFormat, TracerError, TracerSession, bytes_to_upper_hex, parse_hex_string,
};

/// Returns the formatted CLI banner string referencing the linked tracer metadata.
fn banner() -> String {
    format!(
        "vasn-tracer-cli (ir={}, consistent={})",
        vasn_tracer::TRACER_IR_SCHEMA_VERSION,
        vasn_tracer::ir_schema_consistent(),
    )
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CliRule {
    Aper,
    Uper,
}

impl From<CliRule> for EncodingRule {
    fn from(r: CliRule) -> Self {
        match r {
            CliRule::Aper => EncodingRule::Aper,
            CliRule::Uper => EncodingRule::Uper,
        }
    }
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CliFormat {
    Json,
    #[value(name = "json-spans")]
    JsonSpans,
    Xml,
    Asn1,
}

impl From<CliFormat> for OutputFormat {
    fn from(f: CliFormat) -> Self {
        match f {
            CliFormat::Json => OutputFormat::Json,
            CliFormat::JsonSpans => OutputFormat::JsonSpans,
            CliFormat::Xml => OutputFormat::Xml,
            CliFormat::Asn1 => OutputFormat::Asn1,
        }
    }
}

/// Command-line ASN.1 APER/UPER tracing codec and serializer workbench.
#[derive(Parser, Debug)]
#[command(name = "vasn-tracer", version, about = "Vectorized ASN.1 APER/UPER tracer & serializer CLI")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Decode an APER or UPER bitstream into VASN-JSON, VASN-JSON+spans, XER XML, or ASN.1 Value Notation.
    Decode {
        /// Encoding rule (`aper` or `uper`).
        #[arg(long, value_enum)]
        rule: CliRule,
        /// ASN.1 schema file(s) or directory path(s).
        #[arg(long = "schema", required = true)]
        schemas: Vec<PathBuf>,
        /// Root ASN.1 type name (e.g. `S1AP-PDU`, `UL-CCCH-Message`).
        #[arg(long = "type")]
        root_type: String,
        /// Output representation format.
        #[arg(long, value_enum, default_value_t = CliFormat::Json)]
        format: CliFormat,
        /// Hex-encoded input PDU bytes.
        #[arg(long, conflicts_with = "input")]
        hex: Option<String>,
        /// Binary input PDU file path.
        #[arg(long, conflicts_with = "hex")]
        input: Option<PathBuf>,
        /// Enable tolerant fault-isolation mode: isolate damaged OpenType/extension/CONTAINING containers and downgrade non-zero padding & trailing bytes to warnings.
        #[arg(long, default_value_t = false)]
        tolerant: bool,
        /// Output structured diagnostic report including call stack, expected vs actual, and partial tree.
        #[arg(long, default_value_t = false)]
        diagnose: bool,
    },
    /// Encode VASN-JSON, XER XML, or ASN.1 Value Notation into APER or UPER bytes.
    Encode {
        /// Encoding rule (`aper` or `uper`).
        #[arg(long, value_enum)]
        rule: CliRule,
        /// ASN.1 schema file(s) or directory path(s).
        #[arg(long = "schema", required = true)]
        schemas: Vec<PathBuf>,
        /// Root ASN.1 type name.
        #[arg(long = "type")]
        root_type: String,
        /// Input text format (`json`, `xml`, or `asn1`).
        #[arg(long, value_enum, default_value_t = CliFormat::Json)]
        format: CliFormat,
        /// Inline formatted value string.
        #[arg(long, conflicts_with = "input")]
        data: Option<String>,
        /// Input text file path.
        #[arg(long, conflicts_with = "data")]
        input: Option<PathBuf>,
        /// Optional output file to write raw binary bytes (otherwise prints uppercase hex to stdout).
        #[arg(long = "out-bin")]
        out_bin: Option<PathBuf>,
    },
    /// Decode -> serialize -> re-parse -> re-encode and assert bit-for-bit identity.
    Roundtrip {
        /// Encoding rule (`aper` or `uper`).
        #[arg(long, value_enum)]
        rule: CliRule,
        /// ASN.1 schema file(s) or directory path(s).
        #[arg(long = "schema", required = true)]
        schemas: Vec<PathBuf>,
        /// Root ASN.1 type name.
        #[arg(long = "type")]
        root_type: String,
        /// Intermediate text format (`json`, `json-spans`, `xml`, or `asn1`).
        #[arg(long, value_enum, default_value_t = CliFormat::Json)]
        format: CliFormat,
        /// Hex-encoded input PDU bytes.
        #[arg(long, conflicts_with = "input")]
        hex: Option<String>,
        /// Binary input PDU file path.
        #[arg(long, conflicts_with = "hex")]
        input: Option<PathBuf>,
    },
    /// Convert a value between VASN-JSON, XER XML, and ASN.1 Value Notation.
    Convert {
        /// ASN.1 schema file(s) or directory path(s).
        #[arg(long = "schema", required = true)]
        schemas: Vec<PathBuf>,
        /// Root ASN.1 type name.
        #[arg(long = "type")]
        root_type: String,
        /// Input text format.
        #[arg(long, value_enum)]
        from: CliFormat,
        /// Target output format.
        #[arg(long, value_enum)]
        to: CliFormat,
        /// Inline formatted value string.
        #[arg(long, conflicts_with = "input")]
        data: Option<String>,
        /// Input text file path.
        #[arg(long, conflicts_with = "data")]
        input: Option<PathBuf>,
    },
}

fn read_text_arg(data: Option<String>, input: Option<PathBuf>) -> Result<String, TracerError> {
    match (data, input) {
        (Some(d), None) => Ok(d),
        (None, Some(path)) => fs::read_to_string(&path).map_err(|e| TracerError::Io {
            path: path.display().to_string(),
            message: e.to_string(),
        }),
        _ => Err(TracerError::Io {
            path: "<input>".to_owned(),
            message: "exactly one of --data or --input must be provided".to_owned(),
        }),
    }
}

fn read_bytes_arg(hex: Option<String>, input: Option<PathBuf>) -> Result<Vec<u8>, TracerError> {
    match (hex, input) {
        (Some(h), None) => parse_hex_string(&h),
        (None, Some(path)) => fs::read(&path).map_err(|e| TracerError::Io {
            path: path.display().to_string(),
            message: e.to_string(),
        }),
        _ => Err(TracerError::Io {
            path: "<input>".to_owned(),
            message: "exactly one of --hex or --input must be provided".to_owned(),
        }),
    }
}

#[derive(Debug)]
struct CliOutcome {
    stdout: Option<String>,
    stderr: Option<String>,
    success: bool,
}

impl CliOutcome {
    fn ok(stdout: String) -> Self {
        Self {
            stdout: Some(stdout),
            stderr: None,
            success: true,
        }
    }

    fn err(err: TracerError) -> Self {
        Self {
            stdout: None,
            stderr: Some(format!("error: {err}")),
            success: false,
        }
    }

    fn exit_code(&self) -> ExitCode {
        if self.success {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}

fn format_path_breadcrumb(diag: &DecodeDiagnostic) -> String {
    if diag.path.is_empty() {
        return "<root>".to_owned();
    }
    diag.path
        .iter()
        .map(|f| f.field_name.as_str())
        .collect::<Vec<_>>()
        .join(".")
}

fn format_concise_warnings(diagnostics: &[DecodeDiagnostic]) -> String {
    let mut out = String::new();
    for diag in diagnostics {
        let sev = match diag.severity {
            DiagnosticSeverity::Error => "error",
            DiagnosticSeverity::Warning => "warning",
        };
        let path = format_path_breadcrumb(diag);
        let _ = writeln!(
            out,
            "{sev}[#{}] bit {} (byte {}+{}; {}; path={}): {}",
            diag.index,
            diag.bit_offset,
            diag.byte_offset,
            diag.bit_in_byte,
            diag.x691_clause,
            path,
            diag.message
        );
        let _ = writeln!(
            out,
            "  expected: {} | actual: {}",
            diag.expected, diag.actual
        );
    }
    out.trim_end().to_owned()
}

fn format_human_diagnostic_report(
    report: &DecodeReport,
    partial_payload: Option<&str>,
) -> String {
    let mut out = String::new();
    let status_str = match report.status {
        DecodeStatus::Ok => "OK",
        DecodeStatus::Partial => "PARTIAL",
        DecodeStatus::Failed => "FAILED",
    };
    let mode_str = match report.mode {
        DecodeMode::Strict => "strict",
        DecodeMode::Tolerant => "tolerant",
    };

    let _ = writeln!(out, "=== VASN Decode Diagnostic Report ===");
    let _ = writeln!(
        out,
        "Status:   {status_str} (errors={}, warnings={})",
        report.error_count(),
        report.warning_count()
    );
    let _ = writeln!(out, "Mode:     {mode_str}");
    let _ = writeln!(
        out,
        "Consumed: {} / {} bits ({} / {} bytes)",
        report.consumed_bits,
        report.total_bits,
        report.consumed_bits / 8,
        report.total_bits.div_ceil(8)
    );

    if report.diagnostics.is_empty() {
        let _ = writeln!(out, "Diagnostics: none");
    } else {
        for diag in &report.diagnostics {
            let sev = match diag.severity {
                DiagnosticSeverity::Error => "ERROR",
                DiagnosticSeverity::Warning => "WARNING",
            };
            let _ = writeln!(out);
            let _ = writeln!(out, "[{sev} #{}] {}", diag.index, diag.message);
            let mut loc = format!(
                "bit {} (byte {}, bit {}), len={}b, role={}",
                diag.bit_offset, diag.byte_offset, diag.bit_in_byte, diag.bit_len, diag.step_role
            );
            if let Some((start, end)) = diag.container_bounds {
                let _ = write!(loc, ", container=[{start}..{end})");
            }
            let _ = writeln!(out, "  Location:   {loc}");
            let _ = writeln!(out, "  Clause:     {}", diag.x691_clause);
            let _ = writeln!(out, "  Expected:   {}", diag.expected);
            let _ = writeln!(out, "  Actual:     {}", diag.actual);

            if !diag.path.is_empty() {
                let _ = writeln!(out, "  Path:       {}", format_path_breadcrumb(diag));
                let _ = writeln!(out, "  Call Stack:");
                for (depth, frame) in diag.path.iter().enumerate() {
                    if let Some(ref c) = frame.constraint {
                        let _ = writeln!(
                            out,
                            "    #{depth} {} : {} ({} {}) @bit {}",
                            frame.field_name, frame.type_name, frame.type_kind, c, frame.start_bit
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "    #{depth} {} : {} ({}) @bit {}",
                            frame.field_name, frame.type_name, frame.type_kind, frame.start_bit
                        );
                    }
                }
            }
            if let Some(ref suggestion) = diag.suggestion {
                let _ = writeln!(out, "  Suggestion: {suggestion}");
            }
            if diag.toleratable && report.mode == DecodeMode::Strict {
                let _ = writeln!(
                    out,
                    "  Hint:       Re-run with --tolerant to isolate/downgrade this anomaly to a warning."
                );
            }
        }
    }

    if let Some(payload) = partial_payload {
        let _ = writeln!(out);
        let _ = writeln!(out, "--- Partial Payload ---");
        let _ = writeln!(out, "{payload}");
    }

    out.trim_end().to_owned()
}

fn execute_cli(cli: Cli) -> CliOutcome {
    let Some(cmd) = cli.command else {
        return CliOutcome::ok(banner());
    };

    match cmd {
        Commands::Decode {
            rule,
            schemas,
            root_type,
            format,
            hex,
            input,
            tolerant,
            diagnose,
        } => {
            let session = match TracerSession::from_dir_or_files(&schemas) {
                Ok(s) => s,
                Err(e) => return CliOutcome::err(e),
            };
            let tid = match session.require_type(&root_type) {
                Ok(t) => t,
                Err(e) => return CliOutcome::err(e),
            };
            let bytes = match read_bytes_arg(hex, input) {
                Ok(b) => b,
                Err(e) => return CliOutcome::err(e),
            };
            let enc_rule: EncodingRule = rule.into();
            let out_fmt: OutputFormat = format.into();
            let mode = if tolerant {
                DecodeMode::Tolerant
            } else {
                DecodeMode::Strict
            };
            let is_json_fmt = matches!(format, CliFormat::Json | CliFormat::JsonSpans);
            let with_spans = matches!(format, CliFormat::JsonSpans);

            let report = session.decode_diagnostic(enc_rule, tid, &bytes, DecodeOptions { mode });

            if report.status == DecodeStatus::Ok {
                if diagnose && is_json_fmt {
                    return match session.format_diagnostic_report_json(
                        &report,
                        with_spans,
                        Some(enc_rule),
                        Some(&bytes),
                    ) {
                        Ok(json) => CliOutcome::ok(json),
                        Err(e) => CliOutcome::err(e),
                    };
                }

                let Some(ref tree) = report.tree else {
                    return CliOutcome::err(TracerError::decode(
                        0,
                        "decode succeeded without producing a ValueTree",
                    ));
                };
                let formatted = match session.format_tree(out_fmt, tree, Some(enc_rule), Some(&bytes)) {
                    Ok(s) => s,
                    Err(e) => return CliOutcome::err(e),
                };

                if !diagnose && report.diagnostics.is_empty() {
                    // Exact backwards-compatible stdout output.
                    CliOutcome::ok(formatted)
                } else {
                    let stderr = if diagnose {
                        format_human_diagnostic_report(&report, None)
                    } else {
                        format_concise_warnings(&report.diagnostics)
                    };
                    CliOutcome {
                        stdout: Some(formatted),
                        stderr: Some(stderr),
                        success: true,
                    }
                }
            } else if diagnose && is_json_fmt {
                match session.format_diagnostic_report_json(
                    &report,
                    with_spans,
                    Some(enc_rule),
                    Some(&bytes),
                ) {
                    Ok(json) => CliOutcome {
                        stdout: Some(json),
                        stderr: None,
                        success: false,
                    },
                    Err(e) => CliOutcome::err(e),
                }
            } else {
                let partial_payload = report.tree.as_ref().and_then(|tree| {
                    session
                        .format_tree(out_fmt, tree, Some(enc_rule), Some(&bytes))
                        .ok()
                });
                let human = format_human_diagnostic_report(&report, partial_payload.as_deref());
                CliOutcome {
                    stdout: None,
                    stderr: Some(human),
                    success: false,
                }
            }
        }
        Commands::Encode {
            rule,
            schemas,
            root_type,
            format,
            data,
            input,
            out_bin,
        } => {
            let res = (|| -> Result<String, TracerError> {
                let session = TracerSession::from_dir_or_files(&schemas)?;
                let tid = session.require_type(&root_type)?;
                let text = read_text_arg(data, input)?;
                let tree = session.parse_tree(format.into(), tid, &text)?;
                let encoded = session.encode(rule.into(), tid, &tree)?;
                if let Some(out_path) = out_bin {
                    fs::write(&out_path, &encoded).map_err(|e| TracerError::Io {
                        path: out_path.display().to_string(),
                        message: e.to_string(),
                    })?;
                    Ok(format!(
                        "Wrote {} bytes to {}",
                        encoded.len(),
                        out_path.display()
                    ))
                } else {
                    Ok(bytes_to_upper_hex(&encoded))
                }
            })();
            match res {
                Ok(s) => CliOutcome::ok(s),
                Err(e) => CliOutcome::err(e),
            }
        }
        Commands::Roundtrip {
            rule,
            schemas,
            root_type,
            format,
            hex,
            input,
        } => {
            let res = (|| -> Result<String, TracerError> {
                let session = TracerSession::from_dir_or_files(&schemas)?;
                let tid = session.require_type(&root_type)?;
                let orig_bytes = read_bytes_arg(hex, input)?;
                let enc_rule: EncodingRule = rule.into();
                let out_fmt: OutputFormat = format.into();

                let tree = session.decode(enc_rule, tid, &orig_bytes)?;
                if !tree.has_complete_coverage() {
                    return Err(TracerError::decode(
                        0,
                        "decoded ValueTree did not achieve complete bit coverage",
                    ));
                }
                let rendered =
                    session.format_tree(out_fmt, &tree, Some(enc_rule), Some(&orig_bytes))?;
                let reparsed = session.parse_tree(out_fmt, tid, &rendered)?;
                let reencoded = session.encode(enc_rule, tid, &reparsed)?;
                if reencoded != orig_bytes {
                    return Err(TracerError::encode(format!(
                        "roundtrip mismatch!\n  expected: {}\n  actual:   {}",
                        bytes_to_upper_hex(&orig_bytes),
                        bytes_to_upper_hex(&reencoded),
                    )));
                }
                Ok(format!(
                    "OK ({}, {} bytes, {} spans, complete_coverage=true)\n{}",
                    enc_rule.as_str(),
                    orig_bytes.len(),
                    tree.spans().len(),
                    rendered
                ))
            })();
            match res {
                Ok(s) => CliOutcome::ok(s),
                Err(e) => CliOutcome::err(e),
            }
        }
        Commands::Convert {
            schemas,
            root_type,
            from,
            to,
            data,
            input,
        } => {
            let res = (|| -> Result<String, TracerError> {
                let session = TracerSession::from_dir_or_files(&schemas)?;
                let tid = session.require_type(&root_type)?;
                let text = read_text_arg(data, input)?;
                let tree = session.parse_tree(from.into(), tid, &text)?;
                session.format_tree(to.into(), &tree, None, None)
            })();
            match res {
                Ok(s) => CliOutcome::ok(s),
                Err(e) => CliOutcome::err(e),
            }
        }
    }
}

#[cfg(test)]
fn run_cli(cli: Cli) -> Result<String, TracerError> {
    let outcome = execute_cli(cli);
    if outcome.success {
        Ok(outcome.stdout.unwrap_or_default())
    } else {
        Err(TracerError::decode(
            0,
            outcome
                .stderr
                .or(outcome.stdout)
                .unwrap_or_else(|| "command failed".to_owned()),
        ))
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let outcome = execute_cli(cli);
    if let Some(ref out) = outcome.stdout {
        println!("{out}");
    }
    if let Some(ref err) = outcome.stderr {
        eprintln!("{err}");
    }
    outcome.exit_code()
}

#[cfg(test)]
mod tests {
    use super::{Cli, banner, run_cli};
    use clap::Parser;

    #[test]
    fn banner_reports_tracer_wiring() {
        assert_eq!(banner(), "vasn-tracer-cli (ir=3, consistent=true)");
    }

    #[test]
    fn cli_roundtrip_and_convert_work_end_to_end() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root")
            .join(".specs/3gpp/lte-rrc");
        if !dir.exists() {
            return;
        }
        let schema_arg = dir.to_str().unwrap();

        // LTE RRC UL-CCCH RRCConnectionRequest (6 bytes: 412deadbeef6)
        for fmt in ["json", "json-spans", "xml", "asn1"] {
            let cli = Cli::parse_from([
                "vasn-tracer",
                "roundtrip",
                "--rule",
                "uper",
                "--schema",
                schema_arg,
                "--type",
                "UL-CCCH-Message",
                "--format",
                fmt,
                "--hex",
                "412deadbeef6",
            ]);
            let out = run_cli(cli).unwrap_or_else(|e| panic!("roundtrip {fmt} failed: {e}"));
            assert!(out.starts_with("OK (UPER, 6 bytes,"), "unexpected output: {out}");
        }

        // Convert JSON -> XML -> ASN1 -> encode -> exact 412DEADBEEF6!
        let dec = Cli::parse_from([
            "vasn-tracer",
            "decode",
            "--rule",
            "uper",
            "--schema",
            schema_arg,
            "--type",
            "UL-CCCH-Message",
            "--format",
            "json",
            "--hex",
            "412deadbeef6",
        ]);
        let json_out = run_cli(dec).expect("decode json");

        let conv = Cli::parse_from([
            "vasn-tracer",
            "convert",
            "--schema",
            schema_arg,
            "--type",
            "UL-CCCH-Message",
            "--from",
            "json",
            "--to",
            "xml",
            "--data",
            &json_out,
        ]);
        let xml_out = run_cli(conv).expect("convert json->xml");

        let enc = Cli::parse_from([
            "vasn-tracer",
            "encode",
            "--rule",
            "uper",
            "--schema",
            schema_arg,
            "--type",
            "UL-CCCH-Message",
            "--format",
            "xml",
            "--data",
            &xml_out,
        ]);
        let hex_out = run_cli(enc).expect("encode xml");
        assert_eq!(hex_out, "412DEADBEEF6");

        // Binary file input via `roundtrip --input <FILE>` (avoids OS ARG_MAX on large fragmented PDUs).
        let bin_path = std::env::temp_dir().join(format!(
            "vasn_tracer_roundtrip_input_{}.bin",
            std::process::id()
        ));
        std::fs::write(&bin_path, [0x41u8, 0x2D, 0xEA, 0xDB, 0xEE, 0xF6]).expect("write temp bin");
        let rt_file = Cli::parse_from([
            "vasn-tracer",
            "roundtrip",
            "--rule",
            "uper",
            "--schema",
            schema_arg,
            "--type",
            "UL-CCCH-Message",
            "--format",
            "json",
            "--input",
            bin_path.to_str().unwrap(),
        ]);
        let rt_out = run_cli(rt_file).expect("roundtrip --input");
        let _ = std::fs::remove_file(&bin_path);
        assert!(rt_out.starts_with("OK (UPER, 6 bytes,"), "unexpected output: {rt_out}");
    }
}
