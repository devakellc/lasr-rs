//! The error type of lasrust-io.
//!
//! Messages follow IO-4: a URL is printed without its query string and
//! without credentials, which [`Url`] guarantees for every way it is
//! formatted; a location that could not be parsed is redacted the same way
//! before it is kept. A failed request carries the kind of failure that the
//! retries (IO-9) and the adaptive limit (IO-6) treat differently, and tells
//! a missing object apart (IO-17).

use std::any::Any;
use std::fmt;
use std::io;
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use lasrust_core::attribute::StorageType;

use crate::location::{Location, Url, redact};

/// An error of lasrust-io. Each message names the location, the byte range and
/// the cause, never a query string or a credential (IO-4).
#[non_exhaustive]
pub enum Error {
    /// A location that cannot be parsed (IO-2): an empty string, a URL
    /// without host, an S3 location without bucket or key.
    InvalidLocation {
        /// The location, without query string or credentials.
        location: String,
        /// What is wrong.
        reason: &'static str,
    },
    /// A `/vsi…/` prefix other than `/vsicurl/` and `/vsis3/` (IO-2).
    UnsupportedPrefix {
        /// The prefix, such as `/vsizip/`.
        prefix: String,
    },
    /// A URL whose scheme is not `http`, `https` or `s3` (IO-2).
    UnsupportedScheme {
        /// The scheme, such as `gs`.
        scheme: String,
    },
    /// A remote location in a build without the feature `remote` (AR-4).
    NoNetwork {
        /// The location.
        location: String,
    },
    /// An S3 setup that lasrust does not support (IO-20): refused by name,
    /// where an unsigned request would fail without saying why.
    S3Unsupported {
        /// The setup, such as `an AWS profile that sets role_arn`.
        setup: String,
        /// What to do instead.
        instead: &'static str,
    },
    /// An S3 setup that cannot be used (IO-19, IO-21): a variable or a shared
    /// file that holds something else than it should, a credential endpoint
    /// that gives no credentials. Nothing of what they hold is kept.
    S3Setup {
        /// The variable, the file or the endpoint.
        place: String,
        /// What is wrong.
        reason: String,
        /// Whether it is the failure of an endpoint that may work again a
        /// moment later. The credential chain asks it again
        /// `s3::RETRY_AFTER` after the failure, not before.
        transient: bool,
    },
    /// A local file that cannot be opened or read.
    File {
        /// The path.
        path: PathBuf,
        /// The bytes being read, or `None` when opening.
        range: Option<Range<u64>>,
        /// The cause.
        error: io::Error,
    },
    /// A file found by listing a directory that cannot be opened, such as a
    /// link to nothing. Its name is one of the file system and no URL: the
    /// message gives it whole, where that of [`File`](Self::File) may leave out
    /// what could be a secret.
    Listed {
        /// The path.
        path: PathBuf,
        /// The cause.
        error: io::Error,
    },
    /// A remote request that failed.
    Request {
        /// The URL asked for, boxed to keep the error small.
        url: Box<Url>,
        /// The bytes asked for, or `None` for the whole object.
        range: Option<Range<u64>>,
        /// The kind of failure.
        failure: Failure,
        /// What happened, in words that hold no query string or credential.
        cause: String,
    },
    /// A certificate bundle named by `SSL_CERT_FILE` or `AWS_CA_BUNDLE` that
    /// cannot be read (IO-16).
    Bundle {
        /// The variable that names it.
        variable: &'static str,
        /// The path it gives.
        path: PathBuf,
        /// What is wrong.
        reason: String,
    },
    /// A proxy variable whose value is not a usable proxy (IO-16). The value
    /// is not kept: it may hold credentials.
    Proxy {
        /// The variable, such as `HTTPS_PROXY`.
        variable: &'static str,
        /// What is wrong.
        reason: &'static str,
    },
    /// A LAS or LAZ file that cannot be read safely (IO-24): a field that
    /// contradicts the file or another field, a record or a point record
    /// that runs past what the file holds.
    InvalidLas {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// The byte of the file where the fault was found, when one is.
        offset: Option<u64>,
        /// What was found and what was expected.
        reason: String,
    },
    /// A LAS or LAZ file in a form that lasrust does not read: LAS 1.5
    /// (IO-22, D14), a version other than 1.0 to 1.4, a point format above
    /// 10, a LAZ compressor or item version that `laz` does not decode.
    UnsupportedLas {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// What is not supported.
        reason: String,
    },
    /// A COPC file whose hierarchy contradicts itself or the file (IO-34): how
    /// many points a query would miss, and which, cannot be told. It is found
    /// before any point is read. It concerns the file and not one node: it is
    /// never a missing unit, whatever a run allows (IO-17). A local file is read
    /// as the LAZ file it is instead, with a warning, a remote one refused
    /// (D84): the planner tells by this kind.
    CopcHierarchy {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// The byte of the file where the fault was found.
        offset: u64,
        /// What was found and what was expected.
        reason: String,
    },
    /// A COPC file of which a node holds points that do not lie where the
    /// hierarchy says, once a query left out other nodes on its word: points of
    /// its region may be missing (IO-34, D86). What was read before may be short
    /// too, so that the run ends ([`concerns_run`](Self::concerns_run), D161),
    /// for a local file as for a remote one, and no node is left out for it
    /// (IO-17). Also a node read with a selection that moves the points farther
    /// than the one it was selected for, for the same reason: nodes with points
    /// of the region may have been left out.
    CopcPlaces {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// The node, and what was found.
        reason: String,
    },
    /// A COPC file whose hierarchy takes more bytes than are read (IO-34, D87).
    /// It may be sound. The planner treats the file as one whose hierarchy is
    /// damaged ([`CopcHierarchy`](Self::CopcHierarchy), D84), and it is no
    /// missing unit either.
    CopcTooLarge {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// Its size, and what is read at most.
        reason: String,
    },
    /// A unit that must be held whole and is longer, on the word of its file,
    /// than a run may hold
    /// ([`SchedulerSettings::max_unit_bytes`](crate::SchedulerSettings::max_unit_bytes),
    /// EN-42): a node of a COPC file, of which nothing was read, or a LAZ chunk
    /// in layers, of which nothing was decoded. The file may be sound, and what a run
    /// reads must not depend on the memory that it has, so that the unit is not
    /// left out and the run ends ([`concerns_run`](Self::concerns_run)).
    UnitTooLarge {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// The unit, as `the node 3-1-0-2` or `the chunk of 50000 points`.
        unit: String,
        /// Its bytes in the file, as the file says.
        bytes: Range<u64>,
        /// The longest unit that is read.
        most: u64,
    },
    /// A chunk table that counts more chunks than may be listed (EN-42), an
    /// error of the run as [`UnitTooLarge`](Self::UnitTooLarge) is.
    ChunksTooMany {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// The chunks it counts.
        chunks: u32,
        /// The bytes that their list takes.
        needed: u64,
        /// The most that it may take.
        most: u64,
    },
    /// A coordinate of a source that does not fit in the 32-bit stored
    /// integers of the scale and offset it is read into (DM-14).
    Coordinate {
        /// The source, as its location prints it (IO-4).
        location: String,
        /// `X`, `Y` or `Z`.
        axis: &'static str,
        /// The coordinate.
        coordinate: f64,
        /// The scale it is read into.
        scale: f64,
        /// The offset it is read into.
        offset: f64,
    },
    /// An extra-bytes attribute of a source that does not fit that of the
    /// first source of its chunk or of a merged file, which decides what the
    /// points have (DM-9, D179, D184, D185): known from the headers, before a
    /// point is read.
    AttributeMisfit {
        /// The source, as its location prints it (IO-4).
        location: String,
        /// The first source.
        first: String,
        /// The attribute, as the source names it.
        attribute: String,
        /// Why it does not fit.
        reason: String,
    },
    /// A value of a built-in attribute that does not fit where the first
    /// source of its chunk stores that attribute (DM-9).
    AttributeValue {
        /// The source, as its location prints it (IO-4).
        location: String,
        /// The attribute.
        attribute: String,
        /// The value, `offset + scale × stored`, as the source gives it.
        value: f64,
        /// How the chunk stores the attribute.
        storage: StorageType,
        /// With this scale.
        scale: f64,
        /// And this offset.
        offset: f64,
    },
    /// Points given to a conversion that was made for others (DM-9): a fault
    /// of the caller, not of the source.
    OtherPoints {
        /// The source of the conversion, as its location prints it (IO-4).
        location: String,
        /// What differs.
        reason: String,
    },
    /// Point records asked for beyond those of a file: a fault of the
    /// caller, not of the file.
    PointRange {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// The records asked for, from 0.
        range: Range<u64>,
        /// The number of point records of the file.
        count: u64,
    },
    /// An `ept.json` or a hierarchy file of an EPT dataset that cannot be
    /// read (IO-37 to IO-39).
    InvalidEpt {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// What is wrong.
        reason: String,
    },
    /// A tile of an EPT dataset whose points do not lie where the hierarchy
    /// says, read for a query that left out other tiles on its word: points
    /// of its region may be missing (IO-40). Not a unit that may be left out
    /// (IO-17).
    EptPlaces {
        /// The tile, as its location prints it (IO-4).
        location: String,
        /// What was found.
        reason: String,
    },
    /// An EPT dataset whose hierarchy lists more nodes than are read (IO-39,
    /// D147). It may be sound. It is the dataset that cannot be read, not one
    /// of its pages, so that no unit is left out for it, and the run ends
    /// (D159): of a remote dataset it can be found after some chunks were made.
    EptTooLarge {
        /// The `ept.json`, as its location prints it (IO-4).
        location: String,
        /// Its size, and what is read at most.
        reason: String,
    },
    /// What a server sent, with success, in place of a LAS or LAZ file, of a
    /// tile or of a hierarchy page of an EPT dataset, and that is none at all:
    /// a sign-in page once a session has expired, for one, or nothing. It
    /// leaves open whether the data is there, so that no unit is left out for
    /// it and the run ends (IO-17, D163, D165, D171, D172). It has not ended
    /// when this is given ([`Error::ended_run`]): `lasrust info` names the file
    /// and goes on. A file of this machine never gives it.
    NotTheFile {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// What came, without any of it, and what that may mean.
        reason: String,
    },
    /// An EPT dataset in a form that lasrust does not read (IO-37): tiles
    /// that are not `laszip`, a hierarchy that is not `json`.
    UnsupportedEpt {
        /// The `ept.json`, as its location prints it (IO-4).
        location: String,
        /// What is not supported.
        reason: String,
    },
    /// A LAS or LAZ file that cannot be written as it is asked for (IO-25,
    /// IO-26, DM-38).
    LasNotWritten {
        /// The file to write, as its location prints it (IO-4).
        location: String,
        /// Why.
        reason: String,
    },
    /// A GeoTIFF file that contradicts itself, or a strip or tile of it that is
    /// damaged (IO-59).
    InvalidRaster {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// What was found and what was expected.
        reason: String,
    },
    /// A GeoTIFF file in a form that lasrust does not read (IO-59), or without
    /// the band that is asked for.
    UnsupportedRaster {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// What is not supported.
        reason: String,
    },
    /// A raster that cannot be written as it is asked for (IO-55, IO-58).
    RasterNotWritten {
        /// The file to write, as its location prints it (IO-4).
        location: String,
        /// Why.
        reason: String,
    },
    /// A vector file that cannot be written as it is asked for (IO-61, IO-62).
    VectorNotWritten {
        /// The file to write, as its location prints it (IO-4).
        location: String,
        /// Why.
        reason: String,
    },
    /// A value of a point that its field of a LAS or LAZ file cannot hold
    /// (IO-25, V39, V55).
    PointValue {
        /// The file to write, as its location prints it (IO-4).
        location: String,
        /// The attribute.
        attribute: String,
        /// Its value, `offset + scale × stored`.
        value: f64,
        /// The point format of the file.
        format: u8,
    },
    /// An output that cannot be written.
    Output {
        /// The file to write, as its location prints it (IO-4).
        location: String,
        /// The cause.
        error: io::Error,
    },
    /// A file that cannot hold its spatial index inside (IO-71).
    IndexNotEmbedded {
        /// The file.
        location: String,
        /// Why.
        reason: String,
    },
    /// A point that does not lie where the spatial index of its file says:
    /// the index was made for other points, and what it selects may miss
    /// some, in chunks that are done too: it ends the run (IO-48, D191).
    IndexMismatch {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// The record of the point, from 0.
        record: u64,
        /// Its X.
        x: f64,
        /// Its Y.
        y: f64,
        /// Whether the index is inside the file and not beside it.
        is_inside: bool,
    },
    /// The inputs of a run make no catalog (IO-43): kinds that do not mix,
    /// nothing to read, or what no catalog can hold.
    Catalog {
        /// What is wrong.
        reason: String,
    },
    /// Two sources of a run that are one file, whose points would count
    /// twice (IO-43, D73).
    SameFile {
        /// The first, as its location prints it (IO-4).
        first: String,
        /// The second.
        second: String,
    },
    /// An input that is neither a directory nor a file of a known type
    /// (IO-43).
    UnknownInput {
        /// The input, as its location prints it (IO-4).
        location: String,
    },
    /// A remote input whose name, the end of its path as it is written, is
    /// not that of a file of a known type: a directory's, for one, which
    /// cannot be listed (IO-43).
    UnknownRemoteInput {
        /// The input, as its location prints it (IO-4).
        location: String,
    },
    /// A file that a remote VPC lists is not there, and the VPC was
    /// redirected: its hrefs resolve against the URL given, not the one that
    /// answered (IO-41, D105).
    RedirectedVpc {
        /// The VPC, as its location prints it (IO-4).
        vpc: String,
        /// The error of the file.
        error: Box<Error>,
    },
    /// A `.vpc` file that cannot be read (IO-46).
    InvalidVpc {
        /// The file, as its location prints it (IO-4).
        location: String,
        /// The feature at fault, counted from 1, when it is one.
        feature: Option<u64>,
        /// What is wrong.
        reason: String,
    },
    /// A remote read that did not complete because the I/O scheduler
    /// panicked, a defect of lasrust, which cancelled the run (EN-43, D130).
    /// It says nothing of the object: see [`Error::ended_run`].
    SchedulerPanicked {
        /// The URL being read, boxed to keep the error small.
        url: Box<Url>,
        /// The bytes asked for, or `None` for the whole object.
        range: Option<Range<u64>>,
        /// The message of the panic, cut when it is long.
        message: String,
    },
    /// The reader of the header of a file for a catalog, or of what opens an
    /// EPT dataset, panicked, a defect of lasrust. It names the file and says
    /// nothing of it: nothing is left out for it ([`Error::concerns_run`]). A
    /// run ends with it, though its I/O is not cancelled (EN-43); a catalog that
    /// goes on past files that cannot be read goes on past this one (D173).
    HeaderPanicked {
        /// The file whose header was read, boxed to keep the error small.
        location: Box<Location>,
        /// The message of the panic, when it is a text of the code.
        message: String,
    },
    /// A remote file that was not asked for, because its server failed, in a
    /// way that says nothing of the file, for as many files as give it up, and
    /// had given none: only a catalog that goes on past files that cannot be
    /// read gives a server up (D168, D186, D187). It says nothing of the file.
    ServerGivenUp {
        /// The file, boxed to keep the error small.
        location: Box<Location>,
        /// The server, as messages name it.
        server: String,
        /// The files in a row for which it failed.
        files: usize,
        /// How it failed for them.
        how: ServerFailures,
        /// Whether it redirected some of them to a server that failed so
        /// (D170).
        redirected: bool,
    },
    /// A remote read that did not complete because the run was cancelled
    /// (EN-43, EN-45). It says nothing of the object: see
    /// [`Error::ended_run`]. Inside this crate it also ends a read that another
    /// thread gave up while the run goes on (`Cutoff`, IO-11): whoever gave it
    /// up has another error to tell, and no caller of the crate sees this one.
    Cancelled {
        /// The URL being read, boxed to keep the error small.
        url: Box<Url>,
        /// The bytes asked for, or `None` for the whole object.
        range: Option<Range<u64>>,
    },
}

/// The kind of failure of a request, as the retries (IO-9) and the adaptive
/// limit of requests in flight (IO-6) need to know it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Failure {
    /// A throttling answer, 429 or 503, but for a 503 with one of the two codes
    /// of S3 that are a [`TransientStatus`](Self::TransientStatus).
    Throttled,
    /// A timeout of IO-8: name resolution, connection, an idle read or
    /// write, headers that did not arrive in time, or an answer whose bytes
    /// came from the network slower than the minimum rate (D33).
    Timeout,
    /// The connection was reset or closed before the answer was complete,
    /// a truncated body included.
    ConnectionLost,
    /// No connection could be opened: the name of the host could not be
    /// resolved, the connection was refused or the host is unreachable, or a
    /// proxy could not open the tunnel (500, 502, 503 or 504) or closed the
    /// connection without answering.
    ConnectFailed,
    /// Another transient status: 408, 500, 502 or 504, and any with which S3
    /// gives the code `RequestTimeout` or `OperationAborted`.
    TransientStatus,
    /// An answer of status 200 with no byte, in place of an object that is
    /// never empty: a tile or a hierarchy page of an EPT dataset (D176).
    Empty,
    /// The servers of the object give different versions of it, and the first
    /// bytes of the one that the answer is of did not come (IO-1): they may agree
    /// in a moment, or another one may answer.
    Versions,
    /// The object does not exist: 404 or 410 (IO-17).
    NotFound,
    /// The object is not given to whoever asks: 403 for a link without a query
    /// string (D154), and what S3 says of an object that is archived or whose
    /// name cannot be one (IO-17). S3 answers 403 for a key that is not there,
    /// too.
    Refused,
    /// The object is longer than the most bytes that its reader takes of a
    /// whole object (IO-15).
    TooLong,
    /// S3 refused the access of the run and not the object asked for: the
    /// credentials, their account, the clock of this machine, the bucket or
    /// how requests are made ([`Error::concerns_run`], IO-17).
    Access,
    /// Any other failure: another status, 400 and 401 among them, 403 for a
    /// link with a query string (D154), 416 for a range that is not shown to
    /// be past the end of the object, a TLS or certificate error, a proxy
    /// that refuses the tunnel (4xx), an answer that breaks HTTP or
    /// the rules of IO-15, among them one that sends too much beyond its
    /// body, an object whose length changed while it was read, a panic in the
    /// attempt, which is a defect of lasrust.
    Final,
}

/// How a server failed for the files for which it is given up
/// ([`Error::ServerGivenUp`]), each after the retries of its request: one of
/// these for each, so that at least one is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServerFailures {
    /// It did not answer for one of them (D168).
    pub silent: bool,
    /// Its answer for one of them stopped, came too slowly or was cut (D187).
    pub unfinished: bool,
    /// Its answer for one of them said that it is overloaded or failing, by a
    /// status that is retried (IO-9, D186).
    pub overloaded: bool,
}

impl fmt::Display for ServerFailures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let said = [
            (self.silent, "did not answer"),
            (self.unfinished, "did not finish its answer"),
            (
                self.overloaded,
                "answered with a status that says it is overloaded or failing, such as 503",
            ),
        ];
        let said: Vec<&str> = (said.iter())
            .filter_map(|(is_so, text)| is_so.then_some(*text))
            .collect();
        f.write_str(&said.join(", or "))?;
        // The last of several, and the example, end with a comma.
        f.write_str(if said.len() > 1 || self.overloaded {
            ","
        } else {
            ""
        })
    }
}

impl Failure {
    /// Whether IO-9 retries a request that failed this way: connection
    /// errors, timeouts, the statuses 408, 429, 500, 502, 503 and 504, and the
    /// codes `RequestTimeout` and `OperationAborted` of S3 with any status, and
    /// an empty answer in place of what is never empty (D176).
    pub fn is_transient(self) -> bool {
        matches!(
            self,
            Self::Throttled
                | Self::Timeout
                | Self::ConnectionLost
                | Self::ConnectFailed
                | Self::TransientStatus
                | Self::Empty
                | Self::Versions
        )
    }

    /// Whether the failure says something of the object: that it is absent,
    /// may not be read or is too long. Any other leaves open whether it is
    /// there ([`Error::concerns_run`], IO-17, D149).
    fn is_of_the_object(self) -> bool {
        match self {
            Self::NotFound | Self::Refused | Self::TooLong => true,
            Self::Throttled
            | Self::Timeout
            | Self::ConnectionLost
            | Self::ConnectFailed
            | Self::TransientStatus
            | Self::Empty
            | Self::Versions
            | Self::Access
            | Self::Final => false,
        }
    }
}

/// Whether an error of the system, met when a local file was opened or later
/// when it was read, says something of the file: that it is not there, may not
/// be opened, is no regular file, has a name that the system does not take, or
/// is longer than its reader takes. Any other may pass, or is of the machine:
/// no descriptor or memory left, a disk that fails, a network mount that went
/// away, a file that changed while it was read (IO-17, D162). A kind that the
/// standard library does not name is among them.
pub(crate) fn is_of_the_file(error: &io::Error, opening: bool) -> bool {
    use io::ErrorKind as K;
    /// What Windows says of a share or a drive that is away, some of which the
    /// standard library takes for a file that is not found, and of a file that
    /// another program holds: `ERROR_INVALID_DRIVE`,
    /// `ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`, `ERROR_BAD_NETPATH`,
    /// `ERROR_NETWORK_ACCESS_DENIED` and `ERROR_BAD_NET_NAME`.
    const MAY_PASS: [i32; 6] = [15, 32, 33, 53, 65, 67];
    if cfg!(windows)
        && error
            .raw_os_error()
            .is_some_and(|code| MAY_PASS.contains(&code))
    {
        return false;
    }
    match error.kind() {
        // Of lasrust itself (IO-15), before anything is read.
        K::FileTooLarge => true,
        // A name with a zero byte is `InvalidInput`, and so is what lasrust
        // says of a thing that is no regular file.
        K::NotFound
        | K::PermissionDenied
        | K::IsADirectory
        | K::NotADirectory
        | K::InvalidFilename
        | K::InvalidInput => opening,
        _ => false,
    }
}

impl Error {
    /// The kind of failure of a request, `None` for any other error.
    pub fn failure(&self) -> Option<Failure> {
        match self {
            Self::Request { failure, .. } => Some(*failure),
            Self::RedirectedVpc { error, .. } => error.failure(),
            _ => None,
        }
    }

    /// The error again, when it says that an object of a server is not there or is
    /// damaged: whoever asks for the object later has it without a request.
    pub(crate) fn of_object(&self) -> Option<Self> {
        if self.concerns_run() || self.is_transient() {
            return None;
        }
        match self {
            Self::Request {
                url,
                range,
                failure,
                cause,
            } => Some(Self::Request {
                url: url.clone(),
                range: range.clone(),
                failure: *failure,
                cause: cause.clone(),
            }),
            Self::InvalidEpt { location, reason } => Some(Self::InvalidEpt {
                location: location.clone(),
                reason: reason.clone(),
            }),
            _ => None,
        }
    }

    /// Whether the same call may succeed later: a request that IO-9 retries,
    /// or a credential endpoint that did not answer.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Request { failure, .. } => failure.is_transient(),
            Self::S3Setup { transient, .. } => *transient,
            _ => false,
        }
    }

    /// Whether the error says that an object or a file is longer than the most
    /// bytes that its reader takes (IO-15).
    pub fn is_too_long(&self) -> bool {
        match self {
            Self::Request { failure, .. } => *failure == Failure::TooLong,
            Self::File { error, .. } => error.kind() == io::ErrorKind::FileTooLarge,
            _ => false,
        }
    }

    /// The error of an object or a file that is too long, with what its user
    /// can do about it, such as the setting to raise, after its message. Any
    /// other error as it is.
    #[must_use]
    pub fn advising(self, advice: &str) -> Self {
        if !self.is_too_long() {
            return self;
        }
        match self {
            Self::Request {
                url,
                range,
                failure,
                cause,
            } => Self::Request {
                url,
                range,
                failure,
                cause: format!("{cause}; {advice}"),
            },
            Self::File { path, range, error } => Self::File {
                path,
                range,
                error: io::Error::new(error.kind(), format!("{error}; {advice}")),
            },
            other => other,
        }
    }

    /// The same error once more, for another that waits for the same bytes of a
    /// raster. `None` for the kinds that reading one does not give.
    pub(crate) fn once_more(&self) -> Option<Self> {
        Some(match self {
            Self::File { path, range, error } => Self::File {
                path: path.clone(),
                range: range.clone(),
                error: match error.raw_os_error() {
                    Some(code) => io::Error::from_raw_os_error(code),
                    None => io::Error::new(error.kind(), error.to_string()),
                },
            },
            Self::InvalidRaster { location, reason } => Self::InvalidRaster {
                location: location.clone(),
                reason: reason.clone(),
            },
            Self::UnsupportedRaster { location, reason } => Self::UnsupportedRaster {
                location: location.clone(),
                reason: reason.clone(),
            },
            #[cfg(feature = "remote")]
            Self::Request { .. }
            | Self::Cancelled { .. }
            | Self::SchedulerPanicked { .. }
            | Self::S3Setup { .. }
            | Self::S3Unsupported { .. } => crate::scheduler::same_error(self),
            _ => return None,
        })
    }

    /// Whether the run has ended, by a cancel or by a panic of the I/O
    /// scheduler: the read was stopped, and every later remote read ends so
    /// too. Such an error says nothing of what was read. It holds for a read
    /// given up through a `Cutoff` too ([`Error::Cancelled`]), whose run goes
    /// on: its thread drops it and must not end the run by it. Readers that skip
    /// units ask [`concerns_run`](Self::concerns_run), which holds for these
    /// and for more.
    pub fn ended_run(&self) -> bool {
        matches!(
            self,
            Self::Cancelled { .. } | Self::SchedulerPanicked { .. }
        )
    }

    /// Whether the error is of the run and not of what was read: the data may
    /// be there, and a run that left it out would lack it without need. The
    /// run has ended ([`ended_run`](Self::ended_run)); the network or S3 cannot
    /// be used as the run is set up; or a request failed for any reason but
    /// that the object is absent, may not be read or is longer than its reader
    /// takes: a timeout, a lost connection, an overloaded server, all after the
    /// retries, TLS, an answer that breaks HTTP, S3 refusing the credentials
    /// (D145, D149). So is a success that brings something else than the LAS or
    /// LAZ file, the tile or the hierarchy page asked for
    /// ([`NotTheFile`](Self::NotTheFile), D163, D165, D171, D172). A local file
    /// is judged as an object is (D162): one that is not there, may not be
    /// opened, is no regular file or is too long is of what was read, whatever
    /// it holds too, and every other error, such as no descriptor left or a
    /// disk that fails, of the run. So are a panic of a reader of headers, a
    /// defect of lasrust ([`HeaderPanicked`](Self::HeaderPanicked)), and an
    /// error that says that answers given before may be short
    /// ([`EptPlaces`](Self::EptPlaces), D132,
    /// [`CopcPlaces`](Self::CopcPlaces), D161, and
    /// [`IndexMismatch`](Self::IndexMismatch), D191), or that a dataset cannot be
    /// read whole, whatever comes next ([`EptTooLarge`](Self::EptTooLarge),
    /// D159), or that a unit or the list of the units takes more than the run
    /// may hold ([`UnitTooLarge`](Self::UnitTooLarge),
    /// [`ChunksTooMany`](Self::ChunksTooMany), EN-42). A reader that skips
    /// units that cannot be read (IO-17), and an
    /// engine that keeps going after a failed chunk (EN-44), ask this first and
    /// stop with the error, whatever a run allows.
    ///
    /// Every kind of error is named here, so that a new one is decided.
    pub fn concerns_run(&self) -> bool {
        match self {
            Self::Cancelled { .. }
            | Self::SchedulerPanicked { .. }
            | Self::HeaderPanicked { .. }
            | Self::ServerGivenUp { .. }
            | Self::S3Setup { .. }
            | Self::S3Unsupported { .. }
            | Self::NoNetwork { .. }
            | Self::Bundle { .. }
            | Self::Proxy { .. }
            | Self::CopcPlaces { .. }
            | Self::EptPlaces { .. }
            | Self::EptTooLarge { .. }
            | Self::IndexMismatch { .. }
            | Self::UnitTooLarge { .. }
            | Self::ChunksTooMany { .. }
            // A disk that takes nothing fails every later chunk as well (D419).
            | Self::Output { .. }
            | Self::NotTheFile { .. } => true,
            Self::Request { failure, .. } => !failure.is_of_the_object(),
            Self::RedirectedVpc { error, .. } => error.concerns_run(),
            Self::File { range, error, .. } => !is_of_the_file(error, range.is_none()),
            Self::Listed { error, .. } => !is_of_the_file(error, true),
            Self::InvalidLocation { .. }
            | Self::UnsupportedPrefix { .. }
            | Self::UnsupportedScheme { .. }
            | Self::InvalidLas { .. }
            | Self::UnsupportedLas { .. }
            | Self::CopcHierarchy { .. }
            | Self::CopcTooLarge { .. }
            | Self::InvalidEpt { .. }
            | Self::UnsupportedEpt { .. }
            | Self::Coordinate { .. }
            | Self::AttributeMisfit { .. }
            | Self::AttributeValue { .. }
            | Self::OtherPoints { .. }
            | Self::PointRange { .. }
            | Self::LasNotWritten { .. }
            | Self::RasterNotWritten { .. }
            | Self::VectorNotWritten { .. }
            | Self::InvalidRaster { .. }
            | Self::UnsupportedRaster { .. }
            | Self::PointValue { .. }
            | Self::IndexNotEmbedded { .. }
            | Self::Catalog { .. }
            | Self::SameFile { .. }
            | Self::UnknownInput { .. }
            | Self::UnknownRemoteInput { .. }
            | Self::InvalidVpc { .. } => false,
        }
    }

    /// Whether the error says that the object or the file does not exist,
    /// remote or local (IO-17).
    pub fn is_not_found(&self) -> bool {
        match self {
            Self::Request { failure, .. } => *failure == Failure::NotFound,
            Self::RedirectedVpc { error, .. } => error.is_not_found(),
            Self::File { error, .. } | Self::Listed { error, .. } => {
                error.kind() == io::ErrorKind::NotFound
            }
            _ => false,
        }
    }
}

/// The name of a local file that cannot be opened, as messages show it. What a
/// user typed, or a VPC names, may be a URL that lost its scheme, whose
/// signature or password must not be shown (IO-4). A path at which there is
/// something is none: it is not allowed, or is refused by the catalog, whose
/// error has a text of its own, for not being a regular file.
pub(crate) fn shown_path(path: &Path, error: &io::Error) -> String {
    let whole = path.to_string_lossy();
    let is_there = error.kind() == io::ErrorKind::PermissionDenied
        || (error.kind() == io::ErrorKind::InvalidInput && error.get_ref().is_some());
    if is_there {
        whole.into_owned()
    } else {
        redact(&whole)
    }
}

/// Bytes of a request or a read, inclusive as in HTTP: `bytes 0-99`.
struct Bytes<'a>(&'a Option<Range<u64>>);

impl fmt::Display for Bytes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(range) if range.end > range.start => {
                write!(f, "bytes {}-{}", range.start, range.end - 1)
            }
            Some(range) => write!(f, "no bytes at {}", range.start),
            None => write!(f, "the whole object"),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLocation { location, reason } => {
                write!(f, "invalid location '{location}': {reason}")
            }
            Self::UnsupportedPrefix { prefix } => write!(
                f,
                "the prefix {prefix} is not supported: lasrust reads /vsicurl/ and /vsis3/ \
                 locations only"
            ),
            Self::UnsupportedScheme { scheme } => write!(
                f,
                "URLs of the scheme '{scheme}' are not supported: lasrust reads http, https \
                 and s3 locations"
            ),
            Self::NoNetwork { location } => write!(
                f,
                "cannot read {location}: this build of lasrust has no network access (it was \
                 built without the feature `remote`)"
            ),
            Self::S3Unsupported { setup, instead } => {
                write!(f, "lasrust does not support {setup}: {instead}")
            }
            Self::S3Setup { place, reason, .. } => {
                write!(f, "cannot set up S3 access: {place}: {reason}")
            }
            Self::File {
                path,
                range: None,
                error,
            } => {
                let whole = path.to_string_lossy();
                let shown = shown_path(path, error);
                write!(f, "cannot open {shown}: {error}")?;
                if shown != whole {
                    write!(
                        f,
                        " (a part of the name that could be a signature or a password is left \
                         out; a URL starts with https:// or http://)"
                    )?;
                }
                Ok(())
            }
            Self::Listed { path, error } => {
                write!(f, "cannot open {}: {error}", path.display())
            }
            Self::File { path, range, error } => write!(
                f,
                "cannot read {} of {}: {error}",
                Bytes(range),
                path.display()
            ),
            Self::Request {
                url, range, cause, ..
            } => write!(
                f,
                "the request for {} of {url} failed: {cause}",
                Bytes(range)
            ),
            Self::Bundle {
                variable,
                path,
                reason,
            } => write!(
                f,
                "cannot read the certificate bundle {}, named by {variable}: {reason}",
                path.display()
            ),
            Self::Proxy { variable, reason } => {
                write!(f, "the proxy given by {variable} cannot be used: {reason}")
            }
            Self::InvalidLas {
                location,
                offset: Some(offset),
                reason,
            } => write!(f, "cannot read {location}: at byte {offset}, {reason}"),
            Self::InvalidLas {
                location,
                offset: None,
                reason,
            } => write!(f, "cannot read {location}: {reason}"),
            Self::CopcHierarchy {
                location,
                offset,
                reason,
            } => write!(f, "cannot read {location}: at byte {offset}, {reason}"),
            Self::UnsupportedLas { location, reason }
            | Self::CopcPlaces { location, reason }
            | Self::CopcTooLarge { location, reason } => {
                write!(f, "cannot read {location}: {reason}")
            }
            Self::UnitTooLarge {
                location,
                unit,
                bytes,
                most,
            } => write!(
                f,
                "cannot read {location}: {unit}, bytes {}..{}, is {} bytes long, more than the \
                 {most} bytes that a unit may have (max_unit_bytes)",
                bytes.start,
                bytes.end,
                bytes.end.saturating_sub(bytes.start)
            ),
            Self::ChunksTooMany {
                location,
                chunks,
                needed,
                most,
            } => write!(
                f,
                "cannot read {location}: its chunk table counts {chunks} chunks, whose list \
                 takes {needed} bytes, more than the {most} bytes that a unit may have \
                 (max_unit_bytes)"
            ),
            Self::Coordinate {
                location,
                axis,
                coordinate,
                scale,
                offset,
            } => write!(
                f,
                "cannot read {location}: the {axis} coordinate {coordinate} of a point does not \
                 fit in the 32-bit stored integers of the scale {scale} and offset {offset} it is \
                 read into"
            ),
            Self::AttributeMisfit {
                location,
                first,
                attribute,
                reason,
            } => write!(
                f,
                "cannot read {location} together with {first}, the first source, which decides \
                 what the points have: the attribute {attribute} {reason}; put the sources in \
                 another order, or leave one out"
            ),
            Self::AttributeValue {
                location,
                attribute,
                value,
                storage,
                scale,
                offset,
            } => write!(
                f,
                "cannot read {location}: a point has the {attribute} {value}, which does not fit \
                 in the {storage} of scale {scale} and offset {offset} it is read into"
            ),
            Self::OtherPoints { location, reason } => write!(
                f,
                "the points given are not those that the conversion of {location} was made for: \
                 {reason}"
            ),
            Self::PointRange {
                location,
                range,
                count,
            } => write!(
                f,
                "point records {}..{} asked of {location}, which holds {count}",
                range.start, range.end
            ),
            Self::InvalidEpt { location, reason }
            | Self::EptPlaces { location, reason }
            | Self::EptTooLarge { location, reason }
            | Self::NotTheFile { location, reason }
            | Self::UnsupportedEpt { location, reason }
            | Self::InvalidRaster { location, reason }
            | Self::UnsupportedRaster { location, reason } => {
                write!(f, "cannot read {location}: {reason}")
            }
            Self::LasNotWritten { location, reason }
            | Self::RasterNotWritten { location, reason }
            | Self::VectorNotWritten { location, reason } => {
                write!(f, "cannot write {location}: {reason}")
            }
            Self::PointValue {
                location,
                attribute,
                value,
                format,
            } => write!(
                f,
                "cannot write {location}: a point has the {attribute} {value}, which a record of \
                 point format {format} cannot hold"
            ),
            Self::Output { location, error } => write!(f, "cannot write {location}: {error}"),
            Self::IndexNotEmbedded { location, reason } => write!(
                f,
                "{location} cannot hold its spatial index inside: {reason}"
            ),
            Self::IndexMismatch {
                location,
                record,
                x,
                y,
                is_inside,
            } => write!(
                f,
                "the spatial index {}{location} does not fit its points: record {record}, at \
                 {x}, {y}, lies outside the cell the index puts it in; what was read through it \
                 may lack points: {}",
                if *is_inside { "inside " } else { "of " },
                if *is_inside {
                    "write the index again, with the stage `write_lax` and its keys `embedded` \
                     and `overwrite`"
                } else {
                    "delete the `.lax` file beside it, or write it again, with the stage \
                     `write_lax` and its key `overwrite`"
                }
            ),
            Self::Catalog { reason } => write!(f, "cannot build the catalog: {reason}"),
            Self::SameFile { first, second } if first == second => write!(
                f,
                "cannot build the catalog: {first} is given twice, and its points would count \
                 twice"
            ),
            Self::SameFile { first, second } => write!(
                f,
                "cannot build the catalog: {first} and {second} are the same file, and its \
                 points would count twice"
            ),
            Self::UnknownInput { location } => write!(
                f,
                "cannot read {location}: an input is a .las, .laz or .vpc file, a directory or \
                 an ept.json"
            ),
            Self::UnknownRemoteInput { location } => write!(
                f,
                "cannot read {location}: its path does not end in .las, .laz, .vpc or /ept.json, by \
                 which a remote input is told, whatever its query string; if it is a directory, it cannot \
                 be listed: give its files, or a .vpc file that lists them"
            ),
            Self::RedirectedVpc { vpc, error } => write!(
                f,
                "{error}; {vpc}, which lists it, was redirected, and what it lists is looked for \
                 beside the URL given, not beside the one that answered"
            ),
            Self::InvalidVpc {
                location,
                feature: Some(feature),
                reason,
            } => write!(f, "cannot read {location}: feature {feature}: {reason}"),
            Self::InvalidVpc {
                location,
                feature: None,
                reason,
            } => write!(f, "cannot read {location}: {reason}"),
            Self::SchedulerPanicked {
                url,
                range,
                message,
            } => write!(
                f,
                "the read of {} of {url} was stopped: internal error: the I/O scheduler \
                 panicked, which cancelled the run: {message}",
                Bytes(range)
            ),
            Self::HeaderPanicked { location, message } => write!(
                f,
                "{location} was not read: internal error, a defect of lasrust to be reported: \
                 its reader panicked: {message}"
            ),
            Self::ServerGivenUp {
                location,
                server,
                files,
                how,
                redirected,
            } => {
                let or = if *redirected {
                    ", or a server that it redirects to,"
                } else {
                    ""
                };
                write!(
                    f,
                    "{location} was not asked for: {server}{or} {how} for {files} other files in \
                     a row"
                )
            }
            Self::Cancelled { url, range } => write!(
                f,
                "the read of {} of {url} was stopped: the run was cancelled",
                Bytes(range)
            ),
        }
    }
}

/// The message, so that no form of an error shows what the message hides: a path
/// may be a URL that lost its scheme, with its password (IO-4).
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Error({self})")
    }
}

impl std::error::Error for Error {}

/// The most characters of a panic's message that an error repeats: each read
/// that waits gets a copy.
const MAX_PANIC_MESSAGE: usize = 300;

/// The message of a panic, from its payload, cut at [`MAX_PANIC_MESSAGE`].
pub(crate) fn panic_message(payload: &(dyn Any + Send)) -> String {
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message");
    match message.char_indices().nth(MAX_PANIC_MESSAGE) {
        Some((end, _)) => format!("{}…", &message[..end]),
        None => message.to_string(),
    }
}

/// The message of a panic when it is a literal of the code, which a payload of
/// `&'static str` is. One that was made as it ran may repeat a part of a
/// location, with what locations hide (IO-4), a query string or a password, in
/// any form: it is not given, and the place that the panic hook prints finds the
/// defect. The engine asks for the panics of its jobs too (EN-43).
pub fn literal_message(payload: &(dyn Any + Send)) -> String {
    if payload.is::<String>() {
        return "a message that is not shown, as it may hold a part of a location".into();
    }
    panic_message(payload)
}

/// Reads the header of a file for a catalog, the `ept.json` of a dataset and
/// its probe tile among them. A panic, a defect of lasrust, is an error that
/// names the file at `location`, and the thread goes on (EN-43).
pub(crate) fn guarded<T>(
    location: &Location,
    read: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    let read = || {
        #[cfg(test)]
        tests::trap(location);
        read()
    };
    panic::catch_unwind(AssertUnwindSafe(read)).unwrap_or_else(|payload| {
        Err(Error::HeaderPanicked {
            location: Box::new(location.clone()),
            message: literal_message(payload.as_ref()),
        })
    })
}

/// What the readers of files called `panics-told.las` wait for before they
/// panic, by the location of each; one without it panics at once.
#[cfg(test)]
pub(crate) static TOLD: std::sync::Mutex<Vec<(String, std::sync::mpsc::Receiver<()>)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
mod tests {
    use super::*;

    /// The texts stand before "for 3 other files in a row", with a comma after
    /// the last of several and after the example.
    #[test]
    fn how_a_server_failed() {
        let status = "answered with a status that says it is overloaded or failing, such as 503,";
        for (silent, unfinished, overloaded, expected) in [
            (true, false, false, "did not answer".to_owned()),
            (false, true, false, "did not finish its answer".into()),
            (false, false, true, status.into()),
            (
                true,
                true,
                false,
                "did not answer, or did not finish its answer,".into(),
            ),
            (true, false, true, format!("did not answer, or {status}")),
            (
                false,
                true,
                true,
                format!("did not finish its answer, or {status}"),
            ),
            (
                true,
                true,
                true,
                format!("did not answer, or did not finish its answer, or {status}"),
            ),
        ] {
            let how = ServerFailures {
                silent,
                unfinished,
                overloaded,
            };
            assert_eq!(how.to_string(), expected);
        }
    }

    /// Panics for the files of the tests of [`guarded`]: `panics.las`,
    /// `panics-told.las` once [`TOLD`] says so, the tiles below a directory
    /// `panics-tile` and the `ept.json` in a directory `panics-json`.
    pub(super) fn trap(location: &Location) {
        let text = location.to_string();
        let within = |directory: &str, end: &str| text.contains(directory) && text.ends_with(end);
        let told = text.ends_with("panics-told.las");
        let receiver = || {
            let mut all = TOLD.lock().unwrap();
            let at = all.iter().position(|(location, _)| *location == text)?;
            Some(all.swap_remove(at).1)
        };
        if told && let Some(receiver) = receiver() {
            let _ = receiver.recv();
        }
        if told
            || text.ends_with("panics.las")
            || within("panics-tile", ".laz")
            || within("panics-json", "ept.json")
        {
            panic!("a panic of the header reader");
        }
        if text.ends_with("panics-with-its-name.las") {
            panic!("a panic at {location:?}?sig=SECRET");
        }
    }

    /// Neither form of an error shows what a path that may be a URL without its
    /// scheme holds before its `@` or after its `?` (IO-4), alone or in another
    /// error; the others that hold a path say in both forms the same.
    #[test]
    fn no_form_shows_what_a_path_may_hide() {
        let gone = || io::Error::from(io::ErrorKind::NotFound);
        let file = |path: &str, range| Error::File {
            path: path.into(),
            range,
            error: gone(),
        };
        let secret = "user:SECRET@h.example/a.las?sig=SECRET";
        let listed = Error::RedirectedVpc {
            vpc: "http://h.example/a.vpc".into(),
            error: Box::new(file(secret, None)),
        };
        for error in [file(secret, None), listed] {
            for text in [
                error.to_string(),
                format!("{error:?}"),
                format!("{error:#?}"),
            ] {
                assert!(text.contains("h.example/a.las"), "{text}");
                assert!(!text.contains("SECRET"), "{text}");
            }
        }
        let bundle = Error::Bundle {
            variable: "CURL_CA_BUNDLE",
            path: "ca.pem".into(),
            reason: "it is empty".into(),
        };
        let listed = Error::Listed {
            path: "a.las".into(),
            error: gone(),
        };
        for error in [bundle, listed, file("a.las", Some(0..9))] {
            assert_eq!(format!("{error:?}"), format!("Error({error})"));
        }
    }

    #[test]
    fn transient_failures_are_those_of_io9() {
        let transient = [
            Failure::Throttled,
            Failure::Timeout,
            Failure::ConnectionLost,
            Failure::ConnectFailed,
            Failure::TransientStatus,
            Failure::Empty,
            Failure::Versions,
        ];
        for failure in transient {
            assert!(failure.is_transient(), "{failure:?}");
        }
        for failure in [
            Failure::NotFound,
            Failure::Refused,
            Failure::TooLong,
            Failure::Access,
            Failure::Final,
        ] {
            assert!(!failure.is_transient(), "{failure:?}");
        }
    }

    /// Errors of a local file, by kind and by the numbers of the system
    /// (D162): the same kind may be of the file when it is opened, and of the
    /// run when it is read.
    #[test]
    fn a_local_error_is_of_the_file_or_of_the_run() {
        use io::ErrorKind as K;
        let both = |error: fn() -> io::Error| {
            let path = PathBuf::from("a.las");
            let [open, read] = [None, Some(0..9)].map(|range| Error::File {
                path: path.clone(),
                range,
                error: error(),
            });
            let listed = Error::Listed {
                path,
                error: error(),
            };
            assert_eq!(listed.concerns_run(), open.concerns_run(), "{listed}");
            assert!(!open.ended_run() && !read.ended_run());
            (open.concerns_run(), read.concerns_run())
        };
        let of_the_file = (false, true);
        let of_the_run = (true, true);
        assert_eq!(both(|| K::FileTooLarge.into()), (false, false));
        assert_eq!(both(|| K::NotFound.into()), of_the_file);
        assert_eq!(both(|| K::PermissionDenied.into()), of_the_file);
        assert_eq!(both(|| K::IsADirectory.into()), of_the_file);
        assert_eq!(both(|| K::NotADirectory.into()), of_the_file);
        assert_eq!(both(|| K::InvalidFilename.into()), of_the_file);
        assert_eq!(both(|| K::InvalidInput.into()), of_the_file);
        assert_eq!(both(|| K::OutOfMemory.into()), of_the_run);
        assert_eq!(both(|| K::TimedOut.into()), of_the_run);
        assert_eq!(both(|| K::StaleNetworkFileHandle.into()), of_the_run);
        assert_eq!(both(|| K::UnexpectedEof.into()), of_the_run);
        assert_eq!(both(|| K::ResourceBusy.into()), of_the_run);
        assert_eq!(both(|| K::NotConnected.into()), of_the_run);
        assert_eq!(both(|| K::HostUnreachable.into()), of_the_run);
        assert_eq!(both(|| K::NetworkDown.into()), of_the_run);
        assert_eq!(both(|| K::Interrupted.into()), of_the_run);
        assert_eq!(both(|| K::Other.into()), of_the_run);
        assert_eq!(both(|| io::Error::other("x")), of_the_run);
        #[cfg(unix)]
        {
            // ENOENT, EACCES, ENOTDIR, then EIO, ENFILE, EMFILE: the numbers of
            // Linux and of macOS.
            assert_eq!(both(|| io::Error::from_raw_os_error(2)), of_the_file);
            assert_eq!(both(|| io::Error::from_raw_os_error(13)), of_the_file);
            assert_eq!(both(|| io::Error::from_raw_os_error(20)), of_the_file);
            assert_eq!(both(|| io::Error::from_raw_os_error(5)), of_the_run);
            assert_eq!(both(|| io::Error::from_raw_os_error(23)), of_the_run);
            assert_eq!(both(|| io::Error::from_raw_os_error(24)), of_the_run);
        }
        #[cfg(windows)]
        {
            // A file and a path that are not found, access denied; then no
            // handle left, no such drive, a device that is not ready, a file in
            // use, a network path, a share and a connection that are gone.
            assert_eq!(both(|| io::Error::from_raw_os_error(2)), of_the_file);
            assert_eq!(both(|| io::Error::from_raw_os_error(3)), of_the_file);
            assert_eq!(both(|| io::Error::from_raw_os_error(5)), of_the_file);
            assert_eq!(both(|| io::Error::from_raw_os_error(4)), of_the_run);
            assert_eq!(both(|| io::Error::from_raw_os_error(15)), of_the_run);
            assert_eq!(both(|| io::Error::from_raw_os_error(21)), of_the_run);
            assert_eq!(both(|| io::Error::from_raw_os_error(32)), of_the_run);
            assert_eq!(both(|| io::Error::from_raw_os_error(53)), of_the_run);
            assert_eq!(both(|| io::Error::from_raw_os_error(64)), of_the_run);
            assert_eq!(both(|| io::Error::from_raw_os_error(67)), of_the_run);
        }
    }

    /// Each kind of failure of a request is of the object or of the run, as
    /// the table of IO-17 says (D145, D149), and so are the errors that say
    /// that the run has ended (D130).
    #[test]
    fn each_failure_is_of_the_object_or_of_the_run() {
        let url = || Box::new(Url::parse("http://host/a").unwrap());
        for (failure, run) in [
            (Failure::NotFound, false),
            (Failure::Refused, false),
            (Failure::TooLong, false),
            (Failure::Throttled, true),
            (Failure::Timeout, true),
            (Failure::ConnectionLost, true),
            (Failure::ConnectFailed, true),
            (Failure::TransientStatus, true),
            (Failure::Empty, true),
            (Failure::Versions, true),
            (Failure::Access, true),
            (Failure::Final, true),
        ] {
            let error = Error::Request {
                url: url(),
                range: None,
                failure,
                cause: "x".into(),
            };
            assert_eq!(error.concerns_run(), run, "{failure:?}");
            assert!(!error.ended_run(), "{failure:?}");
        }
        for error in [
            Error::Cancelled {
                url: url(),
                range: None,
            },
            Error::SchedulerPanicked {
                url: url(),
                range: None,
                message: "x".into(),
            },
        ] {
            assert!(error.concerns_run() && error.ended_run(), "{error:?}");
        }
        let damaged = Error::InvalidLas {
            location: "x".into(),
            offset: None,
            reason: "x".into(),
        };
        assert!(!damaged.concerns_run());
        // What cannot be written is no matter of one source (D419).
        let output = Error::Output {
            location: "x".into(),
            error: io::Error::from(io::ErrorKind::StorageFull),
        };
        assert!(output.concerns_run());
    }

    /// An error of how the run is set up is of no unit (IO-17, D145).
    #[test]
    fn what_no_unit_is_at_fault_for_concerns_the_run() {
        let text = || "x".to_string();
        for error in [
            Error::S3Setup {
                place: text(),
                reason: text(),
                transient: true,
            },
            Error::S3Unsupported {
                setup: text(),
                instead: "x",
            },
            Error::NoNetwork { location: text() },
            Error::Bundle {
                variable: "SSL_CERT_FILE",
                path: "x".into(),
                reason: text(),
            },
            Error::Proxy {
                variable: "HTTPS_PROXY",
                reason: "x",
            },
            Error::EptPlaces {
                location: text(),
                reason: text(),
            },
            Error::CopcPlaces {
                location: text(),
                reason: text(),
            },
            Error::EptTooLarge {
                location: text(),
                reason: text(),
            },
            Error::UnitTooLarge {
                location: text(),
                unit: text(),
                bytes: 0..2,
                most: 1,
            },
            Error::ChunksTooMany {
                location: text(),
                chunks: 2,
                needed: 160,
                most: 1,
            },
            Error::NotTheFile {
                location: text(),
                reason: text(),
            },
            Error::HeaderPanicked {
                location: Box::new(Location::local("x")),
                message: text(),
            },
            Error::RedirectedVpc {
                vpc: text(),
                error: Box::new(Error::NoNetwork { location: text() }),
            },
        ] {
            assert!(error.concerns_run() && !error.ended_run(), "{error:?}");
        }
        let missing = Error::File {
            path: "x".into(),
            range: None,
            error: io::ErrorKind::NotFound.into(),
        };
        assert!(!missing.concerns_run());
        // The hierarchy of a COPC file is read whole before any of its points:
        // no chunk was made of it when one of these is found (D84, D87).
        for copc in [
            Error::CopcTooLarge {
                location: text(),
                reason: text(),
            },
            Error::CopcHierarchy {
                location: text(),
                offset: 0,
                reason: text(),
            },
        ] {
            assert!(!copc.concerns_run(), "{copc:?}");
        }
        let redirected = Error::RedirectedVpc {
            vpc: text(),
            error: Box::new(missing),
        };
        assert!(!redirected.concerns_run());
    }

    #[test]
    fn messages_name_the_location_and_the_range() {
        let file = Error::File {
            path: PathBuf::from("data").join("a.las"),
            range: Some(100..200),
            error: io::Error::from(io::ErrorKind::UnexpectedEof),
        };
        let message = file.to_string();
        assert!(message.contains("bytes 100-199 of data"), "{message}");
        assert!(message.contains("a.las"), "{message}");
        let open = Error::File {
            path: PathBuf::from("a.las"),
            range: None,
            error: io::Error::from(io::ErrorKind::NotFound),
        };
        assert!(open.to_string().starts_with("cannot open a.las: "));
        assert!(open.is_not_found());
        let prefix = Error::UnsupportedPrefix {
            prefix: "/vsizip/".into(),
        };
        assert!(prefix.to_string().contains("/vsizip/"));
        assert_eq!(prefix.failure(), None);
        assert!(!prefix.is_not_found());
    }
}
