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

impl CodecError {
    /// Encodes this error variant into a compact discriminant byte (`0..=13`).
    #[inline(always)]
    pub const fn into_u8(self) -> u8 {
        match self {
            Self::UnexpectedEof => 0,
            Self::BufferTooSmall => 1,
            Self::ArenaOom => 2,
            Self::CapacityExceeded => 3,
            Self::InvalidConstraint => 4,
            Self::UnknownNonExtensibleKey => 5,
            Self::InvalidChoiceIndex => 6,
            Self::InvalidEnumIndex => 7,
            Self::InvalidCharacter => 8,
            Self::InvalidFragmentation => 9,
            Self::DepthExceeded => 10,
            Self::InvalidLayout => 11,
            Self::MissingMandatoryIe => 12,
            Self::DuplicateIe => 13,
        }
    }

    /// Decodes a discriminant byte produced by [`Self::into_u8`].
    #[inline(always)]
    pub const fn from_u8(code: u8) -> Self {
        match code {
            0 => Self::UnexpectedEof,
            1 => Self::BufferTooSmall,
            2 => Self::ArenaOom,
            3 => Self::CapacityExceeded,
            4 => Self::InvalidConstraint,
            5 => Self::UnknownNonExtensibleKey,
            6 => Self::InvalidChoiceIndex,
            7 => Self::InvalidEnumIndex,
            8 => Self::InvalidCharacter,
            9 => Self::InvalidFragmentation,
            10 => Self::DepthExceeded,
            11 => Self::InvalidLayout,
            12 => Self::MissingMandatoryIe,
            13 => Self::DuplicateIe,
            _ => Self::InvalidLayout,
        }
    }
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
    /// Current bump cursor within `[base, end]`. Stored first so `alloc_raw` / `alloc_uninit_ptr`
    /// only loads `(cur, end)` (2 loads instead of 3) without recomputing `base + offset`.
    cur: *mut u8,
    /// Exclusive end pointer of the backing `'buf` slice (`base + cap`).
    end: *mut u8,
    /// Base pointer retained for O(1) `reset()`, `capacity()`, and `used()` queries.
    base: *mut u8,
    _marker: PhantomData<&'buf mut [u8]>,
}

// SAFETY: `BumpArena<'buf>` exclusively owns the backing `&'buf mut [u8]` slice (`u8` is `Send`),
// and has no interior mutability; transferring ownership across threads is safe.
unsafe impl Send for BumpArena<'_> {}

impl<'buf> BumpArena<'buf> {
    /// Creates a new `BumpArena` backed by `buf`.
    #[inline]
    pub fn new(buf: &'buf mut [u8]) -> Self {
        let len = buf.len();
        let base = buf.as_mut_ptr();
        // SAFETY: `buf` is a valid single allocation of `len` bytes, so `base.add(len)` is valid.
        let end = unsafe { base.add(len) };
        Self {
            cur: base,
            end,
            base,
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
        self.cur = self.base;
    }

    /// Returns the total backing buffer capacity in bytes.
    #[inline]
    pub const fn capacity(&self) -> usize {
        // SAFETY: `self.base` and `self.end` bound the same `&'buf mut [u8]` allocation (`end >= base`).
        unsafe { self.end.offset_from(self.base) as usize }
    }

    /// Returns the number of bytes currently consumed from the backing buffer.
    #[inline]
    pub const fn used(&self) -> usize {
        // SAFETY: `self.base <= self.cur <= self.end` within one allocation.
        unsafe { self.cur.offset_from(self.base) as usize }
    }

    /// Returns the number of unallocated bytes remaining in the backing buffer.
    #[inline]
    pub const fn remaining(&self) -> usize {
        // SAFETY: `self.base <= self.cur <= self.end` within one allocation.
        unsafe { self.end.offset_from(self.cur) as usize }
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
        let cur_addr = self.cur as usize;
        let end_addr = self.end as usize;
        let pad = cur_addr.wrapping_neg() & (align - 1);
        let avail = end_addr - cur_addr;
        let need = size.checked_add(pad).ok_or(CodecError::ArenaOom)?;
        if need > avail {
            return Err(CodecError::ArenaOom);
        }
        // SAFETY: `pad <= need <= avail = end - cur`, so both `self.cur.add(pad)` and
        // `self.cur.add(need)` remain strictly within `[base, end]`, aligned to `align`, and
        // disjoint from all prior allocations.
        let start = unsafe { self.cur.add(pad) };
        // SAFETY: Same bounds proof (`need <= avail`).
        self.cur = unsafe { self.cur.add(need) };
        Ok(start)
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
        let saved_cur = self.cur;
        let elem_size = mem::size_of::<T>();
        let total_size = len.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;
        let raw = if total_size == 0 {
            ptr::NonNull::<T>::dangling().as_ptr()
        } else {
            self.alloc_raw(total_size, mem::align_of::<T>())?.cast::<T>()
        };

        struct RollbackGuard<'a, 'buf, T> {
            arena: &'a mut BumpArena<'buf>,
            saved_cur: *mut u8,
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
                self.arena.cur = self.saved_cur;
            }
        }

        let mut guard = RollbackGuard {
            arena: self,
            saved_cur,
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

    /// Initializes an uninitialized `AsnOpt<T>` slot branchlessly via a single 16-bit unaligned
    /// store when `T` is a 1-byte, 1-aligned `Copy` type whose single valid discriminant is `0u8`
    /// (e.g., an ASN.1 single-variant `#[repr(u8)]` `ENUMERATED { supported = 0 }`).
    ///
    /// Writing `[present as u8, 0u8]` as a single `u16` avoids separate byte stores and enables
    /// LLVM SLP auto-vectorization (`vmovq` / `movq` / NEON `stur d`) across consecutive flag
    /// fields.
    ///
    /// # Safety
    /// - `slot` must be valid for writes and properly aligned for `AsnOpt<T>`, and must not
    ///   currently hold an initialized `AsnOpt::Some(_)` whose payload needs dropping.
    /// - `T` must be a 1-byte, 1-aligned `Copy` type for which the byte `0u8` is a valid
    ///   initialized value (no drop glue).
    #[inline(always)]
    pub unsafe fn write_zero_enum_flag_at(slot: *mut Self, present: bool)
    where
        T: Copy,
    {
        const {
            assert!(mem::size_of::<T>() == 1 && mem::align_of::<T>() == 1);
            assert!(
                mem::size_of::<Self>() == 2
                    && Self::PRESENT_OFFSET == 0
                    && Self::VALUE_OFFSET == 1
            );
        }
        // SAFETY: `AsnOpt<T>` is `#[repr(C, u8)]` with `size == 2`, `align == 1`,
        // `PRESENT_OFFSET == 0`, and `VALUE_OFFSET == 1`. Caller guarantees `0u8` is a valid
        // initialized `T` with no drop glue, so `[present as u8, 0u8]` initializes `Self::None`
        // (`present == false`) or `Self::Some(T::default_zero)` (`present == true`).
        unsafe {
            slot.cast::<u16>()
                .write_unaligned(u16::from_ne_bytes([present as u8, 0u8]));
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

/// Compact 16-byte `#[repr(C)]` zero-copy borrowed MSB-first bit slice.
///
/// Stores only `(ptr, bit_len)` (16 bytes, `align = 8`), deriving `byte_len = ceil(bit_len / 8)`
/// without storing a redundant 8-byte slice length. `ptr` is guaranteed non-null and valid for
/// `byte_len` bytes over `'a` so [`OptBitSlice`] can share the exact same 16-byte layout using
/// `ptr.is_null()` as its `None` niche.
#[repr(C)]
pub struct BitSlice<'a> {
    ptr: *const u8,
    bit_len: u32,
    _marker: PhantomData<&'a [u8]>,
}

// SAFETY: `BitSlice<'a>` is a shared immutable borrow equivalent to `(&'a [u8], u32)`.
unsafe impl<'a> Send for BitSlice<'a> {}
// SAFETY: `BitSlice<'a>` is a shared immutable borrow equivalent to `(&'a [u8], u32)`.
unsafe impl<'a> Sync for BitSlice<'a> {}

impl<'a> Copy for BitSlice<'a> {}
impl<'a> Clone for BitSlice<'a> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a> BitSlice<'a> {
    /// Returns an empty `BitSlice`.
    #[inline]
    pub const fn empty() -> Self {
        Self {
            ptr: ptr::NonNull::<u8>::dangling().as_ptr(),
            bit_len: 0,
            _marker: PhantomData,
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
        Self {
            ptr: bytes.as_ptr(),
            bit_len,
            _marker: PhantomData,
        }
    }

    /// Fallible constructor validating that `bytes` contains at least `bit_len` bits.
    #[inline]
    pub const fn try_from_bytes(bytes: &'a [u8], bit_len: u32) -> Result<Self, CodecError> {
        if (bit_len as usize) > bytes.len().saturating_mul(8) {
            return Err(CodecError::UnexpectedEof);
        }
        Ok(Self {
            ptr: bytes.as_ptr(),
            bit_len,
            _marker: PhantomData,
        })
    }

    /// Returns the exact number of valid bits in this bit slice.
    #[inline(always)]
    pub const fn bit_len(&self) -> u32 {
        self.bit_len
    }

    /// Returns the minimum number of octets required to store `bit_len` bits (`ceil(bit_len / 8)`).
    #[inline(always)]
    pub const fn byte_len(&self) -> usize {
        (self.bit_len as usize).div_ceil(8)
    }

    /// Returns the backing byte slice (`ceil(bit_len / 8)` bytes, MSB-first).
    #[inline(always)]
    pub const fn as_bytes(&self) -> &'a [u8] {
        // SAFETY: All `BitSlice` constructors guarantee `self.ptr` is non-null (using
        // `NonNull::dangling()` when `bit_len == 0`) and valid for reads of `ceil(bit_len / 8)`
        // bytes over `'a` (1-byte aligned).
        unsafe { slice::from_raw_parts(self.ptr, self.byte_len()) }
    }

    /// Returns the MSB-first bit at `idx`, or `false` if `idx >= self.bit_len as usize`.
    #[inline]
    pub fn get_bit(&self, idx: usize) -> bool {
        if idx >= self.bit_len as usize {
            return false;
        }
        let byte = self.as_bytes()[idx >> 3];
        ((byte >> (7 - (idx & 7))) & 1) != 0
    }
}

impl<'a> PartialEq for BitSlice<'a> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.bit_len == other.bit_len && self.as_bytes() == other.as_bytes()
    }
}

impl<'a> Eq for BitSlice<'a> {}

impl<'a> fmt::Debug for BitSlice<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BitSlice")
            .field("bytes", &self.as_bytes())
            .field("bit_len", &self.bit_len)
            .finish()
    }
}

/// Compact 16-byte `#[repr(C)]` optional [`BitSlice<'a>`] using `ptr.is_null()` as `None`.
///
/// Replaces 32-byte `AsnOpt<BitSlice<'a>>` for variable `BIT STRING`s with `ub > 64` or
/// extensible/unbounded size constraints. Shares the exact `#[repr(C)]` field layout of
/// [`BitSlice<'a>`] so Table VM codecs read/write `Some` directly at byte offset 0.
#[repr(C)]
pub struct OptBitSlice<'a> {
    ptr: *const u8,
    bit_len: u32,
    _marker: PhantomData<&'a [u8]>,
}

// SAFETY: `OptBitSlice<'a>` is equivalent to `Option<BitSlice<'a>>`.
unsafe impl<'a> Send for OptBitSlice<'a> {}
// SAFETY: `OptBitSlice<'a>` is equivalent to `Option<BitSlice<'a>>`.
unsafe impl<'a> Sync for OptBitSlice<'a> {}

impl<'a> Copy for OptBitSlice<'a> {}
impl<'a> Clone for OptBitSlice<'a> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a> OptBitSlice<'a> {
    /// Creates an absent (`None`) optional bit slice.
    #[inline(always)]
    pub const fn none() -> Self {
        Self {
            ptr: ptr::null(),
            bit_len: 0,
            _marker: PhantomData,
        }
    }

    /// Creates a present (`Some(bits)`) optional bit slice.
    #[inline(always)]
    pub const fn some(bits: BitSlice<'a>) -> Self {
        Self {
            ptr: bits.ptr,
            bit_len: bits.bit_len,
            _marker: PhantomData,
        }
    }

    /// Returns `true` if a bit slice is present.
    #[inline(always)]
    pub const fn is_some(&self) -> bool {
        !self.ptr.is_null()
    }

    /// Returns `true` if absent.
    #[inline(always)]
    pub const fn is_none(&self) -> bool {
        self.ptr.is_null()
    }

    /// Returns `0` when absent and a non-zero word when present, enabling branchless bitwise-OR
    /// presence aggregation across multiple optional fields without `test`/`sete` chains.
    #[inline(always)]
    pub fn raw_presence_word(&self) -> usize {
        self.ptr as usize
    }

    /// Extracts the inner [`BitSlice<'a>`] if present.
    #[inline(always)]
    pub const fn get(&self) -> Option<BitSlice<'a>> {
        if self.ptr.is_null() {
            None
        } else {
            Some(BitSlice {
                ptr: self.ptr,
                bit_len: self.bit_len,
                _marker: PhantomData,
            })
        }
    }

    /// Alias of [`Self::get`] matching `AsnOpt::as_ref` ergonomics for `Copy` bit slices.
    #[inline(always)]
    pub const fn as_ref(&self) -> Option<BitSlice<'a>> {
        self.get()
    }

    /// Converts into `Option<BitSlice<'a>>`.
    #[inline(always)]
    pub const fn into_option(self) -> Option<BitSlice<'a>> {
        self.get()
    }

    /// Initializes an uninitialized `OptBitSlice` slot as `None`.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptBitSlice<'a>`.
    #[inline(always)]
    pub unsafe fn write_none_at(slot: *mut Self) {
        // SAFETY: Caller guarantees `slot` is aligned and writable for `Self`.
        unsafe {
            slot.write(Self::none());
        }
    }

    /// Initializes an uninitialized `OptBitSlice` slot as `Some(bits)`.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptBitSlice<'a>`.
    #[inline(always)]
    pub unsafe fn write_some_at(slot: *mut Self, bits: BitSlice<'a>) {
        // SAFETY: Caller guarantees `slot` is aligned and writable for `Self`.
        unsafe {
            slot.write(Self::some(bits));
        }
    }
}

impl<'a> Default for OptBitSlice<'a> {
    #[inline]
    fn default() -> Self {
        Self::none()
    }
}

impl<'a> From<Option<BitSlice<'a>>> for OptBitSlice<'a> {
    #[inline]
    fn from(opt: Option<BitSlice<'a>>) -> Self {
        match opt {
            Some(v) => Self::some(v),
            None => Self::none(),
        }
    }
}

impl<'a> From<OptBitSlice<'a>> for Option<BitSlice<'a>> {
    #[inline]
    fn from(opt: OptBitSlice<'a>) -> Self {
        opt.get()
    }
}

impl<'a> PartialEq for OptBitSlice<'a> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

impl<'a> Eq for OptBitSlice<'a> {}

impl<'a> fmt::Debug for OptBitSlice<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.get().fmt(f)
    }
}

/// Compact 16-byte `#[repr(transparent)]` optional slice (`Option<&'a [T]>`) using a null data
/// pointer inside `*const [T]` as `None`.
///
/// Replaces 24-byte `AsnOpt<&'a [T]>` (eliminating the 1-byte discriminant + 7-byte alignment
/// padding). `Some(&[])` stores a non-null dangling aligned pointer (`(&[]).as_ptr()`), strictly
/// distinguishing an empty present slice from `None` (`ptr == null`).
///
/// Because `OptSlice<'a, T>` is `#[repr(transparent)]` over `*const [T]`, its in-memory layout is
/// guaranteed identical to `&'a [T]` when present, allowing Table VM decoders and encoders to
/// read/write directly in place with zero stack temporaries.
#[repr(transparent)]
pub struct OptSlice<'a, T> {
    raw: *const [T],
    _marker: PhantomData<&'a [T]>,
}

// SAFETY: `OptSlice<'a, T>` is semantically equivalent to `Option<&'a [T]>`.
unsafe impl<'a, T: Sync> Send for OptSlice<'a, T> {}
// SAFETY: `OptSlice<'a, T>` is semantically equivalent to `Option<&'a [T]>`.
unsafe impl<'a, T: Sync> Sync for OptSlice<'a, T> {}

impl<'a, T> Copy for OptSlice<'a, T> {}
impl<'a, T> Clone for OptSlice<'a, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T> OptSlice<'a, T> {
    /// Creates an absent (`None`) optional slice.
    #[inline(always)]
    pub const fn none() -> Self {
        Self {
            raw: ptr::slice_from_raw_parts(ptr::null(), 0),
            _marker: PhantomData,
        }
    }

    /// Creates a present (`Some(slice)`) optional slice.
    #[inline(always)]
    pub const fn some(slice: &'a [T]) -> Self {
        Self {
            raw: slice as *const [T],
            _marker: PhantomData,
        }
    }

    /// Returns `true` if a slice is present.
    #[inline(always)]
    pub const fn is_some(&self) -> bool {
        !self.raw.cast::<T>().is_null()
    }

    /// Returns `true` if absent.
    #[inline(always)]
    pub const fn is_none(&self) -> bool {
        self.raw.cast::<T>().is_null()
    }

    /// Returns `0` when absent and a non-zero word when present, enabling branchless bitwise-OR
    /// presence aggregation across multiple optional fields without `test`/`sete` chains.
    #[inline(always)]
    pub fn raw_presence_word(&self) -> usize {
        self.raw.cast::<u8>() as usize
    }

    /// Borrows the inner slice if present.
    #[inline(always)]
    pub const fn as_slice(&self) -> Option<&'a [T]> {
        if self.raw.cast::<T>().is_null() {
            None
        } else {
            // SAFETY: Non-null `raw` came from a valid `&'a [T]`.
            Some(unsafe { &*self.raw })
        }
    }

    /// Alias of [`Self::as_slice`].
    #[inline(always)]
    pub const fn as_ref(&self) -> Option<&'a [T]> {
        self.as_slice()
    }

    /// Alias of [`Self::as_slice`].
    #[inline(always)]
    pub const fn get(&self) -> Option<&'a [T]> {
        self.as_slice()
    }

    /// Converts into `Option<&'a [T]>`.
    #[inline(always)]
    pub const fn into_option(self) -> Option<&'a [T]> {
        self.as_slice()
    }

    /// Returns the raw data pointer (`null` when absent).
    #[inline(always)]
    pub const fn as_raw_ptr(&self) -> *const T {
        self.raw.cast::<T>()
    }

    /// Returns the stored element count (`0` when absent).
    #[inline(always)]
    pub const fn raw_len(&self) -> usize {
        self.raw.len()
    }

    /// Initializes an uninitialized `OptSlice` slot as `None`.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptSlice<'a, T>`.
    #[inline(always)]
    pub unsafe fn write_none_at(slot: *mut Self) {
        // SAFETY: Caller guarantees `slot` is aligned and writable for `Self`.
        unsafe {
            slot.write(Self::none());
        }
    }

    /// Initializes an uninitialized `OptSlice` slot as `Some(slice)`.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptSlice<'a, T>`.
    #[inline(always)]
    pub unsafe fn write_some_at(slot: *mut Self, slice: &'a [T]) {
        // SAFETY: Caller guarantees `slot` is aligned and writable for `Self`.
        unsafe {
            slot.write(Self::some(slice));
        }
    }

    /// Initializes an uninitialized `OptSlice` slot from raw `(ptr, len)` parts for Table VM codecs.
    ///
    /// # Safety
    /// - `slot` must be valid for writes and properly aligned for `OptSlice<'a, T>`.
    /// - `ptr` must be non-null, aligned for `T`, and valid for reads of `len` initialized `T`
    ///   values over `'a` (or `NonNull::dangling().as_ptr()` when `len == 0`).
    #[inline(always)]
    pub unsafe fn write_raw_some_at(slot: *mut Self, ptr: *const T, len: usize) {
        debug_assert!(!ptr.is_null());
        // SAFETY: Caller upholds alignment, writability of `slot`, and slice validity of `(ptr, len)`.
        unsafe {
            slot.write(Self {
                raw: ptr::slice_from_raw_parts(ptr, len),
                _marker: PhantomData,
            });
        }
    }

    /// Reads raw `(ptr, len)` parts from an initialized `OptSlice` slot for Table VM encoders.
    ///
    /// # Safety
    /// `slot` must be properly aligned and point to an initialized `OptSlice<'a, T>`.
    #[inline(always)]
    pub unsafe fn read_raw_parts_at(slot: *const Self) -> (*const T, usize) {
        // SAFETY: Caller guarantees `slot` is aligned and points to an initialized `Self`.
        let v = unsafe { slot.read() };
        (v.raw.cast::<T>(), v.raw.len())
    }
}

impl<'a, T> Default for OptSlice<'a, T> {
    #[inline]
    fn default() -> Self {
        Self::none()
    }
}

impl<'a, T> From<Option<&'a [T]>> for OptSlice<'a, T> {
    #[inline]
    fn from(opt: Option<&'a [T]>) -> Self {
        match opt {
            Some(s) => Self::some(s),
            None => Self::none(),
        }
    }
}

impl<'a, T> From<OptSlice<'a, T>> for Option<&'a [T]> {
    #[inline]
    fn from(opt: OptSlice<'a, T>) -> Self {
        opt.as_slice()
    }
}

impl<'a, T: PartialEq> PartialEq for OptSlice<'a, T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<'a, T: Eq> Eq for OptSlice<'a, T> {}

impl<'a, T: fmt::Debug> fmt::Debug for OptSlice<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

/// Compact 16-byte `#[repr(transparent)]` optional UTF-8 string slice (`Option<&'a str>`) using a
/// null data pointer inside `*const str` as `None`.
///
/// Shares the exact wide-pointer layout of `&'a str` and [`OptSlice<'a, u8>`] so Table VM codecs
/// read/write directly in place with zero stack temporaries.
#[repr(transparent)]
pub struct OptStr<'a> {
    raw: *const str,
    _marker: PhantomData<&'a str>,
}

// SAFETY: `OptStr<'a>` is semantically equivalent to `Option<&'a str>`.
unsafe impl<'a> Send for OptStr<'a> {}
// SAFETY: `OptStr<'a>` is semantically equivalent to `Option<&'a str>`.
unsafe impl<'a> Sync for OptStr<'a> {}

impl<'a> Copy for OptStr<'a> {}
impl<'a> Clone for OptStr<'a> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a> OptStr<'a> {
    /// Creates an absent (`None`) optional string slice.
    #[inline(always)]
    pub const fn none() -> Self {
        Self {
            raw: ptr::slice_from_raw_parts(ptr::null::<u8>(), 0) as *const str,
            _marker: PhantomData,
        }
    }

    /// Creates a present (`Some(s)`) optional string slice.
    #[inline(always)]
    pub const fn some(s: &'a str) -> Self {
        Self {
            raw: s as *const str,
            _marker: PhantomData,
        }
    }

    /// Returns `true` if a string slice is present.
    #[inline(always)]
    pub const fn is_some(&self) -> bool {
        !self.raw.cast::<u8>().is_null()
    }

    /// Returns `true` if absent.
    #[inline(always)]
    pub const fn is_none(&self) -> bool {
        self.raw.cast::<u8>().is_null()
    }

    /// Returns `0` when absent and a non-zero word when present, enabling branchless bitwise-OR
    /// presence aggregation across multiple optional fields without `test`/`sete` chains.
    #[inline(always)]
    pub fn raw_presence_word(&self) -> usize {
        self.raw.cast::<u8>() as usize
    }

    /// Borrows the inner `&'a str` if present.
    #[inline(always)]
    pub const fn as_str(&self) -> Option<&'a str> {
        if self.raw.cast::<u8>().is_null() {
            None
        } else {
            // SAFETY: Non-null `raw` came from a valid UTF-8 `&'a str`.
            Some(unsafe { &*self.raw })
        }
    }

    /// Alias of [`Self::as_str`].
    #[inline(always)]
    pub const fn as_ref(&self) -> Option<&'a str> {
        self.as_str()
    }

    /// Alias of [`Self::as_str`].
    #[inline(always)]
    pub const fn get(&self) -> Option<&'a str> {
        self.as_str()
    }

    /// Converts into `Option<&'a str>`.
    #[inline(always)]
    pub const fn into_option(self) -> Option<&'a str> {
        self.as_str()
    }

    /// Initializes an uninitialized `OptStr` slot as `None`.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptStr<'a>`.
    #[inline(always)]
    pub unsafe fn write_none_at(slot: *mut Self) {
        // SAFETY: Caller guarantees `slot` is aligned and writable for `Self`.
        unsafe {
            slot.write(Self::none());
        }
    }

    /// Initializes an uninitialized `OptStr` slot as `Some(s)`.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptStr<'a>`.
    #[inline(always)]
    pub unsafe fn write_some_at(slot: *mut Self, s: &'a str) {
        // SAFETY: Caller guarantees `slot` is aligned and writable for `Self`.
        unsafe {
            slot.write(Self::some(s));
        }
    }
}

// Compile-time layout proof: `OptSlice`, `OptStr`, and `OptBitSlice` share exact size, alignment,
// all-zero `None`, and byte-offset-0 data pointer with `&[T]`, `&str`, and `BitSlice` so Table VM
// engines can check offset-0 nullness and decode/encode present values directly in place.
const _: () = {
    assert!(mem::size_of::<OptSlice<'static, u8>>() == mem::size_of::<&'static [u8]>());
    assert!(mem::align_of::<OptSlice<'static, u8>>() == mem::align_of::<&'static [u8]>());
    assert!(mem::size_of::<OptStr<'static>>() == mem::size_of::<&'static str>());
    assert!(mem::align_of::<OptStr<'static>>() == mem::align_of::<&'static str>());
    assert!(mem::size_of::<OptBitSlice<'static>>() == mem::size_of::<BitSlice<'static>>());
    assert!(mem::align_of::<OptBitSlice<'static>>() == mem::align_of::<BitSlice<'static>>());
    // SAFETY: `OptSlice<'static, u8>` is 2 `usize` words with data ptr at offset 0 on this target.
    let probe: [usize; 2] = unsafe {
        mem::transmute::<*const [u8], [usize; 2]>(ptr::slice_from_raw_parts(
            ptr::without_provenance::<u8>(1),
            0,
        ))
    };
    assert!(probe[0] == 1 && probe[1] == 0);
};

impl<'a> Default for OptStr<'a> {
    #[inline]
    fn default() -> Self {
        Self::none()
    }
}

impl<'a> From<Option<&'a str>> for OptStr<'a> {
    #[inline]
    fn from(opt: Option<&'a str>) -> Self {
        match opt {
            Some(s) => Self::some(s),
            None => Self::none(),
        }
    }
}

impl<'a> From<OptStr<'a>> for Option<&'a str> {
    #[inline]
    fn from(opt: OptStr<'a>) -> Self {
        opt.as_str()
    }
}

impl<'a> PartialEq for OptStr<'a> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl<'a> Eq for OptStr<'a> {}

impl<'a> fmt::Debug for OptStr<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
}

/// Backing unsigned integer storage trait for inline variable-length [`SmallBitString`] values.
pub trait SmallBitStorage: Copy + Eq + fmt::Debug + Default {
    /// Maximum representable bit count (`8`, `16`, `32`, or `64`).
    const MAX_BITS: u8;
    /// Zero value.
    const ZERO: Self;
    /// Widens the right-aligned bit payload to `u64`.
    fn to_u64(self) -> u64;
    /// Narrows a right-aligned `u64` bit payload into `Self`.
    fn from_u64(v: u64) -> Self;
    /// Masks `self` to keep only the low `bit_len` (`0..=MAX_BITS`) bits.
    fn mask_low_bits(self, bit_len: u8) -> Self;
}

impl SmallBitStorage for u8 {
    const MAX_BITS: u8 = 8;
    const ZERO: Self = 0;
    #[inline(always)]
    fn to_u64(self) -> u64 {
        u64::from(self)
    }
    #[inline(always)]
    fn from_u64(v: u64) -> Self {
        v as u8
    }
    #[inline(always)]
    fn mask_low_bits(self, bit_len: u8) -> Self {
        if bit_len == 0 {
            0
        } else if bit_len >= 8 {
            self
        } else {
            self & ((1u8 << bit_len) - 1)
        }
    }
}

impl SmallBitStorage for u16 {
    const MAX_BITS: u8 = 16;
    const ZERO: Self = 0;
    #[inline(always)]
    fn to_u64(self) -> u64 {
        u64::from(self)
    }
    #[inline(always)]
    fn from_u64(v: u64) -> Self {
        v as u16
    }
    #[inline(always)]
    fn mask_low_bits(self, bit_len: u8) -> Self {
        if bit_len == 0 {
            0
        } else if bit_len >= 16 {
            self
        } else {
            self & ((1u16 << bit_len) - 1)
        }
    }
}

impl SmallBitStorage for u32 {
    const MAX_BITS: u8 = 32;
    const ZERO: Self = 0;
    #[inline(always)]
    fn to_u64(self) -> u64 {
        u64::from(self)
    }
    #[inline(always)]
    fn from_u64(v: u64) -> Self {
        v as u32
    }
    #[inline(always)]
    fn mask_low_bits(self, bit_len: u8) -> Self {
        if bit_len == 0 {
            0
        } else if bit_len >= 32 {
            self
        } else {
            self & ((1u32 << bit_len) - 1)
        }
    }
}

impl SmallBitStorage for u64 {
    const MAX_BITS: u8 = 64;
    const ZERO: Self = 0;
    #[inline(always)]
    fn to_u64(self) -> u64 {
        self
    }
    #[inline(always)]
    fn from_u64(v: u64) -> Self {
        v
    }
    #[inline(always)]
    fn mask_low_bits(self, bit_len: u8) -> Self {
        if bit_len == 0 {
            0
        } else if bit_len >= 64 {
            self
        } else {
            self & ((1u64 << bit_len) - 1)
        }
    }
}

/// Inline `#[repr(C)]` variable-length `BIT STRING (SIZE(lb..ub))` (`ub <= 64`, non-extensible).
///
/// Stores `bit_len` at offset 0 and the `bit_len` bits right-aligned in the low bits of `bits`
/// (bit 0 of the ASN.1 bit string is bit `bit_len - 1`, matching fixed-size inline bit strings
/// and `BitReader::read_bits`), eliminating all `BumpArena` allocations and `memcpy` PLT calls.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct SmallBitString<T: SmallBitStorage> {
    bit_len: u8,
    bits: T,
}

impl<T: SmallBitStorage> SmallBitString<T> {
    /// Byte offset of `bit_len` inside `SmallBitString<T>` (`0`).
    pub const LEN_OFFSET: usize = 0;

    /// Constructs a `SmallBitString` masking `bits` to its low `bit_len` bits.
    ///
    /// # Panics
    /// Panics if `bit_len > T::MAX_BITS`.
    #[inline]
    pub fn new(bits: T, bit_len: u8) -> Self {
        assert!(
            bit_len <= T::MAX_BITS,
            "SmallBitString bit_len exceeds storage width"
        );
        Self {
            bit_len,
            bits: bits.mask_low_bits(bit_len),
        }
    }

    /// Fallible constructor returning [`CodecError::InvalidConstraint`] if `bit_len > T::MAX_BITS`.
    #[inline]
    pub fn try_new(bits: T, bit_len: u8) -> Result<Self, CodecError> {
        if bit_len > T::MAX_BITS {
            return Err(CodecError::InvalidConstraint);
        }
        Ok(Self {
            bit_len,
            bits: bits.mask_low_bits(bit_len),
        })
    }

    /// Fast unchecked constructor for codecs that already verified `bit_len <= T::MAX_BITS` and
    /// masked high bits to 0.
    #[inline(always)]
    pub const fn from_parts_unchecked(bits: T, bit_len: u8) -> Self {
        Self { bit_len, bits }
    }

    /// Returns the right-aligned raw bit payload.
    #[inline(always)]
    pub const fn bits(&self) -> T {
        self.bits
    }

    /// Returns the exact valid bit count (`0..=T::MAX_BITS`).
    #[inline(always)]
    pub const fn bit_len(&self) -> u8 {
        self.bit_len
    }

    /// Returns the bit payload widened to `u64`.
    #[inline(always)]
    pub fn bits_u64(&self) -> u64 {
        self.bits.to_u64()
    }

    /// Returns the MSB-first ASN.1 bit at index `idx` (`0..self.bit_len`), or `false` if out of range.
    #[inline]
    pub fn get_bit(&self, idx: usize) -> bool {
        if idx >= self.bit_len as usize {
            return false;
        }
        let shift = (self.bit_len as usize) - 1 - idx;
        ((self.bits.to_u64() >> shift) & 1) != 0
    }
}

/// Optional inline `#[repr(C)]` [`SmallBitString<T>`] using `raw_len == 0` at offset 0 as `None`.
///
/// Present values store `raw_len = bit_len + 1` (`1..=65`) so all-zero memory is valid `None`
/// and byte offset 0 serves as the uniform `!= 0` presence indicator matching `AsnOpt` and
/// `OptUnitFlag`. Occupies `2 / 4 / 8 / 16 B` (vs 32-byte `AsnOpt<BitSlice<'a>>`).
#[repr(C)]
#[derive(Copy, Clone)]
pub struct OptSmallBitString<T: SmallBitStorage> {
    raw_len: u8,
    bits: T,
}

impl<T: SmallBitStorage> OptSmallBitString<T> {
    /// Byte offset of `raw_len` (`0 = None`, `1..=65 = Some(bit_len + 1)`) inside `OptSmallBitString<T>`.
    pub const LEN_OFFSET: usize = 0;

    /// Creates an absent (`None`) value (all-zero representation).
    #[inline(always)]
    pub const fn none() -> Self {
        Self {
            raw_len: 0,
            bits: T::ZERO,
        }
    }

    /// Creates a present (`Some(val)`) value (`val.bit_len <= 64`, so `bit_len + 1 <= 65`).
    #[inline(always)]
    pub const fn some(val: SmallBitString<T>) -> Self {
        Self {
            raw_len: val.bit_len.wrapping_add(1),
            bits: val.bits,
        }
    }

    /// Convenience constructor equivalent to `Self::some(SmallBitString::new(bits, bit_len))`.
    #[inline]
    pub fn from_bits(bits: T, bit_len: u8) -> Self {
        Self::some(SmallBitString::new(bits, bit_len))
    }

    /// Returns `true` if a value is present.
    #[inline(always)]
    pub const fn is_some(&self) -> bool {
        self.raw_len != 0
    }

    /// Returns `true` if absent.
    #[inline(always)]
    pub const fn is_none(&self) -> bool {
        self.raw_len == 0
    }

    /// Extracts the inner [`SmallBitString<T>`] if present.
    #[inline(always)]
    pub const fn get(&self) -> Option<SmallBitString<T>> {
        if self.raw_len == 0 {
            None
        } else {
            Some(SmallBitString {
                bit_len: self.raw_len - 1,
                bits: self.bits,
            })
        }
    }

    /// Alias of [`Self::get`].
    #[inline(always)]
    pub const fn as_ref(&self) -> Option<SmallBitString<T>> {
        self.get()
    }

    /// Converts into `Option<SmallBitString<T>>`.
    #[inline(always)]
    pub const fn into_option(self) -> Option<SmallBitString<T>> {
        self.get()
    }

    /// Initializes an uninitialized `OptSmallBitString` slot as `None`.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptSmallBitString<T>`.
    #[inline(always)]
    pub unsafe fn write_none_at(slot: *mut Self) {
        // SAFETY: Caller guarantees `slot` is aligned and writable for `Self`.
        unsafe {
            slot.write(Self::none());
        }
    }

    /// Initializes an uninitialized `OptSmallBitString` slot as `Some(val)`.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptSmallBitString<T>`.
    #[inline(always)]
    pub unsafe fn write_some_at(slot: *mut Self, val: SmallBitString<T>) {
        // SAFETY: Caller guarantees `slot` is aligned and writable for `Self`.
        unsafe {
            slot.write(Self::some(val));
        }
    }
}

impl<T: SmallBitStorage> Default for OptSmallBitString<T> {
    #[inline]
    fn default() -> Self {
        Self::none()
    }
}

impl<T: SmallBitStorage> From<Option<SmallBitString<T>>> for OptSmallBitString<T> {
    #[inline]
    fn from(opt: Option<SmallBitString<T>>) -> Self {
        match opt {
            Some(v) => Self::some(v),
            None => Self::none(),
        }
    }
}

impl<T: SmallBitStorage> From<OptSmallBitString<T>> for Option<SmallBitString<T>> {
    #[inline]
    fn from(opt: OptSmallBitString<T>) -> Self {
        opt.get()
    }
}

impl<T: SmallBitStorage> PartialEq for OptSmallBitString<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

impl<T: SmallBitStorage> Eq for OptSmallBitString<T> {}

impl<T: SmallBitStorage> fmt::Debug for OptSmallBitString<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.get().fmt(f)
    }
}

/// 2-byte inline variable-length `BIT STRING (SIZE(lb..ub))` with `ub <= 8`.
pub type SmallBitString8 = SmallBitString<u8>;
/// 4-byte inline variable-length `BIT STRING (SIZE(lb..ub))` with `9 <= ub <= 16`.
pub type SmallBitString16 = SmallBitString<u16>;
/// 8-byte inline variable-length `BIT STRING (SIZE(lb..ub))` with `17 <= ub <= 32`.
pub type SmallBitString32 = SmallBitString<u32>;
/// 16-byte inline variable-length `BIT STRING (SIZE(lb..ub))` with `33 <= ub <= 64`.
pub type SmallBitString64 = SmallBitString<u64>;

/// 2-byte optional inline `BIT STRING (SIZE(lb..ub))` with `ub <= 8`.
pub type OptSmallBitString8 = OptSmallBitString<u8>;
/// 4-byte optional inline `BIT STRING (SIZE(lb..ub))` with `9 <= ub <= 16`.
pub type OptSmallBitString16 = OptSmallBitString<u16>;
/// 8-byte optional inline `BIT STRING (SIZE(lb..ub))` with `17 <= ub <= 32`.
pub type OptSmallBitString32 = OptSmallBitString<u32>;
/// 16-byte optional inline `BIT STRING (SIZE(lb..ub))` with `33 <= ub <= 64`.
pub type OptSmallBitString64 = OptSmallBitString<u64>;

/// Marker trait implemented by compiler-emitted single-variant non-extensible `ENUMERATED` types
/// (e.g., `ENUMERATED { supported }`) so [`OptUnitFlag<T>`] can recover `Some(T::VALUE)` safely in
/// 1 byte without storing a redundant constant-zero discriminant byte.
pub trait ZeroUnitEnum: Copy {
    /// The sole valid variant of this single-variant ASN.1 enumeration.
    const VALUE: Self;
}

/// 1-byte `#[repr(transparent)]` optional wrapper for single-variant `ENUMERATED { supported }`.
///
/// Replaces 2-byte `AsnOpt<UnitEnum>` (`0u8` = `None`, `1u8` = `Some(T::VALUE)`), halving storage
/// and enabling contiguous SWAR/SIMD flag-run packing on both decode and encode.
#[repr(transparent)]
pub struct OptUnitFlag<T>(u8, PhantomData<T>);

impl<T> Copy for OptUnitFlag<T> {}
impl<T> Clone for OptUnitFlag<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> OptUnitFlag<T> {
    /// Creates an absent (`None`) flag.
    #[inline(always)]
    pub const fn none() -> Self {
        Self(0, PhantomData)
    }

    /// Creates a present (`Some`) flag for `val`.
    #[inline(always)]
    pub const fn some(_val: T) -> Self
    where
        T: Copy,
    {
        Self(1, PhantomData)
    }

    /// Constructs from a boolean presence indicator (`false` = `None`, `true` = `Some`).
    #[inline(always)]
    pub const fn from_bool(present: bool) -> Self {
        Self(present as u8, PhantomData)
    }

    /// Returns `true` if present.
    #[inline(always)]
    pub const fn is_some(&self) -> bool {
        self.0 != 0
    }

    /// Returns `true` if absent.
    #[inline(always)]
    pub const fn is_none(&self) -> bool {
        self.0 == 0
    }

    /// Returns the raw `0u8`/`1u8` presence byte.
    #[inline(always)]
    pub const fn as_u8(&self) -> u8 {
        self.0
    }

    /// Recovers `Option<T>` using [`ZeroUnitEnum::VALUE`].
    #[inline(always)]
    pub const fn get(&self) -> Option<T>
    where
        T: ZeroUnitEnum,
    {
        if self.0 != 0 {
            Some(T::VALUE)
        } else {
            None
        }
    }

    /// Alias of [`Self::get`].
    #[inline(always)]
    pub const fn as_ref(&self) -> Option<T>
    where
        T: ZeroUnitEnum,
    {
        self.get()
    }

    /// Converts into `Option<T>`.
    #[inline(always)]
    pub const fn into_option(self) -> Option<T>
    where
        T: ZeroUnitEnum,
    {
        self.get()
    }

    /// Initializes an uninitialized `OptUnitFlag<T>` slot branchlessly via a single 1-byte store.
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptUnitFlag<T>`.
    #[inline(always)]
    pub unsafe fn write_flag_at(slot: *mut Self, present: bool) {
        // SAFETY: `OptUnitFlag<T>` is `#[repr(transparent)]` over `u8`.
        unsafe {
            slot.cast::<u8>().write(present as u8);
        }
    }

    /// Initializes an uninitialized `OptUnitFlag<T>` slot as `None` (`0u8`).
    ///
    /// # Safety
    /// `slot` must be valid for writes and properly aligned for `OptUnitFlag<T>`.
    #[inline(always)]
    pub unsafe fn write_none_at(slot: *mut Self) {
        // SAFETY: `OptUnitFlag<T>` is `#[repr(transparent)]` over `u8`.
        unsafe {
            slot.cast::<u8>().write(0u8);
        }
    }
}

impl<T> Default for OptUnitFlag<T> {
    #[inline]
    fn default() -> Self {
        Self::none()
    }
}

impl<T: ZeroUnitEnum> From<Option<T>> for OptUnitFlag<T> {
    #[inline]
    fn from(opt: Option<T>) -> Self {
        Self::from_bool(opt.is_some())
    }
}

impl<T: ZeroUnitEnum> From<OptUnitFlag<T>> for Option<T> {
    #[inline]
    fn from(flag: OptUnitFlag<T>) -> Self {
        flag.get()
    }
}

impl<T> PartialEq for OptUnitFlag<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        (self.0 != 0) == (other.0 != 0)
    }
}

impl<T> Eq for OptUnitFlag<T> {}

impl<T: ZeroUnitEnum + fmt::Debug> fmt::Debug for OptUnitFlag<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.get().fmt(f)
    }
}

/// Packs 4 contiguous `0u8`/`1u8` [`OptUnitFlag`] bytes at `ptr` into a 4-bit MSB-first `u64`
/// (`(b0 << 3) | (b1 << 2) | (b2 << 1) | b3`) in 2 SWAR instructions (zero carry across lanes).
///
/// # Safety
/// `ptr` must be valid for reads of 4 initialized `0u8`/`1u8` bytes.
#[inline(always)]
pub unsafe fn pack_flag_run_4(ptr: *const u8) -> u64 {
    // SAFETY: Caller guarantees 4 readable initialized `0/1` bytes at `ptr`.
    let w = u32::from_le_bytes(unsafe { ptr.cast::<[u8; 4]>().read_unaligned() });
    u64::from(w.wrapping_mul(0x0804_0201) >> 24)
}

/// Packs 6 contiguous `0u8`/`1u8` [`OptUnitFlag`] bytes at `ptr` into a 6-bit MSB-first `u64`
/// (`b0..=b5`) using exact 4B+2B loads (never touches trailing struct padding bytes).
///
/// # Safety
/// `ptr` must be valid for reads of 6 initialized `0u8`/`1u8` bytes.
#[inline(always)]
pub unsafe fn pack_flag_run_6(ptr: *const u8) -> u64 {
    // SAFETY: Caller guarantees 6 readable initialized `0/1` bytes at `ptr`.
    let lo = u64::from(u32::from_le_bytes(unsafe {
        ptr.cast::<[u8; 4]>().read_unaligned()
    }));
    // SAFETY: Bytes `4..6` lie within the 6-byte initialized run at `ptr`.
    let hi = u64::from(u16::from_le_bytes(unsafe {
        ptr.add(4).cast::<[u8; 2]>().read_unaligned()
    }));
    let w = lo | (hi << 32);
    w.wrapping_mul(0x8040_2010_0804_0201) >> 58
}

/// Packs 8 contiguous `0u8`/`1u8` [`OptUnitFlag`] bytes at `ptr` into an 8-bit MSB-first `u64`
/// (`b0..=b7`) in 2 SWAR instructions (zero carry across lanes).
///
/// # Safety
/// `ptr` must be valid for reads of 8 initialized `0u8`/`1u8` bytes.
#[inline(always)]
pub unsafe fn pack_flag_run_8(ptr: *const u8) -> u64 {
    // SAFETY: Caller guarantees 8 readable initialized `0/1` bytes at `ptr`.
    let w = u64::from_le_bytes(unsafe { ptr.cast::<[u8; 8]>().read_unaligned() });
    w.wrapping_mul(0x8040_2010_0804_0201) >> 56
}

/// Unpacks the low 4 MSB-first bits of `bits` (`b0` = bit 3 .. `b3` = bit 0) into 4 contiguous
/// `0u8`/`1u8` [`OptUnitFlag`] bytes at `ptr` via a single 32-bit store.
///
/// # Safety
/// `ptr` must be valid for writes of 4 bytes.
#[inline(always)]
pub unsafe fn unpack_flag_run_4(ptr: *mut u8, bits: u64) {
    let w = (((bits as u32) & 0xF).wrapping_mul(0x0804_0201) >> 3) & 0x0101_0101;
    // SAFETY: Caller guarantees 4 writable bytes at `ptr`.
    unsafe {
        ptr.cast::<[u8; 4]>().write_unaligned(w.to_le_bytes());
    }
}

/// Unpacks the low 6 MSB-first bits of `bits` (`b0` = bit 5 .. `b5` = bit 0) into 6 contiguous
/// `0u8`/`1u8` [`OptUnitFlag`] bytes at `ptr` using exact 4B+2B stores (zero padding overwrite).
///
/// # Safety
/// `ptr` must be valid for writes of 6 bytes.
#[inline(always)]
pub unsafe fn unpack_flag_run_6(ptr: *mut u8, bits: u64) {
    let w = (((bits & 0x3F) << 2).wrapping_mul(0x8040_2010_0804_0201) >> 7) & 0x0101_0101_0101_0101;
    let le = w.to_le_bytes();
    // SAFETY: Caller guarantees 6 writable bytes at `ptr`.
    unsafe {
        ptr.cast::<[u8; 4]>()
            .write_unaligned([le[0], le[1], le[2], le[3]]);
        ptr.add(4).cast::<[u8; 2]>().write_unaligned([le[4], le[5]]);
    }
}

/// Unpacks the low 8 MSB-first bits of `bits` (`b0` = bit 7 .. `b7` = bit 0) into 8 contiguous
/// `0u8`/`1u8` [`OptUnitFlag`] bytes at `ptr` via a single 64-bit store.
///
/// # Safety
/// `ptr` must be valid for writes of 8 bytes.
#[inline(always)]
pub unsafe fn unpack_flag_run_8(ptr: *mut u8, bits: u64) {
    let w = ((bits & 0xFF).wrapping_mul(0x8040_2010_0804_0201) >> 7) & 0x0101_0101_0101_0101;
    // SAFETY: Caller guarantees 8 writable bytes at `ptr`.
    unsafe {
        ptr.cast::<[u8; 8]>().write_unaligned(w.to_le_bytes());
    }
}

const _: () = {
    assert!(mem::size_of::<BitSlice<'static>>() == 16);
    assert!(mem::align_of::<BitSlice<'static>>() == 8);
    assert!(mem::size_of::<OptBitSlice<'static>>() == 16);
    assert!(mem::align_of::<OptBitSlice<'static>>() == 8);
    assert!(mem::size_of::<OptSlice<'static, u8>>() == 16);
    assert!(mem::align_of::<OptSlice<'static, u8>>() == 8);
    assert!(mem::size_of::<OptStr<'static>>() == 16);
    assert!(mem::align_of::<OptStr<'static>>() == 8);
    assert!(mem::size_of::<SmallBitString8>() == 2);
    assert!(mem::size_of::<SmallBitString16>() == 4);
    assert!(mem::size_of::<SmallBitString32>() == 8);
    assert!(mem::size_of::<SmallBitString64>() == 16);
    assert!(mem::size_of::<OptSmallBitString8>() == 2);
    assert!(mem::size_of::<OptSmallBitString16>() == 4);
    assert!(mem::size_of::<OptSmallBitString32>() == 8);
    assert!(mem::size_of::<OptSmallBitString64>() == 16);
    assert!(mem::size_of::<OptUnitFlag<u8>>() == 1);
    assert!(mem::align_of::<OptUnitFlag<u8>>() == 1);
};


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
