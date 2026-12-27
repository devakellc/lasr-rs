//! The public header block of a LAS or LAZ file, LAS 1.0 to 1.4 (IO-22),
//! and the point count rule of IO-24.
//!
//! The checks that make a header an error, and the one that makes it a
//! warning (a LAS 1.3 header shorter than 235 bytes), are those of LASlib's
//! `LASreaderLAS::open` and `LASheader::check` (`lasreader_las.cpp` and
//! `lasdefinitions.hpp` of the LASlib vendored in lasR at `c16f7aa9`,
//! LGPL-2.1), with these differences, which the specification lists as
//! deviations: a version other than 1.0 to 1.4 is refused (D37; LASlib warns
//! and reads LAS 1.5 and later, V70); a scale of 0 or that is not finite and
//! an offset that is not finite are refused (D35; LASlib warns and reads,
//! V68). A record length shorter than the point format needs is decided by
//! the reader, which knows the size of the point data (D36).

use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::GpsTimeType;

use super::format::PointFormat;

/// The bytes of the header of LAS 1.0 to 1.2; LAS 1.3 and 1.4 add fields.
pub(crate) const HEADER_SIZE_12: u16 = 227;
/// The bytes of the header of LAS 1.3.
pub(crate) const HEADER_SIZE_13: u16 = 235;
/// The bytes of the header of LAS 1.4.
pub(crate) const HEADER_SIZE_14: u16 = 375;

/// The fields of LAS 1.4 that earlier versions lack, as the file holds them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Las14Fields {
    start_of_first_evlr: u64,
    number_of_evlrs: u32,
    point_count: u64,
    points_by_return: [u64; 15],
}

impl Las14Fields {
    /// The offset of the first extended record.
    pub fn start_of_first_evlr(&self) -> u64 {
        self.start_of_first_evlr
    }

    /// The number of extended records.
    pub fn number_of_evlrs(&self) -> u32 {
        self.number_of_evlrs
    }

    /// The 64-bit number of point records.
    pub fn point_count(&self) -> u64 {
        self.point_count
    }

    /// The 64-bit number of points by return, returns 1 to 15.
    pub fn points_by_return(&self) -> [u64; 15] {
        self.points_by_return
    }
}

/// The public header block of a LAS or LAZ file, every field as the file
/// holds it, the scales and offsets checked (DM-13). It is made only by
/// reading a file, and its fields are read-only.
#[derive(Clone, Debug, PartialEq)]
pub struct LasHeader {
    file_source_id: u16,
    global_encoding: u16,
    guid: [u8; 16],
    version_major: u8,
    version_minor: u8,
    system_identifier: [u8; 32],
    generating_software: [u8; 32],
    creation_day: u16,
    creation_year: u16,
    header_size: u16,
    offset_to_point_data: u32,
    number_of_vlrs: u32,
    point_format_byte: u8,
    point_format: PointFormat,
    point_record_length: u16,
    legacy_point_count: u32,
    legacy_points_by_return: [u32; 5],
    scaling: [Scaling; 3],
    bounds: [f64; 6],
    start_of_waveform_data: Option<u64>,
    las14: Option<Las14Fields>,
}

/// Why a header cannot be read: what is wrong, and at which byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HeaderFault {
    /// Malformed.
    Invalid {
        /// The byte of the header where the fault is.
        offset: Option<u64>,
        /// What is wrong.
        reason: String,
    },
    /// A version or a point format that lasrust does not read.
    Unsupported(String),
}

fn invalid(offset: u64, reason: impl Into<String>) -> HeaderFault {
    HeaderFault::Invalid {
        offset: Some(offset),
        reason: reason.into(),
    }
}

/// Little-endian fields of a byte slice whose length was checked.
pub(crate) struct Le<'a>(pub(crate) &'a [u8]);

impl Le<'_> {
    pub(crate) fn u8(&self, at: usize) -> u8 {
        self.0[at]
    }
    pub(crate) fn u16(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }
    pub(crate) fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.array(at))
    }
    pub(crate) fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.array(at))
    }
    pub(crate) fn f64(&self, at: usize) -> f64 {
        f64::from_le_bytes(self.array(at))
    }
    pub(crate) fn array<const N: usize>(&self, at: usize) -> [u8; N] {
        let mut out = [0; N];
        out.copy_from_slice(&self.0[at..at + N]);
        out
    }
}

impl LasHeader {
    /// Reads the header from the first bytes of a file: at least the header
    /// of its version, and all `header_size` bytes. `length` is the length
    /// of the file when known; `short_header` is set when a LAS 1.3 or 1.4
    /// header is shorter than 235 bytes, which LASlib tolerates.
    pub(crate) fn parse(
        bytes: &[u8],
        length: Option<u64>,
        short_header: &mut bool,
    ) -> Result<Self, HeaderFault> {
        let truncated = |needed: usize, what: &str| {
            invalid(
                bytes.len() as u64,
                format!(
                    "the file ends within its header: {what} needs {needed} bytes, the file has {}",
                    bytes.len()
                ),
            )
        };
        if bytes.len() < 4 || &bytes[..4] != b"LASF" {
            let found = &bytes[..bytes.len().min(4)];
            return Err(invalid(
                0,
                format!(
                    "this is not a LAS file: its first bytes are {found:?}, a LAS file starts \
                     with \"LASF\""
                ),
            ));
        }
        if bytes.len() < 26 {
            return Err(truncated(26, "the version"));
        }
        let b = Le(bytes);
        let (major, minor) = (b.u8(24), b.u8(25));
        if (major, minor) == (1, 5) {
            return Err(HeaderFault::Unsupported(
                "LAS 1.5 is not supported (lasrust reads LAS 1.0 to 1.4)".into(),
            ));
        }
        if major != 1 || minor > 4 {
            return Err(HeaderFault::Unsupported(format!(
                "LAS {major}.{minor} is not supported (lasrust reads LAS 1.0 to 1.4)"
            )));
        }
        if bytes.len() < usize::from(HEADER_SIZE_12) {
            return Err(truncated(
                usize::from(HEADER_SIZE_12),
                "a header of LAS 1.0 to 1.2",
            ));
        }
        let header_size = b.u16(94);
        if header_size < HEADER_SIZE_12 {
            return Err(invalid(
                94,
                format!("the header size is {header_size}, at least {HEADER_SIZE_12} expected"),
            ));
        }
        if minor == 4 && header_size < HEADER_SIZE_14 {
            return Err(invalid(
                94,
                format!(
                    "the header size of a LAS 1.4 file is {header_size}, at least \
                     {HEADER_SIZE_14} expected"
                ),
            ));
        }
        *short_header = minor >= 3 && header_size < HEADER_SIZE_13;
        if bytes.len() < usize::from(header_size) {
            return Err(truncated(
                usize::from(header_size),
                "the header size it gives",
            ));
        }
        let offset_to_point_data = b.u32(96);
        if offset_to_point_data < u32::from(header_size) {
            return Err(invalid(
                96,
                format!(
                    "the offset to the point data is {offset_to_point_data}, less than the \
                     header size {header_size}"
                ),
            ));
        }
        if let Some(length) = length
            && u64::from(offset_to_point_data) > length
        {
            return Err(invalid(
                96,
                format!(
                    "the offset to the point data is {offset_to_point_data}, beyond the end of \
                     the file at {length}"
                ),
            ));
        }
        let point_format_byte = b.u8(104);
        let id = point_format_byte & 0x3F;
        let Some(point_format) = PointFormat::new(id) else {
            return Err(HeaderFault::Unsupported(format!(
                "point format {id} is not supported (lasrust reads formats 0 to 10)"
            )));
        };
        let point_record_length = b.u16(105);
        let mut scaling = [Scaling::IDENTITY; 3];
        for (axis, s) in scaling.iter_mut().enumerate() {
            let (scale, offset) = (b.f64(131 + 8 * axis), b.f64(155 + 8 * axis));
            *s = Scaling::new(scale, offset).map_err(|_| {
                let name = ["X", "Y", "Z"][axis];
                invalid(
                    131 + 8 * axis as u64,
                    format!(
                        "the {name} scale is {scale} and the {name} offset {offset}: a scale \
                         must be finite and not 0, an offset finite"
                    ),
                )
            })?;
        }
        let bounds = [
            b.f64(187),
            b.f64(203),
            b.f64(219),
            b.f64(179),
            b.f64(195),
            b.f64(211),
        ];
        let start_of_waveform_data =
            (minor >= 3 && header_size >= HEADER_SIZE_13).then(|| b.u64(227));
        let las14 = (minor == 4).then(|| {
            let mut points_by_return = [0; 15];
            for (i, n) in points_by_return.iter_mut().enumerate() {
                *n = b.u64(255 + 8 * i);
            }
            Las14Fields {
                start_of_first_evlr: b.u64(235),
                number_of_evlrs: b.u32(243),
                point_count: b.u64(247),
                points_by_return,
            }
        });
        let mut legacy_points_by_return = [0; 5];
        for (i, n) in legacy_points_by_return.iter_mut().enumerate() {
            *n = b.u32(111 + 4 * i);
        }
        Ok(Self {
            file_source_id: b.u16(4),
            global_encoding: b.u16(6),
            guid: b.array(8),
            version_major: major,
            version_minor: minor,
            system_identifier: b.array(26),
            generating_software: b.array(58),
            creation_day: b.u16(90),
            creation_year: b.u16(92),
            header_size,
            offset_to_point_data,
            number_of_vlrs: b.u32(100),
            point_format_byte,
            point_format,
            point_record_length,
            legacy_point_count: b.u32(107),
            legacy_points_by_return,
            scaling,
            bounds,
            start_of_waveform_data,
            las14,
        })
    }

    /// The file source ID (bytes 4 and 5; reserved in LAS 1.0).
    pub fn file_source_id(&self) -> u16 {
        self.file_source_id
    }

    /// The global encoding (bytes 6 and 7; reserved before LAS 1.2): bit 0
    /// is the GPS time type, bit 4 says that the CRS is a WKT.
    pub fn global_encoding(&self) -> u16 {
        self.global_encoding
    }

    /// The GPS time type, bit 0 of the global encoding, in every version:
    /// LAS 1.0 and 1.1 have no such field, but lasR, LAStools and this writer
    /// set the bit there too (D67). It is given whether or not the point
    /// format has GPS times.
    pub fn gps_time_type(&self) -> GpsTimeType {
        if self.global_encoding & 1 != 0 {
            GpsTimeType::AdjustedStandard
        } else {
            GpsTimeType::Week
        }
    }

    /// The project identifier (GUID), the 16 bytes of the file.
    pub fn guid(&self) -> [u8; 16] {
        self.guid
    }

    /// The version, major and minor: 1 and 0 to 4.
    pub fn version(&self) -> (u8, u8) {
        (self.version_major, self.version_minor)
    }

    /// The system identifier, NUL-padded.
    pub fn system_identifier(&self) -> &[u8; 32] {
        &self.system_identifier
    }

    /// The generating software, NUL-padded.
    pub fn generating_software(&self) -> &[u8; 32] {
        &self.generating_software
    }

    /// The day of the year of the creation date.
    pub fn creation_day(&self) -> u16 {
        self.creation_day
    }

    /// The year of the creation date.
    pub fn creation_year(&self) -> u16 {
        self.creation_year
    }

    /// The size of the header, at least that of its version; the bytes
    /// beyond the standard fields are not read.
    pub fn header_size(&self) -> u16 {
        self.header_size
    }

    /// The offset of the first point record.
    pub fn offset_to_point_data(&self) -> u32 {
        self.offset_to_point_data
    }

    /// The number of variable-length records the header counts.
    pub fn number_of_vlrs(&self) -> u32 {
        self.number_of_vlrs
    }

    /// The point format byte as the file holds it: bit 7 or bit 6 set marks
    /// a compressed file (LAZ).
    pub fn point_format_byte(&self) -> u8 {
        self.point_format_byte
    }

    /// The point format, the byte without its two high bits.
    pub fn point_format(&self) -> PointFormat {
        self.point_format
    }

    /// The point record length the header gives. It may be shorter than the
    /// point format needs, when the file holds records of the format's
    /// length ([`LasFile::record_length`](super::LasFile::record_length)).
    pub fn point_record_length(&self) -> u16 {
        self.point_record_length
    }

    /// The legacy, 32-bit number of point records.
    pub fn legacy_point_count(&self) -> u32 {
        self.legacy_point_count
    }

    /// The legacy number of points by return, returns 1 to 5.
    pub fn legacy_points_by_return(&self) -> [u32; 5] {
        self.legacy_points_by_return
    }

    /// The scales and offsets of X, Y and Z.
    pub fn scaling(&self) -> [Scaling; 3] {
        self.scaling
    }

    /// The declared bounds, `[xmin, ymin, zmin, xmax, ymax, zmax]`, as the
    /// header holds them: points may lie outside (V28).
    pub fn bounds(&self) -> [f64; 6] {
        self.bounds
    }

    /// The offset of the waveform data packet record, LAS 1.3 and 1.4 with
    /// a header of at least 235 bytes.
    pub fn start_of_waveform_data(&self) -> Option<u64> {
        self.start_of_waveform_data
    }

    /// The fields of LAS 1.4.
    pub fn las14(&self) -> Option<&Las14Fields> {
        self.las14.as_ref()
    }

    /// Whether bit 7 or bit 6 of the point format byte is set, which marks
    /// a compressed file (LAZ) as LASlib and PDAL read it.
    pub fn is_compressed(&self) -> bool {
        self.point_format_byte & 0xC0 != 0
    }

    /// The extra bytes of each point record: the bytes after the standard
    /// fields of the point format, none when the header's record length is
    /// shorter than they are.
    pub fn extra_bytes(&self) -> u16 {
        self.point_record_length
            .saturating_sub(self.point_format.size())
    }

    /// The point counts of the header, for the rule of IO-24.
    pub fn point_counts(&self) -> PointCounts {
        PointCounts {
            legacy: self.legacy_point_count,
            extended: self.las14.as_ref().map(|f| f.point_count),
        }
    }

    /// The number of extended records, 0 before LAS 1.4.
    pub fn number_of_evlrs(&self) -> u32 {
        self.las14.as_ref().map_or(0, |f| f.number_of_evlrs)
    }
}

/// The point counts of a header: the legacy 32-bit count and, in LAS 1.4,
/// the 64-bit count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointCounts {
    /// The legacy count.
    pub legacy: u32,
    /// The 64-bit count of LAS 1.4.
    pub extended: Option<u64>,
}

/// The count of a header chosen by [`PointCounts::resolve`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedCount {
    /// The number of point records to read.
    pub count: u64,
    /// Whether the two counts disagreed, which IO-24 tolerates with a
    /// warning.
    pub disagreed: bool,
}

impl PointCounts {
    /// The count of IO-24. Before LAS 1.4 the legacy count. In LAS 1.4 the
    /// two counts agree when the legacy one is 0, as it must be for point
    /// formats 6 to 10 and for more than 2^32 − 1 points, or equals the
    /// 64-bit one; that count is used. When they disagree, the one that
    /// `matches` accepts is used, the 64-bit one first, else the 64-bit one
    /// (V27). `matches` says whether a count fits the point records the
    /// file holds: for an uncompressed file the number of complete records
    /// between the point data and what follows; for a LAZ file what its
    /// chunk table allows, more than (n − 1) × s and at most n × s for n
    /// chunks of s points, or the sum of the counts of chunks of variable
    /// size (work package P1-3 supplies it).
    pub fn resolve(self, matches: impl Fn(u64) -> bool) -> ResolvedCount {
        let legacy = u64::from(self.legacy);
        match self.extended {
            None => ResolvedCount {
                count: legacy,
                disagreed: false,
            },
            Some(extended) if legacy == 0 || legacy == extended => ResolvedCount {
                count: extended,
                disagreed: false,
            },
            Some(extended) => ResolvedCount {
                count: if !matches(extended) && matches(legacy) {
                    legacy
                } else {
                    extended
                },
                disagreed: true,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_count_of_io24() {
        let counts = |legacy, extended| PointCounts { legacy, extended };
        let held = |n: u64| move |c: u64| c == n;
        // Before LAS 1.4, the legacy count whatever the file holds.
        assert_eq!(
            counts(60, None).resolve(held(100)),
            ResolvedCount {
                count: 60,
                disagreed: false
            }
        );
        // A legacy count of 0 does not disagree.
        assert_eq!(counts(0, Some(100)).resolve(held(7)).count, 100);
        assert!(!counts(0, Some(100)).resolve(held(7)).disagreed);
        assert!(!counts(100, Some(100)).resolve(held(7)).disagreed);
        // The count that matches the file, else the 64-bit one.
        let r = counts(60, Some(100)).resolve(held(100));
        assert_eq!((r.count, r.disagreed), (100, true));
        assert_eq!(counts(100, Some(60)).resolve(held(100)).count, 100);
        assert_eq!(counts(100, Some(60)).resolve(held(60)).count, 60);
        assert_eq!(counts(100, Some(60)).resolve(held(80)).count, 60);
        assert_eq!(counts(100, Some(0)).resolve(held(100)).count, 100);
        // When both match (a LAZ chunk table can allow both), the 64-bit.
        assert_eq!(counts(90, Some(95)).resolve(|c| c > 80).count, 95);
    }
}
