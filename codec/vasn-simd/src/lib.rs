//! `vasn-simd`: Zero-dependency `#![no_std]` compile-time SIMD dispatch and vector operators.
//!
//! Dispatches statically at compile time via `#[cfg(all(target_arch, target_feature))]`
//! following `AGENTS.md §4.2`:
//! - `aarch64`: `"sve"` -> `"neon"` -> `"swar"`
//! - `x86_64`: `"avx512"` -> `"avx2"` -> `"sse42"` -> `"swar"`
//! - Other targets: `"swar"`

#![no_std]

/// Compile-time selected SIMD/SWAR backend identifier.
pub const ACTIVE_BACKEND: &str = {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        "sve"
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    {
        "neon"
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "avx512f"))]
    {
        "avx512"
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(target_feature = "avx512f"),
        target_feature = "avx2"
    ))]
    {
        "avx2"
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(target_feature = "avx512f"),
        not(target_feature = "avx2"),
        target_feature = "sse4.2"
    ))]
    {
        "sse42"
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "sve"),
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "x86_64", target_feature = "avx512f"),
        all(target_arch = "x86_64", target_feature = "avx2"),
        all(target_arch = "x86_64", target_feature = "sse4.2"),
    )))]
    {
        "swar"
    }
};

/// Returns the compile-time selected SIMD/SWAR backend name.
#[inline]
pub const fn active_backend() -> &'static str {
    ACTIVE_BACKEND
}

#[cfg(test)]
mod tests {
    use super::{ACTIVE_BACKEND, active_backend};

    #[test]
    fn active_backend_matches_compile_time_target_features() {
        assert_eq!(active_backend(), ACTIVE_BACKEND);

        #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
        assert_eq!(ACTIVE_BACKEND, "sve");

        #[cfg(all(
            target_arch = "aarch64",
            not(target_feature = "sve"),
            target_feature = "neon"
        ))]
        assert_eq!(ACTIVE_BACKEND, "neon");

        #[cfg(all(target_arch = "x86_64", target_feature = "avx512f"))]
        assert_eq!(ACTIVE_BACKEND, "avx512");

        #[cfg(all(
            target_arch = "x86_64",
            not(target_feature = "avx512f"),
            target_feature = "avx2"
        ))]
        assert_eq!(ACTIVE_BACKEND, "avx2");

        #[cfg(all(
            target_arch = "x86_64",
            not(target_feature = "avx512f"),
            not(target_feature = "avx2"),
            target_feature = "sse4.2"
        ))]
        assert_eq!(ACTIVE_BACKEND, "sse42");

        #[cfg(not(any(
            all(target_arch = "aarch64", target_feature = "sve"),
            all(target_arch = "aarch64", target_feature = "neon"),
            all(target_arch = "x86_64", target_feature = "avx512f"),
            all(target_arch = "x86_64", target_feature = "avx2"),
            all(target_arch = "x86_64", target_feature = "sse4.2"),
        )))]
        assert_eq!(ACTIVE_BACKEND, "swar");
    }

    #[test]
    fn active_backend_is_known_identifier() {
        assert!(matches!(
            ACTIVE_BACKEND,
            "sve" | "neon" | "avx512" | "avx2" | "sse42" | "swar"
        ));
    }

    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    #[test]
    fn aarch64_reports_neon_backend() {
        assert_eq!(ACTIVE_BACKEND, "neon");
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn x86_64_reports_valid_x86_or_swar_backend() {
        assert!(matches!(
            ACTIVE_BACKEND,
            "avx512" | "avx2" | "sse42" | "swar"
        ));
    }
}
