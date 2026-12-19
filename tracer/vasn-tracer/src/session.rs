//! High-level [`TracerSession`] API wrapping in-memory [`vasn_compiler::CompiledSchema`],
//! APER/UPER tracing codecs, and `VASN-JSON v1` / XER XML / ASN.1 Value serializers.

use std::fs;
use std::path::{Path, PathBuf};

use vasn_compiler::{CompiledSchema, CompilerConfig, compile_files, compile_sources};
use vasn_ir::{DebugMeta, IrTables, TypeId};
use vasn_value::ValueTree;

use crate::decode_aper::{decode_aper_pdu, decode_aper_pdu_diagnostic};
use crate::decode_uper::{decode_uper_pdu, decode_uper_pdu_diagnostic};
use crate::diagnostic::{DecodeOptions, DecodeReport};
use crate::encode_aper::encode_aper_pdu;
use crate::encode_uper::encode_uper_pdu;
use crate::error::TracerError;
use crate::format::{asn1_val, json, xer};

/// Target ITU-T X.691 Packed Encoding Rules variant.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum EncodingRule {
    /// Aligned PER (`X.691` ALIGNED — e.g., 3GPP S1AP / NGAP).
    Aper,
    /// Unaligned PER (`X.691` UNALIGNED — e.g., 3GPP LTE RRC / NR RRC).
    Uper,
}

impl EncodingRule {
    /// Returns the uppercase canonical name (`"APER"` or `"UPER"`).
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aper => "APER",
            Self::Uper => "UPER",
        }
    }
}

/// Supported human-readable serialization formats for `vasn-tracer`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum OutputFormat {
    /// Frozen `VASN-JSON v1` value representation (`docs/vasn-json-spec.md`).
    Json,
    /// `VASN-JSON v1` wrapped in the `vasn-json/v1+spans` bit-provenance envelope.
    JsonSpans,
    /// ITU-T X.693 BASIC-XER XML.
    Xml,
    /// ITU-T X.680 ASN.1 Value Notation.
    Asn1,
}

/// Interactive in-memory ASN.1 tracing session compiled once and reused across PDUs.
#[derive(Clone, Debug)]
pub struct TracerSession {
    schema: CompiledSchema,
}

impl TracerSession {
    /// Wraps an already-compiled [`CompiledSchema`].
    #[inline]
    pub fn from_schema(schema: CompiledSchema) -> Self {
        Self { schema }
    }

    /// Compiles in-memory `(filename, source)` ASN.1 modules into a [`TracerSession`].
    pub fn from_sources(sources: &[(&str, &str)]) -> Result<Self, TracerError> {
        let cfg = CompilerConfig {
            emit_debug_meta: true,
            ..CompilerConfig::default()
        };
        let schema = compile_sources(sources, &cfg)?;
        Ok(Self { schema })
    }

    /// Reads and compiles explicit ASN.1 files from disk into a [`TracerSession`].
    pub fn from_files<P: AsRef<Path>>(paths: &[P]) -> Result<Self, TracerError> {
        let cfg = CompilerConfig {
            emit_debug_meta: true,
            ..CompilerConfig::default()
        };
        let schema = compile_files(paths, &cfg)?;
        Ok(Self { schema })
    }

    /// Accepts a mix of ASN.1 files and directories (collecting all `.asn` / `.asn1` files sorted
    /// deterministically) and compiles them into a [`TracerSession`].
    pub fn from_dir_or_files<P: AsRef<Path>>(paths: &[P]) -> Result<Self, TracerError> {
        let mut collected: Vec<PathBuf> = Vec::new();
        for p in paths {
            let path = p.as_ref();
            if path.is_dir() {
                let entries = fs::read_dir(path).map_err(|e| TracerError::Io {
                    path: path.display().to_string(),
                    message: e.to_string(),
                })?;
                let mut dir_files = Vec::new();
                for entry in entries {
                    let entry = entry.map_err(|e| TracerError::Io {
                        path: path.display().to_string(),
                        message: e.to_string(),
                    })?;
                    let ep = entry.path();
                    if ep.is_file() {
                        if let Some(ext) = ep.extension().and_then(|s| s.to_str()) {
                            if ext.eq_ignore_ascii_case("asn") || ext.eq_ignore_ascii_case("asn1") {
                                dir_files.push(ep);
                            }
                        }
                    }
                }
                dir_files.sort();
                collected.extend(dir_files);
            } else {
                collected.push(path.to_path_buf());
            }
        }
        if collected.is_empty() {
            return Err(TracerError::Io {
                path: "<schema>".to_owned(),
                message: "no .asn schema files found".to_owned(),
            });
        }
        Self::from_files(&collected)
    }

    /// Returns a reference to the underlying [`CompiledSchema`].
    #[inline]
    pub fn schema(&self) -> &CompiledSchema {
        &self.schema
    }

    /// Returns a borrowed zero-copy [`IrTables`] view.
    #[inline]
    pub fn tables(&self) -> IrTables<'_> {
        self.schema.tables.as_view()
    }

    /// Returns the borrowed [`DebugMeta`] reflection pool, if present.
    #[inline]
    pub fn debug_meta(&self) -> Option<DebugMeta<'_>> {
        self.schema.tables.debug.as_ref().map(|d| d.as_view())
    }

    /// Looks up a [`TypeId`] by ASN.1 type name (`"S1AP-PDU"` or `"Module.TypeName"`).
    ///
    /// Prefers top-level exported `root_types` over anonymous/synthetic inner types when names match.
    pub fn find_type(&self, name: &str) -> Option<TypeId> {
        let meta = self.debug_meta()?;
        let (target_mod, target_type) = match name.split_once('.') {
            Some((m, t)) => (Some(m), t),
            None => (None, name),
        };

        // 1. Search exported root_types first so top-level PDUs win over field aliases.
        for &tid in &self.schema.tables.root_types {
            if meta.type_name(tid) == Some(target_type)
                && (target_mod.is_none() || meta.type_module(tid) == target_mod)
            {
                return Some(tid);
            }
        }

        // 2. Fall back to scanning all types in table order.
        for idx in 0..self.schema.tables.aper_types.len() {
            let tid = TypeId::new(idx as u32);
            if meta.type_name(tid) == Some(target_type)
                && (target_mod.is_none() || meta.type_module(tid) == target_mod)
            {
                return Some(tid);
            }
        }
        None
    }

    /// Looks up a [`TypeId`] by name, returning [`TracerError::TypeNotFound`] if missing.
    pub fn require_type(&self, name: &str) -> Result<TypeId, TracerError> {
        self.find_type(name)
            .ok_or_else(|| TracerError::TypeNotFound(name.to_owned()))
    }

    /// Decodes a raw APER or UPER PDU byte slice into a provenance-complete [`ValueTree`].
    pub fn decode(
        &self,
        rule: EncodingRule,
        root_type: TypeId,
        bytes: &[u8],
    ) -> Result<ValueTree, TracerError> {
        let tables = self.tables();
        match rule {
            EncodingRule::Aper => decode_aper_pdu(&tables, root_type, bytes),
            EncodingRule::Uper => decode_uper_pdu(&tables, root_type, bytes),
        }
    }

    /// Decodes a raw APER or UPER PDU byte slice with structured diagnostics, call-stack
    /// provenance, partial-tree preservation, and optional tolerant fault isolation.
    pub fn decode_diagnostic(
        &self,
        rule: EncodingRule,
        root_type: TypeId,
        bytes: &[u8],
        options: DecodeOptions,
    ) -> DecodeReport {
        let tables = self.tables();
        match rule {
            EncodingRule::Aper => decode_aper_pdu_diagnostic(&tables, root_type, bytes, options),
            EncodingRule::Uper => decode_uper_pdu_diagnostic(&tables, root_type, bytes, options),
        }
    }

    /// Encodes a [`ValueTree`] into a canonical APER or UPER outermost PDU byte vector.
    pub fn encode(
        &self,
        rule: EncodingRule,
        root_type: TypeId,
        tree: &ValueTree,
    ) -> Result<Vec<u8>, TracerError> {
        let tables = self.tables();
        match rule {
            EncodingRule::Aper => encode_aper_pdu(&tables, root_type, tree),
            EncodingRule::Uper => encode_uper_pdu(&tables, root_type, tree),
        }
    }

    /// Serializes a [`ValueTree`] into `VASN-JSON v1` (`with_spans = false`) or the
    /// `vasn-json/v1+spans` provenance envelope (`with_spans = true`).
    pub fn to_vasn_json(&self, tree: &ValueTree, with_spans: bool) -> Result<String, TracerError> {
        let tables = self.tables();
        json::to_vasn_json(&tables, tree, with_spans)
    }

    /// Serializes a [`ValueTree`] into `VASN-JSON v1` with full `encoding`, `rawHex`, and
    /// per-span `bits` strings when `with_spans` is `true`.
    pub fn to_vasn_json_detailed(
        &self,
        tree: &ValueTree,
        with_spans: bool,
        rule: Option<EncodingRule>,
        raw_pdu: Option<&[u8]>,
    ) -> Result<String, TracerError> {
        let tables = self.tables();
        json::to_vasn_json_detailed(&tables, tree, with_spans, rule, raw_pdu)
    }

    /// Serializes a [`DecodeReport`] into a structured JSON diagnostic envelope containing
    /// `status`, `mode`, `consumedBits`, `totalBits`, `diagnostics`, and optional formatted `payload`.
    pub fn format_diagnostic_report_json(
        &self,
        report: &DecodeReport,
        with_spans: bool,
        rule: Option<EncodingRule>,
        raw_pdu: Option<&[u8]>,
    ) -> Result<String, TracerError> {
        let tables = self.tables();
        json::diagnostic_report_to_json(&tables, report, with_spans, rule, raw_pdu)
    }

    /// Parses a `VASN-JSON v1` string (plain value or `vasn-json/v1+spans` envelope) into a [`ValueTree`].
    pub fn from_vasn_json(
        &self,
        root_type: TypeId,
        json_str: &str,
    ) -> Result<ValueTree, TracerError> {
        let tables = self.tables();
        json::from_vasn_json(&tables, root_type, json_str)
    }

    /// Serializes a [`ValueTree`] into ITU-T X.693 BASIC-XER XML.
    pub fn to_xer_xml(&self, tree: &ValueTree) -> Result<String, TracerError> {
        let tables = self.tables();
        xer::to_xer_xml(&tables, tree)
    }

    /// Parses an ITU-T X.693 BASIC-XER XML string into a [`ValueTree`].
    pub fn from_xer_xml(&self, root_type: TypeId, xml_str: &str) -> Result<ValueTree, TracerError> {
        let tables = self.tables();
        xer::from_xer_xml(&tables, root_type, xml_str)
    }

    /// Serializes a [`ValueTree`] into ITU-T X.680 ASN.1 Value Notation.
    pub fn to_asn1_value(&self, tree: &ValueTree) -> Result<String, TracerError> {
        let tables = self.tables();
        asn1_val::to_asn1_value(&tables, tree)
    }

    /// Parses an ITU-T X.680 ASN.1 Value Notation string into a [`ValueTree`].
    pub fn from_asn1_value(&self, root_type: TypeId, text: &str) -> Result<ValueTree, TracerError> {
        let tables = self.tables();
        asn1_val::from_asn1_value(&tables, root_type, text)
    }

    /// Dispatches serialization to the requested [`OutputFormat`].
    pub fn format_tree(
        &self,
        format: OutputFormat,
        tree: &ValueTree,
        rule: Option<EncodingRule>,
        raw_pdu: Option<&[u8]>,
    ) -> Result<String, TracerError> {
        match format {
            OutputFormat::Json => self.to_vasn_json(tree, false),
            OutputFormat::JsonSpans => self.to_vasn_json_detailed(tree, true, rule, raw_pdu),
            OutputFormat::Xml => self.to_xer_xml(tree),
            OutputFormat::Asn1 => self.to_asn1_value(tree),
        }
    }

    /// Dispatches deserialization from the requested [`OutputFormat`].
    pub fn parse_tree(
        &self,
        format: OutputFormat,
        root_type: TypeId,
        input: &str,
    ) -> Result<ValueTree, TracerError> {
        match format {
            OutputFormat::Json | OutputFormat::JsonSpans => self.from_vasn_json(root_type, input),
            OutputFormat::Xml => self.from_xer_xml(root_type, input),
            OutputFormat::Asn1 => self.from_asn1_value(root_type, input),
        }
    }
}
