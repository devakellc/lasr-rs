//! Warnings: what a reader tolerated, returned to the caller as values.
//!
//! The library prints nothing and keeps no global state. A reader collects
//! the warnings of a source when it opens it (IO-24: each tolerated defect
//! "produces a warning that names the file") and gives them with the opened
//! source, once, however many batches are then read from it. A warning
//! names its source and compares equal to the same warning of the same
//! source, so that the engine can report each once per run.

use std::fmt;

use crate::location::Location;

/// Something a reader tolerated in a source, and the source.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Warning {
    /// The source, printed as its location prints it (IO-4).
    pub location: Location,
    /// What was tolerated.
    pub kind: WarningKind,
}

/// What a reader tolerated. The first five are the defects of IO-24; the
/// others are tolerated as LASlib, and therefore lasR, tolerates them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WarningKind {
    /// The legacy and the 64-bit point counts of a LAS 1.4 header disagree;
    /// `used` is the one that matches the records the file holds, else the
    /// 64-bit one (IO-24, V27).
    PointCountsDisagree {
        /// The legacy, 32-bit count.
        legacy: u32,
        /// The 64-bit count.
        extended: u64,
        /// The count used.
        used: u64,
    },
    /// The file holds more point records than its header counts: the count
    /// is used, as lasR and PDAL do (IO-24).
    MoreRecordsThanCounted {
        /// The count of the header.
        count: u64,
        /// The complete records the file holds.
        held: u64,
    },
    /// The extra-bytes record is not a whole number of 192-byte
    /// descriptors: the bytes after the last whole one are ignored, as
    /// LASlib ignores them (IO-24).
    ExtraBytesLength {
        /// The length of the record, or of all of them when the file holds
        /// several.
        length: u64,
    },
    /// The extra-bytes descriptors describe bytes that the point records do
    /// not have (lasR issue 117, IO-24): each attribute they do not hold
    /// whole reads as 0, as in lasR.
    ExtraBytesUnbacked {
        /// The bytes the descriptors describe.
        described: u64,
        /// The extra bytes each point record has.
        held: u64,
        /// The attributes that read as 0.
        attributes: Vec<String>,
    },
    /// The header counts more variable-length records than fit before the
    /// point data: the records present are read, as LASlib reads them
    /// (IO-24).
    MissingRecords {
        /// The number of records the header counts.
        declared: u32,
        /// The number of records read.
        present: u32,
    },
    /// A GeoTIFF key directory counts more keys than it holds: the keys it
    /// holds are read, as LASlib reads them (IO-24).
    GeoKeysTruncated {
        /// The number of keys the directory counts.
        declared: u16,
        /// The number of keys it holds.
        held: u16,
    },
    /// A variable-length record runs past the start of the point data: its
    /// payload is cut there, as LASlib cuts it.
    RecordCut {
        /// The record, counted from 0 in file order.
        index: u32,
        /// The length its header gives.
        length: u16,
        /// The bytes kept.
        kept: u16,
    },
    /// An extra-bytes descriptor of type 0 that describes no byte: there is
    /// nothing to carry, and it is not kept.
    ExtraBytesEmpty {
        /// Its name.
        name: String,
    },
    /// An extra-bytes attribute whose name an attribute read before it
    /// already has, or that has no name: its bytes are carried unread under
    /// another name, with its descriptor (DM-3).
    ExtraBytesRenamed {
        /// The name of its descriptor.
        name: String,
        /// The name it is carried under.
        carried_as: String,
    },
    /// An extra-bytes descriptor of type 1 to 10 whose scale is 0 or not
    /// finite, or whose offset is not finite: its bytes are carried unread,
    /// with its descriptor (DM-3).
    ExtraBytesScaling {
        /// The name of its descriptor.
        name: String,
        /// The scale it gives, as the bits of an `f64`.
        scale: u64,
        /// The offset it gives, as the bits of an `f64`.
        offset: u64,
    },
    /// A LAS 1.3 or 1.4 header whose size is below the 235 bytes of LAS 1.3:
    /// it has no start of waveform data, as LASlib reads it.
    ShortHeader {
        /// The header size the file gives.
        size: u16,
    },
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.location)?;
        match &self.kind {
            WarningKind::PointCountsDisagree {
                legacy,
                extended,
                used,
            } => write!(
                f,
                "the legacy point count ({legacy}) and the 64-bit point count ({extended}) \
                 disagree; {used} points are read"
            ),
            WarningKind::MoreRecordsThanCounted { count, held } => write!(
                f,
                "the file holds {held} point records, its header counts {count}; {count} are read"
            ),
            WarningKind::ExtraBytesLength { length } => write!(
                f,
                "the extra-bytes record is {length} bytes long, not a whole number of \
                 descriptors of 192 bytes; the {} bytes after the last whole one are ignored",
                length % 192
            ),
            WarningKind::ExtraBytesUnbacked {
                described,
                held,
                attributes,
            } => write!(
                f,
                "malformed extra bytes: the descriptors describe {described} bytes, each point \
                 record holds {held}; {} read as 0",
                attributes.join(", ")
            ),
            WarningKind::MissingRecords { declared, present } => write!(
                f,
                "the header counts {declared} variable-length records, {present} fit before the \
                 point data and are read"
            ),
            WarningKind::GeoKeysTruncated { declared, held } => write!(
                f,
                "the GeoTIFF key directory counts {declared} keys and holds {held}; the {held} \
                 are read"
            ),
            WarningKind::RecordCut {
                index,
                length,
                kept,
            } => write!(
                f,
                "variable-length record {index} is {length} bytes long and runs past the start \
                 of the point data; its first {kept} bytes are kept"
            ),
            WarningKind::ExtraBytesEmpty { name } => write!(
                f,
                "the extra-bytes descriptor '{name}' of type 0 describes no byte and is not kept"
            ),
            WarningKind::ExtraBytesRenamed { name, carried_as } => write!(
                f,
                "the extra-bytes attribute '{name}' has the name of an attribute read before it, \
                 or none; its bytes are carried unread as '{carried_as}'"
            ),
            WarningKind::ExtraBytesScaling {
                name,
                scale,
                offset,
            } => write!(
                f,
                "the extra-bytes attribute '{name}' has the scale {} and the offset {}, which \
                 make no value; its bytes are carried unread",
                f64::from_bits(*scale),
                f64::from_bits(*offset)
            ),
            WarningKind::ShortHeader { size } => write!(
                f,
                "the header is {size} bytes long, less than the 235 bytes of LAS 1.3; it is read \
                 without a start of waveform data"
            ),
        }
    }
}
