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
//! list. The warnings of a written LAS or LAZ file are those of its plan
//! ([`LasPlan::warnings`](crate::las::LasPlan::warnings)), and name that file.

use std::collections::HashMap;
use std::mem::{Discriminant, discriminant};

use std::fmt;

use lasrust_core::crs::{CrsInfo, CrsKind};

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
/// others are tolerated as LASlib, and therefore lasR, tolerates them; the last
/// before [`Omitted`](Self::Omitted) are a writer's.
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
    /// The file holds more extra-bytes descriptors than
    /// [`MAX_DESCRIPTORS`](crate::las::MAX_DESCRIPTORS): the first are read, and
    /// the bytes that the others describe are carried as opaque bytes and
    /// copied with their descriptors (IO-33, D166).
    ExtraBytesNotRead {
        /// The descriptors the file holds.
        count: u64,
        /// The attribute that holds the bytes, when the points have them.
        carried_as: Option<String>,
    },
    /// Extra-bytes descriptors of its source that were not read are not
    /// written, since they could describe the wrong bytes: the bytes are
    /// written without names (IO-23, D174).
    ExtraBytesNotWritten {
        /// Whether that is because the points come from several sources, which
        /// may differ in what was not read. Otherwise a stage changed the
        /// extra bytes before those that an extended record too long to be
        /// read describes.
        merged: bool,
        /// The names of the first of the descriptors that are not written.
        names: Vec<String>,
        /// How many they are, but those of `record` and those that describe
        /// no byte of the points.
        count: u64,
        /// Whether an extended record too long to be read is among them, whose
        /// names are not known.
        record: bool,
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
    /// A file whose CRS is that of its GeoTIFF keys holds several key
    /// directories that say different things: the first is the CRS, as in PDAL,
    /// where lasR takes the last (DM-35, D155).
    GeoKeysDiffer {
        /// What the first gives, in a few words.
        used: String,
        /// What the first after it that says something else gives.
        other: String,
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
    /// Extra-bytes attributes named as aliases of canonical attributes
    /// (appendix A of the specification), which conditions and metrics read
    /// as those attributes: they are carried under other names, with their
    /// types and their values (DM-3, D120). One warning says where they went.
    ExtraBytesAliases {
        /// The first [`MAX_LISTED_ALIASES`] of them, in the order of the
        /// descriptors.
        renamed: Vec<AliasRenamed>,
        /// The number of all of them.
        count: u64,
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
    /// The header counts more extended records than
    /// [`MAX_EVLRS`](crate::las::MAX_EVLRS): the first are listed, and the
    /// others are not looked at, be there a CRS or descriptors among them.
    RecordsNotListed {
        /// The number of records the header counts.
        declared: u32,
        /// The number of records listed.
        listed: u32,
    },
    /// An extended record that holds a CRS or extra-bytes descriptors would
    /// take what is read of them beyond
    /// [`MAX_EVLR_BYTES`](crate::las::MAX_EVLR_BYTES): it is listed and left
    /// in the file. Without its WKT the file has no CRS; without its
    /// descriptors the bytes they describe are carried unread (DM-3).
    RecordNotRead {
        /// The record, counted from 0 among the extended ones.
        index: u32,
        /// The length its header gives.
        length: u64,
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
    /// The `.lax` index beside the file is not used: it cannot be read, is
    /// malformed or does not fit the file. Its points are found by decoding
    /// it whole (IO-48, IO-49).
    IndexNotUsed {
        /// The index.
        index: Location,
        /// Why.
        reason: String,
        /// Whether `write_lax` with `overwrite` cannot put a new one in its place
        /// either: it is no regular file, or may not be written to (D444).
        is_in_the_way: bool,
    },
    /// The WKT that is the CRS of the source is longer than
    /// [`MAX_PARSED_WKT`](lasrust_core::crs::MAX_PARSED_WKT): it is kept and
    /// passed on as text, and no code, kind or unit is read from it (D75).
    WktNotParsed {
        /// The feature that gives it, counted from 1, when the source is a
        /// VPC: its `proj:wkt2`.
        feature: Option<u64>,
        /// Its length in bytes.
        length: u64,
    },
    /// An AWS profile holds static keys, which are used, beside settings that
    /// say to get credentials in a way lasrust does not know: those are
    /// passed over (IO-20, D51). The location is the shared file that holds
    /// the keys, by its usual name, or by the variable that names it.
    S3SettingsPassedOver {
        /// The settings: `sso_*`, `credential_process`, `login_session`, and
        /// those of a role that is not named, `web_identity_token_file`,
        /// `credential_source` and `source_profile`.
        settings: Vec<&'static str>,
    },
    /// A LAZ file that seems to be cut short, as by a download that was broken
    /// off, or whose offset of the chunk table is damaged: the table, or the
    /// offset of it, lies at the end of the file or beyond. It is seen when the
    /// file is opened (IO-24, D178); that the points are then read as one unit
    /// is told by [`LazSequential`](Self::LazSequential) once the units are
    /// listed.
    LazCutShort {
        /// Where the point data start.
        points: u64,
        /// Where the chunk table should start; `None` when the file ends
        /// before the 8 bytes that say so.
        table: Option<u64>,
        /// The length of the file.
        length: u64,
    },
    /// A file, compressed or not, that seems to be cut short in or before its
    /// extended records: one that its header counts is not all in the file. It
    /// is seen when the file is opened, and says that these records cannot be
    /// listed (IO-24, D178). Of a file with [`LazCutShort`](Self::LazCutShort)
    /// it is not told besides.
    RecordsCutShort {
        /// The number of extended records in the header.
        count: u32,
        /// The first that is not whole, counted from 0.
        index: u32,
        /// Where it should start.
        start: u64,
        /// The length of the file.
        length: u64,
        /// Whether the points are not concerned, as far as opening the file
        /// shows.
        points_held: bool,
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
    /// An attribute of a source that the points of a chunk do not have, since
    /// the first source of the chunk, or of a merged file, decides what they
    /// have (DM-9): one for each attribute and run, and for whether buffer points
    /// alone lose it ([`ChunkWarnings`](crate::chunk_schema::ChunkWarnings)).
    AttributeDropped {
        /// The attribute, as the source names it.
        attribute: String,
        /// The first source, as its location prints it (IO-4).
        first: String,
        /// Whether the source only fills the buffer of that chunk, by the boxes
        /// known before reading.
        only_buffer: bool,
        /// Why the attribute does not fit that of the first source, of a source
        /// that only fills the buffer and whose values nothing uses; `None`
        /// when the first source has no such attribute.
        misfit: Option<String>,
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
    /// The box of the header of a COPC file reaches beyond the cube of its
    /// octree along X or Y. A header that says too much and a writer that put
    /// the points beyond the cube in the nearest node lose nothing; a cube
    /// that is not the one of the nodes makes queries of a region lose points
    /// (IO-34).
    BoundsBeyondCube {
        /// How far, as the bits of an `f64`.
        by: u64,
    },
    /// Nodes of a COPC file whose cubes lie beside the box of the header, though
    /// they hold points: the box or the cube of the octree is wrong. When it is
    /// the cube, queries of a region lose points (IO-34).
    NodesBesideBounds {
        /// The nodes beside the box.
        nodes: u64,
        /// The nodes with points of the file.
        of: u64,
    },
    /// Nodes of a COPC file hold points outside their cubes. A query that left
    /// no node out for its place has every point; once this is known, one that
    /// leaves some out is refused, and a node found so after one did is an
    /// error (IO-34).
    PointsOutsideNodes {
        /// The points.
        points: u64,
        /// The nodes that hold them.
        nodes: u64,
    },
    /// A bucket of AWS S3 is in another region than the one that is set: the
    /// bucket's is used for it (IO-21, D98). The location is the bucket.
    S3RegionOfBucket {
        /// The region that the environment or the AWS profile gives, `None`
        /// when it is not written as a region of AWS: what a variable holds
        /// may be a secret in the wrong place, and is not shown then.
        given: Option<String>,
        /// The region that the bucket reported, `None` as for the other.
        used: Option<String>,
    },
    /// Both the `ETag` and the `Last-Modified` of a remote file changed while it
    /// was read, or one of them did and its server did not say it with the first
    /// bytes; and its length and its first 64 KiB did not (IO-1): it may have
    /// been written again, so that points of both versions were read, or its
    /// servers name one file each in their own way.
    MayBeRewritten,
    /// Attributes that a written LAS or LAZ file does not hold, because its
    /// point format has no field for them (IO-25).
    AttributesNotWritten {
        /// Their names.
        attributes: Vec<String>,
        /// The point format.
        format: u8,
    },
    /// An extra-bytes attribute whose name is longer than the 32 bytes of a
    /// descriptor: it is written under the start of its name, as lasR writes
    /// it.
    AttributeNameCut {
        /// Its name.
        name: String,
        /// The name in the file.
        written: String,
    },
    /// Attributes that a reader of a written file finds although a stage
    /// removed those of their names: the source gave each name twice, and the
    /// bytes of the second stay with their descriptor (IO-23, D26).
    AttributesReturn {
        /// The names of the first 8.
        names: Vec<String>,
        /// The number of all.
        count: u64,
    },
    /// Attributes of a written file that PDAL takes for dimensions of its own,
    /// by their names (D141).
    AttributesOfPdal {
        /// The names of the first 8.
        names: Vec<String>,
        /// The number of all.
        count: u64,
    },
    /// The source of a written file holds a CRS as a WKT and as GeoTIFF key
    /// records: the WKT is written, not the keys (IO-26, V52).
    GeoKeysNotWritten,
    /// A CRS, or a part of it, that a written file does not hold (IO-26).
    CrsNotWritten {
        /// What is not written, and why.
        reason: String,
    },
    /// A raster without a CRS of its own, beside which there may be one that was
    /// not read (IO-59).
    CrsNotRead {
        /// Why it was not.
        reason: String,
    },
    /// A written file of extra-bytes attributes in a version below LAS 1.4,
    /// which was asked for: extra bytes are defined in LAS 1.4, and some
    /// programs show none in an older file, PDAL among them (D64).
    ExtraBytesInOldVersion {
        /// The minor version.
        version: u8,
    },
    /// A written file holds a WKT that is longer than GDAL parses, so that
    /// programs built on it read no CRS, or do not read the file.
    LongWkt {
        /// The bytes of the WKT.
        length: u64,
    },
    /// Features of a written FlatGeobuf file that take more than 10 MiB (IO-70):
    /// GDAL reads them, and other readers refuse them.
    FeaturesAboveTenMiB {
        /// Their number.
        count: u64,
    },
    /// Features of a written GeoJSON file that are larger than GDAL reads
    /// (IO-62): it does not open the file.
    LargeFeatures {
        /// Their number.
        count: u64,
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
    /// The point counts of the sources, up to this one in catalog order, add up
    /// to 2^64 or more: a header or a VPC that is wrong. Their sum is not given
    /// (CL-4); a run refuses such a catalog instead.
    PointCountsTooLarge,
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

/// An extra-bytes attribute carried under another name because its own is an
/// alias ([`WarningKind::ExtraBytesAliases`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AliasRenamed {
    /// The name of its descriptor.
    pub name: String,
    /// The name it is carried under.
    pub carried_as: String,
    /// The attribute that its name is an alias of.
    pub canonical: &'static str,
    /// Whether it is carried as opaque bytes, which have no value.
    pub opaque: bool,
}

/// The attributes that one [`WarningKind::ExtraBytesAliases`] names.
pub const MAX_LISTED_ALIASES: usize = 16;

impl WarningKind {
    /// The name of the kind, as its variant is named.
    pub fn name(&self) -> &'static str {
        match self {
            Self::PointCountsDisagree { .. } => "PointCountsDisagree",
            Self::MoreRecordsThanCounted { .. } => "MoreRecordsThanCounted",
            Self::ExtraBytesLength { .. } => "ExtraBytesLength",
            Self::ExtraBytesUnbacked { .. } => "ExtraBytesUnbacked",
            Self::ExtraBytesNotRead { .. } => "ExtraBytesNotRead",
            Self::ExtraBytesNotWritten { .. } => "ExtraBytesNotWritten",
            Self::MissingRecords { .. } => "MissingRecords",
            Self::GeoKeysTruncated { .. } => "GeoKeysTruncated",
            Self::GeoKeysDiffer { .. } => "GeoKeysDiffer",
            Self::RecordCut { .. } => "RecordCut",
            Self::ExtraBytesEmpty { .. } => "ExtraBytesEmpty",
            Self::ExtraBytesRenamed { .. } => "ExtraBytesRenamed",
            Self::ExtraBytesAliases { .. } => "ExtraBytesAliases",
            Self::ExtraBytesScaling { .. } => "ExtraBytesScaling",
            Self::RecordsNotListed { .. } => "RecordsNotListed",
            Self::RecordNotRead { .. } => "RecordNotRead",
            Self::ShortHeader { .. } => "ShortHeader",
            Self::RecordLengthShort { .. } => "RecordLengthShort",
            Self::IndexNotUsed { .. } => "IndexNotUsed",
            Self::WktNotParsed { .. } => "WktNotParsed",
            Self::S3SettingsPassedOver { .. } => "S3SettingsPassedOver",
            Self::LazCutShort { .. } => "LazCutShort",
            Self::RecordsCutShort { .. } => "RecordsCutShort",
            Self::LazSequential { .. } => "LazSequential",
            Self::ChunksBeyondCount { .. } => "ChunksBeyondCount",
            Self::PointDataUncounted { .. } => "PointDataUncounted",
            Self::CoordinatesRounded { .. } => "CoordinatesRounded",
            Self::AttributeDropped { .. } => "AttributeDropped",
            Self::UnitSkipped { .. } => "UnitSkipped",
            Self::EptFieldIgnored { .. } => "EptFieldIgnored",
            Self::EptCountDiffers { .. } => "EptCountDiffers",
            Self::PointsOutsideTiles { .. } => "PointsOutsideTiles",
            Self::CoarseTiles { .. } => "CoarseTiles",
            Self::TileCountDiffers { .. } => "TileCountDiffers",
            Self::GpsTimeTypeDiffers { .. } => "GpsTimeTypeDiffers",
            Self::BoundsBeyondCube { .. } => "BoundsBeyondCube",
            Self::NodesBesideBounds { .. } => "NodesBesideBounds",
            Self::PointsOutsideNodes { .. } => "PointsOutsideNodes",
            Self::S3RegionOfBucket { .. } => "S3RegionOfBucket",
            Self::MayBeRewritten => "MayBeRewritten",
            Self::AttributesNotWritten { .. } => "AttributesNotWritten",
            Self::AttributeNameCut { .. } => "AttributeNameCut",
            Self::AttributesReturn { .. } => "AttributesReturn",
            Self::AttributesOfPdal { .. } => "AttributesOfPdal",
            Self::GeoKeysNotWritten => "GeoKeysNotWritten",
            Self::CrsNotWritten { .. } => "CrsNotWritten",
            Self::CrsNotRead { .. } => "CrsNotRead",
            Self::ExtraBytesInOldVersion { .. } => "ExtraBytesInOldVersion",
            Self::LongWkt { .. } => "LongWkt",
            Self::FeaturesAboveTenMiB { .. } => "FeaturesAboveTenMiB",
            Self::LargeFeatures { .. } => "LargeFeatures",
            Self::Omitted { .. } => "Omitted",
            Self::NoPoints => "NoPoints",
            Self::PointCountsTooLarge => "PointCountsTooLarge",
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

/// A CRS in a few words, for a message: `EPSG:26917 with the vertical
/// EPSG:5703`, `a geographic CRS without code`.
pub fn describe(info: &CrsInfo) -> String {
    let kind = match info.horizontal_kind {
        Some(CrsKind::Projected) => "a projected CRS",
        Some(CrsKind::Geographic) => "a geographic CRS",
        Some(CrsKind::Geocentric) => "a geocentric CRS",
        _ => "a CRS",
    };
    let horizontal = match (info.horizontal, &info.linear_unit) {
        (Some(code), _) => format!("EPSG:{code}"),
        // The factor and not the name, which is the file's to choose.
        (None, Some(unit)) => format!("{kind} without code, in units of {} m", unit.factor),
        (None, None) => format!("{kind} without code"),
    };
    match (info.vertical, info.kind) {
        (Some(code), _) => format!("{horizontal} with the vertical EPSG:{code}"),
        (None, Some(CrsKind::Compound)) => {
            format!("{horizontal} with a vertical part without code")
        }
        _ => horizontal,
    }
}

/// The first names of a list of `count`, for a message.
fn listed(names: &[String], count: u64) -> String {
    let more = count.saturating_sub(names.len() as u64);
    let names = names.join("', '");
    match more {
        0 => format!("'{names}'"),
        more => format!("'{names}' and {more} more"),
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
            WarningKind::ExtraBytesNotRead { count, carried_as } => {
                let most = crate::las::MAX_DESCRIPTORS;
                write!(
                    f,
                    "the file describes {count} extra-bytes attributes, and the first {most} are \
                     read, the most that are; the others cannot be used by name"
                )?;
                match carried_as {
                    Some(name) => write!(
                        f,
                        ": their bytes are carried unread as '{name}', and a copy of the file \
                         keeps them and their descriptors, but one merged from several files the \
                         bytes alone"
                    ),
                    None => write!(
                        f,
                        ", and the points hold no byte of them: a copy of the file leaves out \
                         their descriptors"
                    ),
                }
            }
            WarningKind::ExtraBytesNotWritten {
                merged,
                names,
                count,
                record,
            } => {
                write!(f, "extra-bytes attributes lose their names: ")?;
                if *count > 0 {
                    let more = if *count > names.len() as u64 {
                        ", ..."
                    } else {
                        ""
                    };
                    let names = names.join("', '");
                    write!(f, "{count} of its first source ('{names}'{more})")?;
                }
                if *record {
                    let and = if *count > 0 { ", and " } else { "" };
                    write!(
                        f,
                        "{and}those of an extended record of its first source, which was too long \
                         to be read"
                    )?;
                }
                let why = if *merged {
                    "its points come from several sources, which may differ in attributes whose \
                     descriptors were not read"
                } else {
                    "the extra bytes before them are no longer those of the source"
                };
                write!(
                    f,
                    ". Their values are kept as bytes without a descriptor, since {why}"
                )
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
            WarningKind::GeoKeysDiffer { used, other } => {
                write!(
                    f,
                    "the file holds several GeoTIFF key directories that disagree: the first is \
                     the CRS of the file, {used}; a later one gives "
                )?;
                if used == other {
                    write!(f, "the same with other keys or values")
                } else {
                    write!(f, "{other}")
                }
            }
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
            WarningKind::ExtraBytesAliases { renamed, count } => {
                f.write_str(
                    "conditions and metrics give the names of these extra-bytes attributes to \
                     attributes of LAS, so they are carried under other names:",
                )?;
                for (i, r) in renamed.iter().enumerate() {
                    let comma = if i == 0 { "" } else { ";" };
                    write!(
                        f,
                        "{comma} '{}' (read as '{}') as '{}'",
                        r.name, r.canonical, r.carried_as
                    )?;
                    if r.opaque {
                        f.write_str(", opaque bytes without a value")?;
                    }
                }
                match count.saturating_sub(renamed.len() as u64) {
                    0 => Ok(()),
                    more => write!(f, "; and {more} more"),
                }
            }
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
            WarningKind::RecordsNotListed { declared, listed } => write!(
                f,
                "the header counts {declared} extended records, of which the first {listed} are \
                 read; what the others hold, a CRS or extra-bytes descriptors perhaps, is not \
                 known, and a file written from this one lacks them"
            ),
            WarningKind::RecordNotRead { index, length } => write!(
                f,
                "extended record {index} is {length} bytes long, and at most {} are read of the \
                 extended records that hold a CRS or extra-bytes descriptors; it is not read, and \
                 what it says is not known",
                crate::las::MAX_EVLR_BYTES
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
            WarningKind::IndexNotUsed { index, reason, .. } if *index == self.location => write!(
                f,
                "the spatial index inside the file is not used: {reason}; without it a query \
                 decodes the whole file; the stage `write_lax` with `overwrite` makes it anew"
            ),
            WarningKind::IndexNotUsed {
                index,
                reason,
                is_in_the_way,
            } => {
                let advice = match is_in_the_way {
                    true => {
                        "it is in the way of a new one: delete it, and the stage `write_lax` \
                         makes one"
                    }
                    false => "the stage `write_lax` with `overwrite` makes it anew",
                };
                write!(
                    f,
                    "the spatial index {index} is not used: {reason}; without it a query decodes \
                     the whole file; {advice}"
                )
            }
            WarningKind::WktNotParsed { feature, length } => {
                match feature {
                    Some(feature) => write!(f, "the proj:wkt2 of feature {feature}")?,
                    None => write!(f, "the WKT of the CRS")?,
                }
                write!(
                    f,
                    " is {length} bytes long, more than the {} that are parsed; it is kept as \
                     text, and no EPSG code is read from it",
                    lasrust_core::crs::MAX_PARSED_WKT
                )
            }
            WarningKind::S3SettingsPassedOver { settings } => write!(
                f,
                "the static keys of the AWS profile are used; lasrust does not support its \
                 settings {}, which are passed over",
                settings.join(", ")
            ),
            WarningKind::LazCutShort {
                points,
                table,
                length,
            } => {
                write!(f, "it seems to be cut short, as by a broken download")?;
                match table {
                    Some(table) => write!(
                        f,
                        ", or the offset of its chunk table is damaged: the table should be at \
                         byte {table}"
                    )?,
                    None => write!(
                        f,
                        ": its point data start at byte {points} with the 8 bytes that say where \
                         its chunk table is"
                    )?,
                }
                write!(
                    f,
                    ", and the file has {length} bytes; reading its points may fail"
                )
            }
            WarningKind::RecordsCutShort {
                count,
                index,
                start,
                length,
                points_held,
            } => {
                write!(
                    f,
                    "it seems to be cut short, as by a broken download, or what says where its \
                     extended records are is damaged: the header counts {count} of them, record \
                     {index} should start at byte {start}, and the file has {length} bytes; its \
                     extended records cannot be read"
                )?;
                f.write_str(if *points_held {
                    ", its points can"
                } else {
                    ", and reading its points may fail"
                })
            }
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
            WarningKind::AttributeDropped {
                attribute,
                first,
                only_buffer: true,
                misfit: None,
            } => write!(
                f,
                "its attribute {attribute} is dropped where its points only fill the buffer of \
                 those of {first}, the first source, which does not have it"
            ),
            WarningKind::AttributeDropped {
                attribute,
                first,
                only_buffer: false,
                misfit: None,
            } => write!(
                f,
                "its attribute {attribute} is dropped where its points are read together with \
                 those of {first}, the first source, which does not have it"
            ),
            WarningKind::AttributeDropped {
                attribute,
                first,
                misfit: Some(misfit),
                ..
            } => write!(
                f,
                "its attribute {attribute} reads as 0 in the buffer of the points of {first}, \
                 where nothing uses it: it {misfit}"
            ),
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
                    "the value of its member {field} is not one that lasrust can use, and is \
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
            WarningKind::BoundsBeyondCube { by } => write!(
                f,
                "the box of its header reaches {} beyond the cube of its COPC hierarchy: when the \
                 cube is the one that is wrong, queries of a region of the file miss points",
                f64::from_bits(*by)
            ),
            WarningKind::NodesBesideBounds { nodes, of } => write!(
                f,
                "{nodes} of the {of} nodes of its COPC hierarchy lie beside the box of its \
                 header: when the cube of the hierarchy is the one that is wrong, queries of a \
                 region of the file miss points"
            ),
            WarningKind::PointsOutsideNodes { points, nodes } => write!(
                f,
                "{points} points of {nodes} nodes of its COPC hierarchy lie outside the cubes of \
                 their nodes: they are read, and a query of a part of the file is refused"
            ),
            WarningKind::S3RegionOfBucket { given, used } => {
                let named = |region: &Option<String>| {
                    region.as_ref().map_or_else(
                        || "another region".to_string(),
                        |r| format!("the region {r}"),
                    )
                };
                write!(
                    f,
                    "the bucket is in {}, which is used for it; AWS_REGION, AWS_DEFAULT_REGION or \
                     the AWS profile gives {}",
                    named(used),
                    named(given)
                )
            }
            WarningKind::MayBeRewritten => write!(
                f,
                "its ETag or its Last-Modified changed while it was read, and its length and its \
                 first 64 KiB did not: if it was written again meanwhile, points of both versions \
                 may have been read"
            ),
            WarningKind::AttributesNotWritten { attributes, format } => write!(
                f,
                "point format {format} has no field for {}, not written",
                attributes.join(", ")
            ),
            WarningKind::AttributeNameCut { name, written } => write!(
                f,
                "the name of the attribute '{name}' is longer than the 32 bytes of an \
                 extra-bytes descriptor; it is written as '{written}'"
            ),
            WarningKind::AttributesReturn { names, count } => write!(
                f,
                "it holds attributes under the names of attributes that were removed, with \
                 other values: {}. Their source gives these names twice, and only the first \
                 of each can be removed",
                listed(names, *count)
            ),
            WarningKind::AttributesOfPdal { names, count } => write!(
                f,
                "PDAL takes attributes of these names for its own dimensions, and will show \
                 their values in the place of those of the points: {}",
                listed(names, *count)
            ),
            WarningKind::GeoKeysNotWritten => write!(
                f,
                "its source holds a CRS as a WKT and as GeoTIFF keys; the WKT is written, not \
                 the keys"
            ),
            WarningKind::CrsNotWritten { reason } | WarningKind::CrsNotRead { reason } => {
                write!(f, "{reason}")
            }
            WarningKind::ExtraBytesInOldVersion { version } => write!(
                f,
                "it holds extra-bytes attributes in LAS 1.{version}, which some programs, PDAL \
                 among them, show only in LAS 1.4"
            ),
            WarningKind::FeaturesAboveTenMiB { count } => write!(
                f,
                "{count} of its features take more than 10 MiB: GDAL reads them, and programs that \
                 use the Rust library of FlatGeobuf refuse the file: smaller chunks make smaller \
                 features"
            ),
            WarningKind::LargeFeatures { count } => write!(
                f,
                "{count} of its features are larger than GDAL reads, which does not open the file \
                 unless its option OGR_GEOJSON_MAX_OBJ_SIZE is set to 0: smaller chunks make \
                 smaller features"
            ),
            WarningKind::LongWkt { length } => write!(
                f,
                "the WKT of its CRS is {length} bytes long, more than the 100,000 that GDAL \
                 parses: other programs may read no CRS from the file, or not read it"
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
            WarningKind::PointCountsTooLarge => write!(
                f,
                "with this source the point counts add up to 2^64 or more, which no files hold: \
                 their sum is not given"
            ),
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
        let location = Location::local("f.las");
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
