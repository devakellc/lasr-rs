//! Columns: the values of one attribute for every point of a cloud, as one
//! contiguous array of their storage type (DM-1, BN-2).
//!
//! Algorithms access a column as a typed slice (DM-11): they match on
//! [`Values`] or call [`Column::get`] once per column, then loop over a
//! plain slice. A generic attribute is converted to `f64` in blocks by
//! [`PointCloud::read_f64`](crate::PointCloud::read_f64), which dispatches on
//! the storage type once per block.

use std::num::NonZeroU16;

use crate::Error;
use crate::attribute::{Scaling, StorageType};
use crate::cast;

/// The values of one attribute, one per point, in one contiguous array.
///
/// A column is made with [`Column::zeros`], from a vector of one of the
/// numeric types (`From<Vec<T>>`), or from opaque bytes
/// ([`Column::from_bytes`]). Its length does not change through the
/// methods that give access to its values.
#[derive(Clone, Debug, PartialEq)]
pub struct Column(Data);

#[derive(Clone, Debug, PartialEq)]
enum Data {
    U8(Vec<u8>),
    I8(Vec<i8>),
    U16(Vec<u16>),
    I16(Vec<i16>),
    U32(Vec<u32>),
    I32(Vec<i32>),
    U64(Vec<u64>),
    I64(Vec<i64>),
    F32(Vec<f32>),
    F64(Vec<f64>),
    Bytes { width: NonZeroU16, data: Vec<u8> },
}

/// The values of a column, as a slice of their type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Values<'a> {
    /// `u8` values.
    U8(&'a [u8]),
    /// `i8` values.
    I8(&'a [i8]),
    /// `u16` values.
    U16(&'a [u16]),
    /// `i16` values.
    I16(&'a [i16]),
    /// `u32` values.
    U32(&'a [u32]),
    /// `i32` values.
    I32(&'a [i32]),
    /// `u64` values.
    U64(&'a [u64]),
    /// `i64` values.
    I64(&'a [i64]),
    /// `f32` values.
    F32(&'a [f32]),
    /// `f64` values.
    F64(&'a [f64]),
    /// Opaque values of `width` bytes each, one after the other.
    Bytes {
        /// Bytes per value.
        width: NonZeroU16,
        /// The values.
        data: &'a [u8],
    },
}

/// The values of a column, as a mutable slice of their type.
#[derive(Debug, PartialEq)]
pub enum ValuesMut<'a> {
    /// `u8` values.
    U8(&'a mut [u8]),
    /// `i8` values.
    I8(&'a mut [i8]),
    /// `u16` values.
    U16(&'a mut [u16]),
    /// `i16` values.
    I16(&'a mut [i16]),
    /// `u32` values.
    U32(&'a mut [u32]),
    /// `i32` values.
    I32(&'a mut [i32]),
    /// `u64` values.
    U64(&'a mut [u64]),
    /// `i64` values.
    I64(&'a mut [i64]),
    /// `f32` values.
    F32(&'a mut [f32]),
    /// `f64` values.
    F64(&'a mut [f64]),
    /// Opaque values of `width` bytes each, one after the other.
    Bytes {
        /// Bytes per value.
        width: NonZeroU16,
        /// The values.
        data: &'a mut [u8],
    },
}

mod sealed {
    pub trait Sealed {}
}

/// A numeric storage type of DM-1: `u8`, `i8`, `u16`, `i16`, `u32`, `i32`,
/// `u64`, `i64`, `f32` or `f64`. Implemented for these types only.
pub trait Element: sealed::Sealed + Copy + Send + Sync + 'static {
    /// The storage type of the Rust type.
    const STORAGE: StorageType;

    /// The slice of `values` when they are of this type.
    fn slice(values: Values<'_>) -> Option<&[Self]>;

    /// The mutable slice of `values` when they are of this type.
    fn slice_mut(values: ValuesMut<'_>) -> Option<&mut [Self]>;

    /// The value as `f64`: exact for every type but `u64` and `i64`, which
    /// are rounded to the nearest `f64`, as lasR's `static_cast<double>`.
    fn to_f64(self) -> f64;

    #[doc(hidden)]
    fn column(values: Vec<Self>) -> Column;
}

macro_rules! element {
    ($t:ty, $variant:ident) => {
        impl sealed::Sealed for $t {}

        impl Element for $t {
            const STORAGE: StorageType = StorageType::$variant;

            fn slice(values: Values<'_>) -> Option<&[Self]> {
                match values {
                    Values::$variant(v) => Some(v),
                    _ => None,
                }
            }

            fn slice_mut(values: ValuesMut<'_>) -> Option<&mut [Self]> {
                match values {
                    ValuesMut::$variant(v) => Some(v),
                    _ => None,
                }
            }

            #[inline]
            fn to_f64(self) -> f64 {
                self as f64
            }

            fn column(values: Vec<Self>) -> Column {
                Column(Data::$variant(values))
            }
        }

        impl From<Vec<$t>> for Column {
            fn from(values: Vec<$t>) -> Self {
                <$t as Element>::column(values)
            }
        }
    };
}

element!(u8, U8);
element!(i8, I8);
element!(u16, U16);
element!(i16, I16);
element!(u32, U32);
element!(i32, I32);
element!(u64, U64);
element!(i64, I64);
element!(f32, F32);
element!(f64, F64);

/// Applies `$body` to the vector of whatever numeric type `$data` holds,
/// bound to `$v`; `$bytes` handles opaque bytes.
macro_rules! each_numeric {
    ($data:expr, $v:ident => $body:expr, $width:ident, $bytes:ident => $other:expr) => {
        match $data {
            Data::U8($v) => $body,
            Data::I8($v) => $body,
            Data::U16($v) => $body,
            Data::I16($v) => $body,
            Data::U32($v) => $body,
            Data::I32($v) => $body,
            Data::U64($v) => $body,
            Data::I64($v) => $body,
            Data::F32($v) => $body,
            Data::F64($v) => $body,
            Data::Bytes {
                width: $width,
                data: $bytes,
            } => $other,
        }
    };
}

impl Column {
    /// A column of `len` values of 0 (all bytes 0 for opaque bytes).
    pub fn zeros(storage: StorageType, len: usize) -> Self {
        Self(match storage {
            StorageType::U8 => Data::U8(vec![0; len]),
            StorageType::I8 => Data::I8(vec![0; len]),
            StorageType::U16 => Data::U16(vec![0; len]),
            StorageType::I16 => Data::I16(vec![0; len]),
            StorageType::U32 => Data::U32(vec![0; len]),
            StorageType::I32 => Data::I32(vec![0; len]),
            StorageType::U64 => Data::U64(vec![0; len]),
            StorageType::I64 => Data::I64(vec![0; len]),
            StorageType::F32 => Data::F32(vec![0.0; len]),
            StorageType::F64 => Data::F64(vec![0.0; len]),
            StorageType::Bytes(width) => Data::Bytes {
                width,
                data: vec![0; len * usize::from(width.get())],
            },
        })
    }

    /// A column of opaque values of `width` bytes each, one after the other
    /// in `data`, whose length must be a multiple of `width`.
    pub fn from_bytes(width: NonZeroU16, data: Vec<u8>) -> Result<Self, Error> {
        if !data.len().is_multiple_of(usize::from(width.get())) {
            return Err(Error::OpaqueLength {
                width: width.get(),
                length: data.len(),
            });
        }
        Ok(Self(Data::Bytes { width, data }))
    }

    /// Asks for room for so many more values, no more than that. When the system
    /// does not have it nothing fails: the column then grows as values come.
    pub fn reserve(&mut self, more: usize) {
        let _ = each_numeric!(&mut self.0, v => v.try_reserve_exact(more), width, data => {
            data.try_reserve_exact(more.saturating_mul(usize::from(width.get())))
        });
    }

    /// Gives back the room that no value takes.
    pub fn shrink_to_fit(&mut self) {
        each_numeric!(&mut self.0, v => v.shrink_to_fit(), _width, data => data.shrink_to_fit());
    }

    /// Puts the values of another column behind its own, when both are of one type:
    /// else nothing changes, and it gives `false`.
    pub fn append(&mut self, other: &Self) -> bool {
        if self.storage() != other.storage() {
            return false;
        }
        macro_rules! same {
            ($($variant:ident),*) => {
                match (&mut self.0, &other.0) {
                    $((Data::$variant(all), Data::$variant(more)) => all.extend_from_slice(more),)*
                    (Data::Bytes { data: all, .. }, Data::Bytes { data: more, .. }) => {
                        all.extend_from_slice(more);
                    }
                    _ => {}
                }
            };
        }
        same!(U8, I8, U16, I16, U32, I32, U64, I64, F32, F64);
        true
    }

    /// The storage type of the values.
    pub fn storage(&self) -> StorageType {
        each_numeric!(&self.0, v => element_storage(v), width, _data => StorageType::Bytes(*width))
    }

    /// The number of values.
    pub fn len(&self) -> usize {
        each_numeric!(&self.0, v => v.len(), width, data => data.len() / usize::from(width.get()))
    }

    /// Whether the column holds no value.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The values, as a slice of their type.
    pub fn values(&self) -> Values<'_> {
        match &self.0 {
            Data::U8(v) => Values::U8(v),
            Data::I8(v) => Values::I8(v),
            Data::U16(v) => Values::U16(v),
            Data::I16(v) => Values::I16(v),
            Data::U32(v) => Values::U32(v),
            Data::I32(v) => Values::I32(v),
            Data::U64(v) => Values::U64(v),
            Data::I64(v) => Values::I64(v),
            Data::F32(v) => Values::F32(v),
            Data::F64(v) => Values::F64(v),
            Data::Bytes { width, data } => Values::Bytes {
                width: *width,
                data,
            },
        }
    }

    /// The values, as a mutable slice of their type.
    pub fn values_mut(&mut self) -> ValuesMut<'_> {
        match &mut self.0 {
            Data::U8(v) => ValuesMut::U8(v),
            Data::I8(v) => ValuesMut::I8(v),
            Data::U16(v) => ValuesMut::U16(v),
            Data::I16(v) => ValuesMut::I16(v),
            Data::U32(v) => ValuesMut::U32(v),
            Data::I32(v) => ValuesMut::I32(v),
            Data::U64(v) => ValuesMut::U64(v),
            Data::I64(v) => ValuesMut::I64(v),
            Data::F32(v) => ValuesMut::F32(v),
            Data::F64(v) => ValuesMut::F64(v),
            Data::Bytes { width, data } => ValuesMut::Bytes {
                width: *width,
                data,
            },
        }
    }

    /// The values when they are of type `T`.
    pub fn get<T: Element>(&self) -> Option<&[T]> {
        T::slice(self.values())
    }

    /// The values, mutable, when they are of type `T`.
    pub fn get_mut<T: Element>(&mut self) -> Option<&mut [T]> {
        T::slice_mut(self.values_mut())
    }

    /// The bytes of the values, without copying (BN-2): the values one
    /// after the other, each in the byte order of the platform, which is
    /// little-endian on every supported platform (QR-9).
    pub fn as_bytes(&self) -> &[u8] {
        each_numeric!(&self.0, v => cast::bytes_of(v), _width, data => data)
    }

    /// Writes `scaling.value(v)` for the values `start..start + out.len()`
    /// into `out`, one loop of one type per call. `false`, and nothing
    /// written, for opaque bytes.
    ///
    /// # Panics
    ///
    /// When the range is beyond the column.
    pub(crate) fn read_f64(&self, start: usize, scaling: Scaling, out: &mut [f64]) -> bool {
        let range = start..start + out.len();
        each_numeric!(
            &self.0,
            v => {
                convert(&v[range], scaling, out);
                true
            },
            _width,
            _data => false
        )
    }
}

fn element_storage<T: Element>(_: &[T]) -> StorageType {
    T::STORAGE
}

/// The monomorphic loop of [`Column::read_f64`].
#[inline]
fn convert<T: Element>(values: &[T], scaling: Scaling, out: &mut [f64]) {
    for (out, &v) in out.iter_mut().zip(values) {
        *out = scaling.value(v.to_f64());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn width(n: u16) -> NonZeroU16 {
        NonZeroU16::new(n).unwrap()
    }

    /// Of every type, whatever room there is; one of another type changes nothing.
    #[test]
    fn a_column_grows_by_the_values_of_another() {
        let opaque = |data: &[u8]| Column::from_bytes(width(2), data.to_vec()).unwrap();
        let columns: [[Column; 3]; 11] = [
            [
                vec![1u8].into(),
                vec![2u8, 3].into(),
                vec![1u8, 2, 3].into(),
            ],
            [
                vec![1i8].into(),
                vec![-2i8, 3].into(),
                vec![1i8, -2, 3].into(),
            ],
            [
                vec![1u16].into(),
                vec![2u16, 3].into(),
                vec![1u16, 2, 3].into(),
            ],
            [
                vec![1i16].into(),
                vec![-2i16, 3].into(),
                vec![1i16, -2, 3].into(),
            ],
            [
                vec![1u32].into(),
                vec![2u32, 3].into(),
                vec![1u32, 2, 3].into(),
            ],
            [
                vec![1i32].into(),
                vec![-2i32, 3].into(),
                vec![1i32, -2, 3].into(),
            ],
            [
                vec![1u64].into(),
                vec![2u64, 3].into(),
                vec![1u64, 2, 3].into(),
            ],
            [
                vec![1i64].into(),
                vec![-2i64, 3].into(),
                vec![1i64, -2, 3].into(),
            ],
            [
                vec![1f32].into(),
                vec![2f32, 3.0].into(),
                vec![1f32, 2.0, 3.0].into(),
            ],
            [
                vec![1f64].into(),
                vec![2f64, 3.0].into(),
                vec![1f64, 2.0, 3.0].into(),
            ],
            [
                opaque(&[1, 2]),
                opaque(&[3, 4, 5, 6]),
                opaque(&[1, 2, 3, 4, 5, 6]),
            ],
        ];
        for (at, [first, more, all]) in columns.iter().enumerate() {
            for room in [0, 1, 100, usize::MAX] {
                let mut column = first.clone();
                column.reserve(room);
                assert!(!column.append(&columns[(at + 1) % columns.len()][1]));
                assert_eq!(column, *first);
                assert!(column.append(more));
                column.shrink_to_fit();
                assert_eq!(column, *all);
            }
        }
        // Opaque values of another width are of another type.
        let of_three = Column::from_bytes(width(3), vec![0; 3]).unwrap();
        assert!(!opaque(&[1, 2]).append(&of_three));
    }

    #[test]
    fn zeros_of_every_storage_type() {
        for storage in [
            StorageType::U8,
            StorageType::I8,
            StorageType::U16,
            StorageType::I16,
            StorageType::U32,
            StorageType::I32,
            StorageType::U64,
            StorageType::I64,
            StorageType::F32,
            StorageType::F64,
            StorageType::Bytes(width(3)),
        ] {
            let column = Column::zeros(storage, 5);
            assert_eq!(column.storage(), storage);
            assert_eq!(column.len(), 5);
            assert_eq!(column.as_bytes().len(), 5 * storage.size());
            assert!(column.as_bytes().iter().all(|&b| b == 0));
            assert!(Column::zeros(storage, 0).is_empty());
        }
    }

    #[test]
    fn typed_access_matches_only_the_storage_type() {
        let mut column = Column::from(vec![1u16, 2, 3]);
        assert_eq!(column.get::<u16>(), Some(&[1u16, 2, 3][..]));
        assert_eq!(column.get::<i16>(), None);
        assert_eq!(column.get::<u32>(), None);
        column.get_mut::<u16>().unwrap()[1] = 20;
        assert_eq!(column.values(), Values::U16(&[1, 20, 3]));
        match column.values_mut() {
            ValuesMut::U16(v) => v[2] = 30,
            other => panic!("{other:?}"),
        }
        assert_eq!(column.get::<u16>(), Some(&[1u16, 20, 30][..]));
        assert_eq!(u16::STORAGE, StorageType::U16);
    }

    #[test]
    fn every_numeric_type_round_trips_through_its_column() {
        fn check<T: Element + PartialEq + std::fmt::Debug>(values: Vec<T>)
        where
            Column: From<Vec<T>>,
        {
            let column = Column::from(values.clone());
            assert_eq!(column.storage(), T::STORAGE);
            assert_eq!(column.len(), values.len());
            assert_eq!(column.get::<T>(), Some(&values[..]));
            assert_eq!(column.as_bytes().len(), values.len() * T::STORAGE.size());
        }
        check(vec![u8::MIN, u8::MAX]);
        check(vec![i8::MIN, i8::MAX]);
        check(vec![u16::MIN, u16::MAX]);
        check(vec![i16::MIN, i16::MAX]);
        check(vec![u32::MIN, u32::MAX]);
        check(vec![i32::MIN, i32::MAX]);
        check(vec![u64::MIN, u64::MAX]);
        check(vec![i64::MIN, i64::MAX]);
        check(vec![f32::MIN, f32::MAX]);
        check(vec![f64::MIN, f64::MAX]);
    }

    #[test]
    fn opaque_bytes_have_a_width_and_no_numeric_value() {
        let column = Column::from_bytes(width(2), vec![1, 2, 3, 4, 5, 6]).unwrap();
        assert_eq!(column.len(), 3);
        assert_eq!(column.storage(), StorageType::Bytes(width(2)));
        assert_eq!(column.as_bytes(), [1, 2, 3, 4, 5, 6]);
        assert_eq!(
            column.values(),
            Values::Bytes {
                width: width(2),
                data: &[1, 2, 3, 4, 5, 6]
            }
        );
        assert_eq!(column.get::<u8>(), None);
        let mut out = [7.0; 2];
        assert!(!column.read_f64(0, Scaling::IDENTITY, &mut out));
        assert_eq!(out, [7.0; 2]);
        assert_eq!(
            Column::from_bytes(width(4), vec![0; 6]),
            Err(Error::OpaqueLength {
                width: 4,
                length: 6
            })
        );
    }

    #[test]
    fn block_conversion_of_every_numeric_type_at_its_extremes() {
        let s = Scaling::new(0.5, -1.0).unwrap();
        let cases: Vec<(Column, Vec<f64>)> = vec![
            (vec![0u8, 255].into(), vec![0.0, 255.0]),
            (vec![-128i8, 127].into(), vec![-128.0, 127.0]),
            (vec![0u16, 65_535].into(), vec![0.0, 65_535.0]),
            (vec![-32_768i16, 32_767].into(), vec![-32_768.0, 32_767.0]),
            (vec![0u32, u32::MAX].into(), vec![0.0, 4_294_967_295.0]),
            (
                vec![i32::MIN, i32::MAX].into(),
                vec![-2_147_483_648.0, 2_147_483_647.0],
            ),
            // u64::MAX and i64::MAX round to 2^64 and 2^63, as a C++ cast does.
            (
                vec![0u64, u64::MAX].into(),
                vec![0.0, 18_446_744_073_709_551_616.0],
            ),
            (
                vec![i64::MIN, i64::MAX].into(),
                vec![-9_223_372_036_854_775_808.0, 9_223_372_036_854_775_808.0],
            ),
            (
                vec![f32::MIN, 0.1f32].into(),
                vec![f64::from(f32::MIN), f64::from(0.1f32)],
            ),
            (vec![f64::MIN, 0.1].into(), vec![f64::MIN, 0.1]),
        ];
        for (column, raw) in cases {
            let mut out = vec![f64::NAN; raw.len()];
            assert!(column.read_f64(0, s, &mut out));
            let expected: Vec<f64> = raw.iter().map(|&v| -1.0 + 0.5 * v).collect();
            assert_eq!(out, expected, "{:?}", column.storage());
            // A block that starts inside the column.
            let mut one = [0.0];
            assert!(column.read_f64(1, s, &mut one));
            assert_eq!(one[0], expected[1]);
        }
    }

    #[test]
    #[should_panic]
    fn a_block_beyond_the_column_panics() {
        let column = Column::from(vec![1i32, 2, 3]);
        let mut out = [0.0; 2];
        column.read_f64(2, Scaling::IDENTITY, &mut out);
    }
}
