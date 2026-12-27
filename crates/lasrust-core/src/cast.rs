//! Reinterpretation of typed columns as bytes, so that a column can be
//! exposed without copying (BN-2): [`Column::as_bytes`](crate::Column::as_bytes).
//!
//! This is one of the two modules of the workspace where `unsafe` code is
//! allowed (QR-15); the other is `platform` in lasrust-engine. Every `unsafe`
//! block carries a `// SAFETY:` comment that states why it is sound, which
//! `clippy::undocumented_unsafe_blocks` enforces, and every function is
//! covered by the tests below, which the nightly workflow runs under Miri.
//!
//! The list of files allowed to contain `unsafe` is in
//! `crates/lasrust-cli/tests/workspace_rules.rs`. Splitting this module into
//! several files means updating that list.

use std::mem::size_of_val;
use std::slice;

/// A type whose values can be read as bytes.
///
/// # Safety
///
/// An implementing type has no padding and no uninitialised byte in any of
/// its values, so that every byte of a slice of it may be read as a `u8`.
pub(crate) unsafe trait Plain: Copy {}

// SAFETY: a `u8` is one initialised byte.
unsafe impl Plain for u8 {}
// SAFETY: an `i8` is one initialised byte.
unsafe impl Plain for i8 {}
// SAFETY: a `u16` is two initialised bytes, without padding.
unsafe impl Plain for u16 {}
// SAFETY: an `i16` is two initialised bytes, without padding.
unsafe impl Plain for i16 {}
// SAFETY: a `u32` is four initialised bytes, without padding.
unsafe impl Plain for u32 {}
// SAFETY: an `i32` is four initialised bytes, without padding.
unsafe impl Plain for i32 {}
// SAFETY: a `u64` is eight initialised bytes, without padding.
unsafe impl Plain for u64 {}
// SAFETY: an `i64` is eight initialised bytes, without padding.
unsafe impl Plain for i64 {}
// SAFETY: an `f32` is four initialised bytes, without padding.
unsafe impl Plain for f32 {}
// SAFETY: an `f64` is eight initialised bytes, without padding.
unsafe impl Plain for f64 {}

/// The bytes of a slice, in the byte order of the platform (little-endian
/// on every supported platform, QR-9), without copying.
pub(crate) fn bytes_of<T: Plain>(values: &[T]) -> &[u8] {
    // SAFETY: the pointer and length describe exactly the memory of
    // `values`, `size_of_val(values)` bytes of one allocation (or a dangling
    // but aligned pointer and 0 for an empty slice), every byte of which is
    // initialised because `T: Plain`. A `u8` has alignment 1, so any pointer
    // is aligned for it. The result borrows `values`, so the memory is
    // neither freed nor mutated while it lives.
    unsafe { slice::from_raw_parts(values.as_ptr().cast::<u8>(), size_of_val(values)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of `values` made one value at a time, the safe way.
    fn expected<T: Plain, const N: usize>(values: &[T], to_ne: fn(T) -> [u8; N]) -> Vec<u8> {
        values.iter().flat_map(|&v| to_ne(v)).collect()
    }

    #[test]
    fn every_numeric_type_reads_as_its_native_bytes() {
        let u8s = [0u8, 1, 0x7F, 0x80, 0xFF];
        assert_eq!(bytes_of(&u8s), &u8s);
        let i8s = [i8::MIN, -1, 0, 1, i8::MAX];
        assert_eq!(bytes_of(&i8s), expected(&i8s, i8::to_ne_bytes));
        let u16s = [0u16, 1, 0x1234, u16::MAX];
        assert_eq!(bytes_of(&u16s), expected(&u16s, u16::to_ne_bytes));
        let i16s = [i16::MIN, -2, 0, 0x1234, i16::MAX];
        assert_eq!(bytes_of(&i16s), expected(&i16s, i16::to_ne_bytes));
        let u32s = [0u32, 0x1234_5678, u32::MAX];
        assert_eq!(bytes_of(&u32s), expected(&u32s, u32::to_ne_bytes));
        let i32s = [i32::MIN, -1, 0, 0x1234_5678, i32::MAX];
        assert_eq!(bytes_of(&i32s), expected(&i32s, i32::to_ne_bytes));
        let u64s = [0u64, 0x0123_4567_89AB_CDEF, u64::MAX];
        assert_eq!(bytes_of(&u64s), expected(&u64s, u64::to_ne_bytes));
        let i64s = [i64::MIN, -1, 0, i64::MAX];
        assert_eq!(bytes_of(&i64s), expected(&i64s, i64::to_ne_bytes));
        let f32s = [f32::MIN, -0.0, 0.0, 1.5, f32::NAN, f32::INFINITY];
        assert_eq!(bytes_of(&f32s), expected(&f32s, f32::to_ne_bytes));
        let f64s = [f64::MIN, -0.0, 0.0, 0.1, f64::NAN, f64::NEG_INFINITY];
        assert_eq!(bytes_of(&f64s), expected(&f64s, f64::to_ne_bytes));
    }

    #[test]
    fn little_endian_on_the_supported_platforms() {
        if cfg!(target_endian = "little") {
            assert_eq!(bytes_of(&[0x0403_0201u32]), [1, 2, 3, 4]);
        }
    }

    #[test]
    fn empty_and_offset_slices() {
        let empty: [f64; 0] = [];
        assert!(bytes_of(&empty).is_empty());
        let vec: Vec<i32> = Vec::with_capacity(16);
        assert!(bytes_of(&vec).is_empty());
        // A slice that starts inside a vector with spare capacity.
        let mut vec = Vec::with_capacity(16);
        vec.extend([10i32, 20, 30, 40]);
        let tail = &vec[1..3];
        assert_eq!(bytes_of(tail), expected(tail, i32::to_ne_bytes));
        assert_eq!(bytes_of(tail).len(), 8);
        // The view is tied to the borrow: the vector can change afterwards.
        let copy = bytes_of(&vec).to_vec();
        vec.push(50);
        assert_eq!(&bytes_of(&vec)[..16], copy);
    }
}
