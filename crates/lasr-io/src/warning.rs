//! Warnings: what a reader tolerated, returned to the caller as values.
//!
//! The library prints nothing and keeps no global state. A reader collects
//! the warnings of a source when it opens it (IO-24: each tolerated defect
//! "produces a warning that names the file") and gives them with the opened
//! source, once, however many batches are then read from it. A warning
//! names its source and compares equal to the same warning of the same
//! source, so that the engine can report each once per run. Each time a
//! source is read from, it gives at most [`MAX_WARNINGS_PER_KIND`] warnings of
//! each kind and, for a kind that occurred more often, one that counts the
//! others ([`WarningKind::Omitted`]): every kind that occurred is given,
//! whatever the others, and a file cannot make its reader keep an unbounded
//! list.

use std::collections::HashMap;
use std::mem::{Discriminant, discriminant};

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
    /// An extra-bytes record is not a whole number of 192-byte descriptors:
    /// the bytes after its last whole one are ignored, as LASlib ignores
    /// them (IO-24).
    ExtraBytesLength {
        /// The record, counted from 0 among the extra-bytes records.
        record: u32,
        /// Its length.
        length: u64,
    },
    /// The extra-bytes descriptors describe bytes that the point records do
    /// not have (lasR issue 117, IO-24). A typed attribute that the records
    /// do not hold whole reads as 0, as in lasR, up to
    /// [`MAX_ZERO_ATTRIBUTES`](crate::las::MAX_ZERO_ATTRIBUTES) of them; the
    /// others, opaque bytes or beyond that number, are dropped.
    ExtraBytesUnbacked {
        /// The bytes the descriptors describe.
        described: u64,
        /// The extra bytes each point record has.
        held: u64,
        /// The attributes that read as 0.
        zero: Vec<String>,
        /// The first attributes dropped, at most 8.
        dropped: Vec<String>,
        /// The number of attributes dropped.
        dropped_count: u64,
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
    /// already has, that has the name of a canonical attribute or a flag of
    /// DM-2, whether the point format has it or not, or that has no name: its
    /// bytes are carried unread under another name, with its descriptor
    /// (DM-3, D34).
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
    /// A LAS 1.3 header whose size is below its 235 bytes: it has no start
    /// of waveform data, as LASlib reads it.
    ShortHeader {
        /// The header size the file gives.
        size: u16,
    },
    /// The header gives a point record length shorter than the point format
    /// needs, and the size of the point data is the point count times the
    /// length of the format: the records are read at that length on the
    /// evidence of the size, which shorter records followed by stray bytes
    /// would have too (IO-24, D36).
    RecordLengthShort {
        /// The length the header gives.
        length: u16,
        /// The point format.
        format: u8,
        /// The length the records are read at.
        used: u16,
    },
    /// The WKT that is the CRS of the source is longer than
    /// [`MAX_PARSED_WKT`](lasr_core::crs::MAX_PARSED_WKT): it is kept and
    /// passed on as text, and no code, kind or unit is read from it (D75).
    WktNotParsed {
        /// The feature that gives it, counted from 1, when the source is a
        /// VPC: its `proj:wkt2`.
        feature: Option<u64>,
        /// Its length in bytes.
        length: u64,
    },
    /// An AWS profile holds static keys, which are used, beside settings that
    /// say to get credentials in a way lasr-rs does not know: those are
    /// passed over (IO-20, D51). The location is the shared file that holds
    /// the keys, by its usual name, or by the variable that names it.
    S3SettingsPassedOver {
        /// The settings: `sso_*`, `credential_process`, `login_session`, and
        /// those of a role that is not named, `web_identity_token_file`,
        /// `credential_source` and `source_profile`.
        settings: Vec<&'static str>,
    },
    /// A LAZ file whose points are read as one sequential unit, one chunk
    /// after the other, as LASzip reads it: its chunk table cannot be used,
    /// or it was compressed without chunks (IO-29).
    LazSequential {
        /// Why.
        reason: String,
    },
    /// The chunks of a LAZ file hold more points than its header counts: the
    /// count is used, as lasR and PDAL do (IO-24).
    ChunksBeyondCount {
        /// The count of the header.
        count: u64,
        /// The chunks the chunk table lists.
        chunks: u64,
        /// The points they hold at least: all but the last chunk of a file of
        /// fixed-size chunks hold the chunk size, and the last at least one.
        held: u64,
    },
    /// The header of a LAZ file counts no point, its chunk table cannot be
    /// used or it has none, and its point data hold bytes enough for one:
    /// what a compressor that was interrupted leaves. No point is read
    /// (IO-24).
    PointDataUncounted {
        /// The bytes after the start of the chunks.
        bytes: u64,
        /// Why the chunks are not known.
        reason: String,
    },
    /// The coordinates of a source are read into a scale and offset that
    /// they do not fit exactly: each is rounded to the nearest stored
    /// integer, halves away from zero (DM-14).
    CoordinatesRounded {
        /// The scale and offset of the source, per axis, as the bits of
        /// `f64`s.
        from: [[u64; 2]; 3],
        /// The scale and offset they are read into, the same way.
        to: [[u64; 2]; 3],
    },
    /// A read unit that a hierarchy lists could not be read and was left out,
    /// as the caller allowed (IO-17): its points are not in what was read.
    UnitSkipped {
        /// The points the hierarchy counts in it; `None` for a hierarchy
        /// page, whose points are not known.
        points: Option<u64>,
        /// Why it could not be read.
        reason: String,
    },
    /// A member of an `ept.json` has a value without meaning, and is not used
    /// (IO-37).
    EptFieldIgnored {
        /// The member.
        field: &'static str,
    },
    /// The tiles that the hierarchy of an EPT dataset lists do not hold the
    /// points that its `ept.json` counts: tiles may be missing from the
    /// hierarchy, or the count is out of date (IO-39).
    EptCountDiffers {
        /// The points of the hierarchy.
        listed: u64,
        /// `points` of `ept.json`.
        declared: u64,
    },
    /// Tiles of an EPT dataset hold points outside the cubes of their nodes.
    /// Every point asked for was read, since no node was left out for its
    /// place; a query that leaves some out is refused (IO-40).
    PointsOutsideTiles {
        /// The tiles found so far.
        tiles: u64,
    },
    /// Tiles of an EPT dataset, of a coarser scale than its probe tile, hold
    /// points that lie farther outside their cubes than nodes are chosen for:
    /// a query of a region may miss some at its edge (IO-40).
    CoarseTiles {
        /// The tiles found so far.
        tiles: u64,
    },
    /// A tile does not hold the points that the hierarchy of its dataset
    /// counts in it: those it holds are read (IO-40).
    TileCountDiffers {
        /// The count of the hierarchy.
        listed: u64,
        /// The points the tile holds.
        held: u64,
    },
    /// More warnings of one kind than [`MAX_WARNINGS_PER_KIND`] at once: how
    /// many more of that kind were not kept.
    Omitted {
        /// The kind, as [`WarningKind::name`] names it.
        kind: &'static str,
        /// Their number.
        count: u64,
    },
    /// A source of zero points, left out of the catalog (IO-44).
    NoPoints,
    /// Sources whose CRS is not that of the first source, which is used
    /// (DM-39). The location of the warning is the first of them.
    MixedCrs {
        /// The first source.
        first: Location,
        /// The number of sources whose CRS differs.
        count: u64,
    },
    /// Two forms of the CRS of a feature of a VPC describe different CRS: the
    /// first of `proj:wkt2`, `proj:epsg` and `proj:code` is used (IO-46).
    VpcCrsConflict {
        /// The feature, counted from 1.
        feature: u64,
        /// The form used.
        used: &'static str,
        /// The form that says otherwise, `proj:epsg` or `proj:code`.
        other: &'static str,
        /// Its code.
        code: u32,
    },
    /// The `proj:wkt2` of a feature of a VPC is no CRS that can be read: it
    /// is kept, and no code, kind or unit is read from it (IO-46).
    VpcWktInvalid {
        /// The feature, counted from 1.
        feature: u64,
    },
    /// A feature of a VPC gives its CRS only in a form that is not read: the
    /// CRS is that of the file, once opened (IO-46).
    VpcCrsNotRead {
        /// The feature, counted from 1.
        feature: u64,
        /// The form: `proj:projjson`, or a `proj:code` that is not one code of
        /// EPSG.
        form: &'static str,
    },
    /// The header of a file counts another number of points than the VPC
    /// that lists it, whose count stands (IO-47) unless it is 0 (D72).
    VpcCountDiffers {
        /// The count of the VPC.
        declared: u64,
        /// The count of the file.
        held: u64,
    },
    /// The box of the header of a file is not the one that the VPC that lists
    /// it declares, which stands (IO-47). Of its edges, the one that is the
    /// farthest from the header's.
    VpcBoundsDiffer {
        /// The edge: `xmin`, `ymin`, `zmin`, `xmax`, `ymax` or `zmax`.
        edge: &'static str,
        /// Where the VPC has it, as the bits of an `f64`.
        declared: u64,
        /// Where the header has it, as the bits of an `f64`.
        held: u64,
    },
    /// The CRS of a file is not the one that the VPC that lists it declares,
    /// which stands (DM-35): another code, another kind or unit where a code
    /// is missing, or a vertical part that one of them lacks.
    VpcCrsDiffers {
        /// The CRS of the VPC, in words.
        declared: String,
        /// The CRS of the file, in words.
        held: String,
    },
    /// The GPS times of a tile are of the other type than those of the probe
    /// tile of its dataset, whose type stands for all: they are read as they
    /// are (IO-40).
    GpsTimeTypeDiffers {
        /// Whether those of the tile are adjusted standard time, those of the
        /// probe tile being seconds of the week; else the other way round.
        adjusted: bool,
    },
    /// More warnings of one kind over the sources of a catalog, or the tiles
    /// of a dataset, than
    /// [`MAX_WARNINGS_PER_KIND`]: how many more. The location of the warning
    /// is the first source whose warning is not given.
    OmittedInCatalog {
        /// The kind, as [`WarningKind::name`] names it.
        kind: &'static str,
        /// Their number.
        count: u64,
    },
}

impl WarningKind {
    /// The name of the kind, as its variant is named.
    pub fn name(&self) -> &'static str {
        match self {
            Self::PointCountsDisagree { .. } => "PointCountsDisagree",
            Self::MoreRecordsThanCounted { .. } => "MoreRecordsThanCounted",
            Self::ExtraBytesLength { .. } => "ExtraBytesLength",
            Self::ExtraBytesUnbacked { .. } => "ExtraBytesUnbacked",
            Self::MissingRecords { .. } => "MissingRecords",
            Self::GeoKeysTruncated { .. } => "GeoKeysTruncated",
            Self::RecordCut { .. } => "RecordCut",
            Self::ExtraBytesEmpty { .. } => "ExtraBytesEmpty",
            Self::ExtraBytesRenamed { .. } => "ExtraBytesRenamed",
            Self::ExtraBytesScaling { .. } => "ExtraBytesScaling",
            Self::ShortHeader { .. } => "ShortHeader",
            Self::RecordLengthShort { .. } => "RecordLengthShort",
            Self::WktNotParsed { .. } => "WktNotParsed",
            Self::S3SettingsPassedOver { .. } => "S3SettingsPassedOver",
            Self::LazSequential { .. } => "LazSequential",
            Self::ChunksBeyondCount { .. } => "ChunksBeyondCount",
            Self::PointDataUncounted { .. } => "PointDataUncounted",
            Self::CoordinatesRounded { .. } => "CoordinatesRounded",
            Self::UnitSkipped { .. } => "UnitSkipped",
            Self::EptFieldIgnored { .. } => "EptFieldIgnored",
            Self::EptCountDiffers { .. } => "EptCountDiffers",
            Self::PointsOutsideTiles { .. } => "PointsOutsideTiles",
            Self::CoarseTiles { .. } => "CoarseTiles",
            Self::TileCountDiffers { .. } => "TileCountDiffers",
            Self::GpsTimeTypeDiffers { .. } => "GpsTimeTypeDiffers",
            Self::Omitted { .. } => "Omitted",
            Self::NoPoints => "NoPoints",
            Self::MixedCrs { .. } => "MixedCrs",
            Self::VpcCrsConflict { .. } => "VpcCrsConflict",
            Self::VpcWktInvalid { .. } => "VpcWktInvalid",
            Self::VpcBoundsDiffer { .. } => "VpcBoundsDiffer",
            Self::OmittedInCatalog { .. } => "OmittedInCatalog",
            Self::VpcCrsNotRead { .. } => "VpcCrsNotRead",
            Self::VpcCountDiffers { .. } => "VpcCountDiffers",
            Self::VpcCrsDiffers { .. } => "VpcCrsDiffers",
        }
    }
}

/// The most warnings of one kind a source gives each time it is read from:
/// when it is opened, and when its extended records are listed.
pub const MAX_WARNINGS_PER_KIND: usize = 4;

/// Collects the warnings of one reading of a source, keeping at most
/// [`MAX_WARNINGS_PER_KIND`] of each kind, in the order they were made, and
/// counting the others of each kind.
#[derive(Clone, Debug, Default)]
pub(crate) struct Collector {
    kinds: Vec<WarningKind>,
    /// Per kind, the warnings kept and those not, with the name of the kind,
    /// in the order the kinds first occurred.
    counts: HashMap<Discriminant<WarningKind>, (usize, u64)>,
    omitted: Vec<(Discriminant<WarningKind>, &'static str)>,
}

impl Collector {
    /// Keeps a warning, or counts it beyond the limit of its kind.
    pub(crate) fn push(&mut self, kind: WarningKind) {
        let key = discriminant(&kind);
        let (kept, left) = self.counts.entry(key).or_insert((0, 0));
        if *kept < MAX_WARNINGS_PER_KIND {
            *kept += 1;
            self.kinds.push(kind);
        } else {
            if *left == 0 {
                self.omitted.push((key, kind.name()));
            }
            *left += 1;
        }
    }

    /// The warnings of `location`: those kept, then, for each kind that
    /// occurred more often, one that counts those not kept.
    pub(crate) fn finish(self, location: &Location) -> Vec<Warning> {
        let omitted = self.omitted.iter().map(|(key, name)| WarningKind::Omitted {
            kind: name,
            count: self.counts.get(key).map_or(0, |c| c.1),
        });
        self.kinds
            .iter()
            .cloned()
            .chain(omitted)
            .map(|kind| Warning {
                location: location.clone(),
                kind,
            })
            .collect()
    }
}

/// Gathers the warnings of the sources of a catalog: at most
/// [`MAX_WARNINGS_PER_KIND`] of each kind over all of them, in the order they
/// come, and a count of the others.
#[derive(Debug, Default)]
pub(crate) struct Gathered {
    kept: Vec<Warning>,
    /// Per kind, by its name, the warnings kept.
    counts: HashMap<&'static str, usize>,
    /// Per kind, in the order they first occurred, those not kept: the first
    /// source and their number.
    omitted: Vec<(&'static str, Location, u64)>,
}

impl Gathered {
    /// Keeps a warning, or counts it beyond the limit of its kind. One that
    /// counts what a source did not give adds to the count of that kind.
    pub(crate) fn push(&mut self, warning: Warning) {
        let (kind, count) = match warning.kind {
            WarningKind::Omitted { kind, count } => (kind, count),
            _ => {
                let kept = self.counts.entry(warning.kind.name()).or_default();
                if *kept < MAX_WARNINGS_PER_KIND {
                    *kept += 1;
                    self.kept.push(warning);
                    return;
                }
                (warning.kind.name(), 1)
            }
        };
        match self.omitted.iter_mut().find(|(k, ..)| *k == kind) {
            Some((.., n)) => *n += count,
            None => self.omitted.push((kind, warning.location, count)),
        }
    }

    /// The warnings kept, in the order they came.
    pub(crate) fn kept(&self) -> &[Warning] {
        &self.kept
    }

    /// For each kind that occurred more often, how many more.
    pub(crate) fn omitted(&self) -> impl Iterator<Item = Warning> {
        self.omitted.iter().map(|(kind, location, count)| Warning {
            location: location.clone(),
            kind: WarningKind::OmittedInCatalog {
                kind,
                count: *count,
            },
        })
    }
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
            WarningKind::ExtraBytesLength { record, length } => write!(
                f,
                "extra-bytes record {record} is {length} bytes long, not a whole number of \
                 descriptors of 192 bytes; the {} bytes after its last whole one are ignored",
                length % 192
            ),
            WarningKind::ExtraBytesUnbacked {
                described,
                held,
                zero,
                dropped,
                dropped_count,
            } => {
                write!(
                    f,
                    "malformed extra bytes: the descriptors describe {described} bytes, each \
                     point record holds {held}"
                )?;
                if !zero.is_empty() {
                    write!(f, "; {} read as 0", zero.join(", "))?;
                }
                if *dropped_count > 0 {
                    write!(f, "; {dropped_count} dropped: {}", dropped.join(", "))?;
                    if *dropped_count > dropped.len() as u64 {
                        write!(f, "...")?;
                    }
                }
                Ok(())
            }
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
                "the extra-bytes attribute '{name}' has the name of an attribute read before it \
                 or of an attribute of LAS, or none; its bytes are carried unread as \
                 '{carried_as}'"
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
            WarningKind::RecordLengthShort {
                length,
                format,
                used,
            } => write!(
                f,
                "the point record length is {length}, less than the {used} bytes of point format \
                 {format}; the records are read at {used} bytes on the evidence of the size of \
                 the point data, the point count times {used}, which shorter records followed by \
                 stray bytes would have too"
            ),
            WarningKind::WktNotParsed { feature, length } => {
                match feature {
                    Some(feature) => write!(f, "the proj:wkt2 of feature {feature}")?,
                    None => write!(f, "the WKT of the CRS")?,
                }
                write!(
                    f,
                    " is {length} bytes long, more than the {} that are parsed; it is kept as \
                     text, and no EPSG code is read from it",
                    lasr_core::crs::MAX_PARSED_WKT
                )
            }
            WarningKind::S3SettingsPassedOver { settings } => write!(
                f,
                "the static keys of the AWS profile are used; lasr-rs does not support its \
                 settings {}, which are passed over",
                settings.join(", ")
            ),
            WarningKind::LazSequential { reason } => write!(
                f,
                "{reason}; its points are read as one sequential unit, one chunk after the other"
            ),
            WarningKind::ChunksBeyondCount {
                count,
                chunks,
                held,
            } => write!(
                f,
                "the {chunks} chunks of its chunk table hold at least {held} points, more than \
                 the {count} its header counts; {count} are read"
            ),
            WarningKind::PointDataUncounted { bytes, reason } => write!(
                f,
                "its header counts no point, and its point data hold {bytes} bytes; no point is \
                 read ({reason})"
            ),
            WarningKind::CoordinatesRounded { from, to } => {
                write!(f, "its coordinates are read into another scale and offset")?;
                for (axis, (from, to)) in ["X", "Y", "Z"].iter().zip(from.iter().zip(to)) {
                    let [fs, fo, ts, to] = [from[0], from[1], to[0], to[1]].map(f64::from_bits);
                    write!(
                        f,
                        "; {axis} of scale {fs} and offset {fo} into {ts} and {to}"
                    )?;
                }
                write!(f, "; each is rounded to the nearest, halves away from zero")
            }
            WarningKind::UnitSkipped { points, reason } => {
                match points {
                    Some(points) => write!(f, "this tile, of {points} points, is left out")?,
                    None => write!(f, "this hierarchy page and all it lists are left out")?,
                }
                write!(f, ": {reason}")
            }
            WarningKind::EptFieldIgnored { field } => {
                write!(
                    f,
                    "the value of its member {field} is not one that lasr-rs can use, and is \
                     passed over"
                )
            }
            WarningKind::EptCountDiffers { listed, declared } => write!(
                f,
                "its hierarchy lists tiles of {listed} points in all, and ept.json counts \
                 {declared}: tiles may be missing from the hierarchy, or the count is out of date"
            ),
            WarningKind::PointsOutsideTiles { tiles } => write!(
                f,
                "{tiles} of its tiles hold points outside the cubes of their nodes: they are \
                 read, and a query of a part of the dataset is refused"
            ),
            WarningKind::CoarseTiles { tiles } => write!(
                f,
                "{tiles} of its tiles, of a coarser scale than the first, hold points farther \
                 outside the cubes of their nodes than is allowed for: a query of a region may \
                 miss some at its edge"
            ),
            WarningKind::TileCountDiffers { listed, held } => write!(
                f,
                "the hierarchy counts {listed} points in this tile, which holds {held}; {held} \
                 are read"
            ),
            WarningKind::Omitted { kind, count } => {
                write!(f, "{count} more warnings of the kind {kind} are not given")
            }
            WarningKind::NoPoints => {
                write!(
                    f,
                    "the source holds zero points and is left out of the catalog"
                )
            }
            WarningKind::MixedCrs { first, count } => write!(
                f,
                "the CRS is not that of the first source, {first}, which is used; {count} \
                 sources differ from it"
            ),
            WarningKind::VpcCrsConflict {
                feature,
                used,
                other,
                code,
            } => write!(
                f,
                "the {used} of feature {feature} is not the CRS of its {other}, EPSG:{code}; the \
                 {used} is used"
            ),
            WarningKind::VpcWktInvalid { feature } => write!(
                f,
                "the proj:wkt2 of feature {feature} is no CRS that can be read; it is kept, and \
                 no EPSG code is read from it"
            ),
            WarningKind::VpcCrsNotRead { feature, form } => write!(
                f,
                "feature {feature} gives its CRS as {form} alone, which is not read; the CRS of \
                 the file is used"
            ),
            WarningKind::VpcCountDiffers { declared, held } => write!(
                f,
                "the virtual point cloud counts {declared} points, the header of the file {held}"
            ),
            WarningKind::VpcCrsDiffers { declared, held } => write!(
                f,
                "the virtual point cloud declares {declared}, which is used, the file {held}"
            ),
            WarningKind::VpcBoundsDiffer {
                edge,
                declared,
                held,
            } => write!(
                f,
                "the virtual point cloud declares a box whose {edge} is {}, which is used, the \
                 header of the file has it at {}",
                f64::from_bits(*declared),
                f64::from_bits(*held)
            ),
            WarningKind::GpsTimeTypeDiffers { adjusted } => {
                let (own, others) = match adjusted {
                    true => ("adjusted standard time", "seconds of the week"),
                    false => ("seconds of the week", "adjusted standard time"),
                };
                write!(
                    f,
                    "the GPS times of this tile are {own}, those of the probe tile of its \
                     dataset {others}; they are read as they are"
                )
            }
            WarningKind::OmittedInCatalog { kind, count } => write!(
                f,
                "{count} more warnings of the kind {kind}, on this source and others, are not \
                 given"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kind that occurred is given, whatever the others: at most
    /// `MAX_WARNINGS_PER_KIND` of each, in the order made, then a count of
    /// those of each kind not given.
    #[test]
    fn every_kind_is_given_and_each_is_bounded() {
        let mut c = Collector::default();
        for i in 0..40 {
            c.push(WarningKind::ExtraBytesEmpty {
                name: format!("e{i}"),
            });
        }
        c.push(WarningKind::RecordLengthShort {
            length: 27,
            format: 1,
            used: 28,
        });
        for i in 0..6 {
            c.push(WarningKind::ExtraBytesLength {
                record: i,
                length: 200,
            });
        }
        let location = Location::Local("f.las".into());
        let warnings = c.finish(&location);
        let kinds: Vec<&WarningKind> = warnings.iter().map(|w| &w.kind).collect();
        assert_eq!(kinds.len(), 4 + 1 + 4 + 2);
        assert_eq!(
            kinds[4],
            &WarningKind::RecordLengthShort {
                length: 27,
                format: 1,
                used: 28
            }
        );
        assert_eq!(
            kinds[9..],
            [
                &WarningKind::Omitted {
                    kind: "ExtraBytesEmpty",
                    count: 36
                },
                &WarningKind::Omitted {
                    kind: "ExtraBytesLength",
                    count: 2
                }
            ]
        );
        assert_eq!(
            warnings[9].to_string(),
            "f.las: 36 more warnings of the kind ExtraBytesEmpty are not given"
        );
    }
}
