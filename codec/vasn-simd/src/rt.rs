//! Zero-allocation `#![no_std]` runtime primitives for `vasn` production codecs.
//!
//! Provides:
//! - [`CodecError`]: canonical error enum for APER/UPER codecs and SIMD kernels.
//! - [`BumpArena`]: O(1) linear bump allocator over a caller-owned backing buffer (`&'buf mut [u8]`).
//! - [`FixedVec`]: `#[repr(C)]` user-capped inline fixed-capacity vector (`CAP <= u16::MAX`).
//! - [`AsnOpt`]: `#[repr(C)]` optional field wrapper for table-mode `offset_of!` table-driven codecs.
//! - [`BitSlice`]: `#[repr(C)]` zero-copy borrowed bit slice.
//! - [`OpenTypeLenPredictor`]: 128-byte (1024-entry, 1-bit) adaptive Open Type length predictor.

use core::fmt;
use core::marker::PhantomData;
use core::mem::{self, MaybeUninit};
use core::ptr;
use core::slice;

/// Canonical error type for `vasn` SIMD operators and APER/UPER codecs.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// Input bitstream ended before the required bits or bytes could be read.
    UnexpectedEof,
    /// Output buffer does not have enough remaining capacity.
    BufferTooSmall,
    /// [`BumpArena`] backing storage has insufficient space for the requested allocation.
    ArenaOom,
    /// [`FixedVec`] or bounded container capacity was exceeded.
    CapacityExceeded,
    /// Value, width, or constraint parameter violates ITU-T X.691 or operator preconditions.
    InvalidConstraint,
    /// Information Object Class lookup failed for a non-extensible object set.
    UnknownNonExtensibleKey,
    /// Decoded `CHOICE` index is outside the valid alternative range.
    InvalidChoiceIndex,
    /// Decoded `ENUMERATED` index is outside the valid enumeration range.
    InvalidEnumIndex,
    /// Restricted character string contains a byte/codepoint outside its permitted alphabet.
    InvalidCharacter,
    /// X.691 §11.9.3.8 length determinant fragmentation sequence is malformed.
    InvalidFragmentation,
    /// Maximum recursion/nesting depth exceeded during decode or encode.
    DepthExceeded,
    /// Alignment, offset, or memory layout invariant was violated.
    InvalidLayout,
    /// A `PRESENCE mandatory` 3GPP ProtocolIE was omitted from a flattened container.
    MissingMandatoryIe,
    /// A 3GPP ProtocolIE-ID appeared more than once inside the same flattened container.
    DuplicateIe,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::UnexpectedEof => "unexpected end of input bitstream",
            Self::BufferTooSmall => "output buffer too small",
            Self::ArenaOom => "bump arena out of memory",
            Self::CapacityExceeded => "fixed container capacity exceeded",
            Self::InvalidConstraint => "invalid ASN.1 constraint or bit width",
            Self::UnknownNonExtensibleKey => "unknown non-extensible IOC key",
            Self::InvalidChoiceIndex => "invalid CHOICE alternative index",
            Self::InvalidEnumIndex => "invalid ENUMERATED index",
            Self::InvalidCharacter => "invalid character for restricted string type",
            Self::InvalidFragmentation => "malformed X.691 length fragmentation",
            Self::DepthExceeded => "maximum nesting depth exceeded",
            Self::InvalidLayout => "invalid alignment or memory layout",
            Self::MissingMandatoryIe => "missing mandatory 3GPP ProtocolIE",
            Self::DuplicateIe => "duplicate 3GPP ProtocolIE-ID in container",
        };
        f.write_str(msg)
    }
}

impl core::error::Error for CodecError {}

/// O(1) linear bump allocator over a caller-owned `'buf` byte slice.
///
/// Designed for `Copy` / non-`Drop` or arena-scoped decoded ASN.1 structures (`AGENTS.md §4.1`).
/// Allocations are never individually freed and destructors of arena-allocated values are NOT
/// automatically run when the `BumpArena` is dropped.
///
/// # Soundness & Reuse
/// Because allocation methods return references tied to `'buf` (allowing decoded PDUs to outlive
/// a local `&mut BumpArena<'buf>` borrow across multiple sequential allocations), reusing the same
/// backing buffer safely between packets should be done by constructing a fresh
/// `BumpArena::new(&mut backing)` once the previous decoded PDU is dropped. If reusing an existing
/// `BumpArena` handle directly, call [`BumpArena::reset`] (which is `unsafe` because the caller
/// must guarantee no previously allocated `'buf` references remain live).
#[derive(Debug)]
pub struct BumpArena<'buf> {
    /// Base pointer derived once from the `'buf` backing slice so subsequent `&mut self` calls do
    /// not re-assert unique access over already-handed-out disjoint sub-slices.
    base: *mut u8,
    cap: usize,
    offset: usize,
    _marker: PhantomData<&'buf mut [u8]>,
}

// SAFETY: `BumpArena<'buf>` exclusively owns the backing `&'buf mut [u8]` slice (`u8` is `Send`),
// and has no interior mutability; transferring ownership across threads is safe.
unsafe impl Send for BumpArena<'_> {}

impl<'buf> BumpArena<'buf> {
    /// Creates a new `BumpArena` backed by `buf`.
    #[inline]
    pub fn new(buf: &'buf mut [u8]) -> Self {
        Self {
            base: buf.as_mut_ptr(),
            cap: buf.len(),
            offset: 0,
            _marker: PhantomData,
        }
    }

    /// Resets the bump cursor to zero so the backing buffer can be reused in O(1).
    ///
    /// # Safety
    /// All references (`&'buf T`, `&'buf mut T`, `&'buf [T]`, `&'buf mut [T]`) and raw pointers
    /// previously returned by this `BumpArena` MUST NOT be accessed after calling `reset()`.
    /// For a 100% safe O(1) reset between packets, drop the `BumpArena` (and decoded PDU) and
    /// create a new `BumpArena::new(&mut backing)`.
    #[inline]
    pub unsafe fn reset(&mut self) {
        self.offset = 0;
    }

    /// Returns the total backing buffer capacity in bytes.
    #[inline]
    pub const fn capacity(&self) -> usize {
        self.cap
    }

    /// Returns the number of bytes currently consumed from the backing buffer.
    #[inline]
    pub const fn used(&self) -> usize {
        self.offset
    }

    /// Returns the number of unallocated bytes remaining in the backing buffer.
    #[inline]
    pub const fn remaining(&self) -> usize {
        self.cap - self.offset
    }

    /// Allocates `size` raw bytes aligned to `align` (must be a power of two).
    ///
    /// Intended for table-mode `#[repr(C)]` table-driven engines that write fields by byte offset.
    #[inline]
    pub fn alloc_raw(&mut self, size: usize, align: usize) -> Result<*mut u8, CodecError> {
        if !align.is_power_of_two() {
            return Err(CodecError::InvalidLayout);
        }
        if size == 0 {
            return Ok(ptr::without_provenance_mut(align));
        }
        // Invariant: `self.offset <= self.cap` within one valid allocation (`<= isize::MAX`),
        // so `base_addr + offset` cannot wrap the address space.
        let cur_addr = (self.base as usize).wrapping_add(self.offset);
        let pad = cur_addr.wrapping_neg() & (align - 1);
        let avail = self.cap - self.offset;
        let need = size.checked_add(pad).ok_or(CodecError::ArenaOom)?;
        if need > avail {
            return Err(CodecError::ArenaOom);
        }
        let start = self.offset + pad;
        self.offset += need;
        // SAFETY: `pad <= need <= avail = self.cap - self.offset`, so
        // `start = old_offset + pad <= old_offset + need <= self.cap` with zero overflow, and
        // `self.base` points to a single valid allocation of `self.cap` bytes derived from
        // `&'buf mut [u8]`. Therefore `self.base.add(start)` is in-bounds, aligned to `align`,
        // and disjoint from all prior allocations.
        Ok(unsafe { self.base.add(start) })
    }

    /// Allocates an uninitialized byte slice of `len` bytes aligned to `align` and zero-fills it.
    #[inline]
    pub fn alloc_bytes(&mut self, len: usize, align: usize) -> Result<&'buf mut [u8], CodecError> {
        if !align.is_power_of_two() {
            return Err(CodecError::InvalidLayout);
        }
        if len == 0 {
            return Ok(&mut []);
        }
        let ptr = self.alloc_raw(len, align)?;
        // SAFETY: `alloc_raw` returned a non-null, properly aligned, disjoint region of `len`
        // writable bytes within the `'buf` backing slice. Zeroing initializes every `u8`.
        unsafe {
            ptr::write_bytes(ptr, 0, len);
            Ok(slice::from_raw_parts_mut(ptr, len))
        }
    }

    /// Allocates `len` uninitialized bytes aligned to `align` without zero-filling.
    ///
    /// Callers must initialize every byte before converting to `&[u8]` or `&mut [u8]`.
    #[inline]
    pub fn alloc_uninit_bytes(
        &mut self,
        len: usize,
        align: usize,
    ) -> Result<&'buf mut [MaybeUninit<u8>], CodecError> {
        if !align.is_power_of_two() {
            return Err(CodecError::InvalidLayout);
        }
        if len == 0 {
            return Ok(&mut []);
        }
        let ptr = self.alloc_raw(len, align)?.cast::<MaybeUninit<u8>>();
        // SAFETY: `alloc_raw` returned a non-null, properly aligned, disjoint region of `len`
        // writable bytes within the `'buf` backing slice. `MaybeUninit<u8>` requires no
        // initialization and has identical size and alignment to `u8`.
        Ok(unsafe { slice::from_raw_parts_mut(ptr, len) })
    }

    /// Allocates properly aligned uninitialized storage for a single `T` in the arena and returns
    /// a raw mutable pointer to it (handling zero-sized types via `NonNull::dangling()`).
    #[inline]
    pub fn alloc_uninit_ptr<T>(&mut self) -> Result<*mut T, CodecError> {
        let size = mem::size_of::<T>();
        if size == 0 {
            return Ok(ptr::NonNull::<T>::dangling().as_ptr());
        }
        Ok(self.alloc_raw(size, mem::align_of::<T>())?.cast::<T>())
    }

    /// Allocates a single value of type `T` in the arena and returns a mutable reference to it.
    ///
    /// Note: `T::drop` will NOT be run automatically when the arena is dropped or reset.
    #[inline]
    pub fn alloc_one<T>(&mut self, val: T) -> Result<&'buf mut T, CodecError> {
        let raw = self.alloc_uninit_ptr::<T>()?;
        // SAFETY: `raw` is properly aligned for `T`, points to `size_of::<T>()` disjoint writable
        // bytes valid for `'buf` (or `dangling()` when ZST), and we initialize it via `ptr::write`.
        unsafe {
            raw.write(val);
            Ok(&mut *raw)
        }
    }

    /// Allocates a slice in the arena by copying elements from `src`.
    #[inline]
    pub fn alloc_slice_copy<T: Copy>(&mut self, src: &[T]) -> Result<&'buf mut [T], CodecError> {
        if src.is_empty() {
            return Ok(&mut []);
        }
        let size = src
            .len()
            .checked_mul(mem::size_of::<T>())
            .ok_or(CodecError::ArenaOom)?;
        let align = mem::align_of::<T>();
        if size == 0 {
            let ptr = ptr::NonNull::<T>::dangling().as_ptr();
            // SAFETY: `T` is a `Copy` ZST; a slice of `src.len()` elements at `dangling()` is valid.
            return Ok(unsafe { slice::from_raw_parts_mut(ptr, src.len()) });
        }
        let raw = self.alloc_raw(size, align)?.cast::<T>();
        // SAFETY: `raw` is aligned to `align_of::<T>()`, points to `src.len()` disjoint writable
        // elements valid for `'buf`, and `src` cannot overlap the newly bumped region.
        unsafe {
            ptr::copy_nonoverlapping(src.as_ptr(), raw, src.len());
            Ok(slice::from_raw_parts_mut(raw, src.len()))
        }
    }

    /// Allocates `byte_len` (`0..=8`) bytes in the arena initialized with the top `byte_len`
    /// big-endian bytes of `word_msb` (byte 0 = bits `56..64`, byte 1 = bits `48..56`, ...),
    /// using a direct register store with zero stack staging and zero `memcpy` PLT calls.
    ///
    /// - Returns `Ok(&[])` without advancing the arena when `byte_len == 0`.
    /// - Returns [`CodecError::InvalidConstraint`] when `byte_len > 8`.
    /// - Returns [`CodecError::ArenaOom`] when `self.remaining() < byte_len`.
    #[inline]
    pub fn alloc_short_be_u64(
        &mut self,
        word_msb: u64,
        byte_len: usize,
    ) -> Result<&'buf [u8], CodecError> {
        if byte_len == 0 {
            return Ok(&[]);
        }
        if byte_len > 8 {
            return Err(CodecError::InvalidConstraint);
        }
        let avail = self.cap - self.offset;
        if avail >= 8 {
            // SAFETY: `self.offset + 8 <= self.cap` guarantees 8 uniquely owned writable bytes in
            // the unallocated arena tail `[self.offset..self.cap)`, strictly disjoint from every
            // previously returned slice `[0..self.offset)`. Advancing `self.offset` by `byte_len`
            // keeps any trailing `8 - byte_len` slack bytes inside the unallocated tail and returns
            // a fully initialized `&'buf [u8]` spanning `[old_offset..old_offset + byte_len)`.
            unsafe {
                let dst = self.base.add(self.offset);
                dst.cast::<u64>().write_unaligned(word_msb.to_be());
                self.offset += byte_len;
                return Ok(slice::from_raw_parts(dst.cast_const(), byte_len));
            }
        }
        self.alloc_short_be_u64_tail_cold(word_msb, byte_len)
    }

    /// Cold exact-tail fallback for [`Self::alloc_short_be_u64`] when `self.remaining() < 8`.
    #[cold]
    #[inline(never)]
    fn alloc_short_be_u64_tail_cold(
        &mut self,
        word_msb: u64,
        byte_len: usize,
    ) -> Result<&'buf [u8], CodecError> {
        debug_assert!((1..=8).contains(&byte_len));
        let avail = self.cap - self.offset;
        if byte_len > avail {
            return Err(CodecError::ArenaOom);
        }
        // SAFETY: `1 <= byte_len <= avail < 8` proves `[self.offset..self.offset + byte_len)` lies
        // strictly within the unallocated arena tail `[self.offset..self.cap)`, disjoint from all
        // previously returned slices. Since `byte_len` is in `1..=7`, `shift = 64 - byte_len * 8`
        // is strictly in `8..=56` (`< 64`), and every overlapping 1/2/4-byte big-endian unaligned
        // store writes strictly within `[0..byte_len)` without over-writing past `byte_len`.
        unsafe {
            let dst = self.base.add(self.offset);
            let shift = 64 - (byte_len as u32) * 8;
            if byte_len >= 4 {
                let hi = ((word_msb >> 32) as u32).to_be();
                let lo = ((word_msb >> shift) as u32).to_be();
                dst.cast::<u32>().write_unaligned(hi);
                dst.add(byte_len - 4).cast::<u32>().write_unaligned(lo);
            } else if byte_len >= 2 {
                let hi = ((word_msb >> 48) as u16).to_be();
                let lo = (word_msb >> shift) as u8;
                dst.cast::<u16>().write_unaligned(hi);
                dst.add(byte_len - 1).write(lo);
            } else {
                dst.write((word_msb >> 56) as u8);
            }
            self.offset += byte_len;
            Ok(slice::from_raw_parts(dst.cast_const(), byte_len))
        }
    }

    /// Allocates a slice of `len` elements initialized by calling `f(index)` for `0..len`.
    ///
    /// If `f` returns `Err(e)` or panics on element `i`, all previously initialized elements
    /// `0..i` are properly dropped and the arena offset is rolled back to its pre-call value.
    pub fn alloc_slice_with<T, F>(
        &mut self,
        len: usize,
        mut f: F,
    ) -> Result<&'buf mut [T], CodecError>
    where
        F: FnMut(usize) -> Result<T, CodecError>,
    {
        if len == 0 {
            return Ok(&mut []);
        }
        let saved_offset = self.offset;
        let elem_size = mem::size_of::<T>();
        let total_size = len.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;
        let raw = if total_size == 0 {
            ptr::NonNull::<T>::dangling().as_ptr()
        } else {
            self.alloc_raw(total_size, mem::align_of::<T>())?.cast::<T>()
        };

        struct RollbackGuard<'a, 'buf, T> {
            arena: &'a mut BumpArena<'buf>,
            saved_offset: usize,
            ptr: *mut T,
            initialized: usize,
        }

        impl<T> Drop for RollbackGuard<'_, '_, T> {
            fn drop(&mut self) {
                // SAFETY: Elements `0..self.initialized` were initialized via `ptr::write` and
                // have not been exposed to the caller yet.
                unsafe {
                    let slice_ptr = ptr::slice_from_raw_parts_mut(self.ptr, self.initialized);
                    ptr::drop_in_place(slice_ptr);
                }
                self.arena.offset = self.saved_offset;
            }
        }

        let mut guard = RollbackGuard {
            arena: self,
            saved_offset,
            ptr: raw,
            initialized: 0,
        };

        for i in 0..len {
            let val = f(i)?;
            // SAFETY: `i < len`, so `guard.ptr.add(i)` is within the freshly reserved allocation
            // (or a dangling aligned ZST pointer when `size_of::<T>() == 0`).
            unsafe {
                guard.ptr.add(i).write(val);
            }
            guard.initialized = i + 1;
        }

        mem::forget(guard);
        // SAFETY: All `len` elements at `raw` have been initialized and belong exclusively to `'buf`.
        Ok(unsafe { slice::from_raw_parts_mut(raw, len) })
    }
}

/// `#[repr(C)]` user-capped inline fixed-capacity vector (`AGENTS.md §4.1` `StaticCap`).
///
/// Stores up to `CAP` elements inline with a compact `u16` length prefix (`CAP <= u16::MAX`).
#[repr(C)]
pub struct FixedVec<T, const CAP: usize> {
    len: u16,
    data: [MaybeUninit<T>; CAP],
}

impl<T, const CAP: usize> FixedVec<T, CAP> {
    /// Compile-time invariant ensuring `CAP` fits in the `u16` length field.
    const CAP_VALID: () = assert!(
        CAP <= u16::MAX as usize,
        "FixedVec CAP must be <= u16::MAX"
    );

    /// Byte offset of the `len: u16` field inside `FixedVec<T, CAP>`.
    pub const LEN_OFFSET: usize = mem::offset_of!(Self, len);

    /// Byte offset of the inline `data` array inside `FixedVec<T, CAP>`.
    pub const DATA_OFFSET: usize = mem::offset_of!(Self, data);

    /// Creates an empty `FixedVec`.
    #[inline]
    pub const fn new() -> Self {
        let () = Self::CAP_VALID;
        Self {
            len: 0,
            data: [const { MaybeUninit::uninit() }; CAP],
        }
    }

    /// Returns the number of initialized elements.
    #[inline]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Returns `true` if the vector contains zero elements.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the fixed maximum capacity `CAP`.
    #[inline]
    pub const fn capacity(&self) -> usize {
        CAP
    }

    /// Appends `val` to the vector, returning [`CodecError::CapacityExceeded`] if full.
    #[inline]
    pub fn push(&mut self, val: T) -> Result<(), CodecError> {
        let idx = self.len as usize;
        if idx >= CAP {
            return Err(CodecError::CapacityExceeded);
        }
        self.data[idx].write(val);
        self.len = (idx + 1) as u16;
        Ok(())
    }

    /// Removes and returns the last element, or `None` if empty.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        let idx = self.len as usize;
        // SAFETY: `idx` was `< old_len`, so `self.data[idx]` is initialized and we decremented
        // `self.len` before reading it out, preventing any double-drop.
        Some(unsafe { self.data[idx].assume_init_read() })
    }

    /// Returns a shared slice of the initialized elements.
    #[inline]
    pub fn as_slice(&self) -> &[T] {
        let len = self.len as usize;
        // SAFETY: Elements `0..len` are initialized and `MaybeUninit<T>` is `#[repr(transparent)]`.
        unsafe { slice::from_raw_parts(self.data.as_ptr().cast::<T>(), len) }
    }

    /// Returns a mutable slice of the initialized elements.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        let len = self.len as usize;
        // SAFETY: Elements `0..len` are initialized and `MaybeUninit<T>` is `#[repr(transparent)]`.
        unsafe { slice::from_raw_parts_mut(self.data.as_mut_ptr().cast::<T>(), len) }
    }

    /// Drops all initialized elements and resets `len` to zero.
    #[inline]
    pub fn clear(&mut self) {
        let old_len = self.len as usize;
        // Set `len = 0` before dropping so a panic in `T::drop` cannot cause a double-drop.
        self.len = 0;
        if old_len > 0 {
            // SAFETY: Elements `0..old_len` were initialized and are now logically unowned by `self`.
            unsafe {
                let slice_ptr = ptr::slice_from_raw_parts_mut(
                    self.data.as_mut_ptr().cast::<T>(),
                    old_len,
                );
                ptr::drop_in_place(slice_ptr);
            }
        }
    }

    /// Initializes an uninitialized `FixedVec<T, CAP>` slot as empty (`len = 0`) without touching
    /// the inline `data` buffer.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `FixedVec<T, CAP>`, and must not
    /// currently hold an initialized `FixedVec` whose elements need dropping.
    #[inline(always)]
    pub unsafe fn write_empty_at(slot: *mut Self) {
        let () = Self::CAP_VALID;
        // SAFETY: Caller guarantees `slot` is valid and aligned; `LEN_OFFSET` is `0` (`len: u16`).
        unsafe {
            slot.cast::<u8>().add(Self::LEN_OFFSET).cast::<u16>().write(0);
        }
    }

    /// Returns a raw pointer to inline element slot `idx` inside `slot`.
    ///
    /// # Safety
    /// `slot` must point to allocated storage for `FixedVec<T, CAP>` and `idx < CAP`.
    #[inline(always)]
    pub unsafe fn elem_ptr_at(slot: *mut Self, idx: usize) -> *mut T {
        debug_assert!(idx < CAP);
        // SAFETY: Caller guarantees `slot` is valid for `FixedVec<T, CAP>` and `idx < CAP`.
        unsafe {
            slot.cast::<u8>()
                .add(Self::DATA_OFFSET)
                .cast::<T>()
                .add(idx)
        }
    }

    /// Updates the length header at `slot` to `len`.
    ///
    /// # Safety
    /// `slot` must be valid for writes, `len as usize <= CAP`, and elements `0..len` must already
    /// be initialized.
    #[inline(always)]
    pub unsafe fn set_len_at(slot: *mut Self, len: u16) {
        debug_assert!((len as usize) <= CAP);
        // SAFETY: Caller guarantees `slot` is valid and elements `0..len` are initialized.
        unsafe {
            slot.cast::<u8>().add(Self::LEN_OFFSET).cast::<u16>().write(len);
        }
    }
}

impl<T, const CAP: usize> Drop for FixedVec<T, CAP> {
    #[inline]
    fn drop(&mut self) {
        self.clear();
    }
}

impl<T, const CAP: usize> Default for FixedVec<T, CAP> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone, const CAP: usize> Clone for FixedVec<T, CAP> {
    fn clone(&self) -> Self {
        let mut out = Self::new();
        for item in self.as_slice() {
            // Infallible because `self.len() <= CAP`.
            let _ = out.push(item.clone());
        }
        out
    }
}

impl<T: PartialEq, const CAP: usize> PartialEq for FixedVec<T, CAP> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Eq, const CAP: usize> Eq for FixedVec<T, CAP> {}

impl<T: fmt::Debug, const CAP: usize> fmt::Debug for FixedVec<T, CAP> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

impl<T, const CAP: usize> AsRef<[T]> for FixedVec<T, CAP> {
    #[inline]
    fn as_ref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T, const CAP: usize> AsMut<[T]> for FixedVec<T, CAP> {
    #[inline]
    fn as_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

/// `#[repr(C, u8)]` optional value container for `#[repr(C)]` `SEQUENCE`/`SET` structs.
///
/// Unlike Rust's `Option<T>`, `AsnOpt<T>` guarantees a stable, predictable C layout (RFC 2195)
/// where [`AsnOpt::PRESENT_OFFSET`] (`0`) holds the `0u8`/`1u8` discriminant and
/// [`AsnOpt::VALUE_OFFSET`] (`core::mem::align_of::<T>()`) holds the `T` payload, with zero
/// custom `Drop` glue (`core::mem::needs_drop::<AsnOpt<T>>() == core::mem::needs_drop::<T>()`).
///
/// This enables both table-driven offset codecs and unrolled `__decode_into` codecs to write
/// absent fields as a single 1-byte `0u8` store and decode present payloads directly in-place
/// with zero intermediate stack copies.
#[repr(C, u8)]
pub enum AsnOpt<T> {
    /// Absent value (`0u8` discriminant at offset 0).
    None = 0,
    /// Present value (`1u8` discriminant at offset 0, payload `T` at offset `align_of::<T>()`).
    Some(T) = 1,
}

impl<T> AsnOpt<T> {
    /// Byte offset of the `u8` discriminant (`0 = None`, `1 = Some`) inside `AsnOpt<T>`.
    pub const PRESENT_OFFSET: usize = 0;

    /// Byte offset of the `T` payload inside `AsnOpt<T>` (RFC 2195 `#[repr(C, u8)]` layout).
    pub const VALUE_OFFSET: usize = mem::align_of::<T>();

    /// Creates an absent (`None`) value.
    #[inline]
    pub const fn none() -> Self {
        Self::None
    }

    /// Creates a present (`Some(v)`) value.
    #[inline]
    pub const fn some(v: T) -> Self {
        Self::Some(v)
    }

    /// Returns `true` if a value is present.
    #[inline]
    pub const fn is_some(&self) -> bool {
        matches!(self, Self::Some(_))
    }

    /// Returns `true` if no value is present.
    #[inline]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Borrows the inner value if present.
    #[inline]
    pub const fn as_ref(&self) -> Option<&T> {
        match self {
            Self::Some(v) => Some(v),
            Self::None => None,
        }
    }

    /// Mutably borrows the inner value if present.
    #[inline]
    pub fn as_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Some(v) => Some(v),
            Self::None => None,
        }
    }

    /// Copies the inner value if present.
    #[inline]
    pub const fn get(&self) -> Option<T>
    where
        T: Copy,
    {
        match *self {
            Self::Some(v) => Some(v),
            Self::None => None,
        }
    }

    /// Consumes `self` and converts it into a standard `Option<T>`.
    #[inline]
    pub fn into_option(self) -> Option<T> {
        match self {
            Self::Some(v) => Some(v),
            Self::None => None,
        }
    }

    /// Sets the value to `Some(v)`, dropping any previously stored value.
    #[inline]
    pub fn set(&mut self, v: T) {
        *self = Self::Some(v);
    }

    /// Clears the value to `None`, dropping the inner value if present.
    #[inline]
    pub fn clear(&mut self) {
        *self = Self::None;
    }

    /// Initializes an uninitialized `AsnOpt<T>` slot as `AsnOpt::None` via a single 1-byte store
    /// at offset 0 without touching the payload bytes.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `AsnOpt<T>`, and must not
    /// currently hold an initialized `AsnOpt::Some(v)` whose payload needs dropping.
    #[inline(always)]
    pub unsafe fn write_none_at(slot: *mut Self) {
        // SAFETY: `AsnOpt<T>` is `#[repr(C, u8)]` with `None = 0` at `PRESENT_OFFSET == 0`.
        unsafe {
            slot.cast::<u8>().add(Self::PRESENT_OFFSET).write(0u8);
        }
    }

    /// Returns a raw pointer to the aligned `T` payload slot inside `AsnOpt<T>`.
    ///
    /// After initializing the payload through the returned pointer, call [`Self::mark_some_at`]
    /// to commit the `1u8` discriminant.
    ///
    /// # Safety
    /// `slot` must point to allocated, properly aligned storage for `AsnOpt<T>`.
    #[inline(always)]
    pub unsafe fn some_payload_ptr(slot: *mut Self) -> *mut T {
        // SAFETY: By RFC 2195 (`#[repr(C, u8)]`), `Some(T)` payload starts at
        // `VALUE_OFFSET == align_of::<T>()` within `size_of::<AsnOpt<T>>()`.
        unsafe { slot.cast::<u8>().add(Self::VALUE_OFFSET).cast::<T>() }
    }

    /// Commits the `1u8` (`Some`) discriminant at `slot` after its payload has been initialized
    /// through [`Self::some_payload_ptr`].
    ///
    /// # Safety
    /// `slot` must be valid for writes and the `T` payload at `Self::some_payload_ptr(slot)` must
    /// already be fully initialized.
    #[inline(always)]
    pub unsafe fn mark_some_at(slot: *mut Self) {
        // SAFETY: Caller initialized the payload at `VALUE_OFFSET`; writing `1u8` at offset 0
        // completes an initialized `#[repr(C, u8)]` `AsnOpt::Some(T)`.
        unsafe {
            slot.cast::<u8>().add(Self::PRESENT_OFFSET).write(1u8);
        }
    }

    /// Initializes `slot` as `AsnOpt::Some(val)` directly in-place without constructing an
    /// intermediate `AsnOpt<T>` temporary on the stack.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `AsnOpt<T>`, and must not
    /// currently hold an initialized `AsnOpt::Some(_)` whose payload needs dropping.
    #[inline(always)]
    pub unsafe fn write_some_at(slot: *mut Self, val: T) {
        // SAFETY: Writes `val` at `VALUE_OFFSET` and commits discriminant `1u8` at offset 0.
        unsafe {
            Self::some_payload_ptr(slot).write(val);
            Self::mark_some_at(slot);
        }
    }

    /// Initializes an uninitialized `AsnOpt<T>` slot branchlessly by writing `val` at
    /// `VALUE_OFFSET` (for non-ZST `T`) and `present as u8` at `PRESENT_OFFSET`.
    ///
    /// Intended for zero-wire-bit optional fields (`OPTIONAL NULL`, single-variant
    /// `OPTIONAL ENUMERATED { supported }`) where `val` is a trivial constant `Copy` value,
    /// collapsing `if present { write_some_at } else { write_none_at }` into a single branchless
    /// store (16-bit for `#[repr(u8)]` unit enums, 8-bit for `()`).
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `AsnOpt<T>`, and must not
    /// currently hold an initialized `AsnOpt::Some(_)` whose payload needs dropping.
    #[inline(always)]
    pub unsafe fn write_flag_at(slot: *mut Self, present: bool, val: T)
    where
        T: Copy,
    {
        // SAFETY: `AsnOpt<T>` is `#[repr(C, u8)]` (RFC 2195): when `size_of::<T>() > 0`,
        // `VALUE_OFFSET == align_of::<T>()` lies strictly within `size_of::<Self>()`, and
        // `T: Copy` has zero drop glue when `present == false` (inactive payload bytes).
        // Writing `present as u8` (`0` or `1`) at `PRESENT_OFFSET == 0` commits a valid
        // `AsnOpt::None` or `AsnOpt::Some(val)`.
        unsafe {
            if mem::size_of::<T>() > 0 {
                Self::some_payload_ptr(slot).write(val);
            }
            slot.cast::<u8>()
                .add(Self::PRESENT_OFFSET)
                .write(present as u8);
        }
    }
}

impl<T: Copy> Copy for AsnOpt<T> {}

impl<T> Default for AsnOpt<T> {
    #[inline]
    fn default() -> Self {
        Self::None
    }
}

impl<T> From<Option<T>> for AsnOpt<T> {
    #[inline]
    fn from(opt: Option<T>) -> Self {
        match opt {
            Some(v) => Self::Some(v),
            None => Self::None,
        }
    }
}

impl<T> From<AsnOpt<T>> for Option<T> {
    #[inline]
    fn from(opt: AsnOpt<T>) -> Self {
        opt.into_option()
    }
}

impl<T: Clone> Clone for AsnOpt<T> {
    #[inline]
    fn clone(&self) -> Self {
        match self {
            Self::Some(v) => Self::Some(v.clone()),
            Self::None => Self::None,
        }
    }
}

impl<T: PartialEq> PartialEq for AsnOpt<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_ref() == other.as_ref()
    }
}

impl<T: Eq> Eq for AsnOpt<T> {}

impl<T: fmt::Debug> fmt::Debug for AsnOpt<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_ref().fmt(f)
    }
}

/// `#[repr(C)]` zero-copy borrowed MSB-first bit slice.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BitSlice<'a> {
    /// Backing byte slice holding bits in MSB-first order (bit 0 = MSB of `bytes[0]`).
    pub bytes: &'a [u8],
    /// Exact number of valid bits in `bytes`.
    pub bit_len: u32,
}

impl<'a> BitSlice<'a> {
    /// Returns an empty `BitSlice`.
    #[inline]
    pub const fn empty() -> Self {
        Self {
            bytes: &[],
            bit_len: 0,
        }
    }

    /// Constructs a `BitSlice` from `bytes` and `bit_len`.
    ///
    /// # Panics
    /// Panics if `bit_len as usize > bytes.len().saturating_mul(8)`.
    #[inline]
    pub const fn from_bytes(bytes: &'a [u8], bit_len: u32) -> Self {
        assert!(
            (bit_len as usize) <= bytes.len().saturating_mul(8),
            "BitSlice bit_len exceeds backing byte slice length"
        );
        Self { bytes, bit_len }
    }

    /// Fallible constructor validating that `bytes` contains at least `bit_len` bits.
    #[inline]
    pub const fn try_from_bytes(bytes: &'a [u8], bit_len: u32) -> Result<Self, CodecError> {
        if (bit_len as usize) > bytes.len().saturating_mul(8) {
            return Err(CodecError::UnexpectedEof);
        }
        Ok(Self { bytes, bit_len })
    }

    /// Returns the MSB-first bit at `idx`, or `false` if `idx >= self.bit_len as usize` or if
    /// `idx` exceeds the backing `bytes` slice.
    #[inline]
    pub fn get_bit(&self, idx: usize) -> bool {
        if idx >= self.bit_len as usize {
            return false;
        }
        match self.bytes.get(idx >> 3) {
            Some(&byte) => ((byte >> (7 - (idx & 7))) & 1) != 0,
            None => false,
        }
    }

    /// Returns the minimum number of octets required to store `bit_len` bits (`ceil(bit_len / 8)`),
    /// clamped to `self.bytes.len()` so callers cannot index out of bounds on a forged `BitSlice`.
    #[inline]
    pub const fn byte_len(&self) -> usize {
        let raw = (self.bit_len as usize).div_ceil(8);
        if raw <= self.bytes.len() {
            raw
        } else {
            self.bytes.len()
        }
    }
}

/// Compact 128-byte (1024-entry, 1-bit) adaptive Open Type length-determinant predictor.
///
/// Tracks per-IE/type-ID whether the last encoded Open Type payload was `>= 128` octets
/// (requiring a 2-byte X.691 length determinant `0x8000 | len`) vs `< 128` octets (1-byte length
/// determinant). In steady-state traffic this eliminates `memmove` shifts on both short and
/// medium Open Type payloads.
#[repr(C)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenTypeLenPredictor {
    table: [u64; 16],
}

const _: () = assert!(mem::size_of::<OpenTypeLenPredictor>() == 128);

impl OpenTypeLenPredictor {
    /// Creates a zero-initialized predictor (optimistically predicts 1-byte `< 128` headers).
    #[inline]
    pub const fn new() -> Self {
        Self { table: [0u64; 16] }
    }

    /// Predicts whether `ie_or_type_id` will require a 2-byte (`>= 128` octets) length header.
    #[inline]
    pub const fn predict_two_byte(&self, ie_or_type_id: u32) -> bool {
        let idx = (ie_or_type_id & 1023) as usize;
        ((self.table[idx >> 6] >> (idx & 63)) & 1) != 0
    }

    /// Records the observed `payload_len` (in octets) for `ie_or_type_id`.
    #[inline]
    pub fn record(&mut self, ie_or_type_id: u32, payload_len: usize) {
        let idx = (ie_or_type_id & 1023) as usize;
        let word = idx >> 6;
        let mask = 1u64 << (idx & 63);
        if payload_len >= 128 {
            self.table[word] |= mask;
        } else {
            self.table[word] &= !mask;
        }
    }

    /// Resets all 1024 predictor entries back to 0 (1-byte optimistic default).
    #[inline]
    pub fn reset(&mut self) {
        self.table = [0u64; 16];
    }
}

impl Default for OpenTypeLenPredictor {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}
