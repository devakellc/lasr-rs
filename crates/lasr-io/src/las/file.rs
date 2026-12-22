//! A LAS or LAZ file opened on a byte source: its header, its records, the
//! schema of its points and their count (IO-22 to IO-24), and the points of
//! an uncompressed file read by ranges of records into columns.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use lasr_core::cloud::{GpsTimeType, Header, PointCloud};
use lasr_core::column::Column;
use lasr_core::crs::{Crs, CrsSource, MAX_PARSED_WKT, las_wkt};
use lasr_core::flags::Flag;
use lasr_core::record::Record;
use lasr_core::schema::Schema;

use super::extra_bytes::{self, DESCRIPTOR_SIZE};
use super::format::{Decode, RESERVED_NAMES, canonical_fields};
use super::header::{HeaderFault, LasHeader};
use super::records::{EXTRA_BYTES, LASF_SPEC, geokeys_warning, parse_vlrs, read_evlrs, read_exact};
use super::unpack;
use crate::error::Error;
use crate::location::Location;
use crate::memory::MemorySource;
use crate::source::ByteSource;
use crate::warning::{Collector, Warning, WarningKind};

/// The bytes read when a file is opened (IO-33): its header and its
/// variable-length records cost one request when they fit in them.
pub const HEADER_READ: u64 = 64 << 10;

/// The attributes to decode when points are read, by their exact names
/// (DM-5). `X`, `Y` and `Z` are always decoded (DM-7); a flag selects the
/// flags column, holding the flags selected. A name that the file does not
/// have selects nothing: what the engine does about it is its own business
/// (DM-6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection(Option<HashSet<String>>);

impl Selection {
    /// Every attribute of the file.
    pub fn all() -> Self {
        Self(None)
    }

    /// The attributes of these names, with `X`, `Y` and `Z`.
    pub fn of<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self(Some(names.into_iter().map(Into::into).collect()))
    }

    /// Whether the attribute of this name is selected.
    pub fn contains(&self, name: &str) -> bool {
        match &self.0 {
            None => true,
            Some(names) => names.contains(name),
        }
    }
}

/// A selection prepared for one file by [`LasFile::select`]: the schema of
/// the points it reads, made once, and where their values are. Reading with
/// it costs no more work on names.
#[derive(Clone, Debug)]
pub struct Selected {
    /// The schema of the file it was prepared for, to tell that file.
    file: Arc<Schema>,
    schema: Schema,
    /// The indexes of its attributes in the schema of the file.
    indexes: Vec<usize>,
    /// The bits of the flags it holds.
    mask: u8,
}

impl Selected {
    /// The schema of the points it reads: `X`, `Y` and `Z`, the selected
    /// attributes of the file in its order, and the selected flags.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }
}

/// The extended records of a file, once listed, and what was tolerated in
/// them.
#[derive(Debug)]
struct Extended {
    records: Vec<Record>,
    warnings: Vec<Warning>,
}

/// A LAS or LAZ file opened on a byte source (IO-1): its header, its
/// variable-length records, the schema of its points and their count, read
/// with one request when they fit in the first [`HEADER_READ`] bytes. Its
/// extended records are listed when someone asks for them, which the CRS
/// does only when no ordinary record holds a WKT (DM-35, IO-33).
///
/// The points of an uncompressed file are read by ranges of records
/// ([`read`](Self::read)), each into columns of the attributes of a
/// selection prepared once ([`select`](Self::select)): any number of
/// threads read ranges of one file at once. Those of a LAZ file are refused
/// until LAZ decoding is built (work package P1-3), which reads this same
/// header and these records.
///
/// What the reader tolerated (IO-24) is in [`warnings`](Self::warnings),
/// collected when the file is opened and when its extended records are
/// listed, at most
/// [`MAX_WARNINGS_PER_KIND`](crate::warning::MAX_WARNINGS_PER_KIND) of each
/// kind each time; nothing is printed.
#[derive(Debug)]
pub struct LasFile {
    source: Arc<dyn ByteSource>,
    header: LasHeader,
    vlrs: Vec<Record>,
    schema: Arc<Schema>,
    /// Where the values of each attribute of the schema are in a record,
    /// at the index of the attribute.
    decodes: Vec<Decode>,
    /// The length of a record as the points are read.
    record_length: u16,
    point_count: u64,
    warnings: Vec<Warning>,
    extended: OnceLock<Extended>,
}

impl LasFile {
    /// Opens a file: reads its header and variable-length records, in one
    /// request when they fit in the first [`HEADER_READ`] bytes and in one
    /// more otherwise, makes the schema of its points (DM-2 to DM-4) and
    /// chooses their count and the length of their records (IO-24). The
    /// extended records are listed now only when they hold the extra-bytes
    /// descriptors of the points, which no variable-length record holds, or
    /// when that first read brought the whole file.
    ///
    /// # Errors
    ///
    /// A file that is not LAS, that is LAS 1.5 or another version than 1.0
    /// to 1.4 (IO-22, D37), whose header contradicts itself or the file,
    /// whose header counts more point records than the file holds, whose
    /// last record is cut, or whose record length is shorter than its point
    /// format needs while the size of its point data is not the count times
    /// the format's length (IO-24, D36); and the errors of the source.
    pub fn open(source: Arc<dyn ByteSource>) -> Result<Self, Error> {
        let location = source.location().clone();
        let invalid = |offset: Option<u64>, reason: String| Error::InvalidLas {
            location: location.to_string(),
            offset,
            reason,
        };
        let mut bytes = source.read(0..HEADER_READ)?;
        let length = source.length();
        let mut short_header = false;
        let header =
            LasHeader::parse(&bytes, length, &mut short_header).map_err(|fault| match fault {
                HeaderFault::Invalid { offset, reason } => invalid(offset, reason),
                HeaderFault::Unsupported(reason) => Error::UnsupportedLas {
                    location: location.to_string(),
                    reason,
                },
            })?;
        let mut warnings = Collector::default();
        if short_header {
            warnings.push(WarningKind::ShortHeader {
                size: header.header_size(),
            });
        }
        // The variable-length records end where the points start, which
        // `parse` checked against the length of the file.
        let points_at = u64::from(header.offset_to_point_data());
        if (bytes.len() as u64) < points_at {
            if (bytes.len() as u64) < HEADER_READ {
                return Err(invalid(
                    Some(bytes.len() as u64),
                    format!(
                        "the file ends at byte {}, before the point data at {points_at}",
                        bytes.len()
                    ),
                ));
            }
            let rest = read_exact(
                source.as_ref(),
                bytes.len() as u64..points_at,
                &invalid,
                "the variable-length records",
            )?;
            bytes.extend(rest);
        }
        let vlrs = parse_vlrs(
            &bytes,
            header.header_size(),
            header.offset_to_point_data(),
            header.number_of_vlrs(),
            &mut warnings,
        );
        for w in vlrs.iter().filter_map(geokeys_warning) {
            warnings.push(w);
        }
        let length = source.length();

        // The extended records: listed from the bytes already read when the
        // first read brought the whole file (no request), else now only for
        // the extra-bytes descriptors that no variable-length record holds.
        let extended = OnceLock::new();
        let whole = length.is_some_and(|l| l <= bytes.len() as u64);
        if whole && header.number_of_evlrs() > 0 {
            let memory = MemorySource::new(location.clone(), std::mem::take(&mut bytes));
            // A failure is reported when they are asked for.
            if let Ok(listed) = list_extended(&memory, &header, &vlrs, &location) {
                let _ = extended.set(listed);
            }
        }
        // Those of an extended record only when no variable-length record
        // holds a whole descriptor (D38); the variable-length records that
        // hold none are still read first, for their warnings.
        let mut records: Vec<&[u8]> = descriptors(&vlrs);
        let from_extended = !records.iter().any(|r| r.len() >= DESCRIPTOR_SIZE)
            && header.extra_bytes() > 0
            && header.number_of_evlrs() > 0;
        if from_extended && extended.get().is_none() {
            let _ = extended.set(list_extended(source.as_ref(), &header, &vlrs, &location)?);
        }
        if from_extended && let Some(e) = extended.get() {
            records.extend(descriptors(&e.records));
        }
        let (schema, decodes) = layout(&header, &records, &mut warnings);

        let (point_count, record_length) = points(&header, length, &invalid, &mut warnings)?;
        Ok(Self {
            source,
            header,
            vlrs,
            schema: Arc::new(schema),
            decodes,
            record_length,
            point_count,
            warnings: warnings.finish(&location),
            extended,
        })
    }

    /// Where the file is.
    pub fn location(&self) -> &Location {
        self.source.location()
    }

    /// The source the file is read from.
    pub fn source(&self) -> &Arc<dyn ByteSource> {
        &self.source
    }

    /// The header.
    pub fn header(&self) -> &LasHeader {
        &self.header
    }

    /// The schema of the points: `X`, `Y` and `Z` with the scales and
    /// offsets of the header, the attributes of the point format in lasR's
    /// order (DM-2, read as DM-4 says), the extra-bytes attributes (DM-3),
    /// and the flags of the format.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The number of point records, as IO-24 chooses it.
    pub fn point_count(&self) -> u64 {
        self.point_count
    }

    /// The length of a point record as the points are read: the header's,
    /// or the length the point format needs when the header gives less and
    /// the size of the point data is the count times that length, the only
    /// evidence that the records have it (IO-24, D36).
    pub fn record_length(&self) -> u16 {
        self.record_length
    }

    /// Whether the points are compressed (LAZ).
    pub fn is_compressed(&self) -> bool {
        self.header.is_compressed()
    }

    /// The variable-length records, in file order.
    pub fn records(&self) -> &[Record] {
        &self.vlrs
    }

    /// The extended records, in file order, listed on the first call: their
    /// headers, the payloads of those that hold a CRS or extra-bytes
    /// descriptors, and where the others are ([`Payload::Unread`]), which a
    /// writer reads from [`source`](Self::source) (IO-23). The first call
    /// costs one request for the headers that lie within 64 KiB of each
    /// other, and one per payload read that lies beyond them; none when the
    /// file was read whole when it was opened.
    ///
    /// # Errors
    ///
    /// A record that would start, or a payload that would end, beyond the
    /// end of the file; the errors of the source. A failed call is tried
    /// again by the next one.
    ///
    /// [`Payload::Unread`]: lasr_core::record::Payload::Unread
    pub fn extended_records(&self) -> Result<&[Record], Error> {
        Ok(&self.extended()?.records)
    }

    fn extended(&self) -> Result<&Extended, Error> {
        if let Some(listed) = self.extended.get() {
            return Ok(listed);
        }
        let listed = list_extended(
            self.source.as_ref(),
            &self.header,
            &self.vlrs,
            self.location(),
        )?;
        Ok(self.extended.get_or_init(|| listed))
    }

    /// The CRS of the file (DM-35): its first WKT record that holds
    /// something, ordinary records before extended ones, else its GeoTIFF
    /// key records. The extended records are listed only when no ordinary
    /// record holds a WKT and the file has some.
    ///
    /// # Errors
    ///
    /// Those of [`extended_records`](Self::extended_records).
    pub fn crs(&self) -> Result<Option<Crs>, Error> {
        let ordinary = Crs::from_las_records(&self.vlrs);
        if self.header.number_of_evlrs() == 0
            || ordinary
                .as_ref()
                .is_some_and(|crs| matches!(crs.source(), CrsSource::Wkt(_)))
        {
            return Ok(ordinary);
        }
        let mut records = self.vlrs.clone();
        records.extend_from_slice(self.extended_records()?);
        Ok(Crs::from_las_records(&records))
    }

    /// The header fields a writer needs to write the points back (DM-8):
    /// the GPS time type, the creation date, the GUID, the file source ID,
    /// and every record in file order, the extended ones listed.
    ///
    /// # Errors
    ///
    /// Those of [`extended_records`](Self::extended_records).
    pub fn cloud_header(&self) -> Result<Header, Error> {
        let mut records = self.vlrs.clone();
        records.extend_from_slice(self.extended_records()?);
        Ok(Header {
            gps_time_type: if self.header.global_encoding() & 1 != 0 {
                GpsTimeType::AdjustedStandard
            } else {
                GpsTimeType::Week
            },
            creation_day: self.header.creation_day(),
            creation_year: self.header.creation_year(),
            guid: self.header.guid(),
            file_source_id: self.header.file_source_id(),
            records: records.into(),
        })
    }

    /// What the reader tolerated in the file (IO-24): when it was opened,
    /// and in its extended records once they were listed. They are listed
    /// when the file is opened if the first read brought the whole file or
    /// the extra-bytes descriptors are there, so their warnings come with
    /// those of opening it; else only once [`crs`](Self::crs),
    /// [`extended_records`](Self::extended_records) or
    /// [`cloud_header`](Self::cloud_header) listed them, and a caller that
    /// wants them all asks for one of those first.
    pub fn warnings(&self) -> Vec<Warning> {
        let mut warnings = self.warnings.clone();
        if let Some(listed) = self.extended.get() {
            warnings.extend(listed.warnings.iter().cloned());
        }
        warnings
    }

    /// Prepares a selection for this file: the schema of the points it
    /// reads, `X`, `Y` and `Z`, the selected attributes of
    /// [`schema`](Self::schema) in its order, and the selected flags. Linear
    /// in the number of attributes; done once for any number of reads.
    pub fn select(&self, selection: &Selection) -> Selected {
        let all = self.schema.attributes();
        let [x, y, z] = self.schema.coordinates();
        let mut schema = Schema::new(x, y, z);
        let mut indexes = vec![0, 1, 2];
        for (i, attribute) in all.iter().enumerate().skip(3) {
            if selection.contains(attribute.name()) {
                // Names are unique in the schema of the file.
                let _ = schema.push(attribute.clone());
                indexes.push(i);
            }
        }
        let mut mask = 0;
        for flag in self.schema.flags() {
            if selection.contains(flag.name()) {
                let _ = schema.add_flag(flag);
                mask |= flag.mask();
            }
        }
        Selected {
            file: Arc::clone(&self.schema),
            schema,
            indexes,
            mask,
        }
    }

    /// The points of the records `range` (from 0, at most
    /// [`point_count`](Self::point_count)), with the attributes `selected`
    /// prepared for this file, in file order: one read of the source, then
    /// one pass per column (DM-11). The cloud has no CRS and default header
    /// fields; [`crs`](Self::crs) and [`cloud_header`](Self::cloud_header)
    /// give them.
    ///
    /// # Errors
    ///
    /// A range beyond the records; a selection prepared for another file; a
    /// compressed file, until LAZ decoding is built; bytes that the file no
    /// longer holds; the errors of the source.
    pub fn read(&self, range: Range<u64>, selected: &Selected) -> Result<PointCloud, Error> {
        let location = self.location();
        if range.start > range.end || range.end > self.point_count {
            return Err(Error::PointRange {
                location: location.to_string(),
                range,
                count: self.point_count,
            });
        }
        let invalid = |offset: Option<u64>, reason: String| Error::InvalidLas {
            location: location.to_string(),
            offset,
            reason,
        };
        if !Arc::ptr_eq(&selected.file, &self.schema) {
            return Err(invalid(
                None,
                "the selection was prepared for another file".into(),
            ));
        }
        if self.is_compressed() {
            return Err(Error::UnsupportedLas {
                location: location.to_string(),
                reason: "reading the points of a LAZ file is not built yet in this version of \
                         lasr-rs"
                    .into(),
            });
        }
        let len = usize::from(self.record_length);
        let at = |record: u64| {
            record
                .checked_mul(len as u64)
                .and_then(|b| b.checked_add(u64::from(self.header.offset_to_point_data())))
                .ok_or_else(|| {
                    invalid(
                        None,
                        format!("point record {record} lies beyond any byte of a file"),
                    )
                })
        };
        let bytes = if range.is_empty() {
            Vec::new()
        } else {
            read_exact(
                self.source.as_ref(),
                at(range.start)?..at(range.end)?,
                &invalid,
                "the point records",
            )?
        };
        let n = bytes.len() / len;
        let all = self.schema.attributes();
        let columns: Vec<Column> = selected
            .indexes
            .iter()
            .map(|&i| {
                let storage = all[i].storage();
                unpack::column(&bytes, len, self.decodes[i], || Column::zeros(storage, n))
            })
            .collect();
        let flags = if selected.mask == 0 {
            vec![0; n]
        } else {
            unpack::flags(
                &bytes,
                len,
                self.header.point_format().read_as().is_extended(),
                selected.mask,
            )
        };
        PointCloud::from_columns(selected.schema.clone(), columns, flags).map_err(|e| {
            invalid(
                None,
                format!("the columns of the points do not match their schema: {e}"),
            )
        })
    }
}

/// The payloads of the extra-bytes records among `records`, in their order.
fn descriptors(records: &[Record]) -> Vec<&[u8]> {
    records
        .iter()
        .filter(|r| r.is(LASF_SPEC, EXTRA_BYTES))
        .filter_map(|r| r.payload.bytes())
        .collect()
}

/// Lists the extended records of a file, as [`LasFile::extended_records`]
/// says. `vlrs` are its variable-length records, whose WKT comes before one of
/// an extended record.
fn list_extended(
    source: &dyn ByteSource,
    header: &LasHeader,
    vlrs: &[Record],
    location: &Location,
) -> Result<Extended, Error> {
    let Some(fields) = header.las14().filter(|f| f.number_of_evlrs() > 0) else {
        return Ok(Extended {
            records: Vec::new(),
            warnings: Vec::new(),
        });
    };
    let invalid = |offset: Option<u64>, reason: String| Error::InvalidLas {
        location: location.to_string(),
        offset,
        reason,
    };
    let records = read_evlrs(
        source,
        fields.start_of_first_evlr(),
        fields.number_of_evlrs(),
        &invalid,
    )?;
    let mut warnings = Collector::default();
    for w in records.iter().filter_map(geokeys_warning) {
        warnings.push(w);
    }
    // Only an extended record can hold a WKT too long to be parsed.
    if let Some(wkt) = las_wkt(vlrs.iter().chain(&records))
        && wkt.len() > MAX_PARSED_WKT
    {
        warnings.push(WarningKind::WktNotParsed {
            length: wkt.len() as u64,
        });
    }
    Ok(Extended {
        records,
        warnings: warnings.finish(location),
    })
}

/// The schema of the points of a file and where each attribute is in a
/// record, from the payloads of its extra-bytes records.
fn layout(
    header: &LasHeader,
    descriptors: &[&[u8]],
    warnings: &mut Collector,
) -> (Schema, Vec<Decode>) {
    let [x, y, z] = header.scaling();
    let mut schema = Schema::new(x, y, z);
    let mut decodes = vec![Decode::I32(0), Decode::I32(4), Decode::I32(8)];
    for (attribute, decode) in canonical_fields(header.point_format()) {
        // The canonical names are distinct.
        let _ = schema.push(attribute);
        decodes.push(decode);
    }
    let extended = header.point_format().read_as().is_extended();
    for flag in Flag::ALL {
        if flag != Flag::Overlap || extended {
            let _ = schema.add_flag(flag);
        }
    }
    let start = header.point_format().size();
    let held = header.extra_bytes();
    let extra = extra_bytes::layout(
        descriptors,
        usize::from(start),
        usize::from(held),
        &|name| RESERVED_NAMES.contains(&name),
        warnings,
    );
    for e in extra {
        // `layout` gives names that the schema does not hold.
        if schema.push(e.attribute).is_ok() {
            decodes.push(e.decode);
        }
    }
    (schema, decodes)
}

/// The number of point records and the length they are read at (IO-24):
/// the count of the header chosen by
/// [`PointCounts::resolve`](super::PointCounts::resolve) with the records
/// the file holds, which must hold them all; the length of the header, or
/// that of the point format when the header gives less and the size of the
/// point data is the count times that length (D36).
///
/// The point data are the bytes from the offset to the point data to what
/// follows them: the extended records, or the waveform data, when the
/// header places them after the point data and within the file; else the
/// end of the file.
fn points(
    header: &LasHeader,
    length: Option<u64>,
    invalid: &dyn Fn(Option<u64>, String) -> Error,
    warnings: &mut Collector,
) -> Result<(u64, u16), Error> {
    let counts = header.point_counts();
    let start = u64::from(header.offset_to_point_data());
    let format = header.point_format();
    let end = length.map(|length| {
        let mut end = length;
        if let Some(f) = header.las14()
            && f.number_of_evlrs() > 0
            && (start..=end).contains(&f.start_of_first_evlr())
        {
            end = f.start_of_first_evlr();
        }
        if header.global_encoding() & 0b10 != 0
            && let Some(w) = header.start_of_waveform_data()
            && w > start
            && w <= end
        {
            end = w;
        }
        end
    });
    let disagree = |resolved: super::ResolvedCount, warnings: &mut Collector| {
        if resolved.disagreed {
            warnings.push(WarningKind::PointCountsDisagree {
                legacy: counts.legacy,
                extended: counts.extended.unwrap_or_default(),
                used: resolved.count,
            });
        }
    };
    let short = header.point_record_length() < format.size();
    if header.is_compressed() {
        if short {
            return Err(invalid(
                Some(105),
                format!(
                    "the point record length is {}, less than the {} bytes of point format {}",
                    header.point_record_length(),
                    format.size(),
                    format.id()
                ),
            ));
        }
        // What the chunk table allows decides for a LAZ file; work package
        // P1-3 reads it. Until then the 64-bit count is used when the two
        // counts disagree.
        let resolved = counts.resolve(|_| false);
        disagree(resolved, warnings);
        return Ok((resolved.count, header.point_record_length()));
    }
    let len = if short {
        // Only the size of the point data can show that the records have
        // the length of the format: exactly the count times that length.
        let size = u64::from(format.size());
        let data = end.map(|end| end - start);
        let resolved = counts.resolve(|c| data.is_some() && c.checked_mul(size) == data);
        if data.is_none() || resolved.count.checked_mul(size) != data {
            let held = match data {
                Some(data) => format!("the point data hold {data} bytes"),
                None => "the length of the file is not known".into(),
            };
            return Err(invalid(
                Some(105),
                format!(
                    "the point record length is {}, less than the {size} bytes of point format \
                     {}, and {held}, not the {} records of the header times {size}",
                    header.point_record_length(),
                    format.id(),
                    resolved.count
                ),
            ));
        }
        warnings.push(WarningKind::RecordLengthShort {
            length: header.point_record_length(),
            format: format.id(),
            used: format.size(),
        });
        format.size()
    } else {
        header.point_record_length()
    };
    let size = u64::from(len);
    let held = end.map(|end| (end - start) / size);
    let resolved = counts.resolve(|c| held == Some(c));
    disagree(resolved, warnings);
    let count = resolved.count;
    if let Some(length) = length {
        // Every record counted must lie in the file.
        let complete = (length - start) / size;
        if count > complete {
            let partial = (length - start) % size;
            let what = if count == complete + 1 && partial > 0 {
                format!(
                    "the last point record is cut: the header counts {count} records of {size} \
                     bytes from byte {start}, the file holds {complete} and {partial} bytes of \
                     the next"
                )
            } else {
                format!(
                    "the header counts {count} point records of {size} bytes from byte {start}, \
                     the file holds {complete}"
                )
            };
            return Err(invalid(Some(length), what));
        }
    }
    if let Some(held) = held
        && held > count
    {
        warnings.push(WarningKind::MoreRecordsThanCounted { count, held });
    }
    Ok((count, len))
}
