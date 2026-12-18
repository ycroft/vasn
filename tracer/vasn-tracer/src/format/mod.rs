//! Bidirectional human-readable serializers and parsers for [`vasn_value::ValueTree`]:
//! - [`json`]: Frozen `VASN-JSON v1` (`docs/vasn-json-spec.md`) + `--with-spans` provenance envelope.
//! - [`xer`]: ITU-T X.693 BASIC-XER XML (`docs/spec-wiki/x693-xer.md`).
//! - [`asn1_val`]: ITU-T X.680 ASN.1 Value Notation (`docs/spec-wiki/x680-syntax.md`).

pub mod asn1_val;
pub mod json;
pub mod xer;
