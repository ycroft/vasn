//! Built-in zero-copyright ASN.1 presets and runtime-only local `.specs/3gpp/` discovery.

use std::fs;
use std::path::{Path, PathBuf};

use crate::core::dto::{
    ApiError, ApiResult, DefaultPathsResponse, EncodingRuleDto, ExampleEntryDto, PresetSummary,
    SourceFileDto,
};
use crate::core::workspace::{
    MAX_LOCAL_FILES, MAX_LOCAL_TOTAL_BYTES, read_regular_file_bounded,
};

/// Discovers the physical `examples/` directory near the working directory or executable
/// so file/folder dialogs can open directly in `examples/` on first launch.
pub fn get_default_paths() -> DefaultPathsResponse {
    let Some(examples_root) = find_examples_root() else {
        return DefaultPathsResponse {
            examples_dir: None,
            examples: Vec::new(),
        };
    };

    let known: [(&str, &str, &str, EncodingRuleDto); 3] = [
        (
            "s1ap-demo",
            "S1AP Demo (APER)",
            "Multi-module S1AP (CLASS/IOC/FixedBitWindow) + sample.hex",
            EncodingRuleDto::Aper,
        ),
        (
            "nr-rrc-demo",
            "5G NR RRC Demo (UPER)",
            "5G NR RRC UPER schema (BatchConstrainedInt/UnalignedBitCopy) + sample.hex",
            EncodingRuleDto::Uper,
        ),
        (
            "lte-rrc-mini",
            "LTE RRC Mini (UPER)",
            "Compact LTE RRC UPER schema with extensions & bitmaps + sample.hex",
            EncodingRuleDto::Uper,
        ),
    ];

    let mut examples = Vec::new();
    for (dir_name, display_name, desc, rule) in known {
        let sub = examples_root.join(dir_name);
        if sub.is_dir() && dir_has_asn_files(&sub) {
            examples.push(ExampleEntryDto {
                id: dir_name.to_owned(),
                name: display_name.to_owned(),
                path: sub.to_string_lossy().into_owned(),
                description: desc.to_owned(),
                default_rule: rule,
            });
        }
    }

    // Also surface any extra user-added subdirectories in examples/ containing .asn files
    if let Ok(rd) = fs::read_dir(&examples_root) {
        let mut extras: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && dir_has_asn_files(p)
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| !known.iter().any(|(k, _, _, _)| *k == n))
            })
            .collect();
        extras.sort();
        for p in extras {
            let folder = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("example")
                .to_owned();
            let rule = if folder.to_ascii_lowercase().contains("rrc") {
                EncodingRuleDto::Uper
            } else {
                EncodingRuleDto::Aper
            };
            examples.push(ExampleEntryDto {
                id: folder.clone(),
                name: folder,
                path: p.to_string_lossy().into_owned(),
                description: "ASN.1 example directory".to_owned(),
                default_rule: rule,
            });
        }
    }

    DefaultPathsResponse {
        examples_dir: Some(examples_root.to_string_lossy().into_owned()),
        examples,
    }
}

fn find_examples_root() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        let mut cur: Option<&Path> = Some(cwd.as_path());
        for _ in 0..6 {
            if let Some(p) = cur {
                candidates.push(p.join("examples"));
                cur = p.parent();
            } else {
                break;
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..6 {
            if let Some(p) = cur {
                candidates.push(p.join("examples"));
                cur = p.parent();
            } else {
                break;
            }
        }
    }
    candidates.into_iter().find(|cand| {
        cand.is_dir()
            && fs::read_dir(cand)
                .ok()
                .is_some_and(|rd| rd.flatten().any(|e| dir_has_asn_files(&e.path())))
    })
}

/// Full preset bundle returned internally when loading a preset into a workspace.
#[derive(Clone, Debug)]
pub struct LoadedPresetData {
    pub summary: PresetSummary,
    pub sources: Vec<SourceFileDto>,
}

/// Returns all built-in presets plus any locally discovered `.specs/3gpp/{s1ap,lte-rrc,nr-rrc}`
/// schema directories (detected dynamically at runtime; never bundled into the binary or git).
pub fn list_presets() -> Vec<PresetSummary> {
    let mut presets = vec![
        s1ap_demo_summary(),
        nr_rrc_demo_summary(),
        lte_rrc_mini_summary(),
    ];
    for local in discover_local_3gpp_presets() {
        presets.push(local.summary);
    }
    presets
}

/// Loads a preset by `preset_id` (built-in or runtime-discovered local 3GPP directory).
pub fn load_preset_data(preset_id: &str) -> ApiResult<LoadedPresetData> {
    match preset_id {
        "s1ap-demo" => Ok(LoadedPresetData {
            summary: s1ap_demo_summary(),
            sources: vec![
                SourceFileDto {
                    filename: "S1AP-Demo-Common.asn".to_owned(),
                    content: S1AP_DEMO_COMMON_ASN.to_owned(),
                },
                SourceFileDto {
                    filename: "S1AP-Demo-Containers.asn".to_owned(),
                    content: S1AP_DEMO_CONTAINERS_ASN.to_owned(),
                },
                SourceFileDto {
                    filename: "S1AP-Demo-PDU.asn".to_owned(),
                    content: S1AP_DEMO_PDU_ASN.to_owned(),
                },
            ],
        }),
        "nr-rrc-demo" => Ok(LoadedPresetData {
            summary: nr_rrc_demo_summary(),
            sources: vec![SourceFileDto {
                filename: "NR-RRC-Demo.asn".to_owned(),
                content: NR_RRC_DEMO_ASN.to_owned(),
            }],
        }),
        "lte-rrc-mini" => Ok(LoadedPresetData {
            summary: lte_rrc_mini_summary(),
            sources: vec![SourceFileDto {
                filename: "LTE-RRC-Mini.asn".to_owned(),
                content: LTE_RRC_MINI_ASN.to_owned(),
            }],
        }),
        other => {
            for local in discover_local_3gpp_presets() {
                if local.summary.id == other {
                    let sources = read_asn_dir(&local.dir)?;
                    return Ok(LoadedPresetData {
                        summary: local.summary,
                        sources,
                    });
                }
            }
            Err(ApiError::new(
                "PRESET_NOT_FOUND",
                format!("unknown preset `{other}`"),
            ))
        }
    }
}

struct Local3gppPreset {
    dir: PathBuf,
    summary: PresetSummary,
}

fn find_specs_3gpp_root() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        let mut cur: Option<&Path> = Some(cwd.as_path());
        for _ in 0..6 {
            if let Some(p) = cur {
                candidates.push(p.join(".specs").join("3gpp"));
                cur = p.parent();
            } else {
                break;
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..6 {
            if let Some(p) = cur {
                candidates.push(p.join(".specs").join("3gpp"));
                cur = p.parent();
            } else {
                break;
            }
        }
    }

    candidates.into_iter().find(|cand| cand.is_dir())
}

fn dir_has_asn_files(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p)
            && !meta.file_type().is_symlink()
            && meta.file_type().is_file()
            && let Some(ext) = p.extension().and_then(|s| s.to_str())
            && (ext.eq_ignore_ascii_case("asn") || ext.eq_ignore_ascii_case("asn1"))
        {
            return true;
        }
    }
    false
}

fn read_asn_dir(dir: &Path) -> ApiResult<Vec<SourceFileDto>> {
    let dir_meta = fs::symlink_metadata(dir).map_err(|e| {
        ApiError::with_detail(
            "IO_ERROR",
            format!("failed to inspect directory `{}`", dir.display()),
            e.to_string(),
        )
    })?;
    if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
        return Err(ApiError::new(
            "INVALID_PATH",
            format!("preset directory must be a real directory: `{}`", dir.display()),
        ));
    }
    let rd = fs::read_dir(dir).map_err(|e| {
        ApiError::with_detail(
            "IO_ERROR",
            format!("failed to read directory `{}`", dir.display()),
            e.to_string(),
        )
    })?;
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|e| {
            ApiError::with_detail("IO_ERROR", "failed to read directory entry", e.to_string())
        })?;
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p)
            && !meta.file_type().is_symlink()
            && meta.file_type().is_file()
            && let Some(ext) = p.extension().and_then(|s| s.to_str())
            && (ext.eq_ignore_ascii_case("asn") || ext.eq_ignore_ascii_case("asn1"))
        {
            files.push(p);
            if files.len() > MAX_LOCAL_FILES {
                return Err(ApiError::new(
                    "PAYLOAD_TOO_LARGE",
                    format!("preset directory exceeded maximum of {MAX_LOCAL_FILES} ASN.1 files"),
                ));
            }
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(ApiError::new(
            "BAD_REQUEST",
            format!("no .asn/.asn1 files found in `{}`", dir.display()),
        ));
    }
    let mut remaining_bytes = MAX_LOCAL_TOTAL_BYTES;
    let mut sources = Vec::with_capacity(files.len());
    for p in files {
        let filename = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("schema.asn")
            .to_owned();
        let content = read_regular_file_bounded(&p, remaining_bytes)?;
        remaining_bytes = remaining_bytes.saturating_sub(content.len());
        sources.push(SourceFileDto { filename, content });
    }
    Ok(sources)
}

fn discover_local_3gpp_presets() -> Vec<Local3gppPreset> {
    let Some(root) = find_specs_3gpp_root() else {
        return Vec::new();
    };
    let defs = [
        (
            "s1ap",
            "local-3gpp-s1ap",
            "Local 3GPP S1AP (.specs/3gpp/s1ap)",
            "Full local 3GPP TS 36.413 S1AP ASN.1 modules detected on disk (APER).",
            EncodingRuleDto::Aper,
            "S1AP-PDU",
            "# Local 3GPP S1AP hot-path profile\nhot = S1AP-PDU, InitiatingMessage, InitialUEMessage, S1SetupRequest\ntier1_budget = 64\ntier1_depth = 2\nhot_depth = 4\n",
        ),
        (
            "lte-rrc",
            "local-3gpp-lte-rrc",
            "Local 3GPP LTE RRC (.specs/3gpp/lte-rrc)",
            "Full local 3GPP TS 36.331 LTE RRC ASN.1 modules detected on disk (UPER).",
            EncodingRuleDto::Uper,
            "DL-DCCH-Message",
            "# Local 3GPP LTE RRC hot-path profile\nhot = DL-DCCH-Message, UL-DCCH-Message, RRCConnectionReconfiguration\ntier1_budget = 64\ntier1_depth = 2\nhot_depth = 4\n",
        ),
        (
            "nr-rrc",
            "local-3gpp-nr-rrc",
            "Local 3GPP NR RRC (.specs/3gpp/nr-rrc)",
            "Full local 3GPP TS 38.331 5G NR RRC ASN.1 modules detected on disk (UPER).",
            EncodingRuleDto::Uper,
            "DL-DCCH-Message",
            "# Local 3GPP NR RRC hot-path profile\nhot = DL-DCCH-Message, UL-DCCH-Message, RRCReconfiguration\ntier1_budget = 64\ntier1_depth = 2\nhot_depth = 4\n",
        ),
    ];

    let mut out = Vec::new();
    for (sub, id, name, desc, rule, default_root, profile) in defs {
        let dir = root.join(sub);
        if dir.is_dir() && dir_has_asn_files(&dir) {
            out.push(Local3gppPreset {
                dir,
                summary: PresetSummary {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    description: desc.to_owned(),
                    default_rule: rule,
                    default_root: default_root.to_owned(),
                    sample_hex: String::new(),
                    sample_name: "Paste a captured hex PDU".to_owned(),
                    default_profile: profile.to_owned(),
                    is_local_3gpp: true,
                },
            });
        }
    }
    out
}

// =========================================================================
// Preset 1: Simplified 3GPP S1AP (APER)
// =========================================================================

pub const S1AP_DEMO_PROFILE: &str = "\
# S1AP-Demo 3-Tier Hybrid Hot Profile
hot = S1AP-PDU, InitiatingMessage, InitialUEMessage, NasQuickMeta
tier1_budget = 64
tier1_depth = 2
hot_depth = 4
";

pub const S1AP_DEMO_SAMPLE_HEX: &str = "000C4039000006000800048001A2B3001A0009080741710809101010004300060000F110012C006440080000F1101A2B3C40008640013000B440022350";

fn s1ap_demo_summary() -> PresetSummary {
    PresetSummary {
        id: "s1ap-demo".to_owned(),
        name: "S1AP Demo (APER)".to_owned(),
        description: "Simplified 3GPP S1AP with CLASS/WITH SYNTAX, ProtocolIE-Container (SimdSoaU16 + DenseLut), NasQuickMeta FixedBitWindow, TAI, EUTRAN-CGI, PrintableString, and Tier-0 ColdAuditReport.".to_owned(),
        default_rule: EncodingRuleDto::Aper,
        default_root: "S1AP-PDU".to_owned(),
        sample_hex: S1AP_DEMO_SAMPLE_HEX.to_owned(),
        sample_name: "InitialUEMessage (6 IEs: eNB-UE-S1AP-ID, NAS-PDU, TAI, EUTRAN-CGI, RRC-Cause, NasQuickMeta)".to_owned(),
        default_profile: S1AP_DEMO_PROFILE.to_owned(),
        is_local_3gpp: false,
    }
}

const S1AP_DEMO_COMMON_ASN: &str = r#"-- Self-authored, zero-copyright simplified S1AP Common definitions for VASN Studio.

S1AP-Demo-Common {
    iso (1) identified-organization (3) dod (6) internet (1)
    private (4) enterprise (1) 55555 vasn (1) desktop-demo (1) s1ap-common (1)
}

DEFINITIONS AUTOMATIC TAGS ::=

BEGIN

EXPORTS
    Criticality,
    Presence,
    ProcedureCode,
    ProtocolIE-ID,
    maxProtocolIEs,
    id-InitialUEMessage,
    id-DownlinkNASTransport,
    id-S1Setup,
    id-ColdAudit,
    id-eNB-UE-S1AP-ID,
    id-NAS-PDU,
    id-TAI,
    id-EUTRAN-CGI,
    id-RRC-Establishment-Cause,
    id-NasQuickMeta,
    id-Global-ENB-ID,
    id-eNBname,
    id-ColdAuditReport;

Criticality ::= ENUMERATED {
    reject,
    ignore,
    notify
}

Presence ::= ENUMERATED {
    optional,
    conditional,
    mandatory
}

ProcedureCode ::= INTEGER (0..255)
ProtocolIE-ID ::= INTEGER (0..65535)

maxProtocolIEs INTEGER ::= 65535

-- Dense ProcedureCode values (12..18 -> triggers DenseLut O(1) IOC dispatch)
id-InitialUEMessage     ProcedureCode ::= 12
id-DownlinkNASTransport ProcedureCode ::= 13
id-S1Setup              ProcedureCode ::= 17
id-ColdAudit            ProcedureCode ::= 18

-- Sparse ProtocolIE-ID values (8..180 -> triggers SimdSoaU16 SIMD IE-ID matching)
id-eNB-UE-S1AP-ID           ProtocolIE-ID ::= 8
id-NAS-PDU                  ProtocolIE-ID ::= 26
id-Global-ENB-ID            ProtocolIE-ID ::= 59
id-eNBname                  ProtocolIE-ID ::= 60
id-TAI                      ProtocolIE-ID ::= 67
id-EUTRAN-CGI               ProtocolIE-ID ::= 100
id-RRC-Establishment-Cause  ProtocolIE-ID ::= 134
id-NasQuickMeta             ProtocolIE-ID ::= 180
id-ColdAuditReport          ProtocolIE-ID ::= 240

END
"#;

const S1AP_DEMO_CONTAINERS_ASN: &str = r#"-- Self-authored, zero-copyright simplified S1AP Containers (X.681/X.682/X.683).

S1AP-Demo-Containers {
    iso (1) identified-organization (3) dod (6) internet (1)
    private (4) enterprise (1) 55555 vasn (1) desktop-demo (1) s1ap-containers (2)
}

DEFINITIONS AUTOMATIC TAGS ::=

BEGIN

EXPORTS
    S1AP-PROTOCOL-IES,
    ProtocolIE-Container,
    ProtocolIE-Field;

IMPORTS
    Criticality,
    Presence,
    ProtocolIE-ID,
    maxProtocolIEs
FROM S1AP-Demo-Common;

S1AP-PROTOCOL-IES ::= CLASS {
    &id             ProtocolIE-ID   UNIQUE,
    &criticality    Criticality,
    &Value,
    &presence       Presence
}
WITH SYNTAX {
    ID              &id
    CRITICALITY     &criticality
    TYPE            &Value
    PRESENCE        &presence
}

ProtocolIE-Container { S1AP-PROTOCOL-IES : IEsSetParam } ::=
    SEQUENCE (SIZE (0..maxProtocolIEs)) OF
    ProtocolIE-Field {{ IEsSetParam }}

ProtocolIE-Field { S1AP-PROTOCOL-IES : IEsSetParam } ::= SEQUENCE {
    id          S1AP-PROTOCOL-IES.&id           ({IEsSetParam}),
    criticality S1AP-PROTOCOL-IES.&criticality  ({IEsSetParam}{@id}),
    value       S1AP-PROTOCOL-IES.&Value        ({IEsSetParam}{@id})
}

END
"#;

const S1AP_DEMO_PDU_ASN: &str = r#"-- Self-authored, zero-copyright simplified S1AP PDU & IEs for VASN Studio.

S1AP-Demo-PDU {
    iso (1) identified-organization (3) dod (6) internet (1)
    private (4) enterprise (1) 55555 vasn (1) desktop-demo (1) s1ap-pdu (3)
}

DEFINITIONS AUTOMATIC TAGS ::=

BEGIN

IMPORTS
    Criticality,
    Presence,
    ProcedureCode,
    id-InitialUEMessage,
    id-DownlinkNASTransport,
    id-S1Setup,
    id-ColdAudit,
    id-eNB-UE-S1AP-ID,
    id-NAS-PDU,
    id-TAI,
    id-EUTRAN-CGI,
    id-RRC-Establishment-Cause,
    id-NasQuickMeta,
    id-Global-ENB-ID,
    id-eNBname,
    id-ColdAuditReport
FROM S1AP-Demo-Common

    S1AP-PROTOCOL-IES,
    ProtocolIE-Container
FROM S1AP-Demo-Containers;

-- =========================================================================
-- Elementary Procedure CLASS with WITH SYNTAX
-- =========================================================================

S1AP-ELEMENTARY-PROCEDURE ::= CLASS {
    &InitiatingMessage,
    &SuccessfulOutcome              OPTIONAL,
    &UnsuccessfulOutcome            OPTIONAL,
    &procedureCode  ProcedureCode   UNIQUE,
    &criticality    Criticality     DEFAULT ignore
}
WITH SYNTAX {
    INITIATING MESSAGE      &InitiatingMessage
    [SUCCESSFUL OUTCOME     &SuccessfulOutcome]
    [UNSUCCESSFUL OUTCOME   &UnsuccessfulOutcome]
    PROCEDURE CODE          &procedureCode
    [CRITICALITY            &criticality]
}

-- =========================================================================
-- Top-Level S1AP-PDU
-- =========================================================================

S1AP-PDU ::= CHOICE {
    initiatingMessage   InitiatingMessage,
    successfulOutcome   SuccessfulOutcome,
    unsuccessfulOutcome UnsuccessfulOutcome,
    ...
}

InitiatingMessage ::= SEQUENCE {
    procedureCode   S1AP-ELEMENTARY-PROCEDURE.&procedureCode        ({S1AP-ElementaryProcedures}),
    criticality     S1AP-ELEMENTARY-PROCEDURE.&criticality          ({S1AP-ElementaryProcedures}{@procedureCode}),
    value           S1AP-ELEMENTARY-PROCEDURE.&InitiatingMessage    ({S1AP-ElementaryProcedures}{@procedureCode})
}

SuccessfulOutcome ::= SEQUENCE {
    procedureCode   S1AP-ELEMENTARY-PROCEDURE.&procedureCode        ({S1AP-ElementaryProcedures}),
    criticality     S1AP-ELEMENTARY-PROCEDURE.&criticality          ({S1AP-ElementaryProcedures}{@procedureCode}),
    value           S1AP-ELEMENTARY-PROCEDURE.&SuccessfulOutcome    ({S1AP-ElementaryProcedures}{@procedureCode})
}

UnsuccessfulOutcome ::= SEQUENCE {
    procedureCode   S1AP-ELEMENTARY-PROCEDURE.&procedureCode        ({S1AP-ElementaryProcedures}),
    criticality     S1AP-ELEMENTARY-PROCEDURE.&criticality          ({S1AP-ElementaryProcedures}{@procedureCode}),
    value           S1AP-ELEMENTARY-PROCEDURE.&UnsuccessfulOutcome  ({S1AP-ElementaryProcedures}{@procedureCode})
}

-- =========================================================================
-- Information Elements
-- =========================================================================

ENB-UE-S1AP-ID  ::= INTEGER (0..16777215)
NAS-PDU         ::= OCTET STRING
PLMNidentity    ::= OCTET STRING (SIZE (3))
TAC             ::= OCTET STRING (SIZE (2))
CellIdentity    ::= BIT STRING (SIZE (28))
MacroENB-ID     ::= BIT STRING (SIZE (20))
ENBname         ::= PrintableString (SIZE (1..150, ...))

TAI ::= SEQUENCE {
    pLMNidentity    PLMNidentity,
    tAC             TAC,
    ...
}

EUTRAN-CGI ::= SEQUENCE {
    pLMNidentity    PLMNidentity,
    cell-ID         CellIdentity,
    ...
}

Global-ENB-ID ::= SEQUENCE {
    pLMNidentity    PLMNidentity,
    eNB-ID          CHOICE {
        macroENB-ID     MacroENB-ID,
        homeENB-ID      BIT STRING (SIZE (28)),
        ...
    },
    ...
}

RRC-Establishment-Cause ::= ENUMERATED {
    emergency,
    highPriorityAccess,
    mt-Access,
    mo-Signalling,
    mo-Data,
    ...,
    delayTolerantAccess-v1020
}

-- 12-bit 5-field unaligned fixed-width SEQUENCE -> triggers FixedBitWindow SIMD fusion!
NasQuickMeta ::= SEQUENCE {
    securityHeader  INTEGER (0..15),
    epsAttachType   INTEGER (0..7),
    activeFlag      BOOLEAN,
    tscFlag         BOOLEAN,
    ksi             INTEGER (0..7)
}

-- Cold diagnostic/audit IE kept in Tier 0 table-driven interpreter
ColdAuditReport ::= SEQUENCE {
    auditCode       INTEGER (0..65535),
    operatorNote    ENBname         OPTIONAL,
    rawDigest       OCTET STRING    OPTIONAL,
    ...
}

-- =========================================================================
-- Protocol Messages & IE Object Sets
-- =========================================================================

InitialUEMessage ::= SEQUENCE {
    protocolIEs     ProtocolIE-Container { {InitialUEMessage-IEs} },
    ...
}

InitialUEMessage-IEs S1AP-PROTOCOL-IES ::= {
    { ID id-eNB-UE-S1AP-ID          CRITICALITY reject  TYPE ENB-UE-S1AP-ID             PRESENCE mandatory } |
    { ID id-NAS-PDU                 CRITICALITY reject  TYPE NAS-PDU                    PRESENCE mandatory } |
    { ID id-TAI                     CRITICALITY reject  TYPE TAI                        PRESENCE mandatory } |
    { ID id-EUTRAN-CGI              CRITICALITY ignore  TYPE EUTRAN-CGI                 PRESENCE mandatory } |
    { ID id-RRC-Establishment-Cause CRITICALITY ignore  TYPE RRC-Establishment-Cause    PRESENCE mandatory } |
    { ID id-NasQuickMeta            CRITICALITY ignore  TYPE NasQuickMeta               PRESENCE optional  },
    ...
}

DownlinkNASTransport ::= SEQUENCE {
    protocolIEs     ProtocolIE-Container { {DownlinkNASTransport-IEs} },
    ...
}

DownlinkNASTransport-IEs S1AP-PROTOCOL-IES ::= {
    { ID id-eNB-UE-S1AP-ID          CRITICALITY reject  TYPE ENB-UE-S1AP-ID             PRESENCE mandatory } |
    { ID id-NAS-PDU                 CRITICALITY reject  TYPE NAS-PDU                    PRESENCE mandatory },
    ...
}

S1SetupRequest ::= SEQUENCE {
    protocolIEs     ProtocolIE-Container { {S1SetupRequest-IEs} },
    ...
}

S1SetupRequest-IEs S1AP-PROTOCOL-IES ::= {
    { ID id-Global-ENB-ID           CRITICALITY reject  TYPE Global-ENB-ID              PRESENCE mandatory } |
    { ID id-eNBname                 CRITICALITY ignore  TYPE ENBname                    PRESENCE optional  },
    ...
}

S1SetupResponse ::= SEQUENCE {
    protocolIEs     ProtocolIE-Container { {S1SetupResponse-IEs} },
    ...
}

S1SetupResponse-IEs S1AP-PROTOCOL-IES ::= {
    { ID id-eNBname                 CRITICALITY ignore  TYPE ENBname                    PRESENCE optional  },
    ...
}

ColdAuditMessage ::= SEQUENCE {
    protocolIEs     ProtocolIE-Container { {ColdAuditMessage-IEs} },
    ...
}

ColdAuditMessage-IEs S1AP-PROTOCOL-IES ::= {
    { ID id-ColdAuditReport         CRITICALITY ignore  TYPE ColdAuditReport            PRESENCE mandatory },
    ...
}

-- =========================================================================
-- Procedure Definitions & DenseLut Object Set
-- =========================================================================

initialUEMessage S1AP-ELEMENTARY-PROCEDURE ::= {
    INITIATING MESSAGE  InitialUEMessage
    PROCEDURE CODE      id-InitialUEMessage
    CRITICALITY         ignore
}

downlinkNASTransport S1AP-ELEMENTARY-PROCEDURE ::= {
    INITIATING MESSAGE  DownlinkNASTransport
    PROCEDURE CODE      id-DownlinkNASTransport
    CRITICALITY         ignore
}

s1Setup S1AP-ELEMENTARY-PROCEDURE ::= {
    INITIATING MESSAGE  S1SetupRequest
    SUCCESSFUL OUTCOME  S1SetupResponse
    PROCEDURE CODE      id-S1Setup
    CRITICALITY         reject
}

coldAudit S1AP-ELEMENTARY-PROCEDURE ::= {
    INITIATING MESSAGE  ColdAuditMessage
    PROCEDURE CODE      id-ColdAudit
    CRITICALITY         ignore
}

S1AP-ElementaryProcedures S1AP-ELEMENTARY-PROCEDURE ::= {
    initialUEMessage        |
    downlinkNASTransport    |
    s1Setup                 |
    coldAudit,
    ...
}

END
"#;

// =========================================================================
// Preset 2: Simplified 5G NR RRC (UPER)
// =========================================================================

pub const NR_RRC_DEMO_PROFILE: &str = "\
# NR-RRC-Demo 3-Tier Hybrid Hot Profile
hot = DL-DCCH-Message, RRCReconfiguration, RRCReconfiguration-IEs, FastPhyGrant, RsrpMeasBatch, CellPciBatch
tier1_budget = 64
tier1_depth = 2
hot_depth = 4
";

pub const NR_RRC_DEMO_SAMPLE_HEX: &str = "09FB36CCEE5897948200554FB019F8010404080C040BA400";

fn nr_rrc_demo_summary() -> PresetSummary {
    PresetSummary {
        id: "nr-rrc-demo".to_owned(),
        name: "NR RRC Demo (UPER)".to_owned(),
        description: "Simplified 5G NR RRC with DL-DCCH-Message, CHOICE c1, 18-bit 6-field FastPhyGrant fusion, RsrpMeasBatch & 12-bit CellPciBatch SIMD arrays, nested [[ ... ]] extensions, and Tier-0 ColdUeCapabilityEnquiry.".to_owned(),
        default_rule: EncodingRuleDto::Uper,
        default_root: "DL-DCCH-Message".to_owned(),
        sample_hex: NR_RRC_DEMO_SAMPLE_HEX.to_owned(),
        sample_name: "RRCReconfiguration (FastPhyGrant + RsrpMeasBatch + CellPciBatch + NAS + ExtGroup)".to_owned(),
        default_profile: NR_RRC_DEMO_PROFILE.to_owned(),
        is_local_3gpp: false,
    }
}

const NR_RRC_DEMO_ASN: &str = r#"-- Self-authored, zero-copyright simplified 5G NR RRC (UPER) schema for VASN Studio.

NR-RRC-Demo-Definitions DEFINITIONS AUTOMATIC TAGS ::=

BEGIN

DL-DCCH-Message ::= SEQUENCE {
    message     DL-DCCH-MessageType
}

DL-DCCH-MessageType ::= CHOICE {
    c1 CHOICE {
        rrcReconfiguration      RRCReconfiguration,
        ueCapabilityEnquiry     ColdUeCapabilityEnquiry,
        spare6                  NULL,
        spare5                  NULL,
        spare4                  NULL,
        spare3                  NULL,
        spare2                  NULL,
        spare1                  NULL
    },
    messageClassExtension SEQUENCE {}
}

RRCReconfiguration ::= SEQUENCE {
    rrc-TransactionIdentifier   INTEGER (0..3),
    criticalExtensions CHOICE {
        rrcReconfiguration      RRCReconfiguration-IEs,
        criticalExtensionsFuture SEQUENCE {}
    }
}

-- 18-bit 6-field unaligned fixed-width SEQUENCE -> triggers FixedBitWindow SIMD fusion!
FastPhyGrant ::= SEQUENCE {
    slotOffset      INTEGER (0..7),
    mcsIndex        INTEGER (0..31),
    harqProcessId   INTEGER (0..15),
    ndi             BOOLEAN,
    rvIndex         INTEGER (0..3),
    tpcCommand      INTEGER (0..7)
}

-- 7-bit & 12-bit homogeneous SIMD batch arrays -> triggers BatchConstrainedInt!
RsrpMeasBatch ::= SEQUENCE (SIZE (1..16)) OF INTEGER (0..127)
CellPciBatch  ::= SEQUENCE (SIZE (1..16)) OF INTEGER (0..4095)

RRCReconfiguration-IEs ::= SEQUENCE {
    fastPhyGrant        FastPhyGrant    OPTIONAL,
    rsrpMeasBatch       RsrpMeasBatch   OPTIONAL,
    cellPciBatch        CellPciBatch    OPTIONAL,
    dedicatedNasInfo    OCTET STRING    OPTIONAL,
    ...,
    [[ 2:
        beamFailureTimer    ENUMERATED { ms10, ms20, ms50, ms100 } OPTIONAL,
        powerBoostDb        INTEGER (-12..12) OPTIONAL
    ]]
}

-- Cold capability enquiry kept in Tier 0 table-driven interpreter
ColdUeCapabilityEnquiry ::= SEQUENCE {
    rrc-TransactionIdentifier   INTEGER (0..3),
    ratFilter                   ENUMERATED { nr, eutra-nr, eutra, ... },
    bandList                    SEQUENCE (SIZE (1..8)) OF INTEGER (1..1024) OPTIONAL,
    vendorNote                  OCTET STRING OPTIONAL,
    ...
}

END
"#;

// =========================================================================
// Preset 3: Simplified LTE RRC Mini (UPER)
// =========================================================================

pub const LTE_RRC_MINI_PROFILE: &str = "\
# LTE-RRC-Mini 3-Tier Hybrid Hot Profile
hot = Mini-DL-DCCH-Message, MiniRRCReconfiguration, MiniMeasurementBatch, MiniFastControlBlock
tier1_budget = 64
tier1_depth = 2
hot_depth = 4
";

pub const LTE_RRC_MINI_SAMPLE_HEX: &str = "047817120203800063C3C1C829A16BD80B2BF8";

fn lte_rrc_mini_summary() -> PresetSummary {
    PresetSummary {
        id: "lte-rrc-mini".to_owned(),
        name: "LTE RRC Mini (UPER)".to_owned(),
        description: "Self-authored LTE RRC UPER schema showcasing OCTET/BIT STRING (CONTAINING ...), WITH COMPONENTS, MiniMeasurementBatch (10-bit SIMD array), and nested [[ ... ]] extension groups.".to_owned(),
        default_rule: EncodingRuleDto::Uper,
        default_root: "Mini-DL-DCCH-Message".to_owned(),
        sample_hex: LTE_RRC_MINI_SAMPLE_HEX.to_owned(),
        sample_name: "MiniRRCReconfiguration (CONTAINING RadioBearer + 10-bit MeasBatch + BIT STRING CONTAINING)".to_owned(),
        default_profile: LTE_RRC_MINI_PROFILE.to_owned(),
        is_local_3gpp: false,
    }
}

const LTE_RRC_MINI_ASN: &str = r#"-- Self-authored, zero-copyright simplified LTE RRC (UPER) schema for VASN Studio.

LTE-RRC-Mini-Definitions DEFINITIONS AUTOMATIC TAGS ::=

BEGIN

maxBatchSamples INTEGER ::= 32
maxCells        INTEGER ::= 8

Mini-DL-DCCH-Message ::= SEQUENCE {
    message     Mini-DL-DCCH-MessageType
}

Mini-DL-DCCH-MessageType ::= CHOICE {
    c1 CHOICE {
        rrcReconfiguration      MiniRRCReconfiguration,
        securityModeCommand     MiniSecurityModeCommand,
        ueCapabilityEnquiry     MiniCapabilityEnquiry,
        spare5                  NULL,
        spare4                  NULL,
        spare3                  NULL,
        spare2                  NULL,
        spare1                  NULL
    },
    messageClassExtension SEQUENCE {}
}

MiniRRCReconfiguration ::= SEQUENCE {
    rrc-TransactionIdentifier   INTEGER (0..3),
    criticalExtensions CHOICE {
        c1 CHOICE {
            rrcReconfiguration-r1   MiniRRCReconfiguration-IEs,
            spare3                  NULL,
            spare2                  NULL,
            spare1                  NULL
        },
        criticalExtensionsFuture SEQUENCE {}
    }
}

MiniRRCReconfiguration-IEs ::= SEQUENCE {
    radioBearerConfig           OCTET STRING (CONTAINING MiniRadioBearerConfig) OPTIONAL,
    measBatchSamples            MiniMeasurementBatch                            OPTIONAL,
    bitEncodedControl           BIT STRING (CONTAINING MiniFastControlBlock)    OPTIONAL,
    lateNonCriticalExtension    OCTET STRING                                    OPTIONAL,
    nonCriticalExtension        MiniRRCReconfiguration-v2-IEs                   OPTIONAL
}

MiniRRCReconfiguration-v2-IEs ::= SEQUENCE {
    masterCellGroup             OCTET STRING (CONTAINING MiniCellGroupConfig)   OPTIONAL,
    nonCriticalExtension        SEQUENCE {}                                     OPTIONAL
}

MiniCellGroupConfig ::= SEQUENCE {
    cellGroupId     INTEGER (0..3),
    servingCell     SEQUENCE {
        physCellId      INTEGER (0..1007),
        carrierFreq     INTEGER (0..3279165),
        ...,
        [[
            subcarrierSpacing   ENUMERATED { kHz15, kHz30, kHz60, kHz120 } OPTIONAL,
            powerBoostDb        INTEGER (-12..12) DEFAULT 0
        ]]
    },
    ...,
    [[
        secondaryCells  SEQUENCE (SIZE (1..maxCells)) OF INTEGER (0..1007) OPTIONAL
    ]]
}

MiniMeasurementBatch ::= SEQUENCE (SIZE (1..maxBatchSamples)) OF INTEGER (0..1023)

MiniRadioBearerConfig ::= SEQUENCE {
    drbIdentity     INTEGER (1..32),
    reestablish     BOOLEAN                 OPTIONAL,
    srbMask         BIT STRING (SIZE (4))   DEFAULT '1001'B,
    ...,
    [[
        discardTimer    ENUMERATED { ms10, ms20, ms50, infinity } OPTIONAL
    ]]
}

MiniFastControlBlock ::= SEQUENCE {
    slotOffset      INTEGER (0..31),
    ackRequired     BOOLEAN,
    mcsIndex        INTEGER (0..28)
}

MiniSecurityModeCommand ::= SEQUENCE {
    rrc-TransactionIdentifier   INTEGER (0..3),
    cipheringAlgorithm          ENUMERATED { nea0, nea1, nea2, nea3, ... },
    integrityAlgorithm          ENUMERATED { nia0, nia1, nia2, nia3, ... },
    nonCriticalExtension        SEQUENCE {} OPTIONAL
}

MiniCapabilityEnquiry ::= SEQUENCE {
    rrc-TransactionIdentifier   INTEGER (0..3),
    ratRequest                  ENUMERATED { nr, eutra, eutra-nr, ... },
    constrainedReconfig         MiniRRCReconfiguration-v2-IEs (WITH COMPONENTS {
                                    ...,
                                    nonCriticalExtension ABSENT
                                }) OPTIONAL
}

END
"#;
