//! `vasn-simd`: Zero-dependency `#![no_std]` compile-time SIMD dispatch, runtime primitives,
//! 64-bit sliding bitstream kernel, and domain-specific ASN.1/telecom vector operators.
//!
//! Dispatches statically at compile time via `#[cfg(all(target_arch, target_feature))]`
//! following `AGENTS.md §4.2`:
//! - `aarch64`: `"sve"` -> `"neon"` -> `"swar"`
//! - `x86_64`: `"avx512"` (`avx512f + avx512bw + avx512vl`) -> `"avx2"` -> `"sse42"` -> `"swar"`
//! - Other targets: `"swar"`

#![no_std]

#[cfg(test)]
extern crate alloc;

pub mod bitstream;
pub mod ops;
pub mod rt;

pub use bitstream::{BitReader, BitWriter, MAX_NESTING_DEPTH, PaddedSlice};
pub use rt::{
    AsnOpt, BitSlice, BumpArena, CodecError, FixedVec, OpenTypeLenPredictor, OptBitSlice, OptSlice,
    OptSmallBitString, OptSmallBitString8, OptSmallBitString16, OptSmallBitString32,
    OptSmallBitString64, OptStr, OptUnitFlag, SmallBitStorage, SmallBitString, SmallBitString8,
    SmallBitString16, SmallBitString32, SmallBitString64, ZeroUnitEnum, pack_flag_run_4,
    pack_flag_run_6, pack_flag_run_8, unpack_flag_run_4, unpack_flag_run_6, unpack_flag_run_8,
};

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
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        "avx512"
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        target_feature = "avx2"
    ))]
    {
        "avx2"
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        not(target_feature = "avx2"),
        target_feature = "sse4.2"
    ))]
    {
        "sse42"
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "sve"),
        all(target_arch = "aarch64", target_feature = "neon"),
        all(
            target_arch = "x86_64",
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ),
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
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cell::Cell;

    /// Deterministic PRNG (xorshift64*) for zero-dependency property/fuzz tests.
    struct Rng(u64);
    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed | 1)
        }
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn next_u8(&mut self) -> u8 {
            (self.next_u64() >> 56) as u8
        }
        fn next_u16(&mut self) -> u16 {
            (self.next_u64() >> 48) as u16
        }
        fn fill_bytes(&mut self, buf: &mut [u8]) {
            for b in buf.iter_mut() {
                *b = self.next_u8();
            }
        }
    }

    // -----------------------------------------------------------------------
    // Backend identification tests
    // -----------------------------------------------------------------------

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

        #[cfg(all(
            target_arch = "x86_64",
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ))]
        assert_eq!(ACTIVE_BACKEND, "avx512");

        #[cfg(all(
            target_arch = "x86_64",
            not(all(
                target_feature = "avx512f",
                target_feature = "avx512bw",
                target_feature = "avx512vl"
            )),
            target_feature = "avx2"
        ))]
        assert_eq!(ACTIVE_BACKEND, "avx2");

        #[cfg(all(
            target_arch = "x86_64",
            not(all(
                target_feature = "avx512f",
                target_feature = "avx512bw",
                target_feature = "avx512vl"
            )),
            not(target_feature = "avx2"),
            target_feature = "sse4.2"
        ))]
        assert_eq!(ACTIVE_BACKEND, "sse42");

        #[cfg(not(any(
            all(target_arch = "aarch64", target_feature = "sve"),
            all(target_arch = "aarch64", target_feature = "neon"),
            all(
                target_arch = "x86_64",
                target_feature = "avx512f",
                target_feature = "avx512bw",
                target_feature = "avx512vl"
            ),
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

    // -----------------------------------------------------------------------
    // Runtime primitives (`rt.rs`) tests
    // -----------------------------------------------------------------------

    #[test]
    fn bump_arena_alloc_and_rollback() {
        let mut backing = [0u8; 256];
        let mut arena = BumpArena::new(&mut backing);
        assert_eq!(arena.used(), 0);
        assert_eq!(arena.remaining(), 256);

        let b = arena.alloc_bytes(5, 1).unwrap();
        assert_eq!(b, &[0, 0, 0, 0, 0]);
        b.copy_from_slice(b"hello");

        let one = arena.alloc_one(0x1234_5678u32).unwrap();
        assert_eq!(*one, 0x1234_5678);
        assert_eq!((one as *const u32 as usize) % 4, 0);

        let copied = arena.alloc_slice_copy(&[10u16, 20, 30, 40]).unwrap();
        assert_eq!(copied, &[10, 20, 30, 40]);

        // Verify previous allocations remain intact after subsequent bumps.
        assert_eq!(b, b"hello");
        assert_eq!(*one, 0x1234_5678);

        // Verify `alloc_slice_with` drops partially initialized items and rolls back on error.
        let drops = Cell::new(0usize);
        struct DropTrack<'d>(&'d Cell<usize>);
        impl Drop for DropTrack<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let used_before = arena.used();
        let err = arena.alloc_slice_with(5, |i| {
            if i == 3 {
                Err(CodecError::InvalidConstraint)
            } else {
                Ok(DropTrack(&drops))
            }
        });
        assert!(matches!(err, Err(CodecError::InvalidConstraint)));
        assert_eq!(drops.get(), 3);
        assert_eq!(arena.used(), used_before);

        // Verify raw alloc & OOM & invalid alignment.
        assert_eq!(arena.alloc_raw(8, 3), Err(CodecError::InvalidLayout));
        assert_eq!(arena.alloc_raw(1024, 8), Err(CodecError::ArenaOom));
        let raw = arena.alloc_raw(16, 16).unwrap();
        assert_eq!((raw as usize) % 16, 0);

        // SAFETY: All references derived from `arena` (`b`, `one`, `copied`, `raw`) are no longer
        // accessed after this point.
        unsafe { arena.reset() };
        assert_eq!(arena.used(), 0);
        assert_eq!(arena.remaining(), 256);
    }

    #[test]
    fn fixed_vec_lifecycle_and_drop() {
        let drops = Cell::new(0usize);
        #[derive(Debug)]
        struct Guard<'d>(u32, &'d Cell<usize>);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.1.set(self.1.get() + 1);
            }
        }

        {
            let mut fv: FixedVec<Guard<'_>, 3> = FixedVec::new();
            assert!(fv.is_empty());
            assert_eq!(fv.capacity(), 3);
            fv.push(Guard(1, &drops)).unwrap();
            fv.push(Guard(2, &drops)).unwrap();
            fv.push(Guard(3, &drops)).unwrap();
            assert_eq!(fv.len(), 3);
            assert!(matches!(
                fv.push(Guard(4, &drops)),
                Err(CodecError::CapacityExceeded)
            ));
            // The rejected Guard(4) was dropped immediately.
            assert_eq!(drops.get(), 1);
            assert_eq!(fv.as_slice().iter().map(|g| g.0).collect::<Vec<_>>(), vec![1, 2, 3]);
            fv.clear();
            assert_eq!(drops.get(), 4);
            assert!(fv.is_empty());
            fv.push(Guard(9, &drops)).unwrap();
        }
        assert_eq!(drops.get(), 5);

        let mut a: FixedVec<u16, 4> = FixedVec::new();
        a.push(7).unwrap();
        a.push(8).unwrap();
        let b = a.clone();
        assert_eq!(a, b);
    }

    #[test]
    fn asn_opt_repr_c_and_drop() {
        use core::mem::{MaybeUninit, align_of, needs_drop, size_of};

        let drops = Cell::new(0usize);
        #[derive(Debug)]
        struct DropCounter<'d>(u32, &'d Cell<usize>);
        impl Drop for DropCounter<'_> {
            fn drop(&mut self) {
                self.1.set(self.1.get() + 1);
            }
        }

        #[repr(align(4))]
        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        struct Align4Zst;

        // Zero-Drop invariant: Copy / non-Drop payloads incur ZERO drop glue!
        assert!(!needs_drop::<AsnOpt<()>>());
        assert!(!needs_drop::<AsnOpt<u8>>());
        assert!(!needs_drop::<AsnOpt<u32>>());
        assert!(!needs_drop::<AsnOpt<&[u8]>>());
        assert!(!needs_drop::<AsnOpt<BitSlice<'_>>>());
        assert!(needs_drop::<AsnOpt<DropCounter<'_>>>());

        // Compile-time RFC 2195 `#[repr(C, u8)]` layout assertions.
        const {
            assert!(AsnOpt::<()>::PRESENT_OFFSET == 0);
            assert!(AsnOpt::<()>::VALUE_OFFSET == align_of::<()>());
            assert!(AsnOpt::<()>::VALUE_OFFSET == 1);
            assert!(size_of::<AsnOpt<()>>() == 1);
            assert!(align_of::<AsnOpt<()>>() == 1);

            assert!(AsnOpt::<Align4Zst>::PRESENT_OFFSET == 0);
            assert!(AsnOpt::<Align4Zst>::VALUE_OFFSET == align_of::<Align4Zst>());
            assert!(size_of::<AsnOpt<Align4Zst>>() == 4);
            assert!(align_of::<AsnOpt<Align4Zst>>() == 4);

            assert!(AsnOpt::<u8>::PRESENT_OFFSET == 0);
            assert!(AsnOpt::<u8>::VALUE_OFFSET == 1);
            assert!(size_of::<AsnOpt<u8>>() == 2);
            assert!(align_of::<AsnOpt<u8>>() == 1);

            assert!(AsnOpt::<u16>::PRESENT_OFFSET == 0);
            assert!(AsnOpt::<u16>::VALUE_OFFSET == 2);
            assert!(size_of::<AsnOpt<u16>>() == 4);
            assert!(align_of::<AsnOpt<u16>>() == 2);

            assert!(AsnOpt::<u32>::PRESENT_OFFSET == 0);
            assert!(AsnOpt::<u32>::VALUE_OFFSET == 4);
            assert!(size_of::<AsnOpt<u32>>() == 8);
            assert!(align_of::<AsnOpt<u32>>() == 4);

            assert!(AsnOpt::<u64>::PRESENT_OFFSET == 0);
            assert!(AsnOpt::<u64>::VALUE_OFFSET == 8);
            assert!(size_of::<AsnOpt<u64>>() == 16);
            assert!(align_of::<AsnOpt<u64>>() == 8);

            assert!(AsnOpt::<[u8; 3]>::PRESENT_OFFSET == 0);
            assert!(AsnOpt::<[u8; 3]>::VALUE_OFFSET == 1);
            assert!(size_of::<AsnOpt<[u8; 3]>>() == 4);
            assert!(align_of::<AsnOpt<[u8; 3]>>() == 1);

            assert!(AsnOpt::<&[u8]>::PRESENT_OFFSET == 0);
            assert!(AsnOpt::<&[u8]>::VALUE_OFFSET == align_of::<&[u8]>());
            assert!(align_of::<AsnOpt<&[u8]>>() == align_of::<&[u8]>());
            assert!(size_of::<AsnOpt<&[u8]>>() == align_of::<&[u8]>() + size_of::<&[u8]>());
        }

        // Verify raw byte-pointer reads and writes match `AsnOpt::some(v)` / `AsnOpt::none()`.
        fn assert_raw_roundtrip<T: Copy + PartialEq + core::fmt::Debug>(val: T) {
            let s = AsnOpt::some(val);
            let s_ptr = (&s as *const AsnOpt<T>).cast::<u8>();
            // SAFETY: `s` is an initialized `#[repr(C, u8)] AsnOpt::Some(val)` with discriminant
            // `1u8` at offset 0 and payload `T` at `AsnOpt::<T>::VALUE_OFFSET == align_of::<T>()`.
            unsafe {
                assert_eq!(*s_ptr.add(AsnOpt::<T>::PRESENT_OFFSET), 1u8);
                if size_of::<T>() > 0 {
                    assert_eq!(
                        s_ptr.add(AsnOpt::<T>::VALUE_OFFSET).cast::<T>().read(),
                        val
                    );
                }
            }

            let n = AsnOpt::<T>::none();
            let n_ptr = (&n as *const AsnOpt<T>).cast::<u8>();
            // SAFETY: `n` is an initialized `#[repr(C, u8)] AsnOpt::None` with `0u8` at offset 0.
            unsafe {
                assert_eq!(*n_ptr.add(AsnOpt::<T>::PRESENT_OFFSET), 0u8);
            }

            // Construct `AsnOpt::Some(val)` via raw byte pointers (exactly as table engines do).
            let mut raw_some = MaybeUninit::<AsnOpt<T>>::zeroed();
            let dst = raw_some.as_mut_ptr().cast::<u8>();
            // SAFETY: `dst` points to `size_of::<AsnOpt<T>>()` aligned writable bytes; writing
            // payload at `VALUE_OFFSET` (when non-ZST) and `1u8` at offset 0 initializes `Some(val)`.
            let built_some = unsafe {
                if size_of::<T>() > 0 {
                    dst.add(AsnOpt::<T>::VALUE_OFFSET).cast::<T>().write(val);
                }
                dst.add(AsnOpt::<T>::PRESENT_OFFSET).write(1u8);
                raw_some.assume_init()
            };
            assert_eq!(built_some, AsnOpt::some(val));

            let mut raw_none = MaybeUninit::<AsnOpt<T>>::zeroed();
            let dst_none = raw_none.as_mut_ptr().cast::<u8>();
            // SAFETY: Writing discriminant `0u8` at offset 0 initializes `AsnOpt::None`.
            let built_none = unsafe {
                dst_none.add(AsnOpt::<T>::PRESENT_OFFSET).write(0u8);
                raw_none.assume_init()
            };
            assert_eq!(built_none, AsnOpt::none());
        }

        assert_raw_roundtrip(());
        assert_raw_roundtrip(Align4Zst);
        assert_raw_roundtrip(0xABu8);
        assert_raw_roundtrip(0xCAFEu16);
        assert_raw_roundtrip(0xDEAD_BEEFu32);
        assert_raw_roundtrip(0x0123_4567_89AB_CDEFu64);
        assert_raw_roundtrip([0x00u8, 0xF1, 0x10]);
        assert_raw_roundtrip(&[1u8, 2, 3][..]);

        // Drop tracking for non-Copy `DropCounter`.
        {
            let mut opt: AsnOpt<DropCounter<'_>> = AsnOpt::none();
            assert!(opt.is_none());
            opt.set(DropCounter(10, &drops));
            assert!(opt.is_some());
            assert_eq!(opt.as_ref().unwrap().0, 10);
            opt.as_mut().unwrap().0 = 15;
            assert_eq!(opt.as_ref().unwrap().0, 15);
            opt.set(DropCounter(20, &drops));
            assert_eq!(drops.get(), 1);
            opt.clear();
            assert!(opt.is_none());
            assert_eq!(drops.get(), 2);
            opt.set(DropCounter(30, &drops));
            let moved = opt.into_option().unwrap();
            assert_eq!(moved.0, 30);
            assert_eq!(drops.get(), 2);
            drop(moved);
            assert_eq!(drops.get(), 3);

            let _scoped = AsnOpt::some(DropCounter(40, &drops));
        }
        assert_eq!(drops.get(), 4);

        // `Copy`, `Clone`, `Default`, `From<Option<T>>`, `From<AsnOpt<T>> for Option<T>`.
        let c: AsnOpt<u32> = Some(42).into();
        let c_copy = c; // exercises `Copy`
        assert_eq!(c.get(), Some(42));
        assert_eq!(c_copy.get(), Some(42));
        assert_eq!(Option::<u32>::from(c), Some(42));
        assert_eq!(AsnOpt::<u32>::default(), AsnOpt::none());

        #[derive(Clone, Debug, PartialEq, Eq)]
        struct CloneOnly(u32);
        let nc = AsnOpt::some(CloneOnly(77));
        let nc2 = nc.clone();
        assert_eq!(nc, nc2);
        assert_eq!(AsnOpt::<CloneOnly>::none().clone(), AsnOpt::none());

        // Verify `write_none_at` only writes byte 0 (leaving sentinel payload untouched) and
        // `some_payload_ptr` + `mark_some_at` / `write_some_at` initialize cleanly.
        let mut aligned_none = MaybeUninit::<AsnOpt<[u64; 4]>>::uninit();
        // SAFETY: Fill with `0xAA` sentinel pattern, then write `None` via `write_none_at`.
        unsafe {
            aligned_none
                .as_mut_ptr()
                .cast::<u8>()
                .write_bytes(0xAA, core::mem::size_of::<AsnOpt<[u64; 4]>>());
            AsnOpt::write_none_at(aligned_none.as_mut_ptr());
            let bytes = core::slice::from_raw_parts(
                aligned_none.as_ptr().cast::<u8>(),
                core::mem::size_of::<AsnOpt<[u64; 4]>>(),
            );
            assert_eq!(bytes[0], 0u8);
            assert!(bytes[AsnOpt::<[u64; 4]>::VALUE_OFFSET..].iter().all(|&b| b == 0xAA));
            assert_eq!(aligned_none.assume_init(), AsnOpt::none());
        }

        let mut aligned_some = MaybeUninit::<AsnOpt<[u64; 4]>>::uninit();
        // SAFETY: Write payload via `some_payload_ptr` and commit via `mark_some_at`.
        unsafe {
            AsnOpt::some_payload_ptr(aligned_some.as_mut_ptr()).write([1, 2, 3, 4]);
            AsnOpt::mark_some_at(aligned_some.as_mut_ptr());
            assert_eq!(aligned_some.assume_init(), AsnOpt::some([1, 2, 3, 4]));
        }

        let mut aligned_some2 = MaybeUninit::<AsnOpt<u32>>::uninit();
        // SAFETY: `write_some_at` initializes both payload and discriminant.
        unsafe {
            AsnOpt::write_some_at(aligned_some2.as_mut_ptr(), 0xDEAD_BEEF);
            assert_eq!(aligned_some2.assume_init(), AsnOpt::some(0xDEAD_BEEF));
        }

        let mut fv_slot = MaybeUninit::<FixedVec<u32, 4>>::uninit();
        // SAFETY: Initialize empty, write 2 elements in-place, commit len = 2.
        unsafe {
            FixedVec::write_empty_at(fv_slot.as_mut_ptr());
            FixedVec::elem_ptr_at(fv_slot.as_mut_ptr(), 0).write(11);
            FixedVec::elem_ptr_at(fv_slot.as_mut_ptr(), 1).write(22);
            FixedVec::set_len_at(fv_slot.as_mut_ptr(), 2);
            let fv = fv_slot.assume_init();
            assert_eq!(fv.as_slice(), &[11, 22]);
        }
    }

    #[test]
    fn bit_slice_and_predictor() {
        let bs = BitSlice::from_bytes(&[0b1010_0100], 6);
        assert_eq!(bs.byte_len(), 1);
        assert!(bs.get_bit(0));
        assert!(!bs.get_bit(1));
        assert!(bs.get_bit(2));
        assert!(!bs.get_bit(3));
        assert!(!bs.get_bit(4));
        assert!(bs.get_bit(5));
        assert!(!bs.get_bit(6)); // out of logical bit_len

        let mut pred = OpenTypeLenPredictor::new();
        assert_eq!(core::mem::size_of::<OpenTypeLenPredictor>(), 128);
        assert!(!pred.predict_two_byte(42));
        pred.record(42, 128);
        assert!(pred.predict_two_byte(42));
        assert!(pred.predict_two_byte(42 + 1024)); // 10-bit wrap
        assert!(!pred.predict_two_byte(43));
        pred.record(42, 127);
        assert!(!pred.predict_two_byte(42));
        pred.record(999, 5000);
        assert!(pred.predict_two_byte(999));
        pred.reset();
        assert!(!pred.predict_two_byte(999));
    }

    #[test]
    fn compact_bit_slice_validates_bounds_and_roundtrips() {
        assert_eq!(BitSlice::try_from_bytes(&[], 64), Err(CodecError::UnexpectedEof));
        assert_eq!(
            BitSlice::try_from_bytes(&[0xAA], 64),
            Err(CodecError::UnexpectedEof)
        );
        let empty = BitSlice::empty();
        assert_eq!(empty.bit_len(), 0);
        assert_eq!(empty.byte_len(), 0);
        assert_eq!(empty.as_bytes(), &[]);
        assert!(!empty.get_bit(0));
        let mut r_empty = BitReader::from_bit_slice(empty);
        assert_eq!(r_empty.remaining_bits(), 0);
        assert_eq!(r_empty.read_bit(), Err(CodecError::UnexpectedEof));

        let bs = BitSlice::from_bytes(&[0xAA, 0xFF], 8);
        assert_eq!(bs.bit_len(), 8);
        assert_eq!(bs.byte_len(), 1);
        assert_eq!(bs.as_bytes(), &[0xAA]);
        assert!(bs.get_bit(0));
        assert!(!bs.get_bit(1));
        assert!(!bs.get_bit(8));
        let mut r = BitReader::from_bit_slice(bs);
        assert_eq!(r.remaining_bits(), 8);
        assert_eq!(r.read_bits(8), Ok(0xAA));
        assert_eq!(r.read_bit(), Err(CodecError::UnexpectedEof));

        let obs_none: OptBitSlice<'_> = OptBitSlice::none();
        assert!(obs_none.is_none());
        assert_eq!(obs_none.get(), None);
        let obs_empty = OptBitSlice::some(BitSlice::empty());
        assert!(obs_empty.is_some());
        assert_eq!(obs_empty.get(), Some(BitSlice::empty()));
        let obs_some = OptBitSlice::some(bs);
        assert_eq!(obs_some.get(), Some(bs));
    }

    #[test]
    fn compact_opt_slice_str_small_bits_and_unit_flags() {
        // OptSlice distinguishes None vs Some(&[]) vs Some(&[..]).
        let s_none: OptSlice<'_, u32> = OptSlice::none();
        let s_empty: OptSlice<'_, u32> = OptSlice::some(&[]);
        let data = [10u32, 20, 30];
        let s_some: OptSlice<'_, u32> = OptSlice::some(&data);
        assert!(s_none.is_none());
        assert_eq!(s_none.as_slice(), None);
        assert!(s_empty.is_some());
        assert_eq!(s_empty.as_slice(), Some(&[][..]));
        assert_eq!(s_some.as_slice(), Some(&data[..]));
        assert_ne!(s_none, s_empty);

        // OptStr distinguishes None vs Some("") vs Some("ok").
        let st_none = OptStr::none();
        let st_empty = OptStr::some("");
        let st_some = OptStr::some("vasn");
        assert_eq!(st_none.as_str(), None);
        assert_eq!(st_empty.as_str(), Some(""));
        assert_eq!(st_some.as_str(), Some("vasn"));
        assert_ne!(st_none, st_empty);

        // SmallBitString / OptSmallBitString across all 4 widths.
        let sb8 = SmallBitString8::new(0b1010_1111, 5);
        assert_eq!(sb8.bit_len(), 5);
        assert_eq!(sb8.bits(), 0b0_1111);
        assert!(!sb8.get_bit(0));
        assert!(sb8.get_bit(1));
        assert!(sb8.get_bit(4));
        assert!(!sb8.get_bit(5));
        let osb32_none = OptSmallBitString32::none();
        let osb32_zero = OptSmallBitString32::from_bits(0, 0);
        let osb32_some = OptSmallBitString32::from_bits(0xA5, 8);
        assert!(osb32_none.is_none());
        assert!(osb32_zero.is_some());
        assert_eq!(osb32_zero.get().unwrap().bit_len(), 0);
        assert_eq!(osb32_some.get().unwrap().bits(), 0xA5);
        assert_ne!(osb32_none, osb32_zero);

        // OptUnitFlag + ZeroUnitEnum.
        #[repr(u8)]
        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        enum Supported {
            Supported = 0,
        }
        impl ZeroUnitEnum for Supported {
            const VALUE: Self = Self::Supported;
        }
        let f0: OptUnitFlag<Supported> = OptUnitFlag::none();
        let f1: OptUnitFlag<Supported> = OptUnitFlag::some(Supported::Supported);
        assert_eq!(f0.get(), None);
        assert_eq!(f1.get(), Some(Supported::Supported));

        // Exhaustive verification of SWAR pack/unpack flag-run helpers (4, 6, 8 bits).
        for pat in 0u64..16 {
            let mut buf = [0xAAu8; 4];
            // SAFETY: `buf` provides 4 writable bytes.
            unsafe { unpack_flag_run_4(buf.as_mut_ptr(), pat) };
            for (i, &b) in buf.iter().enumerate() {
                assert_eq!(b, ((pat >> (3 - i)) & 1) as u8);
            }
            // SAFETY: `buf` contains 4 initialized `0/1` bytes.
            let got = unsafe { pack_flag_run_4(buf.as_ptr()) };
            assert_eq!(got, pat);
        }
        for pat in 0u64..64 {
            let mut buf = [0xAAu8; 6];
            // SAFETY: `buf` provides 6 writable bytes.
            unsafe { unpack_flag_run_6(buf.as_mut_ptr(), pat) };
            for (i, &b) in buf.iter().enumerate() {
                assert_eq!(b, ((pat >> (5 - i)) & 1) as u8);
            }
            // SAFETY: `buf` contains 6 initialized `0/1` bytes.
            let got = unsafe { pack_flag_run_6(buf.as_ptr()) };
            assert_eq!(got, pat);
        }
        for pat in 0u64..256 {
            let mut buf = [0xAAu8; 8];
            // SAFETY: `buf` provides 8 writable bytes.
            unsafe { unpack_flag_run_8(buf.as_mut_ptr(), pat) };
            for (i, &b) in buf.iter().enumerate() {
                assert_eq!(b, ((pat >> (7 - i)) & 1) as u8);
            }
            // SAFETY: `buf` contains 8 initialized `0/1` bytes.
            let got = unsafe { pack_flag_run_8(buf.as_ptr()) };
            assert_eq!(got, pat);
        }
    }

    #[test]
    fn bit_reader_nesting_depth_guard() {
        let mut r = BitReader::new(&[0u8; 4]);
        assert_eq!(r.depth(), 0);
        for expected in 1..=MAX_NESTING_DEPTH {
            assert_eq!(r.enter_depth(), Ok(()));
            assert_eq!(r.depth(), expected);
        }
        assert_eq!(r.enter_depth(), Err(CodecError::DepthExceeded));
        assert_eq!(r.depth(), MAX_NESTING_DEPTH);

        r.exit_depth();
        assert_eq!(r.depth(), MAX_NESTING_DEPTH - 1);
        assert_eq!(r.enter_depth(), Ok(()));
        assert_eq!(r.depth(), MAX_NESTING_DEPTH);

        for _ in 0..(MAX_NESTING_DEPTH + 4) {
            r.exit_depth();
        }
        assert_eq!(r.depth(), 0);
    }

    // -----------------------------------------------------------------------
    // BitReader / BitWriter / PaddedSlice / OpenType tests
    // -----------------------------------------------------------------------

    #[test]
    fn bitstream_roundtrip_all_widths_padded_and_unpadded() {
        let mut rng = Rng::new(0xCAFE_BABE_1234_5678);
        let mut ops_log: Vec<(u32, u64)> = Vec::new();
        let mut out = [0u8; 4096];
        let mut w = BitWriter::new(&mut out);

        for _ in 0..200 {
            let width = (rng.next_u64() % 65) as u32;
            let mask = if width == 64 {
                u64::MAX
            } else if width == 0 {
                0
            } else {
                (1u64 << width) - 1
            };
            let val = rng.next_u64() & mask;
            w.write_bits(val, width).unwrap();
            ops_log.push((width, val));
        }

        let wide128: u128 = ((rng.next_u64() as u128) << 64) | (rng.next_u64() as u128);
        w.write_bits_u128(wide128 & ((1u128 << 100) - 1), 100)
            .unwrap();
        w.write_unaligned_bytes(b"UnalignedPayload!").unwrap();
        w.align_to_octet_zero().unwrap();
        w.write_aligned_bytes(b"AlignedSlice").unwrap();

        let (encoded, total_bits) = w.finish_bit_len().unwrap();

        // Test unpadded BitReader.
        let mut r_unpadded = BitReader::from_bit_slice(BitSlice::from_bytes(encoded, total_bits as u32));
        // Test PaddedSlice BitReader.
        let mut padded_vec = encoded.to_vec();
        padded_vec.extend_from_slice(&[0xFF; 8]);
        let padded = PaddedSlice::from_padded(&padded_vec, encoded.len()).unwrap();
        let mut r_padded = BitReader::from_padded(padded);

        for &(width, expected) in &ops_log {
            if width > 0 {
                assert_eq!(r_unpadded.peek_bits(width).unwrap(), expected);
                assert_eq!(r_padded.peek_bits(width).unwrap(), expected);
            }
            assert_eq!(r_unpadded.read_bits(width).unwrap(), expected);
            assert_eq!(r_padded.read_bits(width).unwrap(), expected);
        }

        let exp128 = wide128 & ((1u128 << 100) - 1);
        assert_eq!(r_unpadded.read_bits_u128(100).unwrap(), exp128);
        assert_eq!(r_padded.read_bits_u128(100).unwrap(), exp128);

        let mut dst1 = [0u8; 17];
        let mut dst2 = [0u8; 17];
        r_unpadded.read_unaligned_bytes(&mut dst1).unwrap();
        r_padded.read_unaligned_bytes(&mut dst2).unwrap();
        assert_eq!(&dst1, b"UnalignedPayload!");
        assert_eq!(&dst2, b"UnalignedPayload!");

        r_unpadded.align_to_octet().unwrap();
        r_padded.align_to_octet().unwrap();
        assert_eq!(r_unpadded.read_aligned_bytes(12).unwrap(), b"AlignedSlice");
        assert_eq!(r_padded.read_aligned_bytes(12).unwrap(), b"AlignedSlice");
        assert_eq!(r_unpadded.remaining_bits(), 0);
        assert_eq!(r_padded.remaining_bits(), 0);
    }

    #[test]
    fn open_type_predicted_aper_and_uper_all_tiers() {
        let mut pred = OpenTypeLenPredictor::new();
        let mut buf = vec![0u8; 200_000];

        // 1. APER: 0-bit (X.691 §11.1.4 -> 1B len=1 + 0x00), short (<128), medium (128..=16383),
        //    mispredict recovery, and fragmented (>=16384 and >=65536).
        for &(id, payload_len, is_aligned, lead_bits) in &[
            (1u32, 0usize, true, 3u32),
            (2, 5, true, 5),
            (2, 5, true, 1),       // 1B hit
            (3, 200, true, 2),     // 1B->2B mispredict
            (3, 200, true, 7),     // 2B hit!
            (3, 12, true, 4),      // 2B->1B mispredict
            (4, 16384, true, 3),   // exact 16K + 0x00 terminator
            (5, 16520, true, 0),   // 16K + 136 (2-byte tail len)
            (6, 70000, true, 6),   // 64K + 4464
            (10, 0, false, 3),     // UPER unaligned 0-bit
            (11, 19, false, 5),    // UPER unaligned <128
            (12, 300, false, 7),   // UPER unaligned 128..16383 (mispredict)
            (12, 300, false, 1),   // UPER unaligned 128..16383 (hit)
            (12, 9, false, 6),     // UPER unaligned 2B->1B mispredict
            (13, 16384, false, 3), // UPER unaligned exact 16K
            (14, 70000, false, 5), // UPER unaligned 64K + 4464
        ] {
            let mut w = BitWriter::new(&mut buf);
            let lead_val = (1u64 << lead_bits) - 1;
            w.write_bits(lead_val, lead_bits).unwrap();

            w.encode_open_type_predicted(id, &mut pred, is_aligned, |sub| {
                for i in 0..payload_len {
                    sub.write_bits(((i * 37 + 11) & 0xFF) as u64, 8)?;
                }
                Ok(())
            })
            .unwrap();
            // Trailing sentinel bits to verify writer state after open type.
            w.write_bits(0b10101, 5).unwrap();

            let (encoded, total_bits) = w.finish_bit_len().unwrap();
            let mut r = BitReader::from_bit_slice(BitSlice::from_bytes(encoded, total_bits as u32));
            assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
            if is_aligned {
                r.align_to_octet().unwrap();
            }

            // Decode X.691 unconstrained length determinant & reassemble fragments.
            let mut reassembled = Vec::new();
            loop {
                let first = r.read_bits(8).unwrap() as u8;
                if (first & 0x80) == 0 {
                    let n = first as usize;
                    let mut tmp = vec![0u8; n];
                    r.read_unaligned_bytes(&mut tmp).unwrap();
                    reassembled.extend_from_slice(&tmp);
                    break;
                } else if (first & 0xC0) == 0x80 {
                    let second = r.read_bits(8).unwrap() as u8;
                    let n = (((first & 0x3F) as usize) << 8) | (second as usize);
                    let mut tmp = vec![0u8; n];
                    r.read_unaligned_bytes(&mut tmp).unwrap();
                    reassembled.extend_from_slice(&tmp);
                    break;
                } else {
                    let m = (first & 0x3F) as usize;
                    assert!((1..=4).contains(&m));
                    let chunk = m * 16384;
                    let mut tmp = vec![0u8; chunk];
                    r.read_unaligned_bytes(&mut tmp).unwrap();
                    reassembled.extend_from_slice(&tmp);
                }
            }

            if payload_len == 0 {
                assert_eq!(reassembled, vec![0x00]);
            } else {
                assert_eq!(reassembled.len(), payload_len);
                for (i, &byte) in reassembled.iter().enumerate() {
                    assert_eq!(byte, ((i * 37 + 11) & 0xFF) as u8);
                }
            }
            assert_eq!(r.read_bits(5).unwrap(), 0b10101);
            assert_eq!(r.remaining_bits(), 0);
        }
    }

    // -----------------------------------------------------------------------
    // Property/Fuzz 100% Bit-Exact ISA Parity vs `swar::*` (lengths 0..=257,
    // all bit offsets 0..=7)
    // -----------------------------------------------------------------------

    #[test]
    fn parity_bit_window() {
        let mut rng = Rng::new(0x1111_2222_3333_4444);
        for _ in 0..256 {
            let win = rng.next_u64();
            let mask = rng.next_u64();
            assert_eq!(
                ops::bit_window::extract_mask_u64(win, mask),
                ops::bit_window::swar::extract_mask_u64(win, mask)
            );
            assert_eq!(
                ops::bit_window::deposit_mask_u64(win, mask),
                ops::bit_window::swar::deposit_mask_u64(win, mask)
            );
            for off in 0..64 {
                let w = (rng.next_u64() % (64 - off as u64) + 1) as u32;
                let v = ops::bit_window::extract_field(win, off, w);
                let packed = ops::bit_window::pack_field(0, v, off, w);
                assert_eq!(ops::bit_window::extract_field(packed, off, w), v);
            }
        }
    }

    #[test]
    fn parity_bit_copy_lengths_0_to_257_all_offsets() {
        let mut rng = Rng::new(0xAAAA_BBBB_CCCC_DDDD);
        let mut src = [0u8; 300];
        rng.fill_bytes(&mut src);

        for byte_len in 0..=257usize {
            let extra_bits = byte_len & 7;
            let bit_len = if byte_len == 0 { 0 } else { byte_len * 8 - extra_bits };
            for src_off in 0..8usize {
                for dst_off in 0..8usize {
                    let mut dst_simd = [0xA5u8; 300];
                    let mut dst_swar = [0xA5u8; 300];
                    ops::bit_copy::copy_bits_unaligned(&src, src_off, &mut dst_simd, dst_off, bit_len);
                    ops::bit_copy::swar::copy_bits_unaligned(
                        &src,
                        src_off,
                        &mut dst_swar,
                        dst_off,
                        bit_len,
                    );
                    assert_eq!(
                        dst_simd, dst_swar,
                        "bit_copy mismatch: bit_len={bit_len}, src_off={src_off}, dst_off={dst_off}"
                    );
                }
            }
        }
    }

    #[test]
    fn parity_batch_int_lengths_0_to_257_all_widths_and_offsets() {
        let mut rng = Rng::new(0x5555_6666_7777_8888);
        let mut src = [0u8; 600];
        rng.fill_bytes(&mut src);

        // Full length sweep 0..=257 for hot vectorized widths (4, 8, 12, 16) at offset 0,
        // plus representative sweep across all widths 1..=16 and offsets 0..=7.
        for k in [4u32, 8, 12, 16] {
            for len in 0..=257usize {
                let mut out_simd = vec![0u16; len];
                let mut out_swar = vec![0u16; len];
                ops::batch_int::unpack_kbit_u16(&src, 0, k, &mut out_simd).unwrap();
                ops::batch_int::swar::unpack_kbit_u16(&src, 0, k, &mut out_swar).unwrap();
                assert_eq!(out_simd, out_swar, "unpack mismatch k={k} len={len}");

                let mut dst_simd = [0x5Au8; 600];
                let mut dst_swar = [0x5Au8; 600];
                ops::batch_int::pack_kbit_u16(&out_simd, k, &mut dst_simd, 0).unwrap();
                ops::batch_int::swar::pack_kbit_u16(&out_swar, k, &mut dst_swar, 0).unwrap();
                assert_eq!(dst_simd, dst_swar, "pack mismatch k={k} len={len}");

                // Round-trip unpack from packed buffer.
                let mut rt = vec![0u16; len];
                ops::batch_int::unpack_kbit_u16(&dst_simd, 0, k, &mut rt).unwrap();
                assert_eq!(rt, out_simd, "roundtrip mismatch k={k} len={len}");
            }
        }

        // All widths 1..=16 × all bit offsets 0..=7 × varied lengths including 0..=67 & 257.
        for k in 1..=16u32 {
            for start_bit in 0..8usize {
                for &len in &[0usize, 1, 2, 3, 7, 8, 15, 16, 17, 31, 32, 33, 63, 64, 65, 257] {
                    let mut out_simd = vec![0u16; len];
                    let mut out_swar = vec![0u16; len];
                    ops::batch_int::unpack_kbit_u16(&src, start_bit, k, &mut out_simd).unwrap();
                    ops::batch_int::swar::unpack_kbit_u16(&src, start_bit, k, &mut out_swar)
                        .unwrap();
                    assert_eq!(out_simd, out_swar);

                    let mut dst_simd = [0xC3u8; 600];
                    let mut dst_swar = [0xC3u8; 600];
                    ops::batch_int::pack_kbit_u16(&out_simd, k, &mut dst_simd, start_bit).unwrap();
                    ops::batch_int::swar::pack_kbit_u16(&out_swar, k, &mut dst_swar, start_bit)
                        .unwrap();
                    assert_eq!(dst_simd, dst_swar);
                }
            }
        }
    }

    #[test]
    fn parity_preamble_lengths_0_to_257() {
        let mut rng = Rng::new(0x9999_AAAA_BBBB_CCCC);
        let mut data = [0u8; 257];
        rng.fill_bytes(&mut data);

        for byte_len in 0..=257usize {
            let slice = &data[..byte_len];
            for trim in 0..8usize {
                let bit_len = (byte_len * 8).saturating_sub(trim);
                let pop_simd = ops::preamble::popcount_bitmap(slice, bit_len);
                let pop_swar = ops::preamble::swar::popcount_bitmap(slice, bit_len);
                assert_eq!(pop_simd, pop_swar, "popcount mismatch byte_len={byte_len} bit_len={bit_len}");

                let mut idx_simd = vec![0u16; pop_simd + 1];
                let mut idx_swar = vec![0u16; pop_swar + 1];
                let n_simd = ops::preamble::extract_set_indices(slice, bit_len, &mut idx_simd);
                let n_swar =
                    ops::preamble::swar::extract_set_indices(slice, bit_len, &mut idx_swar);
                assert_eq!(n_simd, pop_simd);
                assert_eq!(n_simd, n_swar);
                assert_eq!(&idx_simd[..n_simd], &idx_swar[..n_swar]);
            }
        }
    }

    #[test]
    fn parity_ioc_u16_lengths_0_to_257() {
        let mut rng = Rng::new(0xDEAD_BEEF_F00D_CAFE);
        for len in 0..=257usize {
            let mut keys: Vec<u16> = (0..len).map(|i| (i as u16).wrapping_mul(17) + 3).collect();
            keys.sort_unstable();

            // Probe every existing key.
            for (expected_idx, &k) in keys.iter().enumerate() {
                assert_eq!(
                    ops::ioc_u16::find_u16_sorted(&keys, k),
                    ops::ioc_u16::swar::find_u16_sorted(&keys, k),
                    "ioc hit mismatch len={len} key={k}"
                );
                assert_eq!(ops::ioc_u16::find_u16_sorted(&keys, k), Some(expected_idx));
            }

            // Probe missing keys (boundaries + random).
            for &miss in &[0u16, 1, 2, 4, 19, 1000, u16::MAX, rng.next_u16()] {
                assert_eq!(
                    ops::ioc_u16::find_u16_sorted(&keys, miss),
                    ops::ioc_u16::swar::find_u16_sorted(&keys, miss),
                    "ioc miss mismatch len={len} miss={miss}"
                );
            }
        }
    }

    #[test]
    fn parity_char_str_lengths_0_to_257() {
        let mut rng = Rng::new(0x0123_4567_89AB_CDEF);

        // Exhaustively verify PrintableString table on every single byte 0..=255.
        for b in 0..=255u8 {
            let buf = [b; 65];
            assert_eq!(
                ops::char_str::validate_ia5(&buf),
                ops::char_str::swar::validate_ia5(&buf)
            );
            assert_eq!(
                ops::char_str::validate_visible(&buf),
                ops::char_str::swar::validate_visible(&buf)
            );
            assert_eq!(
                ops::char_str::validate_printable(&buf),
                ops::char_str::swar::validate_printable(&buf),
                "printable mismatch for byte 0x{b:02X}"
            );
            assert_eq!(
                ops::char_str::validate_numeric(&buf),
                ops::char_str::swar::validate_numeric(&buf)
            );
        }

        const PRINTABLE_ALPHA: &[u8] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 '()+,-./:=?";
        const NUMERIC_ALPHA: &[u8] = b" 0123456789";

        for len in 0..=257usize {
            // Valid strings of exact length `len` + single-byte corruption at various positions.
            let mut ia5 = vec![0u8; len];
            let mut vis = vec![0u8; len];
            let mut prn = vec![0u8; len];
            let mut num = vec![0u8; len];
            for i in 0..len {
                ia5[i] = (rng.next_u8()) & 0x7F;
                vis[i] = 0x20 + (rng.next_u8() % 0x5F);
                prn[i] = PRINTABLE_ALPHA[(rng.next_u8() as usize) % PRINTABLE_ALPHA.len()];
                num[i] = NUMERIC_ALPHA[(rng.next_u8() as usize) % NUMERIC_ALPHA.len()];
            }

            assert!(ops::char_str::validate_ia5(&ia5));
            assert!(ops::char_str::validate_visible(&vis));
            assert!(ops::char_str::validate_printable(&prn));
            assert!(ops::char_str::validate_numeric(&num));

            // Pack / unpack round-trip + SWAR parity for numeric 4-bit and 7-bit.
            let mut n4_simd = vec![0u8; len.div_ceil(2)];
            let mut n4_swar = vec![0u8; len.div_ceil(2)];
            let w_simd = ops::char_str::pack_numeric_4bit(&num, &mut n4_simd).unwrap();
            let w_swar = ops::char_str::swar::pack_numeric_4bit(&num, &mut n4_swar).unwrap();
            assert_eq!(w_simd, w_swar);
            assert_eq!(n4_simd, n4_swar);
            let mut num_rt = vec![0u8; len];
            ops::char_str::unpack_numeric_4bit(&n4_simd, len, &mut num_rt).unwrap();
            assert_eq!(num_rt, num);

            let mut p7_simd = vec![0u8; (len * 7).div_ceil(8)];
            let mut p7_swar = vec![0u8; (len * 7).div_ceil(8)];
            let w7_simd = ops::char_str::pack_7bit(&ia5, &mut p7_simd).unwrap();
            let w7_swar = ops::char_str::swar::pack_7bit(&ia5, &mut p7_swar).unwrap();
            assert_eq!(w7_simd, w7_swar);
            assert_eq!(p7_simd, p7_swar);
            let mut ia5_rt = vec![0u8; len];
            ops::char_str::unpack_7bit(&p7_simd, len, &mut ia5_rt).unwrap();
            assert_eq!(ia5_rt, ia5);

            // Single-byte corruption parity at the last byte (catches SIMD tail bugs!).
            if len > 0 {
                let pos = len - 1;
                ia5[pos] = 0x80;
                vis[pos] = 0x7F;
                prn[pos] = b'@';
                num[pos] = b'A';
                assert_eq!(
                    ops::char_str::validate_ia5(&ia5),
                    ops::char_str::swar::validate_ia5(&ia5)
                );
                assert!(!ops::char_str::validate_ia5(&ia5));
                assert_eq!(
                    ops::char_str::validate_visible(&vis),
                    ops::char_str::swar::validate_visible(&vis)
                );
                assert!(!ops::char_str::validate_visible(&vis));
                assert_eq!(
                    ops::char_str::validate_printable(&prn),
                    ops::char_str::swar::validate_printable(&prn)
                );
                assert!(!ops::char_str::validate_printable(&prn));
                assert_eq!(
                    ops::char_str::validate_numeric(&num),
                    ops::char_str::swar::validate_numeric(&num)
                );
                assert!(!ops::char_str::validate_numeric(&num));
            }
        }
    }

    #[test]
    fn bitstream_aligned_helpers_short_slices_sub_reader_and_tight_writer() {
        // 1. Short-slice refill (1..=16B) across all initial bit alignments (0..=7).
        for len in 1..=16usize {
            let data: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_mul(37) ^ 0xA5).collect();
            for pre_bits in 0..=7u32 {
                if (pre_bits as usize) >= len * 8 {
                    continue;
                }
                let mut r = BitReader::new(&data);
                if pre_bits > 0 {
                    let _ = r.read_bits(pre_bits).unwrap();
                }
                // Consume remaining bits in odd chunks to exercise both `avail >= 8` and `< 8`.
                let mut rem = len * 8 - (pre_bits as usize);
                while rem > 0 {
                    let take = rem.min(5) as u32;
                    let _ = r.read_bits(take).unwrap();
                    rem -= take as usize;
                }
                assert_eq!(r.remaining_bits(), 0);
                assert_eq!(r.read_bit(), Err(CodecError::UnexpectedEof));
            }
        }

        // 2. `read_aligned_u8`, `read_aligned_u8_no_refill`, `read_aligned_u16_be`,
        //    `read_aligned_bytes` bit_buf preservation, and `read_aligned_sub_reader`.
        let wire = [
            0x80u8, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC,
        ];
        let mut r = BitReader::new(&wire);
        assert!(r.read_bit().unwrap()); // bit 0 = 1, refills 8B into bit_buf
        assert_eq!(r.read_aligned_u8().unwrap(), 0x11);
        assert_eq!(r.read_aligned_u16_be().unwrap(), 0x2233);
        assert_eq!(r.read_aligned_u8_no_refill().unwrap(), 0x44);
        // `read_aligned_bytes(2)` while `bits_left == 24` must preserve trailing byte `0x77`.
        assert_eq!(r.read_aligned_bytes(2).unwrap(), &[0x55, 0x66]);
        assert_eq!(r.read_aligned_u8_no_refill().unwrap(), 0x77);
        // Now `bits_left == 0`: `read_aligned_u8_no_refill` reads `0x88` directly without refill.
        assert_eq!(r.read_aligned_u8_no_refill().unwrap(), 0x88);
        r.enter_depth().unwrap();
        let (mut sub, raw) = r.read_aligned_sub_reader(3).unwrap();
        assert_eq!(raw, &[0x99, 0xAA, 0xBB]);
        assert_eq!(sub.depth(), 1);
        assert_eq!(sub.read_bits(24).unwrap(), 0x99AABB);
        assert_eq!(sub.read_bit(), Err(CodecError::UnexpectedEof));
        assert_eq!(r.read_aligned_u8_no_refill().unwrap(), 0xCC);
        assert_eq!(r.read_aligned_u8_no_refill(), Err(CodecError::UnexpectedEof));

        // 3. `BitWriter` tight-buffer `< 8B` `finish_bit_len_fast` + `align_to_octet_zero`
        //    including crossing the 64-bit word boundary (`bits_used = 57..=63 -> 64`).
        for cap in 1..=10usize {
            let mut buf = vec![0xFFu8; cap];
            let mut w = BitWriter::new(&mut buf);
            w.write_bits(0b101, 3).unwrap();
            if cap >= 2 {
                w.write_aligned_u8(0x5A).unwrap();
            }
            if cap >= 4 {
                w.write_aligned_u16_be(0xBEEF).unwrap();
            }
            let (out, bits) = w.finish_bit_len_fast().unwrap();
            assert_eq!(out[0], 0b1010_0000);
            if cap >= 4 {
                assert_eq!(&out[1..4], &[0x5A, 0xBE, 0xEF]);
                assert_eq!(bits, 32);
            }
        }

        // Test `align_to_octet_zero` hitting exact 64-bit flush (`bits_used == 59 -> 64`).
        let mut buf = [0u8; 16];
        let mut w = BitWriter::new(&mut buf);
        w.write_bits(0x00DE_ADBE_EFCA_FE00, 56).unwrap();
        w.write_bits(0b101, 3).unwrap();
        w.align_to_octet_zero().unwrap();
        w.write_aligned_u8(0x42).unwrap();
        let out = w.finish_bytes_fast().unwrap();
        assert_eq!(out, &[0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE, 0x00, 0xA0, 0x42]);
    }

    #[test]
    fn bitstream_short_unaligned_and_uninit_all_lengths_and_offsets() {
        let mut arena_mem = [0xAAu8; 4096];
        let payload: [u8; 40] = core::array::from_fn(|i| ((i as u8).wrapping_mul(37)) ^ 0x5A);

        // 1. `write_unaligned_bytes` + `read_unaligned_bytes` + `read_unaligned_bytes_uninit`
        // across every length `0..=35` (covering 0, 1..=7, 8, 9..=35) and bit offset `0..=7`.
        for lead_bits in 0u32..8 {
            for len in 0usize..=35 {
                let mut wire = [0u8; 64];
                let mut w = BitWriter::new(&mut wire);
                let lead_val = (0x55u64) & ((1u64 << lead_bits) - 1);
                w.write_bits(lead_val, lead_bits).unwrap();
                w.write_unaligned_bytes(&payload[..len]).unwrap();
                w.write_bits(0b10110, 5).unwrap();
                let (encoded, total_bits) = w.finish_bit_len().unwrap();
                assert_eq!(total_bits, (lead_bits as usize) + len * 8 + 5);

                // Verify both unpadded and padded readers, and both init & uninit read paths.
                let mut padded_wire = [0xFFu8; 80];
                padded_wire[..encoded.len()].copy_from_slice(encoded);
                let padded = PaddedSlice::from_padded(&padded_wire, encoded.len()).unwrap();

                for use_padded in [false, true] {
                    let mut r = if use_padded {
                        BitReader::from_padded(padded)
                    } else {
                        BitReader::new(encoded)
                    };
                    assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
                    let mut got = [0xEEu8; 40];
                    r.read_unaligned_bytes(&mut got[..len]).unwrap();
                    assert_eq!(&got[..len], &payload[..len], "read_unaligned_bytes mismatch lead={lead_bits} len={len}");
                    assert_eq!(r.read_bits(5).unwrap(), 0b10110);

                    let mut r2 = if use_padded {
                        BitReader::from_padded(padded)
                    } else {
                        BitReader::new(encoded)
                    };
                    assert_eq!(r2.read_bits(lead_bits).unwrap(), lead_val);
                    let mut arena = BumpArena::new(&mut arena_mem);
                    let dst_uninit = arena.alloc_uninit_bytes(len, 1).unwrap();
                    let got_uninit = r2.read_unaligned_bytes_uninit(dst_uninit).unwrap();
                    assert_eq!(got_uninit, &payload[..len], "read_unaligned_bytes_uninit mismatch lead={lead_bits} len={len}");
                    assert_eq!(r2.read_bits(5).unwrap(), 0b10110);
                }
            }
        }

        // 2. `write_short_bits_be` across every bit length `0..=64` and every lead offset `0..=7`.
        for lead_bits in 0u32..8 {
            for bit_len in 0u32..=64 {
                let mut wire = [0u8; 32];
                let mut w = BitWriter::new(&mut wire);
                let lead_val = (0x3Au64) & ((1u64 << lead_bits) - 1);
                w.write_bits(lead_val, lead_bits).unwrap();
                w.write_short_bits_be(&payload[..8], bit_len).unwrap();
                w.write_bits(0b1101, 4).unwrap();
                let (encoded, total_bits) = w.finish_bit_len().unwrap();
                assert_eq!(total_bits, (lead_bits + bit_len + 4) as usize);

                let mut r = BitReader::new(encoded);
                assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
                let got_val = r.read_bits(bit_len).unwrap();
                let expected = if bit_len == 0 {
                    0
                } else {
                    u64::from_be_bytes(payload[..8].try_into().unwrap()) >> (64 - bit_len)
                };
                assert_eq!(got_val, expected, "write_short_bits_be mismatch lead={lead_bits} bit_len={bit_len}");
                assert_eq!(r.read_bits(4).unwrap(), 0b1101);
            }
        }
    }

    #[test]
    fn bitreader_loaded_bits_invariant_non_byte_multiple_bit_slice() {
        let mut backing = [0u8; 32];
        for (i, b) in backing.iter_mut().enumerate() {
            *b = ((i as u8).wrapping_mul(73)).wrapping_add(0xA5);
        }
        // Exhaustively test total_bits in 1..=140 across both unpadded and padded backing slices.
        for total_bits in 1usize..=140 {
            let min_bytes = total_bits.div_ceil(8);
            for extra_bytes in [0usize, 8usize] {
                let slice_bytes = &backing[..min_bytes + extra_bytes];
                let bs = BitSlice::from_bytes(slice_bytes, total_bits as u32);

                // 1. Read 1 bit at a time and assert exact bit_pos/remaining_bits + EOF at +1.
                let mut r = BitReader::from_bit_slice(bs);
                for pos in 0..total_bits {
                    assert_eq!(r.bit_pos(), pos);
                    assert_eq!(r.remaining_bits(), total_bits - pos);
                    let expected = ((backing[pos >> 3] >> (7 - (pos & 7))) & 1) != 0;
                    assert_eq!(r.read_bit().unwrap(), expected);
                }
                assert_eq!(r.remaining_bits(), 0);
                assert_eq!(r.read_bit(), Err(CodecError::UnexpectedEof));
                assert_eq!(r.read_bits(1), Err(CodecError::UnexpectedEof));

                // 2. Variable chunk reads + skip_bits + read_ext_zero_then_bits + EOF guard.
                let mut r2 = BitReader::from_bit_slice(bs);
                let mut pos = 0usize;
                let chunks = [3u32, 5, 11, 1, 64, 7, 13, 2, 19, 4];
                for &c in &chunks {
                    let rem = total_bits - pos;
                    if rem == 0 {
                        break;
                    }
                    let take = (c as usize).min(rem) as u32;
                    let got = r2.read_bits(take).unwrap();
                    let mut exp = 0u64;
                    for k in 0..take as usize {
                        let bit = ((backing[(pos + k) >> 3] >> (7 - ((pos + k) & 7))) & 1) as u64;
                        exp = (exp << 1) | bit;
                    }
                    assert_eq!(got, exp, "total_bits={total_bits} extra={extra_bytes} pos={pos} take={take}");
                    pos += take as usize;
                    assert_eq!(r2.bit_pos(), pos);
                    assert_eq!(r2.remaining_bits(), total_bits - pos);
                }
                if total_bits > pos {
                    // Test skip_bits to near-end (exercises seek_bit_pos on partial final byte).
                    let skip = (total_bits - pos).saturating_sub(2);
                    r2.skip_bits(skip).unwrap();
                    pos += skip;
                    assert_eq!(r2.bit_pos(), pos);
                    assert_eq!(r2.remaining_bits(), total_bits - pos);
                    while pos < total_bits {
                        let exp = ((backing[pos >> 3] >> (7 - (pos & 7))) & 1) != 0;
                        assert_eq!(r2.read_bit().unwrap(), exp);
                        pos += 1;
                    }
                }
                assert_eq!(r2.read_bit(), Err(CodecError::UnexpectedEof));
            }
        }
    }

    #[test]
    fn bitwriter_write_bits_cold_flush_all_widths_and_offsets() {
        for lead in 0u32..64 {
            for n in 0u32..=64 {
                let mut buf = [0xEEu8; 24];
                let mut w = BitWriter::new(&mut buf);
                let lead_val = if lead == 0 {
                    0
                } else {
                    0xA5A5_5A5A_F0F0_0F0Fu64 & ((1u64 << lead) - 1)
                };
                let val = if n == 64 {
                    0x0123_4567_89AB_CDEFu64
                } else if n == 0 {
                    0xDEAD_BEEF
                } else {
                    0xFEDC_BA98_7654_3210u64 & ((1u64 << n) - 1)
                };
                w.write_bits(lead_val, lead).unwrap();
                w.write_bits(val, n).unwrap();
                w.write_bits(0b101, 3).unwrap();
                let (out, bits) = w.finish_bit_len().unwrap();
                assert_eq!(bits, (lead + n + 3) as usize);

                let mut r = BitReader::new(out);
                assert_eq!(r.read_bits(lead).unwrap(), lead_val);
                assert_eq!(r.read_bits(n).unwrap(), if n == 0 { 0 } else { val });
                assert_eq!(r.read_bits(3).unwrap(), 0b101);
            }
        }
        // Tight buffer overflow detection on 64-bit flush.
        let mut tiny = [0u8; 7];
        let mut w = BitWriter::new(&mut tiny);
        w.write_bits(0xFFFF_FFFF, 32).unwrap();
        assert_eq!(w.write_bits(0xFFFF_FFFF, 32), Err(CodecError::BufferTooSmall));
        assert_eq!(w.write_bits(0, 65), Err(CodecError::InvalidConstraint));

        // Exhaustive `align_to_octet_zero` across all `lead in 0..=64` (covers `bits_free in 1..=7`
        // flush_word_64 wrap boundary as well as already-aligned no-ops).
        for lead in 0u32..=64 {
            let mut buf = [0xEEu8; 24];
            let mut w = BitWriter::new(&mut buf);
            let lead_val = if lead == 0 {
                0
            } else if lead == 64 {
                0xA5A5_5A5A_F0F0_0F0Fu64
            } else {
                0xA5A5_5A5A_F0F0_0F0Fu64 & ((1u64 << lead) - 1)
            };
            w.write_bits(lead_val, lead).unwrap();
            assert_eq!(w.is_octet_aligned(), (lead & 7) == 0);
            w.align_to_octet_zero().unwrap();
            assert!(w.is_octet_aligned());
            let aligned_bits = (lead as usize).div_ceil(8) * 8;
            assert_eq!(w.bit_pos(), aligned_bits);
            w.write_aligned_u8(0x5A).unwrap();
            let (out, bits) = w.finish_bit_len_fast().unwrap();
            assert_eq!(bits, aligned_bits + 8);
            let mut r = BitReader::new(out);
            assert_eq!(r.read_bits(lead).unwrap(), lead_val);
            let pad = aligned_bits - (lead as usize);
            if pad > 0 {
                assert_eq!(r.read_bits(pad as u32).unwrap(), 0);
            }
            assert_eq!(r.read_bits(8).unwrap(), 0x5A);
        }
        // Tight buffer overflow when `align_to_octet_zero` triggers `flush_word_64` at 57..=63 bits.
        let mut tight = [0u8; 7];
        let mut w = BitWriter::new(&mut tight);
        w.write_bits(0x1FF_FFFF_FFFF_FFFF, 57).unwrap();
        assert_eq!(w.align_to_octet_zero(), Err(CodecError::BufferTooSmall));
    }

    #[test]
    fn bump_arena_branchless_alignment_and_overflow() {
        let mut storage = [0u8; 256];
        let mut arena = BumpArena::new(&mut storage);
        for align in [1usize, 2, 4, 8, 16, 32, 64] {
            let p1 = arena.alloc_raw(1, 1).unwrap();
            assert!(!p1.is_null());
            let p2 = arena.alloc_raw(align, align).unwrap();
            assert_eq!((p2 as usize) & (align - 1), 0, "misaligned ptr for align={align}");
        }
        assert_eq!(arena.alloc_raw(usize::MAX, 8), Err(CodecError::ArenaOom));
        assert_eq!(arena.alloc_raw(1, 3), Err(CodecError::InvalidLayout));
        assert_eq!(arena.alloc_raw(1024, 8), Err(CodecError::ArenaOom));
    }

    #[test]
    fn asn_opt_write_flag_at_unit_enum_and_zst() {
        #[repr(u8)]
        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        enum SupportedFlag {
            Supported = 0,
        }

        // Non-ZST `#[repr(u8)]` unit enum (both `false` and `true`).
        let mut slot = core::mem::MaybeUninit::<AsnOpt<SupportedFlag>>::new(AsnOpt::None);
        // SAFETY: `slot` is aligned and writable for `AsnOpt<SupportedFlag>` with `Copy` payload.
        unsafe {
            // Fill with non-zero garbage first to ensure `write_flag_at` initializes both bytes.
            core::ptr::write_bytes(
                slot.as_mut_ptr().cast::<u8>(),
                0xAA,
                core::mem::size_of::<AsnOpt<SupportedFlag>>(),
            );
            AsnOpt::write_flag_at(slot.as_mut_ptr(), false, SupportedFlag::Supported);
            assert_eq!(slot.assume_init(), AsnOpt::None);

            core::ptr::write_bytes(
                slot.as_mut_ptr().cast::<u8>(),
                0xBB,
                core::mem::size_of::<AsnOpt<SupportedFlag>>(),
            );
            AsnOpt::write_flag_at(slot.as_mut_ptr(), true, SupportedFlag::Supported);
            assert_eq!(slot.assume_init(), AsnOpt::Some(SupportedFlag::Supported));
        }

        // ZST `()` (`OPTIONAL NULL`).
        let mut zslot = core::mem::MaybeUninit::<AsnOpt<()>>::uninit();
        // SAFETY: `zslot` is aligned and writable for `AsnOpt<()>`.
        unsafe {
            AsnOpt::write_flag_at(zslot.as_mut_ptr(), false, ());
            assert_eq!(zslot.assume_init(), AsnOpt::None);
            AsnOpt::write_flag_at(zslot.as_mut_ptr(), true, ());
            assert_eq!(zslot.assume_init(), AsnOpt::Some(()));
        }
    }

    #[test]
    fn bitreader_read_prefix_and_ext_zero_bits_fast_slow_and_eof() {
        // Test across lead bit offsets 0..63 so both inline fast path and slow refill path run.
        for lead in 0u32..64 {
            for &(pbits, rbits, ext_bit) in &[
                (1u32, 3u32, false),
                (1, 3, true),
                (2, 3, false),
                (2, 3, true),
                (11, 5, false),
                (11, 5, true),
                (40, 15, false),
                (40, 15, true),
            ] {
                let mut buf = [0u8; 32];
                let mut w = BitWriter::new(&mut buf);
                w.write_bits(0xAAAA_AAAA_AAAA_AAAAu64, lead).unwrap();
                let exp_prefix = 0x1555_5555_5555_5555u64 & ((1u64 << pbits) - 1);
                let exp_root = 0x2AAA_AAAA_AAAA_AAAAu64 & ((1u64 << rbits) - 1);
                w.write_bits(exp_prefix, pbits).unwrap();
                w.write_bit(ext_bit).unwrap();
                if !ext_bit {
                    w.write_bits(exp_root, rbits).unwrap();
                }
                w.write_bits(0b110101, 6).unwrap();
                let (out, total_bits) = w.finish_bit_len().unwrap();

                let mut r = BitReader::from_bit_slice(BitSlice::from_bytes(out, total_bits as u32));
                if lead > 0 {
                    r.read_bits(lead).unwrap();
                }
                let (got_p, got_r) = r.read_prefix_and_ext_zero_bits(pbits, rbits).unwrap();
                assert_eq!(got_p, exp_prefix);
                if ext_bit {
                    assert_eq!(got_r, None);
                } else {
                    assert_eq!(got_r, Some(exp_root));
                }
                assert_eq!(r.read_bits(6).unwrap(), 0b110101);
                assert_eq!(r.remaining_bits(), 0);
            }
        }

        // Exact-tail ext == 1 with only `prefix + 1` bits available (no room for `root_bits`):
        // must succeed with `Ok((prefix, None))` rather than spurious EOF!
        let bytes = [0b1010_0000_u8]; // 2-bit prefix `0b10`, ext_bit `1`
        let mut r = BitReader::from_bit_slice(BitSlice::from_bytes(&bytes, 3));
        assert_eq!(r.read_prefix_and_ext_zero_bits(2, 3), Ok((0b10, None)));
        assert_eq!(r.remaining_bits(), 0);

        // Truncated ext == 0 with insufficient `root_bits` must return `UnexpectedEof`.
        let bytes0 = [0b1001_0000_u8]; // only 5 bits total, needs 2 + 1 + 3 = 6 bits
        let mut r0 = BitReader::from_bit_slice(BitSlice::from_bytes(&bytes0, 5));
        assert_eq!(r0.read_prefix_and_ext_zero_bits(2, 3), Err(CodecError::UnexpectedEof));
    }

    #[test]
    fn asn_opt_write_zero_enum_flag_at_initializes_both_bytes() {
        #[repr(u8)]
        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        enum SupportedFlag {
            Supported = 0,
        }

        let mut slot = core::mem::MaybeUninit::<AsnOpt<SupportedFlag>>::uninit();
        // SAFETY: `SupportedFlag` is a 1-variant `#[repr(u8)]` enum with discriminant `0`.
        unsafe {
            core::ptr::write_bytes(slot.as_mut_ptr().cast::<u8>(), 0xFF, 2);
            AsnOpt::write_zero_enum_flag_at(slot.as_mut_ptr(), false);
            assert_eq!(slot.assume_init(), AsnOpt::None);
            assert_eq!(slot.as_ptr().cast::<[u8; 2]>().read(), [0u8, 0u8]);

            core::ptr::write_bytes(slot.as_mut_ptr().cast::<u8>(), 0xAA, 2);
            AsnOpt::write_zero_enum_flag_at(slot.as_mut_ptr(), true);
            assert_eq!(slot.assume_init(), AsnOpt::Some(SupportedFlag::Supported));
            assert_eq!(slot.as_ptr().cast::<[u8; 2]>().read(), [1u8, 0u8]);
        }
    }

    #[test]
    fn bitreader_window_refill_snapshot_commit_and_writer_flush_cold() {
        // Test across lead bit offsets 0..64, window widths, and padded/unpadded/bit-slice readers.
        let mut raw_buf = [0u8; 40];
        for (i, b) in raw_buf.iter_mut().enumerate() {
            *b = ((i as u8).wrapping_mul(73)).wrapping_add(0x1D);
        }
        for lead in [0u32, 1, 5, 7, 8, 13, 31, 55, 56, 57, 63] {
            for win_bits in [1u32, 7, 13, 28, 40, 56] {
                let mut padded = [0u8; 48];
                padded[..32].copy_from_slice(&raw_buf[..32]);

                let mut r_unp = BitReader::new(&raw_buf[..32]);
                let mut r_pad = BitReader::from_padded(PaddedSlice::from_padded(&padded, 32).unwrap());
                if lead > 0 {
                    let v1 = r_unp.read_bits(lead).unwrap();
                    let v2 = r_pad.read_bits(lead).unwrap();
                    assert_eq!(v1, v2);
                }

                for r in [&mut r_unp, &mut r_pad] {
                    r.refill_for_window(win_bits);
                    let (mut buf, left_u) = r.snapshot_window();
                    assert!(left_u >= win_bits, "lead={lead} win_bits={win_bits} left={left_u}");
                    let got = buf >> (64 - win_bits);
                    buf <<= win_bits;
                    r.commit_window(buf, left_u - win_bits);
                    // Verify zero bits below `bits_left`.
                    let (cb, cl) = r.snapshot_window();
                    if cl == 0 {
                        assert_eq!(cb, 0);
                    } else if cl < 64 {
                        assert_eq!(cb & ((1u64 << (64 - cl)) - 1), 0);
                    }
                    // Compare against reference `BitReader` at exact same position.
                    let mut check = BitReader::new(&raw_buf[..32]);
                    if lead > 0 {
                        check.read_bits(lead).unwrap();
                    }
                    assert_eq!(got, check.read_bits(win_bits).unwrap());
                    assert_eq!(r.read_bits(11).unwrap(), check.read_bits(11).unwrap());
                }
            }
        }

        // Exact EOF & short non-byte-aligned BitSlice boundaries (1..=65 bits).
        for total_bits in 1u32..=65 {
            let byte_len = (total_bits as usize).div_ceil(8);
            let mut r = BitReader::from_bit_slice(BitSlice::from_bytes(&raw_buf[..byte_len], total_bits));
            r.refill_for_window(56);
            let (mut buf, left_u) = r.snapshot_window();
            let expect_avail = total_bits.min(64);
            assert!(left_u >= total_bits.min(56) && left_u <= expect_avail);
            // If `total_bits <= 56`, all bits must be loaded and zero-padded below `left_u`.
            if total_bits <= 56 {
                assert_eq!(left_u, total_bits);
                if left_u < 64 {
                    assert_eq!(buf & ((1u64 << (64 - left_u)) - 1), 0);
                }
                let val = buf >> (64 - total_bits);
                buf <<= total_bits;
                r.commit_window(buf, 0);
                assert_eq!(r.remaining_bits(), 0);
                let mut ref_r = BitReader::from_bit_slice(BitSlice::from_bytes(&raw_buf[..byte_len], total_bits));
                assert_eq!(val, ref_r.read_bits(total_bits).unwrap());
            }
        }

        // `BitWriter::write_bits_flush_cold` parity against `write_bits` + tight buffer error.
        for lead in [0u32, 3, 7, 19, 57, 63] {
            for n in [1u32, 7, 28, 35, 56, 63, 64] {
                let val = 0xDEAD_BEEF_CAFE_BABEu64;
                let mut b1 = [0u8; 24];
                let mut b2 = [0u8; 24];
                let mut w1 = BitWriter::new(&mut b1);
                let mut w2 = BitWriter::new(&mut b2);
                w1.write_bits(0x5555_5555_5555_5555, lead).unwrap();
                w2.write_bits(0x5555_5555_5555_5555, lead).unwrap();
                w1.write_bits(val, n).unwrap();
                w2.write_bits_flush_cold(val, n).unwrap();
                assert_eq!(w1.finish_bit_len().unwrap(), w2.finish_bit_len().unwrap());
            }
        }
        let mut tiny = [0u8; 4];
        let mut wt = BitWriter::new(&mut tiny);
        wt.write_bits_flush_cold(0xFFFF_FFFF, 32).unwrap();
        assert_eq!(wt.write_bits_flush_cold(1, 33), Err(CodecError::BufferTooSmall));
    }

    #[test]
    fn bitreader_remaining_bits_in_window_tracks_positive_zero_and_negative_left() {
        let data = [0xA5u8; 12];
        let mut r = BitReader::new(&data);
        r.refill_for_window(32);
        let (_buf, left_u) = r.snapshot_window();
        assert_eq!(left_u, 64);
        assert_eq!(r.remaining_bits_in_window(left_u as i32), 96);
        assert_eq!(r.remaining_bits_in_window((left_u as i32) - 10), 86);
        assert_eq!(r.remaining_bits_in_window(0), 32);
        assert_eq!(r.remaining_bits_in_window(-7), 32);

        // Non-byte-multiple BitSlice near EOF: unloaded tail is 0, negative left clamps to 0.
        let mut r_sub = BitReader::from_bit_slice(BitSlice::from_bytes(&data[..3], 19));
        r_sub.refill_for_window(19);
        let (_b2, l2) = r_sub.snapshot_window();
        assert_eq!(l2, 19);
        assert_eq!(r_sub.remaining_bits_in_window(19), 19);
        assert_eq!(r_sub.remaining_bits_in_window(5), 5);
        assert_eq!(r_sub.remaining_bits_in_window(0), 0);
        assert_eq!(r_sub.remaining_bits_in_window(-12), 0);
    }
}


