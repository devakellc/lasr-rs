//! The flags column: one `u8` per point that holds the six LAS flags of
//! DM-2 and two marks of the engine. This is the one place where its layout
//! is defined.
//!
//! | Bit | Mask | Content |
//! |---|---|---|
//! | 0 | `0x01` | `Synthetic` |
//! | 1 | `0x02` | `Keypoint` |
//! | 2 | `0x04` | `Withheld` |
//! | 3 | `0x08` | `Overlap` |
//! | 4 | `0x10` | [`BUFFERED`]: the point is a buffer point of its chunk (DM-8, DM-23) |
//! | 5 | `0x20` | [`REMOVED`]: a stage removed the point, and the engine compacts the columns when the stage returns (DM-10) |
//! | 6 | `0x40` | `ScanDirectionFlag` |
//! | 7 | `0x80` | `EdgeOfFlightline` |
//!
//! The LAS flags sit where LAS point formats 6 to 10 put them in the byte at
//! offset 15 of a record, so that byte masked with [`LAS`] is the flags of a
//! point; the scanner channel, which occupies bits 4 and 5 of that byte, is a
//! column of its own. Formats 0 to 5 hold `Synthetic`, `Keypoint` and
//! `Withheld` in bits 5 to 7 of the classification byte and the other two in
//! bits 6 and 7 of the byte at offset 14. The two engine bits are never
//! written to a file and are not attributes. A schema lists the flags its
//! source has ([`Schema::flags`](crate::Schema::flags)); the column exists in
//! every point cloud.

/// One of the six LAS flags of DM-2, each one bit of the flags column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Flag {
    /// `Synthetic`: created by a technique other than direct observation.
    Synthetic,
    /// `Keypoint`: a model key-point.
    Keypoint,
    /// `Withheld`: to be considered deleted.
    Withheld,
    /// `Overlap`: in the overlap of two or more swaths; formats 6 to 10.
    Overlap,
    /// `ScanDirectionFlag`: the direction of the scanner mirror.
    ScanDirectionFlag,
    /// `EdgeOfFlightline`: the last point of a scan line.
    EdgeOfFlightline,
}

impl Flag {
    /// The six flags in lasR's order (`LASio.cpp`), which lists them after
    /// the other attributes in this order.
    pub const ALL: [Self; 6] = [
        Self::EdgeOfFlightline,
        Self::ScanDirectionFlag,
        Self::Synthetic,
        Self::Keypoint,
        Self::Withheld,
        Self::Overlap,
    ];

    /// The bit of the flag in the flags column, from 0.
    pub const fn bit(self) -> u32 {
        match self {
            Self::Synthetic => 0,
            Self::Keypoint => 1,
            Self::Withheld => 2,
            Self::Overlap => 3,
            Self::ScanDirectionFlag => 6,
            Self::EdgeOfFlightline => 7,
        }
    }

    /// The mask of the flag in the flags column.
    pub const fn mask(self) -> u8 {
        1 << self.bit()
    }

    /// The canonical name of the flag (DM-2).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Synthetic => "Synthetic",
            Self::Keypoint => "Keypoint",
            Self::Withheld => "Withheld",
            Self::Overlap => "Overlap",
            Self::ScanDirectionFlag => "ScanDirectionFlag",
            Self::EdgeOfFlightline => "EdgeOfFlightline",
        }
    }

    /// The flag of a canonical name; names are exact (DM-5).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|flag| flag.name() == name)
    }

    /// Whether the flag is set in a byte of the flags column.
    #[inline]
    pub const fn is_set(self, flags: u8) -> bool {
        flags & self.mask() != 0
    }
}

/// The mark of a buffer point (DM-8, DM-23).
pub const BUFFERED: u8 = 1 << 4;

/// The mark of a point that a stage removed (DM-10).
pub const REMOVED: u8 = 1 << 5;

/// The bits of the six LAS flags.
pub const LAS: u8 = 0b1100_1111;

/// The bits of the engine: [`BUFFERED`] and [`REMOVED`].
pub const ENGINE: u8 = BUFFERED | REMOVED;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flags_and_the_engine_marks_take_distinct_bits_of_one_byte() {
        let mut seen = 0u8;
        for flag in Flag::ALL {
            assert_eq!(flag.mask().count_ones(), 1);
            assert_eq!(seen & flag.mask(), 0, "{flag:?}");
            seen |= flag.mask();
            assert_eq!(Flag::from_name(flag.name()), Some(flag));
        }
        assert_eq!(seen, LAS);
        assert_eq!(LAS & ENGINE, 0);
        assert_eq!(LAS | ENGINE, 0xFF);
        assert_eq!(BUFFERED & REMOVED, 0);
        assert_eq!(Flag::from_name("withheld"), None);
        assert_eq!(Flag::from_name("flags"), None);
    }

    #[test]
    fn the_flags_byte_of_formats_6_to_10_is_the_flags_column_masked() {
        // Format 6, byte 15: classification flags in bits 0 to 3 (synthetic,
        // key-point, withheld, overlap), scanner channel in 4 and 5, scan
        // direction in 6, edge of flight line in 7 (LAS 1.4 R15, table 15).
        let byte_15: u8 = 0b1011_0101; // edge, channel 3, withheld, synthetic
        let flags = byte_15 & LAS;
        assert!(Flag::EdgeOfFlightline.is_set(flags));
        assert!(!Flag::ScanDirectionFlag.is_set(flags));
        assert!(Flag::Withheld.is_set(flags));
        assert!(Flag::Synthetic.is_set(flags));
        assert!(!Flag::Keypoint.is_set(flags));
        assert!(!Flag::Overlap.is_set(flags));
        assert_eq!(flags & ENGINE, 0);
    }
}
