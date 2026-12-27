//! A LAS or LAZ file opened on a byte source: its header, its records, the
//! schema of its points and their count (IO-22 to IO-24), its read units
//! (IO-29), and its points read by ranges of records or by units into
//! columns, in the coordinates of a chunk (DM-14).

use std::collections::HashSet;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use ::laz::DecompressionSelection;
use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::{Header, PointCloud};
use lasrust_core::column::Column;
use lasrust_core::crs::{Crs, CrsSource, LASF_PROJECTION, MAX_PARSED_WKT, WKT_RECORD, las_wkt};
use lasrust_core::flags::Flag;
use lasrust_core::record::Record;
use lasrust_core::schema::Schema;

use super::coordinates::Conversion;
use super::extra_bytes::{self, Described};
use super::format::{Decode, RESERVED_NAMES, canonical_fields};
use super::header::{HeaderFault, LasHeader};
use super::laz::{
    self, Chunking, LASZIP_RECORD, LASZIP_USER, Laz, RecordFault, Table, TableFault, Unit,
};
use super::records::{
    EVLR_HEADER, MAX_EVLRS, MAX_VLR_BYTES, geokeys_warning, parse_vlrs, read_evlrs, read_exact,
    vlrs_end,
};
use super::stream::Stream;
use super::unpack;
use crate::answer::{self, Asked};
use crate::error::Error;
use crate::location::Location;
use crate::memory::MemorySource;
use crate::source::{ByteSource, expect_length};
use crate::warning::{Collector, Warning, WarningKind, describe};

/// The bytes read when a file is opened (IO-33): its header and its
/// variable-length records cost one request when they fit in them.
pub const HEADER_READ: u64 = 64 << 10;

/// The attributes to decode when points are read, by their exact names
/// (DM-5). `X`, `Y` and `Z` are always decoded (DM-7); a flag selects the
/// flags column, holding the flags selected. A name that the file does not
/// have selects nothing: what the engine does about it is its own business
/// (DM-6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection(Names);

/// The names of a [`Selection`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum Names {
    These(HashSet<String>),
    AllBut(HashSet<String>),
}

impl Default for Names {
    fn default() -> Self {
        Self::AllBut(HashSet::new())
    }
}

impl Selection {
    /// Every attribute of the file.
    pub fn all() -> Self {
        Self::default()
    }

    /// Every attribute of the file but those of these names: what a run reads
    /// that writes points and removes these before anything uses them (EN-11).
    /// `X`, `Y` and `Z` are decoded even when they are among them.
    pub fn all_but<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self(Names::AllBut(names.into_iter().map(Into::into).collect()))
    }

    /// The attributes of these names, with `X`, `Y` and `Z`.
    pub fn of<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self(Names::These(names.into_iter().map(Into::into).collect()))
    }

    /// Whether it names what it leaves out, if anything, and not what it reads:
    /// then it selects attributes whose names nobody knew too.
    pub fn is_open(&self) -> bool {
        matches!(self.0, Names::AllBut(_))
    }

    /// Whether the attribute of this name is selected.
    pub fn contains(&self, name: &str) -> bool {
        match &self.0 {
            Names::These(names) => names.contains(name),
            Names::AllBut(names) => !names.contains(name),
        }
    }
}

/// A selection prepared for one file by [`LasFile::select`] or
/// [`LasFile::select_scaled`]: the schema of the points it reads, made once,
/// where their values are, the layers of a LAZ file that hold them (IO-30),
/// and how the coordinates are converted (DM-14). Reading with it costs no
/// more work on names.
#[derive(Clone, Debug)]
pub struct Selected {
    /// The schema of the file it was prepared for, to tell that file.
    file: Arc<Schema>,
    schema: Schema,
    /// The indexes of its attributes in the schema of the file.
    indexes: Vec<usize>,
    /// The bits of the flags it holds.
    mask: u8,
    /// The layers of a layered LAZ file that hold its attributes, and only
    /// those: the others are not decoded (IO-30).
    layers: DecompressionSelection,
    /// How the stored X, Y and Z become those of its schema.
    conversions: [Conversion; 3],
    /// The warning of a conversion that rounds (DM-14).
    warning: Option<Warning>,
}

impl Selected {
    /// The schema of the points it reads: `X`, `Y` and `Z`, with the scales
    /// and offsets they are read into, the selected attributes of the file
    /// in its order, and the selected flags.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// How far reading with it can move X and Y from where the file has them
    /// (DM-14, [`Conversion::moves`]): `None` in the scale and offset of the
    /// file.
    pub(super) fn moves(&self) -> [Option<f64>; 2] {
        let to = self.schema.coordinates();
        [0, 1].map(|axis| self.conversions[axis].moves(to[axis]))
    }

    /// The warning of the file when its coordinates are read into a scale
    /// and offset they do not fit exactly, each rounded to the nearest
    /// (DM-14): one per source, whatever the number of reads.
    pub fn warning(&self) -> Option<&Warning> {
        self.warning.as_ref()
    }

    /// The most that reading moves the coordinates of each axis (DM-14), but
    /// for the rounding of `f64`: what a reader that selects units by where
    /// their points are has to allow for when points are tested once
    /// converted. The engine tests them before (DM-23, D136), and what this
    /// adds is a margin then.
    pub(crate) fn most_moved(&self) -> [f64; 3] {
        self.conversions.map(Conversion::most_moved)
    }
}

/// The read units of a LAZ file, once listed, and what was tolerated in
/// listing them.
#[derive(Debug, Default)]
struct Listed {
    units: Vec<Unit>,
    warnings: Vec<Warning>,
}

/// What the chunk table of a LAZ file gives.
#[derive(Debug)]
enum TableState {
    /// The table.
    Usable(Table),
    /// What a usable table counts, when it was read only to decide between
    /// two point counts and is too long to be kept; nothing when it is too
    /// long to be read for that.
    Counted(Option<laz::Sums>),
    /// No usable table, and why.
    Unusable(String),
    /// A file compressed without chunks (compressor 1).
    NoChunks,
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
/// The points of a file, compressed or not, are read by ranges of records
/// ([`read`](Self::read)) or by read units ([`units`](Self::units),
/// [`decode`](Self::decode)), each into columns of the attributes of a
/// selection prepared once ([`select`](Self::select),
/// [`select_scaled`](Self::select_scaled)): any number of threads read one
/// file at once, each read decoding on the thread that asks for it. The
/// units of a LAZ file are the chunks of its chunk table (IO-29), listed when
/// a read first needs them; any range of records of an uncompressed file is
/// read on its own.
///
/// What the reader tolerated (IO-24, IO-29) is in
/// [`warnings`](Self::warnings), collected when the file is opened, when its
/// extended records are listed and when its units are, at most
/// [`MAX_WARNINGS_PER_KIND`](crate::warning::MAX_WARNINGS_PER_KIND) of each
/// kind each time; nothing is printed.
#[derive(Debug)]
pub struct LasFile {
    source: Arc<dyn ByteSource>,
    parsed: Arc<Parsed>,
    extended: OnceLock<Arc<Extended>>,
    /// The read units of a LAZ file, once listed.
    units: OnceLock<Arc<Listed>>,
    /// The most bytes of a unit that are held at once.
    max_unit_bytes: u64,
}

/// What opening a file made of its first bytes, which nothing changes.
#[derive(Debug)]
struct Parsed {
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
    /// The LASzip record of a LAZ file.
    laz: Option<Laz>,
    /// The offset of the chunk table of a LAZ file, when the first read
    /// brought the 8 bytes at the start of its point data that give it.
    table_offset: Option<i64>,
    /// The length of the file, when the source gave it.
    length: Option<u64>,
    location: Location,
}

/// The header of a file that was opened, without the file: what was read of
/// it so far, to read its points later without reading that again
/// ([`LasFile::from_header`], D74). Clones share it.
#[derive(Clone, Debug)]
pub struct FileHeader {
    parsed: Arc<Parsed>,
    extended: Option<Arc<Extended>>,
    units: Option<Arc<Listed>>,
}

impl FileHeader {
    /// About how many bytes it holds, beside the schema
    /// ([`LasFile::shared_schema`]): its records, where its attributes are,
    /// its units when they were listed, and the warnings, with the room that
    /// their lists have to spare. It grows with what the file says.
    pub fn held_bytes(&self) -> usize {
        fn list<T>(items: &Vec<T>) -> usize {
            items.capacity() * std::mem::size_of::<T>()
        }
        let records = |records: &Vec<Record>| {
            let held = records
                .iter()
                .map(|r| r.payload.bytes().map_or(0, <[u8]>::len));
            list(records) + held.sum::<usize>()
        };
        let warnings = |warnings: &Vec<Warning>| {
            // The text of a warning, which holds what the file says.
            let held = warnings.iter().map(|w| 2 * w.to_string().len());
            list(warnings) + held.sum::<usize>()
        };
        let parsed = &self.parsed;
        let mut held = std::mem::size_of::<Parsed>()
            + records(&parsed.vlrs)
            + list(&parsed.decodes)
            + warnings(&parsed.warnings);
        if let Some(extended) = &self.extended {
            held += records(&extended.records) + warnings(&extended.warnings);
        }
        if let Some(listed) = &self.units {
            held += list(&listed.units) + warnings(&listed.warnings);
        }
        held
    }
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
    /// A LAZ file whose two point counts disagree has its chunk table read
    /// now, to choose the count it allows (IO-24); another has it read when
    /// a read first needs it (IO-33).
    ///
    /// # Errors
    ///
    /// What a server sent for a remote file and does not begin as a LAS file
    /// ([`Error::NotTheFile`], D172); a local file that is not LAS; one that
    /// is LAS 1.5 or another version than 1.0 to 1.4 (IO-22, D37), whose
    /// header contradicts itself or the file, whose header counts more point
    /// records than the file holds, whose last record is cut, or whose record
    /// length is shorter than its point format needs while the size of its
    /// point data is not the count times the format's length, or that is
    /// compressed (IO-24, D36); a LAZ file without LASzip record, or whose
    /// LASzip record does not match its point format and record length or
    /// names what `laz` does not decode; and the errors of the source.
    pub fn open(source: Arc<dyn ByteSource>) -> Result<Self, Error> {
        let location = source.location().clone();
        let invalid = |offset: Option<u64>, reason: String| Error::InvalidLas {
            location: location.to_string(),
            offset,
            reason,
        };
        let mut bytes = source.read(0..HEADER_READ)?;
        let length = source.length();
        // What a server sends in place of the file says nothing of it, and a
        // file of this machine is what it holds (D163, D172).
        if location.is_remote()
            && let Some(reason) = answer::foreign(Asked::Las, &bytes, length)
        {
            return Err(Error::NotTheFile {
                location: location.to_string(),
                reason,
            });
        }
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
            // The offset is a claim, up to 4 GiB: only what holds the
            // records counted is read, if the first read did not bring it.
            let end = |bytes: &[u8]| {
                vlrs_end(
                    bytes,
                    header.header_size(),
                    header.offset_to_point_data(),
                    header.number_of_vlrs(),
                )
            };
            if end(&bytes).is_none() {
                let rest = read_exact(
                    source.as_ref(),
                    bytes.len() as u64..points_at.min(MAX_VLR_BYTES),
                    &invalid,
                    "the variable-length records",
                )?;
                bytes.extend(rest);
                if end(&bytes).is_none() {
                    return Err(invalid(
                        Some(100),
                        format!(
                            "its {} variable-length records lie before the point data at \
                             {points_at} and do not end in the first {MAX_VLR_BYTES} bytes, the \
                             most that are read for them",
                            header.number_of_vlrs()
                        ),
                    ));
                }
            }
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
        // With extended records, one of which may hold a WKT: once they are
        // listed.
        if header.number_of_evlrs() == 0
            && let Some(w) = geokeys_differ(vlrs.iter())
        {
            warnings.push(w);
        }
        let length = source.length();
        // The LASzip record of a LAZ file, unless its record length is too
        // short for its point format, which `points` refuses (D36).
        let laz = if header.is_compressed()
            && header.point_record_length() >= header.point_format().size()
        {
            Some(laz_record(&header, &vlrs, &location)?)
        } else {
            None
        };
        let table_offset = usize::try_from(points_at)
            .ok()
            .and_then(|p| bytes.get(p..p.checked_add(8)?))
            .filter(|_| laz.is_some())
            .and_then(|b| Some(i64::from_le_bytes(b.try_into().ok()?)));

        // The extended records: listed from the bytes already read when the
        // first read brought the whole file (no request), else now only for
        // the extra-bytes descriptors that no variable-length record holds.
        let records_cut = length.and_then(|l| records_cut_short(&header, &bytes, l));
        let extended = OnceLock::new();
        let whole = length.is_some_and(|l| l <= bytes.len() as u64);
        if whole && header.number_of_evlrs() > 0 {
            let memory = MemorySource::new(location.clone(), std::mem::take(&mut bytes));
            // A failure is reported when they are asked for.
            if let Ok(listed) = list_extended(&memory, &header, &vlrs, &location) {
                let _ = extended.set(Arc::new(listed));
            }
        }
        // Everything of the first bytes was taken.
        drop(bytes);
        // Those of an extended record only when no variable-length record
        // holds a whole descriptor (D38); the variable-length records that
        // hold none are still read first, for their warnings.
        let own = Described::of(vlrs.iter());
        let from_extended =
            own.all().next().is_none() && header.extra_bytes() > 0 && header.number_of_evlrs() > 0;
        if from_extended && extended.get().is_none() {
            let listed = list_extended(source.as_ref(), &header, &vlrs, &location)?;
            let _ = extended.set(Arc::new(listed));
        }
        let described = match extended.get() {
            Some(e) if from_extended => Described::of(vlrs.iter().chain(&e.records)),
            _ => own,
        };
        let (schema, decodes) = layout(&header, &described.payloads, &mut warnings);

        // The chunk table decides between two counts that disagree (IO-24):
        // read now only then.
        let counts = header.point_counts();
        let disagree = counts
            .extended
            .is_some_and(|e| counts.legacy != 0 && u64::from(counts.legacy) != e);
        let table = match &laz {
            Some(laz) if disagree => Some(read_table(
                source.as_ref(),
                length,
                &header,
                laz,
                table_offset,
                None,
            )?),
            _ => None,
        };
        let allows = |count: u64| match (&laz, &table) {
            (Some(laz), Some(TableState::Usable(t))) => t.sums().allows(laz.chunking(), count),
            (Some(laz), Some(TableState::Counted(Some(sums)))) => {
                sums.allows(laz.chunking(), count)
            }
            _ => false,
        };
        let (point_count, record_length) =
            points(&header, length, &invalid, &mut warnings, &allows)?;
        // A file cut in its points lacks its extended records too: one warning.
        let points_cut = laz
            .as_ref()
            .filter(|_| point_count > 0)
            .and_then(|laz| cut_short(points_at, laz, table_offset, length));
        if let Some(cut) = points_cut {
            warnings.push(cut);
        } else if let Some((index, start, length)) = records_cut {
            // The hierarchy of a COPC file, without which its points are not
            // found, is in an extended record.
            let points_held = !crate::copc::has_info(&header, &vlrs)
                && laz.as_ref().is_none_or(|laz| {
                    let records = header.las14().map_or(0, |f| f.start_of_first_evlr());
                    point_count == 0
                        || points_are_held(points_at, laz, table_offset, records, length)
                });
            warnings.push(WarningKind::RecordsCutShort {
                count: header.number_of_evlrs(),
                index,
                start,
                length,
                points_held,
            });
        }
        let warnings = warnings.finish(&location);
        let units = OnceLock::new();
        let length = source.length();
        if let (Some(laz), Some(state)) = (&laz, &table)
            && !matches!(state, TableState::Counted(_))
        {
            // It makes no request, so that an error is not the end of a run. A
            // failure is reported when they are asked for.
            if let Ok(listed) = list(state, laz, &header, point_count, &location, length) {
                let _ = units.set(Arc::new(listed));
            }
        }
        Ok(Self {
            max_unit_bytes: source.max_unit_bytes(),
            source,
            parsed: Arc::new(Parsed {
                header,
                vlrs,
                schema: Arc::new(schema),
                decodes,
                record_length,
                point_count,
                warnings,
                laz,
                table_offset,
                length,
                location,
            }),
            extended,
            units,
        })
    }

    /// The file whose header was read before, on a source that gives the same
    /// file: nothing is read. It is the file that [`open`](Self::open) gives,
    /// its warnings among the rest, so that a caller that reported those of the
    /// header has them already.
    ///
    /// # Errors
    ///
    /// A source of another location; one that knows its length, when it is not
    /// that of the file whose header was read: the file changed since. One
    /// opened by [`ByteSources`](crate::ByteSources) that does not know it yet
    /// is told, and its first read fails when the length is another (IO-1).
    pub fn from_header(source: Arc<dyn ByteSource>, header: &FileHeader) -> Result<Self, Error> {
        let parsed = Arc::clone(&header.parsed);
        if let Some(length) = parsed.length {
            expect_length(&source, length);
        }
        let (now, then) = (source.length(), parsed.length);
        let file = Self {
            max_unit_bytes: source.max_unit_bytes(),
            source,
            parsed,
            extended: (header.extended.clone()).map_or_else(OnceLock::new, OnceLock::from),
            units: header
                .units
                .clone()
                .map_or_else(OnceLock::new, OnceLock::from),
        };
        if *file.location() != file.parsed.location {
            let reason = format!(
                "the header given for it is that of {}",
                file.parsed.location
            );
            return Err(file.invalid(None, reason));
        }
        if let (Some(now), Some(then)) = (now, then)
            && now != then
        {
            return Err(file.invalid(
                None,
                format!(
                    "the file changed since its header was read: it was {then} bytes long and is \
                     now {now}"
                ),
            ));
        }
        Ok(file)
    }

    /// Its header, to be kept when the file is closed.
    pub fn file_header(&self) -> FileHeader {
        FileHeader {
            parsed: Arc::clone(&self.parsed),
            extended: self.extended.get().cloned(),
            units: self.units.get().cloned(),
        }
    }

    /// The same file, of which at most `bytes` are held at once of the
    /// compressed bytes of a unit, and of the list of its units (EN-42): what a
    /// chunk table or a server claims is asked for up to there. The default is
    /// that of the source ([`ByteSource::max_unit_bytes`]), which is the whole
    /// budget of memory of a run (EN-22), not what other chunks leave of it: a
    /// unit up to that is read, alone and with a warning when it has to be
    /// (EN-25), and only one beyond it is an error.
    ///
    /// A chunk of point formats 0 to 5 that is longer is still read, in pieces.
    /// One of formats 6 to 10 must be held whole and is an error, and so is a
    /// table that counts too many chunks. Units listed before stay as they are.
    #[must_use]
    pub fn with_max_unit_bytes(mut self, bytes: u64) -> Self {
        self.max_unit_bytes = bytes;
        self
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
        &self.parsed.header
    }

    /// The schema of the points: `X`, `Y` and `Z` with the scales and
    /// offsets of the header, the attributes of the point format in lasR's
    /// order (DM-2, read as DM-4 says), the extra-bytes attributes (DM-3),
    /// and the flags of the format.
    pub fn schema(&self) -> &Schema {
        &self.parsed.schema
    }

    /// [`schema`](Self::schema), shared with the file.
    pub fn shared_schema(&self) -> &Arc<Schema> {
        &self.parsed.schema
    }

    /// The number of point records, as IO-24 chooses it.
    pub fn point_count(&self) -> u64 {
        self.parsed.point_count
    }

    /// The length of a point record as the points are read: the header's,
    /// or the length the point format needs when the header gives less and
    /// the size of the point data is the count times that length, the only
    /// evidence that the records have it (IO-24, D36).
    pub fn record_length(&self) -> u16 {
        self.parsed.record_length
    }

    /// Whether the points are compressed (LAZ).
    pub fn is_compressed(&self) -> bool {
        self.parsed.header.is_compressed()
    }

    /// The variable-length records, in file order.
    pub fn records(&self) -> &[Record] {
        &self.parsed.vlrs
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
    /// [`Payload::Unread`]: lasrust_core::record::Payload::Unread
    pub fn extended_records(&self) -> Result<&[Record], Error> {
        Ok(&self.extended()?.records)
    }

    fn extended(&self) -> Result<&Extended, Error> {
        if let Some(listed) = self.extended.get() {
            return Ok(listed);
        }
        let listed = list_extended(
            self.source.as_ref(),
            &self.parsed.header,
            &self.parsed.vlrs,
            self.location(),
        )?;
        Ok(self.extended.get_or_init(|| Arc::new(listed)))
    }

    /// The CRS of the file (DM-35): its first WKT record that holds
    /// something, ordinary records before extended ones, none when that is an
    /// extended one too long to be read (D134), else its GeoTIFF
    /// key records, the first of each kind, with a warning when a later key
    /// directory disagrees (D155). The extended records are listed only when no ordinary
    /// record holds a WKT and the file has some.
    ///
    /// # Errors
    ///
    /// Those of [`extended_records`](Self::extended_records).
    pub fn crs(&self) -> Result<Option<Crs>, Error> {
        let ordinary = Crs::from_las_records(&self.parsed.vlrs);
        if self.parsed.header.number_of_evlrs() == 0
            || ordinary
                .as_ref()
                .is_some_and(|crs| matches!(crs.source(), CrsSource::Wkt(_)))
        {
            return Ok(ordinary);
        }
        let extended = self.extended_records()?;
        // The first WKT is the CRS (DM-35): one too long to be read leaves
        // the file without, and not with that of its keys, another perhaps.
        let first = extended
            .iter()
            .filter(|r| r.is(LASF_PROJECTION, WKT_RECORD))
            .find(|r| r.payload.bytes().is_none() || las_wkt(std::iter::once(*r)).is_some());
        if first.is_some_and(|r| r.payload.bytes().is_none()) {
            return Ok(None);
        }
        // Without a copy of the records, of which there can be 77,000.
        Ok(Crs::from_las_records(
            self.parsed.vlrs.iter().chain(extended),
        ))
    }

    /// The header fields a writer needs to write the points back (DM-8):
    /// the GPS time type, whether the return numbers are synthetic, the
    /// creation date, the GUID, the file source ID,
    /// and every record in file order, of the extended ones those listed:
    /// at most [`MAX_EVLRS`], beyond which a file written
    /// with them lacks the others, as a warning says (D134).
    ///
    /// # Errors
    ///
    /// Those of [`extended_records`](Self::extended_records).
    pub fn cloud_header(&self) -> Result<Header, Error> {
        let extended = self.extended_records()?;
        let records: Vec<Record> = self.parsed.vlrs.iter().chain(extended).cloned().collect();
        Ok(Header {
            gps_time_type: self.parsed.header.gps_time_type(),
            has_gps_times: self.parsed.header.point_format().has_gps_time(),
            // Bit 3 came with LAS 1.2; before, the field is reserved.
            synthetic_returns: self.parsed.header.version().1 >= 2
                && self.parsed.header.global_encoding() & 0b1000 != 0,
            creation_day: self.parsed.header.creation_day(),
            creation_year: self.parsed.header.creation_year(),
            guid: self.parsed.header.guid(),
            file_source_id: self.parsed.header.file_source_id(),
            records: records.into(),
        })
    }

    /// What the reader tolerated in the file (IO-24, IO-29): when it was
    /// opened, in its extended records once they were listed, and in its
    /// chunk table once its units were. The extended records are listed
    /// when the file is opened if the first read brought the whole file or
    /// the extra-bytes descriptors are there, so their warnings come with
    /// those of opening it; else only once [`crs`](Self::crs),
    /// [`extended_records`](Self::extended_records) or
    /// [`cloud_header`](Self::cloud_header) listed them. The units of a LAZ
    /// file are listed when it is opened if its two point counts disagree,
    /// else once [`units`](Self::units) or [`read`](Self::read) listed them.
    /// A caller that wants every warning asks for those first.
    pub fn warnings(&self) -> Vec<Warning> {
        let mut warnings = self.parsed.warnings.clone();
        if let Some(listed) = self.extended.get() {
            warnings.extend(listed.warnings.iter().cloned());
        }
        if let Some(listed) = self.units.get() {
            warnings.extend(listed.warnings.iter().cloned());
        }
        warnings
    }

    /// Prepares a selection for this file: the schema of the points it
    /// reads, `X`, `Y` and `Z`, the selected attributes of
    /// [`schema`](Self::schema) in its order, and the selected flags. Linear
    /// in the number of attributes; done once for any number of reads.
    /// The coordinates keep the scale and offset of the file, their stored
    /// integers unchanged (DM-15).
    pub fn select(&self, selection: &Selection) -> Selected {
        self.select_scaled(selection, self.parsed.schema.coordinates())
    }

    /// The X and Y of the points, in the scale and offset of the file, for a look at
    /// where they lie that costs less than half of reading them: `None` when the
    /// records of the file are not stored in layers, as those of point formats 0 to 5
    /// and of an uncompressed file, and nothing is spared.
    ///
    /// Z has a column, whose values are **not** those of the points: its layer is
    /// not decoded.
    pub fn select_plane(&self) -> Option<Selected> {
        self.parsed.laz.as_ref().filter(|laz| laz.is_layered())?;
        let format = self.parsed.header.point_format();
        let of = |axis: usize| laz::layers(format, self.parsed.decodes[axis]);
        let plane = of(0) | of(1);
        let mut selected = self.select(&Selection::of(<[&str; 0]>::default()));
        selected.layers = DecompressionSelection(plane);
        Some(selected)
    }

    /// As [`select`](Self::select), with the coordinates read into the
    /// scales and offsets `coordinates`, those of the chunk the points are
    /// read for (DM-14): moved by whole steps when the scales are equal and
    /// the offsets differ by a whole number of steps, exact; otherwise each
    /// rounded to the nearest, halves away from zero, and the selection
    /// carries the warning of the file ([`Selected::warning`]).
    pub fn select_scaled(&self, selection: &Selection, coordinates: [Scaling; 3]) -> Selected {
        let all = self.parsed.schema.attributes();
        let [x, y, z] = coordinates;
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
        for flag in self.parsed.schema.flags() {
            if selection.contains(flag.name()) {
                let _ = schema.add_flag(flag);
                mask |= flag.mask();
            }
        }
        // The layers that hold what is selected, and no other (IO-30).
        let format = self.parsed.header.point_format();
        let layers = indexes
            .iter()
            .map(|&i| laz::layers(format, self.parsed.decodes[i]))
            .fold(laz::flag_layers(format, mask), |a, b| a | b);
        let own = self.parsed.schema.coordinates();
        let conversions = [0, 1, 2].map(|axis| Conversion::new(own[axis], coordinates[axis]));
        let warning = conversions.iter().any(|c| !c.is_exact()).then(|| Warning {
            location: self.location().clone(),
            kind: WarningKind::CoordinatesRounded {
                from: own.map(|s| [s.scale().to_bits(), s.offset().to_bits()]),
                to: coordinates.map(|s| [s.scale().to_bits(), s.offset().to_bits()]),
            },
        });
        Selected {
            file: Arc::clone(&self.parsed.schema),
            schema,
            indexes,
            mask,
            layers: DecompressionSelection(layers),
            conversions,
            warning,
        }
    }

    /// The read units of a LAZ file (IO-29), in file order: one per chunk of
    /// its chunk table, which together give its
    /// [`point_count`](Self::point_count) records, the last chunk cut at the
    /// count; or one for the whole file when it is read one chunk after the
    /// other, with a warning, its chunk table not being usable or the file
    /// compressed without chunks. They depend on the file alone, never on
    /// the threads that read it, so that batches made of them are the same
    /// on every machine (EN-40). `None` for an uncompressed file, any range
    /// of whose records is read on its own. Listing them reads the chunk
    /// table, once: from the first bytes of the point data, which the first
    /// read of [`open`](Self::open) often brought, the offset of the table,
    /// then the table, 64 KiB at a time.
    ///
    /// # Errors
    ///
    /// A table of chunks of variable size that cannot be used; a count that
    /// the chunks do not hold, or that is above 4,096 points per byte of the
    /// compressed points of a unit, which no such bytes hold (D43); the errors of the source. A failed call is
    /// tried again by the next one.
    pub fn units(&self) -> Result<Option<&[Unit]>, Error> {
        match &self.parsed.laz {
            None => Ok(None),
            Some(laz) => Ok(Some(&self.listed(laz)?.units)),
        }
    }

    fn listed(&self, laz: &Laz) -> Result<&Listed, Error> {
        if let Some(listed) = self.units.get() {
            return Ok(listed);
        }
        // Of a file that counts no point too: its chunks may hold some.
        let length = self.source.length().or(self.parsed.length);
        let state = read_table(
            self.source.as_ref(),
            length,
            &self.parsed.header,
            laz,
            self.parsed.table_offset,
            Some(self.max_unit_bytes),
        )?;
        let listed = list(
            &state,
            laz,
            &self.parsed.header,
            self.parsed.point_count,
            self.location(),
            length,
        )?;
        Ok(self.units.get_or_init(|| Arc::new(listed)))
    }

    /// The points of the records `range` (from 0, at most
    /// [`point_count`](Self::point_count)), with the attributes `selected`
    /// prepared for this file, in file order: one read of the source, for an
    /// uncompressed file the bytes of the records, for a LAZ file those of
    /// the units that hold them, each decoded from its start to the last
    /// record asked for, the records before the range not kept; then one pass
    /// per column (DM-11). Units that together are longer than may be held
    /// ([`with_max_unit_bytes`](Self::with_max_unit_bytes)) take several reads.
    /// A file read as one sequential unit ([`Unit::is_sequential`]) is fetched,
    /// a few mebibytes at a time, and decoded from its first point to the last
    /// asked for by every read: a [`UnitCursor`](super::UnitCursor) reads it in
    /// batches in one pass (IO-29, D44). The cloud has no
    /// CRS and default header fields; [`crs`](Self::crs) and
    /// [`cloud_header`](Self::cloud_header) give them.
    ///
    /// # Errors
    ///
    /// A range beyond the records; a selection prepared for another file;
    /// bytes that the file no longer holds; a unit that cannot be decoded; a
    /// coordinate that does not fit the scale and offset it is read into;
    /// those of [`units`](Self::units); the errors of the source.
    pub fn read(&self, range: Range<u64>, selected: &Selected) -> Result<PointCloud, Error> {
        let location = self.location();
        if range.start > range.end || range.end > self.parsed.point_count {
            return Err(Error::PointRange {
                location: location.to_string(),
                range,
                count: self.parsed.point_count,
            });
        }
        self.check(selected)?;
        let Some(laz) = &self.parsed.laz else {
            let len = u64::from(self.parsed.record_length);
            let start = u64::from(self.parsed.header.offset_to_point_data());
            let at = |record: u64| {
                record
                    .checked_mul(len)
                    .and_then(|b| b.checked_add(start))
                    .ok_or_else(|| {
                        self.invalid(
                            None,
                            format!("point record {record} lies beyond any byte of a file"),
                        )
                    })
            };
            let records = if range.is_empty() {
                Vec::new()
            } else {
                read_exact(
                    self.source.as_ref(),
                    at(range.start)?..at(range.end)?,
                    &|o, r| self.invalid(o, r),
                    "the point records",
                )?
            };
            return self.columns(&records, selected);
        };
        if range.is_empty() {
            if self.parsed.point_count == 0 {
                // The whole file: its warnings, as a read of any other.
                self.listed(laz)?;
            }
            return self.columns(&[], selected);
        }
        let units = &self.listed(laz)?.units;
        let first = units.partition_point(|u| u.records().end <= range.start);
        let last = units.partition_point(|u| u.records().start < range.end);
        let mut left = &units[first..last.max(first)];
        // Not allocated: the count may lie.
        let asked = usize::try_from(range.end - range.start)
            .ok()
            .and_then(|n| n.checked_mul(laz.record_size()));
        let mut records = laz::Records::new(asked.unwrap_or(usize::MAX));
        // The records of a unit that are in the range, counted from its first.
        let wanted = |unit: &Unit| {
            let own = unit.records();
            range.start.max(own.start) - own.start..range.end.min(own.end) - own.start
        };
        while let Some(unit) = left.first() {
            let together = self.held_together(left);
            let (span, others) = left.split_at(together.max(1));
            left = others;
            if together == 0 {
                self.stream(unit, selected)?
                    .run_waiting(&[wanted(unit)], &mut records)?;
                continue;
            }
            let base = unit.bytes().start;
            let end = span.last().map_or(base, |u| u.bytes().end);
            let bytes = read_exact(
                self.source.as_ref(),
                base..end,
                &|o, r| self.invalid(o, r),
                "the compressed points",
            )?;
            for unit in span {
                // Within the bytes read, which run from the first unit to the
                // last, one after the other.
                let at = unit.bytes();
                let from = usize::try_from(at.start - base).unwrap_or(usize::MAX);
                let to = usize::try_from(at.end - base).unwrap_or(usize::MAX);
                let Some(bytes) = bytes.get(from..to) else {
                    return Err(
                        self.invalid(Some(at.start), "the units do not follow one another".into())
                    );
                };
                laz.decode_unit(unit, bytes, &[wanted(unit)], selected.layers, &mut records)
                    .map_err(|f| self.invalid(Some(at.start + f.at as u64), f.reason))?;
            }
        }
        let records = records.kept;
        if asked != Some(records.len()) {
            return Err(self.invalid(
                None,
                format!(
                    "the units of the records {}..{} decoded to {} bytes of records of {}",
                    range.start,
                    range.end,
                    records.len(),
                    laz.record_size()
                ),
            ));
        }
        self.columns(&records, selected)
    }

    /// How many of `units`, from the first on, are fetched with one read: as
    /// many as may be held at once. None when the first is streamed: one that
    /// is read chunk after chunk, or is longer than may be held.
    fn held_together(&self, units: &[Unit]) -> usize {
        if units.first().is_none_or(Unit::is_sequential) {
            return 0;
        }
        let start = units[0].bytes().start;
        units
            .iter()
            .take_while(|u| u.bytes().end.saturating_sub(start) <= self.max_unit_bytes)
            .count()
    }

    /// The points of `unit` in one pass over its bytes, fetched as they are
    /// needed.
    pub(super) fn stream(&self, unit: &Unit, selected: &Selected) -> Result<Stream, Error> {
        let laz = self.compressed()?;
        if let Some(reason) = unit.too_dense() {
            return Err(self.invalid(Some(unit.bytes().start), reason));
        }
        let source = Arc::clone(&self.source);
        let most = self.max_unit_bytes;
        Ok(Stream::new(source, laz, unit, selected.layers, most))
    }

    fn compressed(&self) -> Result<&Laz, Error> {
        let laz = self.parsed.laz.as_ref();
        laz.ok_or_else(|| self.invalid(None, "it has no compressed unit".into()))
    }

    /// The points of a read unit from `bytes`, the bytes of the unit that
    /// the caller holds (a COPC node, an EPT tile's chunk, a unit kept in a
    /// cache), with the attributes `selected` prepared for this file: the
    /// same points as [`read`](Self::read) of the unit's records gives. For
    /// an uncompressed file, the bytes are the unit's records.
    ///
    /// # Errors
    ///
    /// Bytes of another length than the unit's, or too few for the points it
    /// counts (D43); a selection prepared for
    /// another file; a unit that cannot be decoded; a coordinate that does
    /// not fit the scale and offset it is read into.
    pub fn decode(
        &self,
        unit: &Unit,
        bytes: &[u8],
        selected: &Selected,
    ) -> Result<PointCloud, Error> {
        self.check(selected)?;
        let at = unit.bytes();
        let expected = at.end.saturating_sub(at.start);
        if bytes.len() as u64 != expected {
            return Err(self.invalid(
                Some(at.start),
                format!(
                    "the unit is {expected} bytes long, and {} bytes were given for it",
                    bytes.len()
                ),
            ));
        }
        let records = match &self.parsed.laz {
            None => {
                let len = u64::from(self.parsed.record_length);
                if unit.len().checked_mul(len) != Some(expected) {
                    return Err(self.invalid(
                        Some(at.start),
                        format!(
                            "the unit of {} records of {len} bytes is {expected} bytes long",
                            unit.len()
                        ),
                    ));
                }
                return self.columns(bytes, selected);
            }
            Some(laz) => {
                if let Some(reason) = unit.too_dense() {
                    return Err(self.invalid(Some(at.start), reason));
                }
                let asked = usize::try_from(unit.len())
                    .unwrap_or(usize::MAX)
                    .saturating_mul(laz.record_size());
                let mut records = laz::Records::new(asked);
                let whole = 0..unit.len();
                let whole = std::slice::from_ref(&whole);
                if unit.is_sequential() {
                    // Its bytes are held already, whatever their number.
                    let source = Arc::clone(&self.source);
                    Stream::new(source, laz, unit, selected.layers, u64::MAX)
                        .of_bytes(bytes.to_vec())
                        .run_waiting(whole, &mut records)?;
                } else {
                    laz.decode_unit(unit, bytes, whole, selected.layers, &mut records)
                        .map_err(|f| self.invalid(Some(at.start + f.at as u64), f.reason))?;
                }
                records.kept
            }
        };
        self.columns(&records, selected)
    }

    /// The points of neighbouring `units` of a LAZ file, taken together from its
    /// [`units`](Self::units), from `bytes`, those from the first unit to the
    /// end of the last: what [`decode`](Self::decode) gives of each, one after
    /// the other. Small chunks are read so (IO-29).
    ///
    /// # Errors
    ///
    /// Those of [`decode`](Self::decode); units that do not follow one another,
    /// or a sequential one beside others.
    pub fn decode_units(
        &self,
        units: &[Unit],
        bytes: &[u8],
        selected: &Selected,
    ) -> Result<PointCloud, Error> {
        if let [unit] = units {
            return self.decode(unit, bytes, selected);
        }
        self.check(selected)?;
        let laz = self.compressed()?;
        let base = units.first().map_or(0, |unit| unit.bytes().start);
        let mut end = base;
        for unit in units {
            let at = unit.bytes();
            if let Some(reason) = unit.too_dense() {
                return Err(self.invalid(Some(at.start), reason));
            }
            if at.start != end || at.end < end || unit.is_sequential() {
                let reason = "the units do not follow one another";
                return Err(self.invalid(Some(at.start), reason.into()));
            }
            end = at.end;
        }
        if bytes.len() as u64 != end - base {
            let given = bytes.len();
            let expected = end - base;
            let reason =
                format!("the units are {expected} bytes long, and {given} bytes were given");
            return Err(self.invalid(Some(base), reason));
        }
        let points = units.iter().map(Unit::len).fold(0, u64::saturating_add);
        // Not allocated: the count may lie.
        let asked = usize::try_from(points)
            .unwrap_or(usize::MAX)
            .saturating_mul(laz.record_size());
        let mut records = laz::Records::new(asked);
        for unit in units.iter().filter(|unit| !unit.is_empty()) {
            let at = unit.bytes();
            // Within the bytes, as was just looked at.
            let own = &bytes[(at.start - base) as usize..(at.end - base) as usize];
            let whole = 0..unit.len();
            let whole = std::slice::from_ref(&whole);
            laz.decode_unit(unit, own, whole, selected.layers, &mut records)
                .map_err(|f| self.invalid(Some(at.start + f.at as u64), f.reason))?;
        }
        self.columns(&records.kept, selected)
    }

    /// The points of the records `ranges` of one unit of a LAZ file, sorted,
    /// disjoint and within it: its bytes fetched, and each of its points
    /// decoded once, up to the last asked for.
    pub(super) fn read_ranges(
        &self,
        unit: &Unit,
        ranges: &[Range<u64>],
        selected: &Selected,
    ) -> Result<PointCloud, Error> {
        self.check(selected)?;
        let laz = self.compressed()?;
        let first = unit.records().start;
        let wanted: Vec<Range<u64>> = ranges
            .iter()
            .map(|r| r.start - first..r.end - first)
            .collect();
        let count: u64 = ranges.iter().map(|r| r.end - r.start).sum();
        // Not allocated: the count may lie.
        let asked = usize::try_from(count)
            .unwrap_or(usize::MAX)
            .saturating_mul(laz.record_size());
        let mut records = laz::Records::new(asked);
        if self.held_together(std::slice::from_ref(unit)) == 0 {
            self.stream(unit, selected)?
                .run_waiting(&wanted, &mut records)?;
        } else {
            let at = unit.bytes();
            let bytes = read_exact(
                self.source.as_ref(),
                at.clone(),
                &|o, r| self.invalid(o, r),
                "the compressed points",
            )?;
            laz.decode_unit(unit, &bytes, &wanted, selected.layers, &mut records)
                .map_err(|f| self.invalid(Some(at.start + f.at as u64), f.reason))?;
        }
        self.columns(&records.kept, selected)
    }

    /// As [`read_ranges`](Self::read_ranges), from the bytes of the unit.
    pub(super) fn decode_ranges(
        &self,
        unit: &Unit,
        bytes: &[u8],
        ranges: &[Range<u64>],
        selected: &Selected,
    ) -> Result<PointCloud, Error> {
        self.check(selected)?;
        let laz = self.compressed()?;
        let at = unit.bytes();
        let expected = at.end.saturating_sub(at.start);
        if unit.is_sequential() || bytes.len() as u64 != expected {
            let given = bytes.len();
            let reason = format!("the unit is {expected} bytes long, and {given} bytes were given");
            return Err(self.invalid(Some(at.start), reason));
        }
        let first = unit.records().start;
        let wanted: Vec<Range<u64>> = ranges
            .iter()
            .map(|r| r.start - first..r.end - first)
            .collect();
        let count: u64 = ranges.iter().map(|r| r.end - r.start).sum();
        // Not allocated: the count may lie.
        let asked = usize::try_from(count)
            .unwrap_or(usize::MAX)
            .saturating_mul(laz.record_size());
        let mut records = laz::Records::new(asked);
        laz.decode_unit(unit, bytes, &wanted, selected.layers, &mut records)
            .map_err(|f| self.invalid(Some(at.start + f.at as u64), f.reason))?;
        self.columns(&records.kept, selected)
    }

    /// An error of this file.
    pub(super) fn invalid(&self, offset: Option<u64>, reason: String) -> Error {
        Error::InvalidLas {
            location: self.location().to_string(),
            offset,
            reason,
        }
    }

    /// What tells this file from another: its schema, the one it made when it
    /// was opened.
    pub(super) fn token(&self) -> &Arc<Schema> {
        &self.parsed.schema
    }

    /// That `selected` was prepared for this file.
    pub(crate) fn check(&self, selected: &Selected) -> Result<(), Error> {
        if Arc::ptr_eq(&selected.file, &self.parsed.schema) {
            Ok(())
        } else {
            Err(self.invalid(None, "the selection was prepared for another file".into()))
        }
    }

    /// The columns of decoded records, one pass per column of the selection
    /// they were decoded for (DM-11), the coordinates converted (DM-14).
    ///
    /// A layered LAZ file leaves stale values in the fields of the layers a
    /// selection skips (IO-30): `bytes` must have been decoded for `selected`.
    pub(super) fn columns(&self, bytes: &[u8], selected: &Selected) -> Result<PointCloud, Error> {
        let len = usize::from(self.parsed.record_length);
        if !bytes.len().is_multiple_of(len) {
            return Err(self.invalid(
                None,
                format!(
                    "{} bytes were decoded, not a whole number of records of {len}",
                    bytes.len()
                ),
            ));
        }
        let n = bytes.len() / len;
        let all = self.parsed.schema.attributes();
        let mut columns: Vec<Column> = selected
            .indexes
            .iter()
            .map(|&i| {
                let storage = all[i].storage();
                unpack::column(bytes, len, self.parsed.decodes[i], || {
                    Column::zeros(storage, n)
                })
            })
            .collect();
        for (axis, conversion) in selected.conversions.iter().enumerate() {
            if let Some(values) = columns[axis].get_mut::<i32>() {
                conversion.apply(values).map_err(|e| {
                    let to = selected.schema.coordinates()[axis];
                    Error::Coordinate {
                        location: self.location().to_string(),
                        axis: ["X", "Y", "Z"][axis],
                        coordinate: e.coordinate,
                        scale: to.scale(),
                        offset: to.offset(),
                    }
                })?;
            }
        }
        let flags = if selected.mask == 0 {
            vec![0; n]
        } else {
            unpack::flags(
                bytes,
                len,
                self.parsed.header.point_format().read_as().is_extended(),
                selected.mask,
            )
        };
        PointCloud::from_columns(selected.schema.clone(), columns, flags).map_err(|e| {
            self.invalid(
                None,
                format!("the columns of the points do not match their schema: {e}"),
            )
        })
    }
}

/// The LASzip record of a compressed file, checked against its header.
fn laz_record(header: &LasHeader, vlrs: &[Record], location: &Location) -> Result<Laz, Error> {
    let Some(record) = vlrs.iter().find(|r| r.is(LASZIP_USER, LASZIP_RECORD)) else {
        return Err(Error::InvalidLas {
            location: location.to_string(),
            offset: Some(104),
            reason: "its point format byte marks it compressed, and none of its variable-length \
                     records is the LASzip record (user 'laszip encoded', record 22204)"
                .into(),
        });
    };
    let payload = record.payload.bytes().unwrap_or_default();
    Laz::from_record(payload, header.point_format(), header.point_record_length()).map_err(
        |fault| match fault {
            RecordFault::Invalid(reason) => Error::InvalidLas {
                location: location.to_string(),
                offset: None,
                reason,
            },
            RecordFault::Unsupported(reason) => Error::UnsupportedLas {
                location: location.to_string(),
                reason,
            },
        },
    )
}

/// Whether a LAZ file with points seems to be cut short, from what opening it
/// brought: the length of the file, and the offset of the chunk table when the
/// first read held it (IO-24, D178). The table starts with 8 bytes, its version
/// and the number of its chunks; an offset for which they lie in the file says
/// nothing, nor does one before the first chunk, which no cut makes: the start
/// of the point data is that of a compressor that was interrupted, and −1 sends
/// the reader to the end of the file.
fn cut_short(
    points: u64,
    laz: &Laz,
    offset: Option<i64>,
    length: Option<u64>,
) -> Option<WarningKind> {
    let length = length?;
    if laz.chunking() == Chunking::None {
        return None;
    }
    let chunks = points + 8;
    let table = if length < chunks {
        None
    } else {
        let table = u64::try_from(offset?).ok().filter(|&t| t >= chunks)?;
        if table.saturating_add(8) <= length {
            return None;
        }
        Some(table)
    };
    Some(WarningKind::LazCutShort {
        points,
        table,
        length,
    })
}

/// Whether the points of a LAZ file are all there, as far as the offset of its
/// chunk table shows it: the chunks end where the table starts. A cut within the
/// table does no harm to chunks of a fixed size, which are then read one after
/// the other (IO-29); others need it whole, as it is when the extended records,
/// `records` being the start of the first, come after it and start in the file.
fn points_are_held(points: u64, laz: &Laz, offset: Option<i64>, records: u64, length: u64) -> bool {
    let Some(table) = offset.and_then(|t| u64::try_from(t).ok()) else {
        return false;
    };
    let end = table.saturating_add(8);
    table >= points + 8
        && match laz.chunking() {
            Chunking::Fixed(_) => end <= length,
            Chunking::Variable => (end..=length).contains(&records),
            Chunking::None => false,
        }
}

/// The first extended record that the file, `length` bytes long, does not hold
/// whole, and where it starts, when the header or the `bytes` that opening the
/// file read show it (IO-24, D178): it would start so close to the end that its
/// header does not fit, or its header is among the bytes and gives a payload
/// that runs past the end. [`list_extended`] fails on such a file.
fn records_cut_short(header: &LasHeader, bytes: &[u8], length: u64) -> Option<(u32, u64, u64)> {
    let mut at = header.las14()?.start_of_first_evlr();
    for index in 0..header.number_of_evlrs().min(MAX_EVLRS) {
        let payload = at.saturating_add(EVLR_HEADER);
        if payload > length {
            return Some((index, at, length));
        }
        let size = usize::try_from(at)
            .ok()
            .and_then(|at| bytes.get(at..)?.get(20..28))?;
        let end = payload.saturating_add(u64::from_le_bytes(size.try_into().ok()?));
        if end > length {
            return Some((index, at, length));
        }
        at = end;
    }
    None
}

/// The bytes of the chunk table of a LAZ file read at once, multiplied by 4
/// until the table is whole or the file ends.
const TABLE_READ: u64 = 64 << 10;

/// Reads the chunk table of a LAZ file, as LASzip finds it
/// (`LASreadPoint::read_chunk_table`): its offset in the first 8 bytes of
/// the point data, or −1 for the last 8 bytes of the file. A table that
/// cannot be used is not an error here: a file of fixed-size chunks is then
/// read one chunk after the other. `length` is that of the file, if known.
///
/// A table whose units take more than `most_listed` bytes once listed is an
/// error (EN-42). Without that number it is read only to choose between two
/// point counts (IO-24): a long table is then counted and not kept, and one
/// that takes more than [`laz::DECISION_BYTES`] decides nothing.
fn read_table(
    source: &dyn ByteSource,
    length: Option<u64>,
    header: &LasHeader,
    laz: &Laz,
    hint: Option<i64>,
    most_listed: Option<u64>,
) -> Result<TableState, Error> {
    if laz.chunking() == Chunking::None {
        return Ok(TableState::NoChunks);
    }
    let unusable = |reason: String| Ok(TableState::Unusable(reason));
    let data = u64::from(header.offset_to_point_data());
    let chunks = data + 8;
    let as_i64 = |b: &[u8]| -> Option<i64> { Some(i64::from_le_bytes(b.try_into().ok()?)) };
    let offset = match hint {
        Some(offset) => offset,
        None => match as_i64(&source.read(data..chunks)?) {
            Some(offset) => offset,
            None => return unusable("the file ends before the offset of its chunk table".into()),
        },
    };
    let offset = if offset == -1 {
        // Written to a stream that could not seek: the offset is in the last
        // 8 bytes of the file.
        let Some(length) = length.filter(|&l| l >= chunks + 8) else {
            return unusable(
                "the offset of its chunk table is -1, which leaves it in the last 8 bytes of \
                 the file, and the file is too short or its length not known"
                    .into(),
            );
        };
        match as_i64(&source.read(length - 8..length)?) {
            Some(offset) => offset,
            None => return unusable("the file ends within its last 8 bytes".into()),
        }
    } else {
        offset
    };
    if offset == data as i64 {
        return unusable(
            "the offset of its chunk table is the start of its point data: the compressor was \
             interrupted before writing the table"
                .into(),
        );
    }
    let start = match u64::try_from(offset) {
        Ok(start) if start >= chunks && length.is_none_or(|l| start.saturating_add(8) <= l) => {
            start
        }
        _ => {
            return unusable(format!(
                "the offset of its chunk table, {offset}, lies outside the bytes between its \
                 first chunk, at {chunks}, and the end of the file{}",
                length.map(|l| format!(", at {l}")).unwrap_or_default()
            ));
        }
    };
    let variable = laz.chunking() == Chunking::Variable;
    let mut window = TABLE_READ;
    loop {
        let bytes = source.read(start..start.saturating_add(window))?;
        let (min_bytes, region) = (laz.record_size() as u64, start - chunks);
        if let Some(most) = most_listed
            && let Ok(counted) = laz::counted_chunks(&bytes, min_bytes, region)
            && laz::listed_bytes(counted) > most
        {
            return Err(Error::ChunksTooMany {
                location: source.location().to_string(),
                chunks: counted,
                needed: laz::listed_bytes(counted),
                most,
            });
        }
        let decide = most_listed.is_none();
        let decoded = if decide {
            laz::count_table(&bytes, variable, min_bytes, region)
                .map(|(sums, entries)| entries.ok_or(sums))
        } else {
            laz::decode_table(&bytes, variable, min_bytes, region).map(Ok)
        };
        match decoded {
            Ok(Ok(entries)) => {
                return Ok(TableState::Usable(Table {
                    start: chunks,
                    entries,
                }));
            }
            Ok(Err(sums)) => return Ok(TableState::Counted(Some(sums))),
            Err(TableFault::Short) if decide && window >= laz::DECISION_BYTES => {
                return Ok(TableState::Counted(None));
            }
            Err(TableFault::Short) if window >= laz::MAX_TABLE_BYTES => {
                return unusable(format!(
                    "its chunk table, at {start}, is longer than the {window} bytes that are \
                     read of one"
                ));
            }
            Err(TableFault::Short) if bytes.len() as u64 == window => {
                window = window.saturating_mul(4);
            }
            Err(TableFault::Short) => {
                return unusable(format!(
                    "the file ends within its chunk table, which starts at {start}"
                ));
            }
            Err(TableFault::Unusable(reason)) => {
                return unusable(format!(
                    "its chunk table, at {start}, cannot be used: {reason}"
                ));
            }
        }
    }
}

/// The read units of a LAZ file of `count` points from what its chunk table
/// gives, and the warnings of listing them.
fn list(
    state: &TableState,
    laz: &Laz,
    header: &LasHeader,
    count: u64,
    location: &Location,
    length: Option<u64>,
) -> Result<Listed, Error> {
    let invalid = |offset: Option<u64>, reason: String| Error::InvalidLas {
        location: location.to_string(),
        offset,
        reason,
    };
    let mut warnings = Collector::default();
    let data = u64::from(header.offset_to_point_data());
    let units = match state {
        TableState::Usable(table) => {
            let (units, beyond) = table
                .units(laz.chunking(), count)
                .map_err(|reason| invalid(None, reason))?;
            if let Some(laz::Beyond { chunks, held }) = beyond {
                warnings.push(WarningKind::ChunksBeyondCount {
                    count,
                    chunks,
                    held,
                });
            }
            units
        }
        TableState::Unusable(reason) if laz.chunking() == Chunking::Variable && count > 0 => {
            return Err(invalid(
                Some(data),
                format!(
                    "{reason}; its chunks are of variable size, whose counts only the table gives"
                ),
            ));
        }
        // A table that was only counted is not listed.
        TableState::Counted(_) => {
            return Err(invalid(None, "its chunk table was not kept".into()));
        }
        TableState::Unusable(_) | TableState::NoChunks => {
            let (start, reason) = match state {
                TableState::Unusable(reason) => (data + 8, reason.clone()),
                _ => (data, "it was compressed without chunks".to_owned()),
            };
            // The point data run to the extended records when they follow
            // them, else to the end of the file.
            let evlrs = header
                .las14()
                .filter(|f| f.number_of_evlrs() > 0)
                .map(|f| f.start_of_first_evlr())
                .filter(|&e| e > start && length.is_none_or(|l| e <= l));
            let end = evlrs.or(length);
            if count == 0 {
                // Nothing to read, whatever the table: a warning when the
                // point data hold a first point at least, as an interrupted
                // compressor leaves them.
                let bytes = end.map_or(0, |e| e.saturating_sub(start));
                if bytes >= laz.record_size() as u64 {
                    warnings.push(WarningKind::PointDataUncounted { bytes, reason });
                }
                return Ok(Listed {
                    units: Vec::new(),
                    warnings: warnings.finish(location),
                });
            }
            let Some(end) = end else {
                return Err(invalid(
                    Some(data),
                    format!("{reason}, and the end of its point data is not known"),
                ));
            };
            warnings.push(WarningKind::LazSequential { reason });
            vec![laz::sequential_unit(
                laz.chunking(),
                count,
                start..end.max(start),
            )]
        }
    };
    if let Some((unit, reason)) = units.iter().find_map(|u| Some((u, u.too_dense()?))) {
        return Err(invalid(Some(unit.bytes().start), reason));
    }
    Ok(Listed {
        units,
        warnings: warnings.finish(location),
    })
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
    let mut warnings = Collector::default();
    let records = read_evlrs(
        source,
        fields.start_of_first_evlr(),
        fields.number_of_evlrs(),
        &invalid,
        &mut warnings,
    )?;
    for w in records.iter().filter_map(geokeys_warning) {
        warnings.push(w);
    }
    if let Some(w) = geokeys_differ(vlrs.iter().chain(&records)) {
        warnings.push(w);
    }
    // Only an extended record can hold a WKT too long to be parsed.
    if let Some(wkt) = las_wkt(vlrs.iter().chain(&records))
        && wkt.len() > MAX_PARSED_WKT
    {
        warnings.push(WarningKind::WktNotParsed {
            feature: None,
            length: wkt.len() as u64,
        });
    }
    Ok(Extended {
        records,
        warnings: warnings.finish(location),
    })
}

/// The warning of GeoTIFF key directories that disagree (D155), unless the CRS
/// is that of a WKT record, or would be if it had been read (D134).
fn geokeys_differ<'a>(records: impl Iterator<Item = &'a Record> + Clone) -> Option<WarningKind> {
    let unread = |r: &Record| r.is(LASF_PROJECTION, WKT_RECORD) && r.payload.bytes().is_none();
    if las_wkt(records.clone()).is_some() || records.clone().any(unread) {
        return None;
    }
    let [used, other] = Crs::geokeys_disagreement(records)?.map(|info| describe(&info));
    Some(WarningKind::GeoKeysDiffer { used, other })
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
/// the file holds, which must hold them all, or for a LAZ file with what
/// its chunk table allows (`allows`); the length of the header, or that of
/// the point format when the header gives less and the size of the point
/// data is the count times that length (D36).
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
    allows: &dyn Fn(u64) -> bool,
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
        // What the chunk table allows decides for a LAZ file, else the
        // 64-bit count when the two counts disagree.
        let resolved = counts.resolve(allows);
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
