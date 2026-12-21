//! Domain-specific ASN.1 / 3GPP telecom SIMD operators (`AGENTS.md §4.3`).
//!
//! Every submodule provides:
//! - `pub mod swar`: portable 64-bit SWAR reference oracle (always compiled for verification &
//!   fallback);
//! - top-level statically dispatched functions selecting the widest compile-time ISA:
//!   `SVE` -> `NEON` -> `SWAR` on `aarch64`, and `AVX-512` -> `AVX2` -> `SSE4.2` -> `SWAR` on
//!   `x86_64`.

pub mod batch_int;
pub mod bit_bool;
pub mod bit_copy;
pub mod bit_window;
pub mod char_str;
pub mod ioc_u16;
pub mod preamble;
