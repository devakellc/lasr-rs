//! LAS point formats 0 to 10: the size of their standard fields, the format
//! whose attributes each is read with (DM-4), and where each canonical
//! attribute of DM-2 sits in a record (LAS 1.4 R15, "Point Data Records").
//!
//! The sizes are those of LASzip's `LASzip::setup` (`laszip.cpp` of the
//! LASzip vendored in lasR at `c16f7aa9`, Apache-2.0), which are the sizes
//! of the LAS specification.

use lasrust_core::attribute::{Attribute, canonical};

/// A point format of LAS 1.0 to 1.4: 0 to 10.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PointFormat(u8);

/// The size of the standard fields of each format, wave packets included.
const SIZES: [u16; 11] = [20, 28, 26, 34, 57, 63, 30, 36, 38, 59, 67];

impl PointFormat {
    /// The format of this number, 0 to 10.
    pub const fn new(id: u8) -> Option<Self> {
        if id <= 10 { Some(Self(id)) } else { None }
    }

    /// The number of the format.
    pub const fn id(self) -> u8 {
        self.0
    }

    /// The bytes of the standard fields of a record, wave packet included:
    /// 20, 28, 26, 34, 57, 63, 30, 36, 38, 59 and 67 for formats 0 to 10.
    /// Extra bytes follow them.
    pub const fn size(self) -> u16 {
        SIZES[self.0 as usize]
    }

    /// The format whose attributes a record of this format is read with:
    /// formats 4, 5, 9 and 10 are read as 1, 3, 6 and 8, their wave packet
    /// dropped (DM-4); the others as themselves. The wave packet follows
    /// the fields of that format, so their offsets are the same.
    pub const fn read_as(self) -> Self {
        Self(match self.0 {
            4 => 1,
            5 => 3,
            9 => 6,
            10 => 8,
            id => id,
        })
    }

    /// Whether the format is one of 6 to 10, whose records have 4-bit return
    /// numbers, a full classification byte, the overlap flag, a scanner
    /// channel and a scan angle in steps of 0.006 degree.
    pub const fn is_extended(self) -> bool {
        self.0 >= 6
    }

    /// Whether the records hold a GPS time.
    pub const fn has_gps_time(self) -> bool {
        !matches!(self.0, 0 | 2)
    }

    /// Whether the records hold red, green and blue.
    pub const fn has_rgb(self) -> bool {
        matches!(self.0, 2 | 3 | 5 | 7 | 8 | 10)
    }

    /// Whether the records hold near infrared.
    pub const fn has_nir(self) -> bool {
        matches!(self.0, 8 | 10)
    }
}

/// The names of the canonical attributes and flags of DM-2, which an
/// extra-bytes attribute never takes, whether the point format of its file
/// has them or not (D34).
pub(crate) const RESERVED_NAMES: [&str; 22] = [
    "X",
    "Y",
    "Z",
    "Intensity",
    "ReturnNumber",
    "NumberOfReturns",
    "Classification",
    "UserData",
    "ScanAngle",
    "PointSourceID",
    "gpstime",
    "ScannerChannel",
    "R",
    "G",
    "B",
    "NIR",
    "Synthetic",
    "Keypoint",
    "Withheld",
    "Overlap",
    "ScanDirectionFlag",
    "EdgeOfFlightline",
];

/// How the values of one column are taken from a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decode {
    /// A little-endian `u8` at this offset.
    U8(usize),
    /// A little-endian `i8` at this offset.
    I8(usize),
    /// A little-endian `u16` at this offset.
    U16(usize),
    /// A little-endian `i16` at this offset.
    I16(usize),
    /// A little-endian `u32` at this offset.
    U32(usize),
    /// A little-endian `i32` at this offset.
    I32(usize),
    /// A little-endian `u64` at this offset.
    U64(usize),
    /// A little-endian `i64` at this offset.
    I64(usize),
    /// A little-endian `f32` at this offset.
    F32(usize),
    /// A little-endian `f64` at this offset.
    F64(usize),
    /// Bits of the byte at `offset`: `(byte >> shift) & mask`, as `u8`.
    Bits {
        /// The byte.
        offset: usize,
        /// The first bit.
        shift: u8,
        /// The mask applied after the shift.
        mask: u8,
    },
    /// `width` bytes at `offset`, copied.
    Opaque {
        /// The first byte.
        offset: usize,
        /// The number of bytes.
        width: usize,
    },
    /// No byte of the record: every value is 0. An extra-bytes attribute
    /// that the records do not hold (IO-24, lasR issue 117).
    Zero,
}

/// The canonical attributes of a format that is read as itself (see
/// [`PointFormat::read_as`]), in lasR's order (`LASio.cpp`,
/// `populate_header`), with where each is in a record. `X`, `Y` and `Z`,
/// at offsets 0, 4 and 8, are not listed; the flags neither.
pub(crate) fn canonical_fields(format: PointFormat) -> Vec<(Attribute, Decode)> {
    let format = format.read_as();
    let mut fields = vec![(canonical::INTENSITY, Decode::U16(12))];
    if format.is_extended() {
        fields.extend([
            (
                canonical::RETURN_NUMBER,
                Decode::Bits {
                    offset: 14,
                    shift: 0,
                    mask: 0x0F,
                },
            ),
            (
                canonical::NUMBER_OF_RETURNS,
                Decode::Bits {
                    offset: 14,
                    shift: 4,
                    mask: 0x0F,
                },
            ),
            (canonical::CLASSIFICATION, Decode::U8(16)),
            (canonical::USER_DATA, Decode::U8(17)),
            (canonical::POINT_SOURCE_ID, Decode::U16(20)),
            (canonical::SCAN_ANGLE, Decode::I16(18)),
            (
                canonical::SCANNER_CHANNEL,
                Decode::Bits {
                    offset: 15,
                    shift: 4,
                    mask: 0x03,
                },
            ),
            (canonical::GPS_TIME, Decode::F64(22)),
        ]);
        if format.has_rgb() {
            fields.extend([
                (canonical::R, Decode::U16(30)),
                (canonical::G, Decode::U16(32)),
                (canonical::B, Decode::U16(34)),
            ]);
        }
        if format.has_nir() {
            fields.push((canonical::NIR, Decode::U16(36)));
        }
    } else {
        fields.extend([
            (
                canonical::RETURN_NUMBER,
                Decode::Bits {
                    offset: 14,
                    shift: 0,
                    mask: 0x07,
                },
            ),
            (
                canonical::NUMBER_OF_RETURNS,
                Decode::Bits {
                    offset: 14,
                    shift: 3,
                    mask: 0x07,
                },
            ),
            // The three flag bits of the classification byte are split off.
            (
                canonical::CLASSIFICATION,
                Decode::Bits {
                    offset: 15,
                    shift: 0,
                    mask: 0x1F,
                },
            ),
            (canonical::USER_DATA, Decode::U8(17)),
            (canonical::POINT_SOURCE_ID, Decode::U16(18)),
            (canonical::SCAN_ANGLE_RANK, Decode::I8(16)),
        ]);
        if format.has_gps_time() {
            fields.push((canonical::GPS_TIME, Decode::F64(20)));
        }
        if format.has_rgb() {
            // After the GPS time when there is one.
            let at = if format.has_gps_time() { 28 } else { 20 };
            fields.extend([
                (canonical::R, Decode::U16(at)),
                (canonical::G, Decode::U16(at + 2)),
                (canonical::B, Decode::U16(at + 4)),
            ]);
        }
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_names_are_those_of_dm2() {
        let mut names: Vec<String> = canonical_fields(PointFormat::new(10).unwrap())
            .iter()
            .map(|(a, _)| a.name().to_owned())
            .chain(["X", "Y", "Z"].map(String::from))
            .chain(lasrust_core::flags::Flag::ALL.map(|f| f.name().to_owned()))
            .collect();
        names.sort();
        let mut reserved = RESERVED_NAMES.map(String::from).to_vec();
        reserved.sort();
        assert_eq!(names, reserved);
    }

    #[test]
    fn sizes_and_contents_of_the_eleven_formats() {
        assert_eq!(PointFormat::new(11), None);
        for id in 0..=10u8 {
            let f = PointFormat::new(id).unwrap();
            assert_eq!(f.id(), id);
            // Formats with a wave packet are their base format and 29 bytes.
            let base = f.read_as();
            if base != f {
                assert_eq!(f.size(), base.size() + 29, "{id}");
                assert_eq!(base.read_as(), base);
            }
            assert_eq!(f.is_extended(), id >= 6);
            // Every field lies within the standard fields of the format it
            // is read as.
            for (attribute, decode) in canonical_fields(f) {
                let end = match decode {
                    Decode::U8(o) | Decode::I8(o) | Decode::Bits { offset: o, .. } => o + 1,
                    Decode::U16(o) | Decode::I16(o) => o + 2,
                    Decode::F64(o) => o + 8,
                    other => panic!("{other:?}"),
                };
                assert!(end <= usize::from(base.size()), "{id} {}", attribute.name());
            }
        }
        let names = |id: u8| -> Vec<String> {
            canonical_fields(PointFormat::new(id).unwrap())
                .iter()
                .map(|(a, _)| a.name().to_owned())
                .collect()
        };
        assert_eq!(
            names(0),
            [
                "Intensity",
                "ReturnNumber",
                "NumberOfReturns",
                "Classification",
                "UserData",
                "PointSourceID",
                "ScanAngle"
            ]
        );
        assert_eq!(names(5), names(3));
        assert_eq!(names(3).len(), 11);
        assert_eq!(names(10), names(8));
        assert_eq!(
            names(8)[5..],
            [
                "PointSourceID",
                "ScanAngle",
                "ScannerChannel",
                "gpstime",
                "R",
                "G",
                "B",
                "NIR"
            ]
        );
    }
}
