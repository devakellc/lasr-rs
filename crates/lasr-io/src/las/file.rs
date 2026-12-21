//! A LAS or LAZ file opened on a byte source: its header, its records, the
//! schema of its points and their count (IO-22 to IO-24), and the points of
//! an uncompressed file read by ranges of records into columns.

use std::ops::Range;
use std::sync::{Arc, OnceLock};

use lasr_core::attribute::Scaling;
use lasr_core::cloud::{GpsTimeType, Header, PointCloud};
use lasr_core::column::Column;
use lasr_core::crs::{Crs, CrsSource};
use lasr_core::flags::Flag;
use lasr_core::record::Record;
use lasr_core::schema::Schema;

use super::extra_bytes;
use super::format::{Decode, canonical_fields};
use super::header::{HeaderFault, LasHeader};
use super::records::{
    self, EXTRA_BYTES, LASF_SPEC, geokeys_warning, parse_vlrs, read_evlrs, read_exact,
};
use super::unpack;
use crate::error::Error;
use crate::location::Location;
use crate::source::ByteSource;
use crate::warning::{Warning, WarningKind};

/// The bytes read when a file is opened (IO-33): its header and its
/// variable-length records cost one request when they fit in them.
pub const HEADER_READ: u64 = 64 << 10;

/// The attributes to decode when points are read. `X`, `Y` and `Z` are
/// always decoded (DM-7); a flag selects the flags column, holding the flags
/// selected. A name that the file does not have selects nothing: what the
/// engine does about it is its own business (DM-6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection(Option<Vec<String>>);

impl Selection {
    /// Every attribute of the file.
    pub fn all() -> Self {
        Self(None)
    }

    /// The attributes of these names, exact (DM-5), with `X`, `Y` and `Z`.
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
            Some(names) => names.iter().any(|n| n == name),
        }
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
/// ([`read`](Self::read)), each into columns of the attributes asked for:
/// any number of threads read ranges of one file at once. Those of a LAZ
/// file are refused until LAZ decoding is built (work package P1-3), which
/// reads this same header and these records.
///
/// What the reader tolerated (IO-24) is in [`warnings`](Self::warnings),
/// collected when the file is opened and when its extended records are
/// listed; nothing is printed.
#[derive(Debug)]
pub struct LasFile {
    source: Arc<dyn ByteSource>,
    header: LasHeader,
    vlrs: Vec<Record>,
    schema: Schema,
    /// Where the values of each attribute of the schema are in a record,
    /// at the index of the attribute.
    decodes: Vec<Decode>,
    point_count: u64,
    warnings: Vec<Warning>,
    extended: OnceLock<Extended>,
}

impl LasFile {
    /// Opens a file: reads its header and variable-length records, in one
    /// request when they fit in the first [`HEADER_READ`] bytes and in one
    /// more otherwise, makes the schema of its points (DM-2 to DM-4) and
    /// chooses their count (IO-24). The extended records are read now only
    /// when they hold the extra-bytes descriptors of the points, which no
    /// variable-length record holds.
    ///
    /// # Errors
    ///
    /// A file that is not LAS, that is LAS 1.5 or another version than 1.0
    /// to 1.4 (IO-22), whose header contradicts itself or the file, whose
    /// header counts more point records than the file holds, or whose last
    /// record is cut (IO-24); and the errors of the source.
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
        let mut kinds = Vec::new();
        if short_header {
            kinds.push(WarningKind::ShortHeader {
                size: header.header_size,
            });
        }
        // The variable-length records end where the points start, which
        // `parse` checked against the length of the file.
        let points_at = u64::from(header.offset_to_point_data);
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
            header.header_size,
            header.offset_to_point_data,
            header.number_of_vlrs,
            &mut kinds,
        );
        kinds.extend(vlrs.iter().filter_map(geokeys_warning));
        let length = source.length();

        // The extra-bytes descriptors: those of the variable-length records,
        // one record after the other as LASlib reads them, else those of
        // the extended records, read now for them.
        let extended = OnceLock::new();
        let mut descriptors: Vec<u8> = vlrs
            .iter()
            .filter(|r| r.is(LASF_SPEC, EXTRA_BYTES))
            .filter_map(|r| r.payload.bytes())
            .flatten()
            .copied()
            .collect();
        let has_descriptor_vlr = vlrs.iter().any(|r| r.is(LASF_SPEC, EXTRA_BYTES));
        if !has_descriptor_vlr && header.extra_bytes() > 0 && header.number_of_evlrs() > 0 {
            let listed = list_extended(source.as_ref(), &header, &location)?;
            descriptors = listed
                .records
                .iter()
                .filter(|r| r.is(LASF_SPEC, EXTRA_BYTES))
                .filter_map(|r| r.payload.bytes())
                .flatten()
                .copied()
                .collect();
            let _ = extended.set(listed);
        }
        let (schema, decodes) = layout(&header, &descriptors, &mut kinds);

        let point_count = point_count(&header, length, &invalid, &mut kinds)?;
        let warnings = kinds
            .into_iter()
            .map(|kind| Warning {
                location: location.clone(),
                kind,
            })
            .collect();
        Ok(Self {
            source,
            header,
            vlrs,
            schema,
            decodes,
            point_count,
            warnings,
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
    /// other, and one per payload read that lies beyond them.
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
        let listed = list_extended(self.source.as_ref(), &self.header, self.location())?;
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
            gps_time_type: if self.header.global_encoding & 1 != 0 {
                GpsTimeType::AdjustedStandard
            } else {
                GpsTimeType::Week
            },
            creation_day: self.header.creation_day,
            creation_year: self.header.creation_year,
            guid: self.header.guid,
            file_source_id: self.header.file_source_id,
            records: records.into(),
        })
    }

    /// What the reader tolerated in the file (IO-24): when it was opened,
    /// and when its extended records were listed if they were.
    pub fn warnings(&self) -> Vec<Warning> {
        let mut warnings = self.warnings.clone();
        if let Some(listed) = self.extended.get() {
            warnings.extend(listed.warnings.iter().cloned());
        }
        warnings
    }

    /// The schema of the points that `selection` reads: `X`, `Y` and `Z`,
    /// the selected attributes of [`schema`](Self::schema) in its order, and
    /// the selected flags.
    pub fn selected_schema(&self, selection: &Selection) -> Schema {
        self.select(selection).0
    }

    /// The schema of a selection, the indexes of its attributes in the
    /// schema of the file, and the mask of its flags.
    fn select(&self, selection: &Selection) -> (Schema, Vec<usize>, u8) {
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
        (schema, indexes, mask)
    }

    /// The points of the records `range` (from 0, at most
    /// [`point_count`](Self::point_count)), with the attributes of
    /// `selection`, in file order: one read of the source, then one pass
    /// per column (DM-11). The cloud has no CRS and default header fields;
    /// [`crs`](Self::crs) and [`cloud_header`](Self::cloud_header) give
    /// them.
    ///
    /// # Errors
    ///
    /// A range beyond the records; a compressed file, until LAZ decoding is
    /// built; bytes that the file no longer holds; the errors of the
    /// source.
    pub fn read(&self, range: Range<u64>, selection: &Selection) -> Result<PointCloud, Error> {
        let location = self.location();
        if range.start > range.end || range.end > self.point_count {
            return Err(Error::PointRange {
                location: location.to_string(),
                range,
                count: self.point_count,
            });
        }
        if self.is_compressed() {
            return Err(Error::UnsupportedLas {
                location: location.to_string(),
                reason: "reading the points of a LAZ file is not built yet in this version of \
                         lasr-rs"
                    .into(),
            });
        }
        let invalid = |offset: Option<u64>, reason: String| Error::InvalidLas {
            location: location.to_string(),
            offset,
            reason,
        };
        let len = u64::from(self.header.point_record_length);
        let at = |record: u64| {
            record
                .checked_mul(len)
                .and_then(|b| b.checked_add(u64::from(self.header.offset_to_point_data)))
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
        let (schema, indexes, mask) = self.select(selection);
        let n = bytes.len() / usize::from(self.header.point_record_length);
        let all = self.schema.attributes();
        let columns: Vec<Column> = indexes
            .iter()
            .map(|&i| {
                let storage = all[i].storage();
                unpack::column(
                    &bytes,
                    usize::from(self.header.point_record_length),
                    self.decodes[i],
                    || Column::zeros(storage, n),
                )
            })
            .collect();
        let flags = if mask == 0 {
            vec![0; n]
        } else {
            unpack::flags(
                &bytes,
                usize::from(self.header.point_record_length),
                self.header.point_format.read_as().is_extended(),
                mask,
            )
        };
        PointCloud::from_columns(schema, columns, flags).map_err(|e| {
            invalid(
                None,
                format!("the columns of the points do not match their schema: {e}"),
            )
        })
    }
}

/// Lists the extended records of a file, as [`LasFile::extended_records`]
/// says.
fn list_extended(
    source: &dyn ByteSource,
    header: &LasHeader,
    location: &Location,
) -> Result<Extended, Error> {
    let Some(fields) = header.las14.as_ref().filter(|f| f.number_of_evlrs > 0) else {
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
    let length = source.length().unwrap_or(u64::MAX);
    let records = read_evlrs(
        source,
        fields.start_of_first_evlr,
        fields.number_of_evlrs,
        length,
        &invalid,
    )?;
    let warnings = records
        .iter()
        .filter_map(records::geokeys_warning)
        .map(|kind| Warning {
            location: location.clone(),
            kind,
        })
        .collect();
    Ok(Extended { records, warnings })
}

/// The schema of the points of a file and where each attribute is in a
/// record.
fn layout(
    header: &LasHeader,
    descriptors: &[u8],
    warnings: &mut Vec<WarningKind>,
) -> (Schema, Vec<Decode>) {
    let [x, y, z]: [Scaling; 3] = header.scaling;
    let mut schema = Schema::new(x, y, z);
    let mut decodes = vec![Decode::I32(0), Decode::I32(4), Decode::I32(8)];
    for (attribute, decode) in canonical_fields(header.point_format) {
        // The canonical names are distinct.
        let _ = schema.push(attribute);
        decodes.push(decode);
    }
    let extended = header.point_format.read_as().is_extended();
    for flag in Flag::ALL {
        if flag != Flag::Overlap || extended {
            let _ = schema.add_flag(flag);
        }
    }
    let start = header.point_format.size();
    let held = header.extra_bytes();
    let extra = {
        let schema = &schema;
        extra_bytes::layout(
            descriptors,
            usize::from(start),
            usize::from(held),
            &|name| schema.find(name).is_some(),
            warnings,
        )
    };
    for e in extra {
        // `layout` gives names that the schema does not hold.
        if schema.push(e.attribute).is_ok() {
            decodes.push(e.decode);
        }
    }
    (schema, decodes)
}

/// The number of point records (IO-24): the count of the header chosen by
/// [`PointCounts::resolve`](super::PointCounts::resolve) with the records
/// the file holds, which must hold them all.
fn point_count(
    header: &LasHeader,
    length: Option<u64>,
    invalid: &dyn Fn(Option<u64>, String) -> Error,
    warnings: &mut Vec<WarningKind>,
) -> Result<u64, Error> {
    let counts = header.point_counts();
    let start = u64::from(header.offset_to_point_data);
    let len = u64::from(header.point_record_length);
    // The records between the point data and what follows them: the
    // extended records, or the waveform data, when the header places them
    // after the point data and within the file; else the end of the file.
    let held = length.map(|length| {
        let mut end = length;
        if let Some(f) = &header.las14
            && f.number_of_evlrs > 0
            && (start..=end).contains(&f.start_of_first_evlr)
        {
            end = f.start_of_first_evlr;
        }
        if header.global_encoding & 0b10 != 0
            && let Some(w) = header.start_of_waveform_data
            && w > start
            && w <= end
        {
            end = w;
        }
        (end - start) / len
    });
    if header.is_compressed() {
        // What the chunk table allows decides for a LAZ file; work package
        // P1-3 reads it. Until then the 64-bit count is used when the two
        // counts disagree.
        let resolved = counts.resolve(|_| false);
        if resolved.disagreed {
            warnings.push(WarningKind::PointCountsDisagree {
                legacy: counts.legacy,
                extended: counts.extended.unwrap_or_default(),
                used: resolved.count,
            });
        }
        return Ok(resolved.count);
    }
    let resolved = counts.resolve(|c| held == Some(c));
    if resolved.disagreed {
        warnings.push(WarningKind::PointCountsDisagree {
            legacy: counts.legacy,
            extended: counts.extended.unwrap_or_default(),
            used: resolved.count,
        });
    }
    let count = resolved.count;
    if let Some(length) = length {
        // Every record counted must lie in the file.
        let complete = (length - start) / len;
        if count > complete {
            let partial = (length - start) % len;
            let what = if count == complete + 1 && partial > 0 {
                format!(
                    "the last point record is cut: the header counts {count} records of {len} \
                     bytes from byte {start}, the file holds {complete} and {partial} bytes of \
                     the next"
                )
            } else {
                format!(
                    "the header counts {count} point records of {len} bytes from byte {start}, \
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
    Ok(count)
}
