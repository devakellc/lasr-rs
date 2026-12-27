//! Writing LAS and LAZ files (5.4, 5.5): the format and the version of a
//! file and the attributes it holds (IO-25), its CRS (IO-26) and records
//! (IO-23), its header (IO-27), and its points, uncompressed or in LAZ chunks
//! of variable size (IO-28, IO-31).
//!
//! A file is written in three steps:
//!
//! 1. [`LasPlan::new`] decides everything that does not depend on the
//!    points, from the schema, the CRS, the header fields and records of
//!    their source and what the pipeline asks for ([`LasOptions`]). Every
//!    refusal but that of a value is made here, before a point is read
//!    (EN-10).
//! 2. [`LasPlan::encode`] turns points of a cloud into a [`Run`], the bytes
//!    the file will hold. It is a function of the plan and those points
//!    alone, so any number of threads encode runs at once. A cloud is cut
//!    into runs by [`LasPlan::runs`], from its number of points alone.
//! 3. [`LasWriter`] writes the runs, in the order of the file (EN-30), then
//!    what comes after them, and the header last. A given sequence of clouds
//!    thus gives the same bytes whatever the number of threads (EN-40). Runs
//!    written since a [`Mark`] can be taken back (D212).
//!
//! Nothing that is held grows with the points but, for a LAZ file, 8 bytes
//! for each chunk written. A thread that encodes a run holds its records, at
//! most 16 MiB, and for a LAZ file what compresses them: the compressed bytes
//! of each layer and the models of the encoder, which grow with the extra
//! bytes and the scanner channels. That is little for an ordinary run of
//! 1.4 MB of records, and some 150 MB for the most that a LAZ file may hold
//! (4,096 extra bytes, D48) in format 6 with four scanner channels. The
//! payload of an extended record that was not read is copied from its source
//! 1 MiB at a time.
//!
//! The choice of the format and the version, the fields and the descriptors
//! follow lasR (`LASio.cpp`, `api.cpp`; GPL-3) and the LASlib vendored in it
//! at `c16f7aa9` (LGPL-2.1), with the differences that the specification
//! lists as deviations.

mod copc;
mod laz;
#[cfg(test)]
mod names;
mod pack;
mod records;

use std::io::{self, Seek, SeekFrom, Write};
use std::ops::Range;
use std::sync::Arc;

use lasrust_core::attribute::{Attribute, StorageType, canonical};
use lasrust_core::cloud::{GpsTimeType, Header, PointCloud};
use lasrust_core::crs::Crs;
use lasrust_core::flags::Flag;
use lasrust_core::record::{Payload, Record};
use lasrust_core::schema::{AttributeId, Schema};

pub(crate) use self::copc::{ChunkEncoder, EncodedChunk};
use self::laz::Codec;
use self::pack::Packing;
use self::records::{Extra, MAX_VLR, Projection};
use super::extra_bytes::MAX_DESCRIPTORS;
use super::format::{PointFormat, RESERVED_NAMES};
use super::header::{HEADER_SIZE_12, HEADER_SIZE_13, HEADER_SIZE_14};
use super::laz::MAX_EXTRA_BYTES;
use super::records::read_exact;
use crate::error::Error;
use crate::location::Location;
use crate::source::ByteSource;
use crate::warning::{Warning, WarningKind};

/// The most points of a [`Run`], and so of a LAZ chunk (IO-31).
pub const RUN_POINTS: usize = 50_000;
/// The most bytes of point records in a run, unless one record is longer:
/// records of more than 335 bytes make runs of fewer points, so that what a
/// thread holds does not follow the extra bytes of a schema.
const RUN_BYTES: usize = 16 << 20;
/// The bytes of an extended record copied at once from its source.
const COPY: u64 = 1 << 20;

/// What the pipeline asks of a written file (`write_las`, IO-25).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LasOptions {
    /// lasR's `version`: the minor version of LAS, 0 to 4. Chosen from the
    /// format and the records when `None`.
    pub version: Option<u8>,
    /// lasR's `pdrf`: the point format. Chosen from the attributes when
    /// `None`. Formats 4, 5, 9 and 10 hold wave packets and are refused.
    pub pdrf: Option<u8>,
    /// Whether the points are compressed (LAZ).
    pub compressed: bool,
}

/// What a file is written from, but its points.
#[derive(Clone, Debug)]
pub struct LasContent<'a> {
    /// Where the file is written, for errors and warnings.
    pub location: &'a Location,
    /// The schema of every cloud that will be written. Its coordinates are
    /// those of the file.
    pub schema: &'a Schema,
    /// The CRS of the points.
    pub crs: Option<&'a Crs>,
    /// The header fields and the records of the source of the points, the
    /// first of them in a merged file.
    pub header: &'a Header,
    /// The source that `header` was read from, which holds the payloads that
    /// were not read ([`Payload::Unread`]). They are read when the file is
    /// finished. A plan without it is refused when it needs one.
    pub source: Option<Arc<dyn ByteSource>>,
    /// Whether a source whose points the file receives has a point format of
    /// 6 or more: the file then has one too, unless the options say
    /// otherwise (V47).
    pub extended_source: bool,
    /// Whether the points all come, as the plan of the run knows, from one
    /// source file: the file then keeps its GUID and its file source ID,
    /// which are 0 otherwise (D16), and what it says of its return numbers
    /// (D68). Extra-bytes descriptors of `header` that were not read are
    /// written only then (D166): sources whose schemas are equal may differ
    /// in them, also the tiles of an EPT dataset, which are many files.
    pub single_source: bool,
    /// Every source whose points the file receives and whose point format
    /// has GPS times, in the order of the catalog, a single source included.
    /// One without does not count: its times read as 0. When the file keeps
    /// `gpstime`, they must be of one encoding, which is the file's (D137).
    pub timed_sources: &'a [TimedSource],
    /// The most points that the file may receive, as the catalog counts those
    /// of its sources: more than a version below 1.4 counts make the file LAS
    /// 1.4 when the options say no version (D61). `None` when it is not known.
    pub most_points: Option<u64>,
    /// The attributes, by their names in the schema, whose values a stage
    /// wrote. The descriptors of the source that are copied say no minimum,
    /// maximum and no-data value of them any more (IO-23).
    pub changed: &'a [String],
}

/// A source of points with GPS times, and their encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedSource {
    /// The source, for the message that names it.
    pub location: Location,
    /// The encoding that its header gives.
    pub encoding: GpsTimeType,
}

/// Everything about a file that does not depend on its points: its format,
/// its version, its records and the layout of its points. Clones share it.
#[derive(Clone, Debug)]
pub struct LasPlan(Arc<Plan>);

#[derive(Debug)]
struct Plan {
    location: Location,
    schema: Schema,
    format: PointFormat,
    version: u8,
    record_length: u16,
    packing: Packing,
    /// The codec of a LAZ file.
    codec: Option<Codec>,
    /// Whether it is a COPC file, whose points [`LasWriter`] alone cannot
    /// write.
    copc: bool,
    vlrs: Vec<Record>,
    evlrs: Vec<Record>,
    source: Option<Arc<dyn ByteSource>>,
    /// Bytes 4 to 24 and 90 to 94 of the header.
    file_source_id: u16,
    global_encoding: u16,
    /// Whether the file keeps `gpstime`, and the encoding of the times of its
    /// sources, none when no source has times.
    keeps_times: bool,
    encoding: Option<GpsTimeType>,
    guid: [u8; 16],
    creation: (u16, u16),
    offset_to_point_data: u32,
    warnings: Vec<Warning>,
}

/// The formats a version may hold among those written, in the order they are
/// tried.
fn formats(version: u8) -> &'static [u8] {
    match version {
        0 | 1 => &[0, 1],
        2 | 3 => &[0, 1, 2, 3],
        _ => &[0, 1, 2, 3, 6, 7, 8],
    }
}

/// The point format of IO-25: the given one, else the first of those the
/// version allows that fits the attributes. With a version below 1.4 only the
/// GPS time and the colours are looked at.
fn choose_format(
    options: &LasOptions,
    schema: &Schema,
    extended_source: bool,
) -> Result<PointFormat, String> {
    let version = options.version;
    if let Some(v) = version.filter(|&v| v > 4) {
        return Err(format!(
            "version {v} is not a minor version of LAS that lasrust writes: 0 to 4"
        ));
    }
    let format = |id: u8| {
        PointFormat::new(id)
            .ok_or_else(|| format!("pdrf {id} is not a point format of LAS: 0 to 10"))
    };
    if let Some(id) = options.pdrf {
        let f = format(id)?;
        if f.read_as() != f {
            return Err(format!(
                "point format {id} holds wave packets, which lasrust does not keep: format {} \
                 has the same other fields",
                f.read_as().id()
            ));
        }
        if let Some(v) = version.filter(|&v| !formats(v).contains(&id)) {
            return Err(format!(
                "point format {id} is not one of LAS 1.{v}: formats 2 and 3 need version 2, \
                 formats 6 to 8 version 4"
            ));
        }
        return Ok(f);
    }
    let has = |name: &str| schema.find(name).is_some();
    let gps = has(canonical::GPS_TIME.name());
    let rgb = [canonical::R, canonical::G, canonical::B]
        .iter()
        .any(|a| has(a.name()));
    let new = version.is_none_or(|v| v == 4);
    let nir = new && has(canonical::NIR.name());
    let extended = new && (extended_source || has(Flag::Overlap.name()));
    let legal = formats(version.unwrap_or(4));
    let fits = |f: PointFormat| {
        (!gps || f.has_gps_time())
            && (!rgb || f.has_rgb())
            && (!nir || f.has_nir())
            && (!extended || f.is_extended())
    };
    let known = || legal.iter().filter_map(|&id| PointFormat::new(id));
    // LAS 1.0 and 1.1 have no colours: the GPS time alone decides.
    let first = known().find(|&f| fits(f));
    let fallback = || known().find(|f| !gps || f.has_gps_time());
    first
        .or_else(fallback)
        .ok_or_else(|| "no point format fits its attributes".into())
}

/// The attributes of LAS in the schema that a format has no field for.
fn without_field(schema: &Schema, format: PointFormat) -> Vec<String> {
    let rgb = format.has_rgb();
    [
        (canonical::GPS_TIME.name().to_owned(), format.has_gps_time()),
        (canonical::R.name().to_owned(), rgb),
        (canonical::G.name().to_owned(), rgb),
        (canonical::B.name().to_owned(), rgb),
        (canonical::NIR.name().to_owned(), format.has_nir()),
        (
            canonical::SCANNER_CHANNEL.name().to_owned(),
            format.is_extended(),
        ),
        (Flag::Overlap.name().to_owned(), format.is_extended()),
    ]
    .into_iter()
    .filter(|(name, held)| !held && schema.find(name).is_some())
    .map(|(name, _)| name)
    .collect()
}

impl LasPlan {
    /// Decides the format, the version, the records and the layout of a
    /// file.
    ///
    /// # Errors
    ///
    /// What IO-25 to IO-27 and DM-38 refuse before a point is read: a version
    /// or a format that lasrust does not write, or that do not agree; a CRS
    /// that the format or the version cannot hold; sources whose GPS times
    /// are of two encodings, when the file keeps them; an extended record in a
    /// version below 1.4, or one whose payload was not read, without the
    /// source that holds it; and a file that its own fields cannot describe:
    /// point records of more than 65,535 bytes, more than 4,096 extra bytes in
    /// a LAZ file, which lasrust would not read (D48), attribute names that
    /// become the same once cut, records of more than 4 GiB together.
    pub fn new(options: &LasOptions, content: &LasContent<'_>) -> Result<Self, Error> {
        Self::plan(options, content)
            .map(|p| Self(Arc::new(p)))
            .map_err(|reason| Error::LasNotWritten {
                location: content.location.to_string(),
                reason,
            })
    }

    fn plan(options: &LasOptions, content: &LasContent<'_>) -> Result<Plan, String> {
        let schema = content.schema;
        let source = &content.header.records;
        let format = choose_format(options, schema, content.extended_source)?;
        let old = options.version.is_some_and(|v| v < 4);
        let mut kinds = Vec::new();
        let left_out = without_field(schema, format);
        if !left_out.is_empty() {
            kinds.push(WarningKind::AttributesNotWritten {
                attributes: left_out,
                format: format.id(),
            });
        }

        let gps = canonical::GPS_TIME;
        let keeps_times = format.has_gps_time() && schema.find(gps.name()).is_some();
        let encoding = content.timed_sources.first().map(|s| s.encoding);
        if keeps_times && encoding.is_none() && content.header.has_gps_times {
            // A mistake of the caller, found before anything is read.
            return Err(
                "the source of its header has GPS times, and no source with times was named".into(),
            );
        }
        if keeps_times
            && let Some(first) = content.timed_sources.first()
            && let Some(other) = content
                .timed_sources
                .iter()
                .find(|s| s.encoding != first.encoding)
        {
            // Which is the odd one, of a folder of many.
            let all = content.timed_sources;
            let like = all.iter().filter(|s| s.encoding == first.encoding).count();
            return Err(format!(
                "its points would have GPS times of two encodings, which one file cannot tell \
                 apart. Sources with {}: {like} ({}{}); with {}: {} ({}{}). \
                 Leave out those of one kind, write one file per source, with a name that holds \
                 '*', remove the attribute gpstime, or say with gps_time_type which encoding all \
                 of them are of, if the header of a file is wrong",
                first.encoding,
                if like > 1 { "the first " } else { "" },
                first.location,
                other.encoding,
                all.len() - like,
                if all.len() - like > 1 {
                    "the first "
                } else {
                    ""
                },
                other.location,
            ));
        }

        // The extra bytes: what is not an attribute of LAS, those that a
        // descriptor describes first. Bytes without one can only come last,
        // whatever a stage added after them.
        let extra = || {
            schema
                .attributes()
                .iter()
                .enumerate()
                .filter(|(_, a)| !RESERVED_NAMES.contains(&a.name()))
        };
        let is_described = |a: &Attribute| {
            a.descriptor().is_some() || !matches!(a.storage(), StorageType::Bytes(_))
        };
        let described: Vec<&Attribute> = extra()
            .filter(|(_, a)| is_described(a))
            .map(|(_, a)| a)
            .collect();
        let bare: Vec<&Attribute> = extra()
            .filter(|(_, a)| !is_described(a))
            .map(|(_, a)| a)
            .collect();
        let columns: Vec<usize> = extra()
            .filter(|(_, a)| is_described(a))
            .chain(extra().filter(|(_, a)| !is_described(a)))
            .map(|(i, _)| i)
            .collect();
        let extra_bytes: usize = columns
            .iter()
            .map(|&i| schema.attributes()[i].storage().size())
            .sum();
        let record_length =
            u16::try_from(usize::from(format.size()) + extra_bytes).map_err(|_| {
                format!(
                    "a point record of format {} with {extra_bytes} extra bytes is longer than the \
                     65,535 bytes a LAS file can give it",
                    format.id()
                )
            })?;
        let packing =
            Packing::new(schema, format, usize::from(record_length), &columns).map_err(|name| {
                format!(
                    "the attribute '{name}' of LAS holds opaque bytes, which have no value to write"
                )
            })?;
        let codec = if options.compressed {
            // At most the length of a record.
            let extra = record_length - format.size();
            if extra > MAX_EXTRA_BYTES {
                return Err(format!(
                    "its points carry {extra} extra bytes each, and at most {MAX_EXTRA_BYTES} can \
                     be compressed, more than which lasrust does not read from a LAZ file: write \
                     a LAS file"
                ));
            }
            Some(Codec::new(format, extra)?)
        } else {
            None
        };

        let projection =
            records::projection(content.crs, source, format.is_extended(), old, &mut kinds)?;
        let wkt = matches!(projection, Projection::Wkt(_));
        let laszip = match &codec {
            Some(codec) => Some(records::laszip(codec.record().map_err(|e| e.to_string())?)),
            None => None,
        };
        let extra = records::extra(
            MAX_DESCRIPTORS,
            &described,
            &bare,
            source,
            content.single_source,
            &mut kinds,
        )?;
        let changed: Vec<Record>;
        let source: &[Record] = if matches!(extra, Extra::Source) && !content.changed.is_empty() {
            changed = records::without_ranges(source, &described, content.changed);
            &changed
        } else {
            source
        };
        // Also of descriptors that were not read alone (D166).
        let describes = match &extra {
            Extra::Source => true,
            Extra::Made(records) => !records.is_empty(),
        };
        kinds.extend(records::returned(&described));
        let (vlrs, evlrs) = records::assemble(source, extra, projection, laszip);
        if let Some(r) = evlrs.first().filter(|_| old) {
            return Err(format!(
                "the record {} is an extended one, which only LAS 1.4 can hold: write the file \
                 with version 4, or without a version",
                records::name(r)
            ));
        }
        if let Some(r) = vlrs
            .iter()
            .find(|r| r.payload.len() > MAX_VLR as u64 || !records::is_read(r))
        {
            return Err(format!(
                "the variable-length record {} was not read, or holds {} bytes where such a \
                 record holds at most {MAX_VLR}",
                records::name(r),
                r.payload.len()
            ));
        }
        if let Some(r) = evlrs
            .iter()
            .find(|r| !records::is_read(r) && content.source.is_none())
        {
            return Err(format!(
                "the payload of the extended record {} was not read, and its source was not given",
                records::name(r)
            ));
        }
        // LAS 1.4 defines the extra-bytes record, a WKT in formats 0 to 5 and
        // extended records, and PDAL reads the first two only there (D64,
        // V59).
        if let Some(version) = options.version.filter(|_| old && describes) {
            kinds.push(WarningKind::ExtraBytesInOldVersion { version });
        }
        let many = content.most_points.is_some_and(|n| n > u64::from(u32::MAX));
        let needs_14 = format.is_extended() || wkt || !evlrs.is_empty() || describes || many;
        let version = options.version.unwrap_or(if needs_14 { 4 } else { 2 });
        if version == 4 {
            kinds.extend(records::taken_by_pdal(&vlrs, format));
        }
        let size = u64::from(header_size(version))
            + vlrs.iter().map(|r| 54 + r.payload.len()).sum::<u64>();
        let offset_to_point_data = u32::try_from(size).map_err(|_| {
            format!("its variable-length records take {size} bytes, more than 4 GiB")
        })?;
        let header = content.header;
        Ok(Plan {
            location: content.location.clone(),
            schema: schema.clone(),
            format,
            version,
            record_length,
            packing,
            codec,
            copc: false,
            vlrs,
            evlrs,
            source: content.source.clone(),
            file_source_id: if content.single_source {
                header.file_source_id
            } else {
                0
            },
            global_encoding: {
                // In LAS 1.0 and 1.1 too, whose standard has no such field,
                // as lasR and LAStools set it (D67).
                // Of the sources that have times, not of the first when it
                // has none (D137).
                let encoding = encoding
                    .filter(|_| keeps_times)
                    .unwrap_or(header.gps_time_type);
                let gps = encoding == GpsTimeType::AdjustedStandard;
                // Of one source only, in the versions that have it (D68).
                let synthetic = header.synthetic_returns && content.single_source && version >= 2;
                // The form of the CRS: with a WKT record, which makes the
                // file LAS 1.4 (D18), and in formats 6 to 8 always, which
                // hold a CRS in no other form (D65).
                let wkt = wkt || format.is_extended();
                u16::from(gps) | u16::from(synthetic) << 3 | u16::from(wkt) << 4
            },
            keeps_times,
            encoding,
            guid: if content.single_source {
                header.guid
            } else {
                [0; 16]
            },
            creation: (header.creation_day, header.creation_year),
            offset_to_point_data,
            warnings: kinds
                .into_iter()
                .map(|kind| Warning {
                    location: content.location.clone(),
                    kind,
                })
                .collect(),
        })
    }

    /// The point format of the file.
    pub fn format(&self) -> PointFormat {
        self.0.format
    }

    /// The minor version of LAS of the file, 0 to 4.
    pub fn version(&self) -> u8 {
        self.0.version
    }

    /// Whether the points are compressed (LAZ).
    pub fn is_compressed(&self) -> bool {
        self.0.codec.is_some()
    }

    /// Whether the file holds the GPS times of its points.
    pub fn keeps_gps_times(&self) -> bool {
        self.0.keeps_times
    }

    /// The bytes of a point record, before compression.
    pub fn record_length(&self) -> u16 {
        self.0.record_length
    }

    /// What the file will not hold of what it is written from: attributes
    /// without a field, a CRS or a part of one, the end of a name. At most
    /// one of a kind but for the names.
    pub fn warnings(&self) -> &[Warning] {
        &self.0.warnings
    }

    /// The most points of a [`Run`] of the file: [`RUN_POINTS`], or fewer when
    /// the records are longer than 335 bytes.
    pub fn run_points(&self) -> usize {
        self.0.run_points()
    }

    /// The most memory that a thread takes to encode a run, beside the cloud
    /// (EN-23): its records, and in a LAZ file what compresses them and the
    /// compressed bytes. More than is measured, 145 MiB for the largest record
    /// of a LAZ file.
    pub fn encoding_memory(&self) -> u64 {
        let plan = &self.0;
        let records = (plan.run_points() * usize::from(plan.record_length)) as u64;
        if plan.codec.is_none() {
            return records;
        }
        // Those of the run too.
        records + plan.compression_memory(records)
    }

    /// The runs of a cloud of `points` points, in order: of [`RUN_POINTS`]
    /// each, the last fewer, or fewer when the records are longer than 335
    /// bytes. They depend on nothing else.
    pub fn runs(&self, points: usize) -> impl Iterator<Item = Range<usize>> + use<> {
        let most = self.0.run_points();
        (0..points)
            .step_by(most)
            .map(move |start| start..points.min(start.saturating_add(most)))
    }

    /// Encodes the points `points` of a cloud, one of the
    /// [`runs`](Self::runs) of the cloud: packed into records, and compressed
    /// into one chunk for a LAZ file. `piece` says where the cloud goes in the
    /// file, for the writer to see a run that is lost or out of place. Every
    /// point of the range is written, whatever the marks of the engine say:
    /// leaving out buffer points (IO-53) is its business.
    ///
    /// # Errors
    ///
    /// A value that does not fit its field, with the attribute and the value
    /// (IO-25); a cloud whose header says that its GPS times are of another
    /// encoding than the file's, or, when it says that its source has none,
    /// that has times all the same (D137): the plan was not told of its
    /// source, or the cloud not given the header of it; a cloud of another
    /// schema than the plan's, or a range that is not within it or longer
    /// than a run, faults of the caller too.
    pub fn encode(
        &self,
        piece: Piece,
        cloud: &PointCloud,
        points: Range<usize>,
    ) -> Result<Run, Error> {
        self.encode_timed(piece, cloud, points, cloud.header().gps_encoding())
    }

    /// [`encode`](Self::encode) for points whose GPS times are of the encoding
    /// `times`, whatever the header of the cloud says: a stage set them, or the
    /// user knows better (D140). `None` when they have none.
    ///
    /// # Errors
    ///
    /// Those of [`encode`](Self::encode).
    pub fn encode_timed(
        &self,
        piece: Piece,
        cloud: &PointCloud,
        points: Range<usize>,
        times: Option<GpsTimeType>,
    ) -> Result<Run, Error> {
        let plan = &self.0;
        let failed = |reason: String| plan.failed(reason);
        if points.len() > plan.run_points() {
            return Err(failed(format!(
                "the points {points:?} of a cloud of {} are not a run of at most {}",
                cloud.len(),
                plan.run_points()
            )));
        }
        let records = plan.records(cloud, points.clone(), times)?;
        let mut stats = Stats::default();
        let len = usize::from(plan.record_length);
        let returns = if plan.format.is_extended() { 0x0F } else { 7 };
        for r in records.chunks_exact(len) {
            stats.by_return[usize::from(r[14] & returns)] += 1;
        }
        stats.points = points.len() as u64;
        for (axis, values) in [cloud.x(), cloud.y(), cloud.z()].into_iter().enumerate() {
            let values = &values[points.clone()];
            stats.extent[axis] = values
                .iter()
                .min()
                .copied()
                .zip(values.iter().max().copied());
        }
        let bytes = match &plan.codec {
            Some(codec) if !points.is_empty() => codec.compress(&records).map_err(failed)?,
            _ => records,
        };
        let length = bytes.len();
        Ok(Run {
            plan: Arc::clone(plan),
            piece,
            range: points,
            of: cloud.len(),
            length,
            bytes,
            stats,
        })
    }
}

impl Plan {
    fn run_points(&self) -> usize {
        // The length of a record is at least 20.
        (RUN_BYTES / usize::from(self.record_length)).clamp(1, RUN_POINTS)
    }

    /// The most memory that compressing `records` bytes of records into one
    /// chunk takes, beside them.
    fn compression_memory(&self, records: u64) -> u64 {
        // Each layer, and the chunk made of them, in buffers that grow; the
        // models of each extra byte, in formats 6 to 8 for each channel.
        let extra = u64::from(self.record_length - self.format.size());
        let channels = if self.format.is_extended() { 4 } else { 1 };
        records.saturating_mul(5) + extra * channels * (4 << 10) + (2 << 20)
    }

    /// The records of points of a cloud, checked against the plan.
    fn records(
        &self,
        cloud: &PointCloud,
        points: Range<usize>,
        times: Option<GpsTimeType>,
    ) -> Result<Vec<u8>, Error> {
        if cloud.schema() != &self.schema {
            return Err(
                self.failed("the points do not have the schema the file was planned for".into())
            );
        }
        if points.start > points.end || points.end > cloud.len() {
            return Err(self.failed(format!(
                "the points {points:?} are not among the {} of a cloud",
                cloud.len()
            )));
        }
        self.check_times(cloud, points.clone(), times)?;
        self.packing
            .pack(cloud, points)
            .map_err(|m| Error::PointValue {
                location: self.location.to_string(),
                attribute: m.attribute,
                value: m.value,
                format: self.format.id(),
            })
    }

    /// That the GPS times of a cloud, of the encoding `times`, are of that of
    /// the file. The header of a cloud names one source: a cloud that mixes the
    /// points of several is checked where it is made.
    fn check_times(
        &self,
        cloud: &PointCloud,
        points: Range<usize>,
        times: Option<GpsTimeType>,
    ) -> Result<(), Error> {
        if !self.keeps_times {
            return Ok(());
        }
        match (self.encoding, times) {
            (Some(file), Some(cloud)) if file == cloud => Ok(()),
            (Some(file), Some(cloud)) => Err(self.failed(format!(
                "points with {cloud} were given to a file planned for {file}"
            ))),
            (None, Some(cloud)) => Err(self.failed(format!(
                "points with {cloud} were given to a file planned for sources without GPS times"
            ))),
            // Made by a stage, and of no encoding that is known: the bit is
            // that of the first source, as in lasR.
            (None, None) => Ok(()),
            (Some(file), None) => {
                // The points of a source without times, which read as 0.
                let column: &[u8] = match cloud.schema().find(canonical::GPS_TIME.name()) {
                    Some(AttributeId::Column(i)) => cloud.columns()[i].as_bytes(),
                    _ => &[],
                };
                let width = column.len() / cloud.len().max(1);
                let own = &column[points.start * width..points.end * width];
                if own.iter().all(|&b| b == 0) {
                    Ok(())
                } else {
                    Err(self.failed(format!(
                        "points with GPS times whose encoding is not known were given to a file \
                         planned for {file}"
                    )))
                }
            }
        }
    }

    fn failed(&self, reason: String) -> Error {
        Error::LasNotWritten {
            location: self.location.to_string(),
            reason,
        }
    }

    fn io(&self, error: io::Error) -> Error {
        Error::Output {
            location: self.location.to_string(),
            error,
        }
    }

    /// The bounds `[xmin, ymin, zmin, xmax, ymax, zmax]` of the points
    /// written, 0 for none, as lasR writes them.
    fn bounds(&self, stats: &Stats) -> [f64; 6] {
        let mut bounds = [0.0; 6];
        let coordinates = self.schema.coordinates();
        for (axis, extent) in stats.extent.iter().enumerate() {
            if let Some((low, high)) = extent {
                let (a, b) = (
                    coordinates[axis].coordinate(*low),
                    coordinates[axis].coordinate(*high),
                );
                // The other way round when the scale is negative.
                bounds[axis] = a.min(b);
                bounds[axis + 3] = a.max(b);
            }
        }
        bounds
    }

    /// The public header block for the points of `stats`, with `count` extended
    /// records at `evlrs`.
    fn header(&self, stats: &Stats, evlrs: u64, count: u32) -> Vec<u8> {
        let mut h = Vec::with_capacity(usize::from(HEADER_SIZE_14));
        h.extend(b"LASF");
        h.extend(self.file_source_id.to_le_bytes());
        h.extend(self.global_encoding.to_le_bytes());
        h.extend(self.guid);
        h.extend([1, self.version]);
        h.extend([0; 32]);
        let mut software = [0; 32];
        let name = concat!("lasrust ", env!("CARGO_PKG_VERSION")).as_bytes();
        let n = name.len().min(32);
        software[..n].copy_from_slice(&name[..n]);
        h.extend(software);
        h.extend(self.creation.0.to_le_bytes());
        h.extend(self.creation.1.to_le_bytes());
        h.extend(header_size(self.version).to_le_bytes());
        h.extend(self.offset_to_point_data.to_le_bytes());
        // Each takes 54 bytes of an offset that fits in 32 bits.
        h.extend((self.vlrs.len() as u32).to_le_bytes());
        h.push(self.format.id() | if self.codec.is_some() { 0x80 } else { 0 });
        h.extend(self.record_length.to_le_bytes());
        // The legacy counts: 0 for formats 6 to 10, and for more points than
        // they hold.
        let legacy = u32::try_from(stats.points)
            .ok()
            .filter(|_| !self.format.is_extended());
        h.extend(legacy.unwrap_or(0).to_le_bytes());
        for n in &stats.by_return[1..=5] {
            // At most the number of points.
            let n = legacy.map_or(0, |_| *n as u32);
            h.extend(n.to_le_bytes());
        }
        let coordinates = self.schema.coordinates();
        for s in coordinates {
            h.extend(s.scale().to_le_bytes());
        }
        for s in coordinates {
            h.extend(s.offset().to_le_bytes());
        }
        let bounds = self.bounds(stats);
        for axis in 0..3 {
            h.extend(bounds[axis + 3].to_le_bytes());
            h.extend(bounds[axis].to_le_bytes());
        }
        if self.version >= 3 {
            // No waveform data.
            h.extend(0u64.to_le_bytes());
        }
        if self.version >= 4 {
            let start = if count == 0 { 0 } else { evlrs };
            h.extend(start.to_le_bytes());
            h.extend(count.to_le_bytes());
            h.extend(stats.points.to_le_bytes());
            for n in &stats.by_return[1..] {
                h.extend(n.to_le_bytes());
            }
        }
        h
    }
}

/// The bytes of the header of a minor version.
fn header_size(version: u8) -> u16 {
    match version {
        0..=2 => HEADER_SIZE_12,
        3 => HEADER_SIZE_13,
        _ => HEADER_SIZE_14,
    }
}

/// What the header says of the points.
#[derive(Clone, Debug, Default, PartialEq)]
struct Stats {
    points: u64,
    /// The number of points of each return number, 0 to 15.
    by_return: [u64; 16],
    /// The smallest and largest stored X, Y and Z.
    extent: [Option<(i32, i32)>; 3],
}

impl Stats {
    fn add(&mut self, other: &Self) {
        self.points += other.points;
        for (a, b) in self.by_return.iter_mut().zip(&other.by_return) {
            *a += b;
        }
        for (a, b) in self.extent.iter_mut().zip(&other.extent) {
            *a = match (*a, *b) {
                (Some((l, h)), Some((m, i))) => Some((l.min(m), h.max(i))),
                (a, b) => a.or(b),
            };
        }
    }
}

/// The place of a cloud in a file (EN-30): its chunk and, when the chunk
/// comes in several clouds, its batch. Clouds are written in increasing
/// order; numbers may be left out, as those of chunks without a point are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Piece {
    /// The index of the chunk in the plan of the run.
    pub chunk: u64,
    /// The index of the batch in its chunk.
    pub batch: u64,
}

impl Piece {
    /// The batch `batch` of the chunk `chunk`.
    pub const fn new(chunk: u64, batch: u64) -> Self {
        Self { chunk, batch }
    }
}

/// Points encoded by [`LasPlan::encode`]: the bytes the file will hold,
/// which can wait, or be kept elsewhere, until those before them are
/// written.
#[derive(Clone, Debug)]
pub struct Run {
    plan: Arc<Plan>,
    /// The cloud it comes from, its points in it, and the points of the
    /// cloud.
    piece: Piece,
    range: Range<usize>,
    of: usize,
    /// The bytes, and their number, which stays when they are taken out.
    length: usize,
    bytes: Vec<u8>,
    stats: Stats,
}

impl Run {
    /// The number of points.
    pub fn points(&self) -> u64 {
        self.stats.points
    }

    /// The bytes the file will hold.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Takes the bytes out, to keep them elsewhere. A writer refuses the run
    /// until they are [back](Self::put_bytes).
    pub fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }

    /// Gives the bytes back that were taken out.
    pub fn put_bytes(&mut self, bytes: Vec<u8>) {
        self.bytes = bytes;
    }

    /// The memory that the bytes hold.
    pub fn held(&self) -> usize {
        self.bytes.capacity()
    }
}

/// What a finished file holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    /// The number of points.
    pub points: u64,
    /// The bounds of the points, `[xmin, ymin, zmin, xmax, ymax, zmax]`; 0
    /// for a file without point.
    pub bounds: [f64; 6],
    /// The bytes of the file. The output holds more after them when runs were
    /// [taken back](LasWriter::take_back).
    pub bytes: u64,
}

/// A place in a file that is being written, to come back to
/// ([`LasWriter::take_back`]).
#[derive(Clone, Debug, Default)]
pub struct Mark {
    at: u64,
    stats: Stats,
    chunks: usize,
    last: Option<(Piece, usize, usize)>,
}

/// Writes the runs of a file to `W`, a new file or bytes in memory. It
/// writes many small pieces only around the points, but a caller gives a
/// buffered file (`BufWriter`) all the same. Until [`finish`](Self::finish)
/// the header counts no point: an interrupted file reads as one without
/// points, not as a part of its points.
#[derive(Debug)]
pub struct LasWriter<W> {
    plan: Arc<Plan>,
    out: W,
    at: u64,
    stats: Stats,
    /// The points and bytes of each chunk of a LAZ file.
    chunks: Vec<(u32, u32)>,
    /// The cloud of the last run, where that run ended in it, and the points
    /// of the cloud.
    last: Option<(Piece, usize, usize)>,
    /// Whether a write failed: the file cannot be finished.
    failed: bool,
}

impl<W: Write + Seek> LasWriter<W> {
    /// Starts a file at the start of `out`: its header and its
    /// variable-length records.
    ///
    /// # Errors
    ///
    /// An output that already holds bytes, which a shorter file would leave
    /// after its end: the caller cuts it first. The plan of a COPC file, which
    /// [`CopcWriter`](crate::copc::CopcWriter) writes. The errors of `out`.
    pub fn create(plan: &LasPlan, out: W) -> Result<Self, Error> {
        if plan.0.copc {
            return Err(plan
                .0
                .failed("it is a COPC file, and was to be written without its octree".into()));
        }
        Self::start_at(plan, out)
    }

    /// [`create`](Self::create), of any plan.
    fn start_at(plan: &LasPlan, mut out: W) -> Result<Self, Error> {
        let held = out.seek(SeekFrom::End(0)).map_err(|e| plan.0.io(e))?;
        if held > 0 {
            return Err(plan.0.failed(format!(
                "its output already holds {held} bytes, and must be empty"
            )));
        }
        let mut writer = Self {
            plan: Arc::clone(&plan.0),
            out,
            at: 0,
            stats: Stats::default(),
            chunks: Vec::new(),
            last: None,
            failed: false,
        };
        writer.start().map_err(|e| plan.0.io(e))?;
        Ok(writer)
    }

    fn start(&mut self) -> io::Result<()> {
        let plan = Arc::clone(&self.plan);
        self.put(&plan.header(&Stats::default(), 0, plan.evlrs.len() as u32))?;
        for record in &plan.vlrs {
            self.put(&records::header(record))?;
            self.put(record.payload.bytes().unwrap_or_default())?;
        }
        if plan.codec.is_some() {
            // The offset of the chunk table, not known yet.
            self.put(&(-1i64).to_le_bytes())?;
        }
        Ok(())
    }

    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.write_all(bytes)?;
        self.at += bytes.len() as u64;
        Ok(())
    }

    /// Writes the next run of the file. A run without points writes nothing.
    ///
    /// # Errors
    ///
    /// A run of another plan, which changes nothing: the right one can still
    /// be written. After any other error the file cannot be finished: a run
    /// that does not follow the one before it, as the next points of the
    /// same cloud, or, when that cloud was written whole, the first of one
    /// that comes later ([`Piece`]); more points than the version counts,
    /// 2³² − 1 below LAS 1.4; the errors of the output.
    pub fn write(&mut self, run: &Run) -> Result<(), Error> {
        let plan = Arc::clone(&self.plan);
        if !Arc::ptr_eq(&run.plan, &plan) {
            return Err(plan.failed("the points were encoded for another file".into()));
        }
        if run.bytes.len() != run.length {
            return Err(plan.failed("the bytes of some points were not given back".into()));
        }
        if run.of == 0 {
            return Ok(());
        }
        let follows = match self.last {
            Some((piece, end, of)) if end < of => {
                run.piece == piece && run.range.start == end && run.of == of
            }
            last => run.range.start == 0 && last.is_none_or(|(piece, ..)| run.piece > piece),
        };
        if !follows {
            self.failed = true;
            return Err(plan.failed(format!(
                "the points {:?} of the {} of {:?} do not follow {}: points were lost or are out \
                 of place",
                run.range,
                run.of,
                run.piece,
                match self.last {
                    Some((piece, end, of)) => format!("the first {end} of the {of} of {piece:?}"),
                    None => "the start of the file".into(),
                }
            )));
        }
        if run.stats.points == 0 {
            return Ok(());
        }
        self.last = Some((run.piece, run.range.end, run.of));
        let total = self.stats.points + run.stats.points;
        if plan.version < 4 && total > u64::from(u32::MAX) {
            self.failed = true;
            return Err(plan.failed(format!(
                "it would hold {total} points, and LAS 1.{} counts at most {}: write it with \
                 version 4",
                plan.version,
                u32::MAX
            )));
        }
        if plan.codec.is_some() {
            // At most 50,000 points of 4,167 bytes.
            self.chunks
                .push((run.stats.points as u32, run.bytes.len() as u32));
        }
        self.failed = true;
        self.put(&run.bytes).map_err(|e| plan.io(e))?;
        self.failed = false;
        self.stats.add(&run.stats);
        Ok(())
    }

    /// Where the file ends now, before what follows the points.
    pub fn mark(&self) -> Mark {
        Mark {
            at: self.at,
            stats: self.stats.clone(),
            chunks: self.chunks.len(),
            last: self.last,
        }
    }

    /// Takes the runs back that were written since `mark`, a mark of this
    /// writer: the next one goes in their place. The output may be longer than
    /// the file then, until the next runs fill it: after
    /// [`finish`](Self::finish) the caller cuts it to [`Written::bytes`].
    ///
    /// # Errors
    ///
    /// A file one of whose writes failed; a mark beyond its end; the errors of
    /// the output.
    pub fn take_back(&mut self, mark: &Mark) -> Result<(), Error> {
        let plan = Arc::clone(&self.plan);
        if self.failed {
            return Err(plan.failed("some of its points could not be written".into()));
        }
        if mark.at > self.at || mark.chunks > self.chunks.len() {
            return Err(plan.failed("it is not as long as what is taken back of it".into()));
        }
        if mark.at < self.at {
            self.failed = true;
            let sought = self.out.seek(SeekFrom::Start(mark.at));
            sought.map_err(|e| plan.io(e))?;
            self.failed = false;
        }
        self.at = mark.at;
        self.stats = mark.stats.clone();
        self.chunks.truncate(mark.chunks);
        self.last = mark.last;
        Ok(())
    }

    /// Encodes and writes every point of a cloud, one run after the other.
    ///
    /// # Errors
    ///
    /// Those of [`LasPlan::encode`] and [`write`](Self::write).
    pub fn write_cloud(&mut self, piece: Piece, cloud: &PointCloud) -> Result<(), Error> {
        let plan = LasPlan(Arc::clone(&self.plan));
        for run in plan.runs(cloud.len()) {
            let run = plan
                .encode(piece, cloud, run)
                .inspect_err(|_| self.failed = true)?;
            self.write(&run)?;
        }
        Ok(())
    }

    /// Writes what follows the points, the chunk table of a LAZ file and the
    /// extended records, then the header with the counts and the bounds of
    /// the points written, and gives the output back, flushed. `points` is the
    /// number of points the caller meant to write, counted where they were
    /// made and not where they were written: a cloud that never came is
    /// noticed by it alone.
    ///
    /// # Errors
    ///
    /// A file one of whose writes failed, or that does not hold `points`
    /// points; the errors of the output; those of
    /// the source of the extended records whose payload was not read.
    pub fn finish(mut self, points: u64) -> Result<(W, Written), Error> {
        self.end_points(points)?;
        self.end(None)
    }

    /// Ends the points, `points` of them: the checks of
    /// [`finish`](Self::finish) and the chunk table.
    pub(crate) fn end_points(&mut self, points: u64) -> Result<(), Error> {
        let plan = Arc::clone(&self.plan);
        if self.failed {
            return Err(plan.failed("some of its points could not be written".into()));
        }
        if let Some((piece, end, of)) = self.last.filter(|(_, end, of)| end < of) {
            return Err(plan.failed(format!(
                "its last cloud, {piece:?}, was not written whole: {end} of its {of} points were"
            )));
        }
        if self.stats.points != points {
            return Err(plan.failed(format!(
                "{} points were written, and {points} were to be",
                self.stats.points
            )));
        }
        if let Some(codec) = &plan.codec {
            let table = self.at;
            codec
                .table(&self.chunks)
                .and_then(|bytes| self.put(&bytes))
                .and_then(|()| {
                    let at = u64::from(plan.offset_to_point_data);
                    self.out.seek(SeekFrom::Start(at))?;
                    self.out.write_all(&(table as i64).to_le_bytes())?;
                    self.out.seek(SeekFrom::Start(self.at)).map(|_| ())
                })
                .map_err(|e| plan.io(e))?;
        }
        Ok(())
    }

    /// Writes the extended records, `own` before those of the plan, and the
    /// header.
    pub(crate) fn end(mut self, own: Option<&Record>) -> Result<(W, Written), Error> {
        let plan = Arc::clone(&self.plan);
        let evlrs = self.at;
        for record in own.into_iter().chain(&plan.evlrs) {
            self.put(&records::header(record)).map_err(|e| plan.io(e))?;
            match &record.payload {
                Payload::Bytes(bytes) => self.put(bytes).map_err(|e| plan.io(e))?,
                Payload::Unread { offset, length } => self.copy(*offset, *length)?,
            }
        }
        let count = plan.evlrs.len() + usize::from(own.is_some());
        let header = plan.header(&self.stats, evlrs, count as u32);
        self.out
            .seek(SeekFrom::Start(0))
            .and_then(|_| self.out.write_all(&header))
            .and_then(|()| self.out.seek(SeekFrom::Start(self.at)))
            .and_then(|_| self.out.flush())
            .map_err(|e| plan.io(e))?;
        let written = Written {
            points: self.stats.points,
            bounds: plan.bounds(&self.stats),
            bytes: self.at,
        };
        Ok((self.out, written))
    }

    /// Copies the `length` bytes at `offset` of the source.
    fn copy(&mut self, offset: u64, length: u64) -> Result<(), Error> {
        let plan = Arc::clone(&self.plan);
        let Some(source) = &plan.source else {
            // Refused by the plan.
            return Err(plan.failed("the source of an extended record was not given".into()));
        };
        let invalid = |offset: Option<u64>, reason: String| Error::InvalidLas {
            location: source.location().to_string(),
            offset,
            reason,
        };
        let end = offset.checked_add(length).ok_or_else(|| {
            invalid(
                Some(offset),
                "an extended record ends beyond any file".into(),
            )
        })?;
        let mut at = offset;
        while at < end {
            let next = end.min(at.saturating_add(COPY));
            let bytes = read_exact(source.as_ref(), at..next, &invalid, "an extended record")?;
            self.put(&bytes).map_err(|e| plan.io(e))?;
            at = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::file::LasFile;
    use super::*;
    use crate::memory::MemorySource;
    use lasrust_core::attribute::Scaling;
    use lasrust_core::column::ValuesMut;
    use std::io::Cursor;

    /// More points than the 32-bit count of a version below 1.4 holds: refused
    /// when they are written; LAS 1.4 counts them, its legacy counts 0.
    #[test]
    fn more_points_than_32_bits_count() {
        let s = Scaling::new(0.01, 0.0).unwrap();
        let mut schema = Schema::new(s, s, s);
        schema.push(canonical::RETURN_NUMBER).unwrap();
        let mut cloud = PointCloud::new(schema.clone(), RUN_POINTS);
        if let ValuesMut::U8(v) = cloud.values_mut(3) {
            v.fill(1);
        }
        let location = Location::local("big.laz");
        let runs = u32::MAX as usize / RUN_POINTS;
        let last = u32::MAX as usize - runs * RUN_POINTS;
        for (version, more) in [(None, 0), (None, 1), (Some(4), 0), (Some(4), 1)] {
            let options = LasOptions {
                version,
                pdrf: None,
                compressed: true,
            };
            let content = LasContent {
                location: &location,
                schema: &schema,
                crs: None,
                header: &Header::default(),
                source: None,
                extended_source: false,
                single_source: true,
                timed_sources: &[],
                most_points: None,
                changed: &[],
            };
            let plan = LasPlan::new(&options, &content).unwrap();
            // One run, encoded once and written as that of many clouds.
            let mut full = plan
                .encode(Piece::default(), &cloud, 0..RUN_POINTS)
                .unwrap();
            let mut short = PointCloud::new(schema.clone(), last + more);
            if let ValuesMut::U8(v) = short.values_mut(3) {
                v.fill(1);
            }
            let end = plan
                .encode(Piece::new(1, 0), &short, 0..last + more)
                .unwrap();
            let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
            for batch in 0..runs as u64 {
                full.piece = Piece::new(0, batch);
                writer.write(&full).unwrap();
            }
            let count = u64::from(u32::MAX) + more as u64;
            let result = writer.write(&end);
            if version.is_none() && more == 1 {
                let e = result.unwrap_err().to_string();
                assert!(
                    e.contains("4294967296 points") && e.contains("version 4"),
                    "{e}"
                );
                assert!(writer.finish(count - end.points()).is_err());
                continue;
            }
            result.unwrap();
            let (out, written) = writer.finish(count).unwrap();
            assert_eq!(written.points, count);
            let source = MemorySource::new(location.clone(), out.into_inner());
            let file = LasFile::open(Arc::new(source)).unwrap();
            assert_eq!(file.point_count(), count);
            assert_eq!(file.units().unwrap().unwrap().len(), runs + 1);
            let legacy = if more == 1 { 0 } else { u32::MAX };
            let h = file.header();
            assert_eq!(h.legacy_point_count(), legacy);
            assert_eq!(h.legacy_points_by_return(), [legacy, 0, 0, 0, 0]);
            if let Some(four) = h.las14() {
                assert_eq!(four.points_by_return()[0], count);
            }
        }
    }
}
