//! What the catalog keeps of the header of a file, and the reading of many
//! headers.
//!
//! [`read_all`] is where the headers of a catalog are read, and the only
//! place: those of remote files in parallel, through the I/O scheduler of the
//! run (IO-45). Its callers get the same answers in the same order, and the
//! same error, whatever the number of threads and the order in which the
//! network answers.

use std::collections::HashMap;
use std::fs::Metadata;
use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::sync::mpsc;

use lasrust_core::cloud::GpsTimeType;
use lasrust_core::crs::Crs;
use lasrust_core::grid::BoundingBox;
use lasrust_core::schema::Schema;

use crate::batch::Asked;
use crate::copc::is_copc;
use crate::ept::EptDataset;
use crate::error::{Error, Failure, guarded};
use crate::las::{FileHeader, LasFile, PointFormat};
use crate::location::{LocalPath, Location};
use crate::source::{
    ByteSource, ByteSources, LastRequest, LocalFile, Reached, Version, expect_length,
    expect_version, forget_metadata, last_request, read_metadata_until, version,
};
use crate::warning::Warning;

use super::turns::{How, SILENT_FILES, Server, Told, Turns};

/// What a source is (IO-47).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SourceKind {
    /// An uncompressed LAS file.
    Las,
    /// A LAZ file.
    Laz,
    /// A COPC file (IO-32).
    Copc,
    /// An EPT dataset (IO-37).
    Ept,
}

/// The spatial index of a source (IO-47).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SpatialIndex {
    /// None: the file is read whole and filtered by position (IO-49).
    None,
    /// A `.lax` file beside a local file (IO-48), or one inside a LAZ file (IO-71).
    Lax,
    /// The octree of a COPC file.
    Copc,
    /// The octree of an EPT dataset.
    Ept,
}

impl SourceKind {
    /// The name of the kind, as `lasrust info` gives it (CL-4).
    pub fn name(self) -> &'static str {
        match self {
            Self::Las => "las",
            Self::Laz => "laz",
            Self::Copc => "copc",
            Self::Ept => "ept",
        }
    }
}

impl SpatialIndex {
    /// The name of the index, as `lasrust info` gives it (CL-4).
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Lax => "lax",
            Self::Copc => "copc",
            Self::Ept => "ept",
        }
    }
}

/// The header of a variable-length or extended record, without what it holds:
/// what `lasrust info` prints of it (CL-4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordHeader {
    /// The user ID, up to its first NUL.
    pub user_id: Vec<u8>,
    /// The record ID.
    pub record_id: u16,
    /// The description, up to its first NUL.
    pub description: Vec<u8>,
    /// The length of the payload as it is read: of a record cut at the start
    /// of the point data (IO-24), the bytes kept.
    pub length: u64,
}

/// What a file says of itself, kept once the file is closed: a catalog of
/// thousands of files holds none of them open.
#[derive(Clone, Debug)]
pub struct SourceHeader {
    pub(super) kind: SourceKind,
    /// `None` for an EPT dataset.
    pub(super) version: Option<(u8, u8)>,
    pub(super) point_format: PointFormat,
    /// The encoding of its GPS times, none when its point format has none.
    pub(super) gps_encoding: Option<GpsTimeType>,
    /// Its records, when the catalog was asked for them.
    pub(super) records: Option<Vec<RecordHeader>>,
    pub(super) bounds: [f64; 6],
    /// `None` for an EPT dataset that does not say (D95).
    pub(super) point_count: Option<u64>,
    pub(super) schema: Arc<Schema>,
    pub(super) crs: Option<Arc<Crs>>,
    pub(super) index: SpatialIndex,
    pub(super) warnings: Vec<Warning>,
    /// What reads the points of a remote file without its header being asked
    /// for again (D74), unless it takes more than [`MAX_KEPT_HEADER`].
    pub(super) file: Option<FileHeader>,
    /// The length of the file when its header was read, and what tells it from
    /// another that takes its place (D219): of a remote file, as far as its
    /// server said them.
    length: Option<u64>,
    object: Option<Version>,
}

/// The most bytes that the catalog keeps of the header of a remote file for
/// the reader of its points (D74, IO-33). A file whose records take more is
/// opened again, for one request more.
pub(super) const MAX_KEPT_HEADER: usize = 16 << 10;

/// What is kept of an open file for the reader of its points: nothing of a
/// local one, whose header costs no request.
fn kept(file: &LasFile) -> Option<FileHeader> {
    let header = file.location().is_remote().then(|| file.file_header())?;
    (header.held_bytes() <= MAX_KEPT_HEADER).then_some(header)
}

impl SourceHeader {
    /// What the catalog keeps of an open file. Its CRS may cost the requests
    /// of [`LasFile::crs`], those of [`LasFile::extended_records`] when its
    /// `records` are asked for, and a local file is looked at for its `.lax`.
    pub(super) fn of(file: &LasFile, records: bool) -> Result<Self, Error> {
        let crs = file.crs()?.map(Arc::new);
        let records = records.then(|| headers_of(file)).transpose()?;
        let kind = if is_copc(file) {
            SourceKind::Copc
        } else if file.is_compressed() {
            SourceKind::Laz
        } else {
            SourceKind::Las
        };
        let index = match (kind, file.location()) {
            (SourceKind::Copc, _) => SpatialIndex::Copc,
            (_, Location::Local(path)) if has_lax(path) || holds_lax(file) => SpatialIndex::Lax,
            _ => SpatialIndex::None,
        };
        Ok(Self {
            kind,
            version: Some(file.header().version()),
            point_format: file.header().point_format(),
            gps_encoding: gps_encoding(file),
            records,
            bounds: file.header().bounds(),
            point_count: Some(file.point_count()),
            schema: Arc::clone(file.shared_schema()),
            crs,
            index,
            // After the CRS and the records, which list the extended ones.
            warnings: file.warnings(),
            file: kept(file),
            length: file.source().length(),
            object: version(file.source()),
        })
    }

    /// Tells `source`, a later open of the file, which file it is: once it reads
    /// another, that is an error (IO-1).
    pub(super) fn expect(&self, source: &Arc<dyn ByteSource>) {
        if let Some(length) = self.length {
            expect_length(source, length);
        }
        if let Some(object) = self.object {
            expect_version(source, object);
        }
    }

    /// What the catalog keeps of an EPT dataset (IO-38, IO-42): the bounds and
    /// the point count of its `ept.json`, a count of 0 being none, since a
    /// tile with points was opened (D151); the point format, the schema and
    /// the `records` of its probe tile. Its warnings stay with the dataset,
    /// which gives them.
    pub(super) fn of_ept(dataset: &EptDataset, records: bool) -> Result<Self, Error> {
        let (_, probe) = dataset.probe();
        Ok(Self {
            kind: SourceKind::Ept,
            version: None,
            point_format: probe.header().point_format(),
            gps_encoding: gps_encoding(probe),
            records: records.then(|| headers_of(probe)).transpose()?,
            bounds: dataset.info().bounds(),
            point_count: dataset.info().point_count().filter(|&n| n > 0),
            schema: Arc::new(dataset.schema().clone()),
            crs: dataset.crs().cloned().map(Arc::new),
            index: SpatialIndex::Ept,
            warnings: Vec::new(),
            file: None,
            length: None,
            object: None,
        })
    }

    /// The horizontal bounds the header declares.
    ///
    /// # Errors
    ///
    /// Bounds that are not finite, or a minimum above its maximum: no chunk
    /// can be made of them.
    pub(super) fn horizontal(&self, location: &Location) -> Result<BoundingBox, Error> {
        let [xmin, ymin, _, xmax, ymax, _] = self.bounds;
        BoundingBox::new(xmin, ymin, xmax, ymax).map_err(|e| Error::InvalidLas {
            location: location.to_string(),
            offset: Some(179),
            reason: format!("its header declares an {e}"),
        })
    }
}

/// The encoding of the GPS times of a file, none when its points have none.
fn gps_encoding(file: &LasFile) -> Option<GpsTimeType> {
    let header = file.header();
    let given = header.point_format().has_gps_time();
    given.then(|| header.gps_time_type())
}

/// The headers of the records of a file, the extended ones last.
fn headers_of(file: &LasFile) -> Result<Vec<RecordHeader>, Error> {
    let extended = file.extended_records()?;
    let all = file.records().iter().chain(extended);
    Ok(all
        .map(|r| RecordHeader {
            user_id: r.user().to_vec(),
            record_id: r.record_id,
            description: r.description().to_vec(),
            length: r.payload.len(),
        })
        .collect())
}

/// The header of a file, or why there is none.
pub(super) type Read = Result<SourceHeader, Error>;

/// How the headers of many files are read.
#[derive(Clone, Copy)]
pub(super) struct Reading {
    /// Whether the headers of their records are read too.
    pub(super) records: bool,
    /// Whether an error ends the reading. Any other takes the place of the
    /// header of its file.
    pub(super) stops: fn(&Error) -> bool,
    /// Whether a server that fails for file after file is given up (D168), which a
    /// reading that ends with the first error has no use for.
    pub(super) gives_up: bool,
}

/// The headers of files, in the order of their locations. `accept` is asked
/// about each, with its index, on the calling thread.
///
/// Local files are read one after the other on the calling thread (IO-5).
/// When there are remote ones, up to as many threads as the scheduler lets
/// requests be in flight take them in their order, each opening one after the
/// other: so a header that needs a second request (IO-33) keeps no other
/// waiting, the scheduler alone decides how many requests go at once (IO-6),
/// and the bytes of at most that many headers are held, whatever the number
/// of files. These threads wait for the network, and so does the calling one:
/// it is no thread of the computation pool (EN-19).
///
/// The error of a file that cannot be read or is not accepted takes the place
/// of its header, unless it ends the reading. When this
/// [gives up](Reading::gives_up) servers, a file that is not asked for because
/// its server fails for file after file has [`Error::ServerGivenUp`] there; which these
/// are, [`Turns`] says.
///
/// # Errors
///
/// That of the first location, in this order, whose error ends the reading; it names
/// the file (IO-44). It is given as soon as every file
/// before it was read: none after it is started once it is known, and none
/// is waited for. The reads of those are given up: a request that is queued
/// never starts, and one in flight ends by itself, or with the run when it is
/// cancelled (EN-43), and what it brings is dropped (IO-11). When the run is
/// cancelled, [`Error::Cancelled`] at once, unless a file before the first
/// that was cancelled had failed. A reader that panics gives
/// [`Error::HeaderPanicked`], in the turn of its file.
pub(super) fn read_all(
    sources: &ByteSources,
    locations: &[&Location],
    reading: Reading,
    accept: &dyn Fn(usize, &SourceHeader) -> Result<(), Error>,
) -> Result<Vec<Read>, Error> {
    let Reading {
        records,
        stops,
        gives_up,
    } = reading;
    let accepted = |index: usize, header: Read| -> Read {
        let header = header?;
        accept(index, &header)?;
        Ok(header)
    };
    // Opening a remote file asks for nothing yet; local ones are opened in
    // their turn, or thousands would be open at once.
    let mut results: Vec<Option<Read>> = Vec::new();
    results.resize_with(locations.len(), || None);
    let mut jobs = HashMap::new();
    // Without those that are refused here, which say nothing of their server.
    let mut files = Vec::new();
    for (index, location) in locations.iter().enumerate() {
        let Some(server) = Server::of(location) else {
            continue;
        };
        match open(sources, location) {
            Ok(source) => {
                jobs.insert(index, source);
                files.push((index, server));
            }
            Err(error) => {
                let stop = stops(&error);
                results[index] = Some(Err(error));
                if stop {
                    break;
                }
            }
        }
    }
    let turns = Arc::new(Turns::new(&files, gives_up));
    let jobs = Arc::new(jobs);
    let one_by_one = |results: Vec<Option<Read>>| {
        let one = |(index, known): (usize, Option<Read>)| {
            let location = locations[index];
            let header = if let Some(known) = known {
                known
            } else if !location.is_remote() {
                open(sources, location).and_then(|source| read(&source, records))
            } else if turns.take_in_order(index) {
                let header = read(&jobs[&index], records);
                turns.settle(index, told(&jobs[&index], &header));
                header
            } else {
                // Every file before it was settled, and it was not freed.
                Err(not_asked(location, &turns, index))
            };
            or_stop(accepted(index, header), stops)
        };
        results.into_iter().enumerate().map(one).collect()
    };
    let threads = jobs.len().min(sources.requests_at_once());
    if threads <= 1 {
        return one_by_one(results);
    }
    let (sender, receiver) = mpsc::channel();
    let mut readers = 0;
    // The threads are not joined: what they borrow would keep this from
    // returning while a file that no longer matters answers late.
    for _ in 0..threads {
        let (jobs, turns, sender) = (Arc::clone(&jobs), Arc::clone(&turns), sender.clone());
        let work = move || {
            while let Some(index) = turns.take() {
                let source = &jobs[&index];
                let header = read_in_turn(source, records, (&turns, index));
                // Said here: the calling thread may be reading a local file.
                if header.as_ref().is_err_and(stops) {
                    turns.fail(index);
                }
                let given_up = turns.settle(index, told(source, &header));
                let not_asked = given_up.into_iter().map(|index| {
                    (
                        index,
                        Err(not_asked(jobs[&index].location(), &turns, index)),
                    )
                });
                for answer in std::iter::once((index, header)).chain(not_asked) {
                    // Nobody listens once an error was given.
                    if sender.send(answer).is_err() {
                        return;
                    }
                }
            }
        };
        let spawned = sources.threads().spawn("lasrust-headers", work);
        readers += usize::from(spawned.is_ok());
    }
    drop(sender);
    if readers == 0 {
        // The system refuses threads: one after the other.
        return one_by_one(results);
    }
    let mut headers = Vec::with_capacity(locations.len());
    for index in 0..locations.len() {
        while results[index].is_none() {
            if !locations[index].is_remote() {
                let source = open(sources, locations[index]);
                let header = source.and_then(|source| read(&source, records));
                results[index] = Some(accepted(index, header));
                break;
            }
            // Every file up to the first known to have failed is taken by a
            // thread, which sends what it read, or that it panicked; or it is
            // given up by one, which says so.
            let (read, header) = receiver.recv().expect("each file is answered");
            let header = accepted(read, header);
            // One that is not accepted, which its thread does not know.
            if header.as_ref().is_err_and(stops) {
                turns.fail(read);
            }
            results[read] = Some(header);
        }
        if let Some(header) = results[index].take() {
            let header = or_stop(header, stops);
            if header.is_err() {
                // A local file, or one that could not be opened.
                turns.fail(index);
            }
            headers.push(header?);
        }
    }
    Ok(headers)
}

/// What was read, or the error that ends the reading of the others.
fn or_stop(header: Read, stops: fn(&Error) -> bool) -> Result<Read, Error> {
    match header {
        Err(error) if stops(&error) => Err(error),
        header => Ok(header),
    }
}

/// What a file that was asked for tells of its server. A request that still
/// fails after all its retries says nothing of the file and counts against the
/// server (D168, D186, D187); what is not retried ends the row, unless no server
/// answered at all, as when TLS is not agreed on.
///
/// Every kind of failure is named here, so that a new one is decided (IO-45).
fn told(source: &Arc<dyn ByteSource>, header: &Read) -> Told {
    let failure = match header {
        Ok(_) => return Told::Read,
        Err(Error::Request { failure, .. }) => failure,
        Err(_) => return Told::Answered,
    };
    let LastRequest { reached, led_on } = last_request(source);
    let how = match (failure, reached) {
        (Failure::Throttled | Failure::TransientStatus, _) => How::Overloaded,
        (
            Failure::Timeout
            | Failure::ConnectionLost
            | Failure::ConnectFailed
            | Failure::Empty
            | Failure::Final,
            Reached::NoAnswer,
        ) => How::Silent,
        (
            Failure::Timeout | Failure::ConnectionLost | Failure::ConnectFailed | Failure::Empty,
            Reached::Answer,
        ) => How::Unfinished,
        // The servers answered, each with its own version.
        (Failure::Versions, _) => return Told::Answered,
        // Of this machine, or of lasrust.
        (
            Failure::Timeout | Failure::ConnectionLost | Failure::ConnectFailed | Failure::Empty,
            Reached::Nobody,
        )
        | (Failure::Final, Reached::Answer | Reached::Nobody)
        | (Failure::NotFound | Failure::Refused | Failure::TooLong | Failure::Access, _) => {
            return Told::Answered;
        }
    };
    Told::Failed { how, led_on }
}

/// The error of a file whose server was given up.
fn not_asked(location: &Location, turns: &Turns, index: usize) -> Error {
    let row = turns.given_up_for(index);
    Error::ServerGivenUp {
        location: Box::new(location.clone()),
        server: Server::of(location).map_or_else(String::new, |server| server.name()),
        files: SILENT_FILES,
        how: row.how,
        redirected: row.led_on,
    }
}

/// Opens a location as a source of bytes.
pub(super) fn open(
    sources: &ByteSources,
    location: &Location,
) -> Result<Arc<dyn ByteSource>, Error> {
    if let Location::Local(path) = location {
        regular(path)?;
    }
    sources.open(location)
}

/// Reads the header of a file, keeps what the catalog needs, and lets go of
/// the rest. A panic is an error that names the file ([`guarded`]).
fn read(source: &Arc<dyn ByteSource>, records: bool) -> Result<SourceHeader, Error> {
    read_in_turn(source, records, (&Arc::new(Turns::new(&[], false)), 0))
}

/// [`read`], for the file at this index of `turns`: given up, with
/// [`Error::Cancelled`], once a file
/// before it failed with an error that ends the reading.
fn read_in_turn(
    source: &Arc<dyn ByteSource>,
    records: bool,
    (turns, index): (&Arc<Turns>, usize),
) -> Result<SourceHeader, Error> {
    guarded(source.location(), || {
        let file = LasFile::open(Arc::new(AsMetadata {
            source: Arc::clone(source),
            turns: Arc::clone(turns),
            index,
        }))?;
        let mut header = SourceHeader::of(&file, records)?;
        header.object = version(source);
        Ok(header)
    })
}

/// A source whose every read is one of metadata (IO-13): the catalog reads no
/// point, and [`LasFile`] reads through the calls that count as point data.
///
/// The scheduler keeps nothing of what it reads (IO-11, D74). Kept for the
/// run, the first 64 KiB of each of 10,000 files would hold 655 MB; and kept
/// until a file is read, the windows of its extended records, up to
/// [`MAX_EVLRS`](crate::las::MAX_EVLRS) of 64 KiB.
#[derive(Debug)]
struct AsMetadata {
    source: Arc<dyn ByteSource>,
    turns: Arc<Turns>,
    index: usize,
}

impl AsMetadata {
    fn read_asked(&self, asked: Asked) -> Result<Vec<u8>, Error> {
        let bytes = read_metadata_until(&self.source, asked, &self.turns.needed, self.index);
        forget_metadata(&self.source);
        bytes
    }
}

impl ByteSource for AsMetadata {
    fn location(&self) -> &Location {
        self.source.location()
    }

    fn length(&self) -> Option<u64> {
        self.source.length()
    }

    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.read_asked(Asked::Range(range))
    }

    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.read_asked(Asked::Whole { most })
    }

    fn max_unit_bytes(&self) -> u64 {
        self.source.max_unit_bytes()
    }
}

/// Refuses what is not a regular file: opening a named pipe that the files of
/// a VPC may name would wait for ever (EN-42).
pub(super) fn regular(path: &LocalPath) -> Result<Metadata, Error> {
    let error = |error| Error::File {
        path: path.given().to_owned(),
        range: None,
        error,
    };
    let metadata = std::fs::metadata(path.on_disk()).map_err(error)?;
    if metadata.is_file() {
        return Ok(metadata);
    }
    Err(error(io::Error::new(
        io::ErrorKind::InvalidInput,
        "it is not a regular file",
    )))
}

/// What tells a file from another, whatever the names it is reached by.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(super) enum Identity<'a> {
    /// The device and the number of the file on it: two spellings of a path,
    /// links and hard links are one file.
    #[cfg(unix)]
    Node(u64, u64),
    /// The path with its links followed: two hard links are two files.
    #[cfg(not(unix))]
    Path(std::path::PathBuf),
    /// A remote object is its location, its query string included.
    Remote(&'a Location),
}

/// Asks the file system what file a location is, without opening it.
///
/// # Errors
///
/// A local file that does not exist or is not a regular file.
pub(super) fn identity(location: &Location) -> Result<Identity<'_>, Error> {
    let Location::Local(path) = location else {
        return Ok(Identity::Remote(location));
    };
    let metadata = regular(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(Identity::Node(metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        let path = path.on_disk().canonicalize().map_err(|error| Error::File {
            path: path.given().to_owned(),
            range: None,
            error,
        })?;
        Ok(Identity::Path(path))
    }
}

/// Whether a LAX file lies beside a file, its extension replaced by `.lax` as
/// LASlib replaces it (`LASindex::read`), and starts as one does. An index
/// is an optimisation: one that cannot be read is no index, as in lasR.
fn has_lax(path: &LocalPath) -> bool {
    let path = path.renamed(|path| path.with_extension("lax"));
    regular(&path).is_ok()
        && LocalFile::open(path.on_disk())
            .and_then(|file| file.read(0..4))
            .is_ok_and(|start| start == b"LASX")
}

/// Whether a LAZ file holds an index itself (IO-71), which starts as one does.
fn holds_lax(file: &LasFile) -> bool {
    let start = file.embedded_lax().ok().flatten().map(|range| range.start);
    start.is_some_and(|at| {
        let start = file.source().read(at..at.saturating_add(4));
        start.is_ok_and(|start| start == b"LASX")
    })
}

#[cfg(all(test, unix, not(miri)))]
mod tests {
    use std::path::Path;

    use super::*;

    /// Two devices may each have a file of one number: both count.
    #[test]
    fn a_file_is_its_device_and_its_number() {
        use std::os::unix::fs::MetadataExt;
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let metadata = std::fs::metadata(&path).unwrap();
        assert_ne!(metadata.dev(), 0);
        assert_eq!(
            identity(&Location::local(path)).unwrap(),
            Identity::Node(metadata.dev(), metadata.ino())
        );
    }
}
