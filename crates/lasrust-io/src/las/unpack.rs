//! Unpacking point records into columns (DM-11): one pass over the records
//! of a batch per column, each a loop of one type that the compiler can
//! vectorise, with no dispatch on the point format or the storage type
//! inside it. The dispatch happens once per column, on its [`Decode`].
//!
//! The records come as one slice, `len` bytes each, as they lie in an
//! uncompressed file or as a LAZ decoder writes them (work package P1-3), so
//! the same code serves both.

use std::num::NonZeroU16;

use lasrust_core::column::Column;

use super::format::Decode;

/// A number read from little-endian bytes.
trait FromLe: Copy + Default {
    const SIZE: usize;
    fn from_le(bytes: &[u8]) -> Self;
}

macro_rules! from_le {
    ($($t:ty),*) => {$(
        impl FromLe for $t {
            const SIZE: usize = std::mem::size_of::<$t>();
            #[inline(always)]
            fn from_le(bytes: &[u8]) -> Self {
                let mut b = [0; std::mem::size_of::<$t>()];
                b.copy_from_slice(bytes);
                <$t>::from_le_bytes(b)
            }
        }
    )*};
}

from_le!(u8, i8, u16, i16, u32, i32, u64, i64, f32, f64);

/// The values of a field at `offset` of each record.
fn field<T: FromLe>(records: &[u8], len: usize, offset: usize) -> Vec<T>
where
    Column: From<Vec<T>>,
{
    let end = offset + T::SIZE;
    if end > len {
        // Never with the layouts of this module; the test lets the bounds
        // checks of the loop go.
        return vec![T::default(); records.len() / len];
    }
    records
        .chunks_exact(len)
        .map(|r| T::from_le(&r[offset..end]))
        .collect()
}

/// The bits `(byte >> shift) & mask` of the byte at `offset` of each record.
fn bits(records: &[u8], len: usize, offset: usize, shift: u8, mask: u8) -> Vec<u8> {
    if offset >= len {
        return vec![0; records.len() / len];
    }
    records
        .chunks_exact(len)
        .map(|r| (r[offset] >> shift) & mask)
        .collect()
}

/// The column of `decode` for the records of `records`, `len` bytes each.
/// `zero` is the column of [`Decode::Zero`], made by the caller, who knows
/// its storage.
pub(crate) fn column(
    records: &[u8],
    len: usize,
    decode: Decode,
    zero: impl Fn() -> Column,
) -> Column {
    match decode {
        Decode::U8(o) => field::<u8>(records, len, o).into(),
        Decode::I8(o) => field::<i8>(records, len, o).into(),
        Decode::U16(o) => field::<u16>(records, len, o).into(),
        Decode::I16(o) => field::<i16>(records, len, o).into(),
        Decode::U32(o) => field::<u32>(records, len, o).into(),
        Decode::I32(o) => field::<i32>(records, len, o).into(),
        Decode::U64(o) => field::<u64>(records, len, o).into(),
        Decode::I64(o) => field::<i64>(records, len, o).into(),
        Decode::F32(o) => field::<f32>(records, len, o).into(),
        Decode::F64(o) => field::<f64>(records, len, o).into(),
        Decode::Bits {
            offset,
            shift,
            mask,
        } => bits(records, len, offset, shift, mask).into(),
        Decode::Opaque { offset, width } => {
            let n = records.len() / len;
            let mut data = Vec::with_capacity(n * width);
            for r in records.chunks_exact(len) {
                data.extend_from_slice(&r[offset..offset + width]);
            }
            // A width of at least 1 and below 2^16, so the data are a whole
            // number of values.
            let width = NonZeroU16::new(width as u16).unwrap_or(NonZeroU16::MIN);
            Column::from_bytes(width, data).unwrap_or_else(|_| zero())
        }
        Decode::Zero => zero(),
    }
}

/// The flags column ([`lasrust_core::flags`]) of the records, keeping the bits
/// of `mask`. Formats 6 to 10 hold the six flags in the byte at offset 15 in
/// the bits of the flags column; formats 0 to 5 hold the scan direction and
/// the edge of flight line in bits 6 and 7 of the byte at offset 14, and
/// synthetic, key-point and withheld in bits 5 to 7 of the classification
/// byte at offset 15.
pub(crate) fn flags(records: &[u8], len: usize, extended: bool, mask: u8) -> Vec<u8> {
    if extended {
        records.chunks_exact(len).map(|r| r[15] & mask).collect()
    } else {
        records
            .chunks_exact(len)
            .map(|r| ((r[14] & 0xC0) | (r[15] >> 5)) & mask)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasrust_core::column::Values;
    use lasrust_core::flags::{Flag, LAS};

    #[test]
    fn fields_bits_opaque_and_flags_of_records() {
        // Two records of 8 bytes.
        let records = [
            0x01,
            0x02,
            0x03,
            0x04,
            0b1010_0111,
            0xFF,
            0xAA,
            0xBB, //
            0xFE,
            0xFF,
            0xFF,
            0xFF,
            0b0101_1000,
            0x00,
            0xCC,
            0xDD,
        ];
        let zero = || Column::zeros(lasrust_core::StorageType::U8, 2);
        assert_eq!(
            column(&records, 8, Decode::I32(0), zero).values(),
            Values::I32(&[0x0403_0201, -2])
        );
        assert_eq!(
            column(&records, 8, Decode::U16(6), zero).values(),
            Values::U16(&[0xBBAA, 0xDDCC])
        );
        let bits = Decode::Bits {
            offset: 4,
            shift: 3,
            mask: 0x07,
        };
        assert_eq!(
            column(&records, 8, bits, zero).values(),
            Values::U8(&[4, 3])
        );
        let opaque = Decode::Opaque {
            offset: 5,
            width: 2,
        };
        assert_eq!(
            column(&records, 8, opaque, zero).as_bytes(),
            [0xFF, 0xAA, 0x00, 0xCC]
        );
        assert_eq!(
            column(&records, 8, Decode::Zero, zero).values(),
            Values::U8(&[0, 0])
        );
    }

    #[test]
    fn flags_of_both_layouts() {
        // Format 0 to 5: byte 14 scan direction and edge, byte 15 class 3
        // with synthetic and withheld.
        let mut legacy = [0u8; 20];
        legacy[14] = 0b1100_0001;
        legacy[15] = 0b1010_0011;
        let f = flags(&legacy, 20, false, LAS)[0];
        for (flag, set) in [
            (Flag::ScanDirectionFlag, true),
            (Flag::EdgeOfFlightline, true),
            (Flag::Synthetic, true),
            (Flag::Keypoint, false),
            (Flag::Withheld, true),
            (Flag::Overlap, false),
        ] {
            assert_eq!(flag.is_set(f), set, "{flag:?}");
        }
        // Formats 6 to 10: byte 15 as is, the scanner channel masked off.
        let mut extended = [0u8; 30];
        extended[15] = 0b0111_1010;
        assert_eq!(flags(&extended, 30, true, LAS), [0b0100_1010]);
        // A mask keeps the flags asked for.
        assert_eq!(flags(&extended, 30, true, Flag::Overlap.mask()), [0b1000]);
    }
}
