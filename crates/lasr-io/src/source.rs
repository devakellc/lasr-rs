//! Byte sources (IO-1): what every reader reads from, whether the bytes are
//! in a local file or behind a URL. Local files are read with positional
//! reads on the calling thread (IO-5); remote objects through the I/O
//! scheduler of the run (section 5.2).

use std::any::Any;
use std::fmt;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::batch::Asked;
#[cfg(feature = "remote")]
use crate::batch::ReadKind;
use crate::counters::IoCounts;
use crate::cutoff::Cutoff;
use crate::env::Environment;
use crate::error::Error;
use crate::location::{LocalPath, Location};
use crate::open_files::{OPEN_FILES, OpenFiles, SharedFile};
use crate::settings::{HttpSettings, SchedulerSettings};
use crate::threads::Threads;

/// An object that answers "read this range" (IO-1). Readers work on byte
/// sources only and never assume a file system. A source is shared by the
/// threads that read it.
///
/// A read returns the bytes of the range that lie in the object: a range
/// that runs past the end gives the bytes up to the end, and one that starts
/// at or after the end gives none. A reader that needs a number of bytes
/// checks that it got them, and names what is missing in its own terms.
///
/// [`ByteSource::read`] and [`ByteSource::read_all`] read point data;
/// [`ByteSource::read_metadata`] reads metadata, which a remote object keeps
/// for the run (IO-11) and IO-13 counts apart. Many reads at once go in a
/// [`Batch`](crate::Batch). A read of a remote object may wait for the
/// network: a thread of the computation pool never makes one (EN-19).
pub trait ByteSource: Any + Send + Sync + fmt::Debug {
    /// Where the bytes come from, for messages.
    fn location(&self) -> &Location;

    /// The length of the object in bytes, when it is known: for a local file
    /// from the file system when it was opened; for a remote object from the
    /// first answer to a ranged request (`Content-Range`) or to a request for
    /// the whole object, never from a request of its own.
    fn length(&self) -> Option<u64>;

    /// The bytes of `range`, clamped to the object. An empty range reads
    /// nothing.
    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error>;

    /// The whole object, of at most `most` bytes, read in one request for a
    /// remote object, as an EPT tile or a JSON file is (IO-40). How long it is
    /// may not be known before it is read, and a server may send without end:
    /// every caller says the most that it takes (EN-42), and a longer object
    /// is an error that gives that number, not retried.
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error>;

    /// Small metadata: the bytes of `range`, as `read` reads them (IO-11). A
    /// remote object keeps what it read this way for the run, so that asking
    /// again for the same bytes, or for bytes inside them, makes no request.
    /// The default reads as `read` does, which is right for local files.
    fn read_metadata(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.read(range)
    }

    /// Small metadata: the whole object, of at most `most` bytes, as
    /// `read_all` reads it, and kept as `read_metadata` keeps it.
    fn read_all_metadata(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.read_all(most)
    }

    /// The longest unit that a reader asks for whole on the word of a table of
    /// the object ([`SchedulerSettings::max_unit_bytes`], EN-42): that of the
    /// [`ByteSources`] that opened it, else the default.
    fn max_unit_bytes(&self) -> u64 {
        SchedulerSettings::default().max_unit_bytes
    }
}

/// A local file, read with positional reads from the calling thread (IO-5):
/// any number of threads read it at once, without moving a shared file position.
///
/// Any number of these live at once, more than the process may open files: at
/// most [`MAX_OPEN_FILES`](crate::MAX_OPEN_FILES) of them are open, and one that
/// was closed is opened again when it is read. That many files are read at the
/// same moment, and no read waits for another until then. A thread that comes to
/// read one more waits until one of those reads ends, in the order in which the
/// threads came.
///
/// A file that has another length or time of modification than when it was opened
/// first gives an error of the run ([`Error::concerns_run`]) at every read, and
/// so does one that was closed and is then no longer there or is another one.
/// One that was deleted, or whose name another took, while it stayed open is
/// read to its end.
pub struct LocalFile {
    location: Location,
    path: LocalPath,
    file: SharedFile,
    max_unit_bytes: u64,
}

impl LocalFile {
    /// Opens a file. Its length is that of the file when it is opened.
    ///
    /// # Errors
    ///
    /// A file that cannot be opened, and what is no regular file, which is
    /// asked before it is opened: opening a named pipe would wait for ever, and
    /// a socket gives an error that does not say what it is. A path that is
    /// made a named pipe between that check and the opening still waits for
    /// ever.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::open_among(&OPEN_FILES, path.as_ref())
    }

    /// [`LocalFile::open`], of a path that may start in another directory.
    pub(crate) fn open_local(path: &LocalPath) -> Result<Self, Error> {
        Self::open_among(&OPEN_FILES, path.clone())
    }

    /// [`LocalFile::open`], with the descriptors of `files`.
    pub(crate) fn open_among(
        files: &'static OpenFiles,
        path: impl Into<LocalPath>,
    ) -> Result<Self, Error> {
        let path = path.into();
        let error = |error| Error::File {
            path: path.given().to_owned(),
            range: None,
            error,
        };
        let kind = std::fs::metadata(path.on_disk()).map_err(error)?;
        if kind.is_dir() {
            return Err(error(io::Error::new(
                io::ErrorKind::IsADirectory,
                "a directory is not a file",
            )));
        }
        if !kind.is_file() {
            return Err(error(io::Error::new(
                io::ErrorKind::InvalidInput,
                "it is not a regular file",
            )));
        }
        let file = SharedFile::open(files, &path).map_err(error)?;
        Ok(Self {
            location: Location::local(path.clone()),
            path,
            file,
            max_unit_bytes: SchedulerSettings::default().max_unit_bytes,
        })
    }

    /// [`LocalFile::open`], with the bound of a unit that `settings` give.
    fn open_with(path: &LocalPath, settings: &HttpSettings) -> Result<Arc<dyn ByteSource>, Error> {
        let mut file = Self::open_local(path)?;
        file.max_unit_bytes = settings.scheduler.max_unit_bytes;
        Ok(Arc::new(file))
    }

    /// Fills `buf` from `offset` on, and returns how many bytes it read: fewer
    /// than asked only at the end of the file. The file is looked at after that:
    /// what was written to it since it was opened may be among the bytes.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.read_at_then(buf, offset, || ())
    }

    /// [`LocalFile::read_at`], with `then` between the bytes and the look at the
    /// file, for the tests.
    pub(crate) fn read_at_then(
        &self,
        buf: &mut [u8],
        offset: u64,
        then: impl FnOnce(),
    ) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let file = self.file.reading()?;
        let mut filled = 0;
        while filled < buf.len() {
            match positional_read(&file, &mut buf[filled..], offset + filled as u64) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        then();
        self.file.check(&file)?;
        Ok(filled)
    }
}

/// That an object of `length` bytes, known before it is read, is not longer
/// than the `most` its caller takes.
pub(crate) fn check_length(path: &Path, length: u64, most: u64) -> Result<(), Error> {
    if length <= most {
        return Ok(());
    }
    Err(Error::File {
        path: path.to_path_buf(),
        range: Some(0..length),
        error: io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!(
                "it is {length} bytes long, more than the {most} bytes that are read of it at most"
            ),
        ),
    })
}

#[cfg(unix)]
fn positional_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

// On Windows the read moves the position of the handle, which no read of this
// module uses: every read says where it starts.
#[cfg(windows)]
fn positional_read(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

impl ByteSource for LocalFile {
    fn location(&self) -> &Location {
        &self.location
    }

    fn length(&self) -> Option<u64> {
        Some(self.file.length())
    }

    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        let length = self.file.length();
        let start = range.start.min(length);
        let end = range.end.clamp(start, length);
        let error = |error| Error::File {
            path: self.path.given().to_owned(),
            range: Some(range.clone()),
            error,
        };
        let size = usize::try_from(end - start).map_err(|_| {
            error(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "the range does not fit in memory",
            ))
        })?;
        let mut bytes = vec![0; size];
        let filled = self.read_at(&mut bytes, start).map_err(error)?;
        if filled < size {
            // It ends early and has its length and its time all the same, on a
            // disk that is wrong about one of them.
            return Err(error(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "the file changed while it was read: it was {length} bytes long and now ends \
                     at or before byte {}",
                    start + filled as u64
                ),
            )));
        }
        Ok(bytes)
    }

    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        let length = self.file.length();
        check_length(self.path.given(), length, most)?;
        self.read(0..length)
    }

    fn max_unit_bytes(&self) -> u64 {
        self.max_unit_bytes
    }
}

impl fmt::Debug for LocalFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalFile")
            .field("path", &self.path.given())
            .field("length", &self.file.length())
            .finish()
    }
}

/// Opens locations as byte sources: local files directly, `http` and `https`
/// URLs through one I/O scheduler, which sends every remote request of the
/// sources it opens through one HTTP client (section 5.2). Both are made
/// when the first remote location is opened, so that a run over local files
/// never reads the certificate bundles of IO-16 nor starts a thread.
///
/// S3 locations go the same way, by requests signed with the credentials of the
/// environment, or not signed when there are none (section 5.3). What S3
/// access needs is made with the first S3 location, for the run: the region
/// and the endpoint are read then, and the credentials with the first request.
///
/// Without the feature `remote`, a remote location is an error that says the
/// build has no network access (AR-4).
pub struct ByteSources {
    settings: HttpSettings,
    #[cfg(feature = "remote")]
    env: Environment,
    /// What S3 access takes from outside, and S3 access once an S3 location
    /// was opened.
    #[cfg(feature = "remote")]
    outside: crate::s3::Outside,
    #[cfg(feature = "remote")]
    s3: std::sync::Mutex<Option<Arc<crate::s3::S3Store>>>,
    #[cfg(feature = "remote")]
    client: std::sync::Mutex<Option<Arc<crate::http::HttpClient>>>,
    #[cfg(feature = "remote")]
    scheduler: std::sync::Mutex<Option<Arc<crate::scheduler::Scheduler>>>,
    cancelled: AtomicBool,
    /// Those that read the headers of a catalog.
    threads: Threads,
}

impl ByteSources {
    /// Byte sources whose remote objects are read with `settings`, and with
    /// the proxies and trusted certificates that `env` gives (IO-16).
    pub fn new(settings: HttpSettings, env: Environment) -> Self {
        #[cfg(feature = "remote")]
        return Self::with_outside(settings, crate::s3::Outside::system(env));
        #[cfg(not(feature = "remote"))]
        {
            let _ = env;
            Self {
                settings,
                cancelled: AtomicBool::new(false),
                threads: Threads::default(),
            }
        }
    }

    /// Byte sources whose environment is that of `outside`, and whose S3
    /// access takes its files, its credential endpoints and its clock from
    /// there.
    #[cfg(feature = "remote")]
    pub fn with_outside(settings: HttpSettings, outside: crate::s3::Outside) -> Self {
        Self {
            settings,
            env: outside.env.clone(),
            outside,
            s3: std::sync::Mutex::new(None),
            client: std::sync::Mutex::new(None),
            scheduler: std::sync::Mutex::new(None),
            cancelled: AtomicBool::new(false),
            threads: Threads::default(),
        }
    }

    /// Byte sources over a scheduler that a test made.
    #[cfg(all(test, feature = "remote"))]
    pub(crate) fn with_scheduler(scheduler: Arc<crate::scheduler::Scheduler>) -> Self {
        let mut sources = Self::new(HttpSettings::default(), Environment::default());
        sources.scheduler = std::sync::Mutex::new(Some(scheduler));
        sources
    }

    /// The settings these sources were made with: a reader takes from them
    /// the most bytes of a file that it reads whole (IO-15).
    pub fn settings(&self) -> &HttpSettings {
        &self.settings
    }

    /// Opens a location. Nothing is requested yet. Each open makes a new
    /// source: two opens of one URL are two objects, whose ranges a batch
    /// never merges with each other and whose lengths are learned apart
    /// (IO-1, IO-10); the metadata they read is kept once, by URL (IO-11).
    pub fn open(&self, location: &Location) -> Result<Arc<dyn ByteSource>, Error> {
        self.open_as(location, false)
    }

    /// [`ByteSources::open`], for a tile or a hierarchy page of an EPT
    /// dataset, which is never empty: a server that answers a read of the whole
    /// with success and no byte is asked again, as after a 503, and the read
    /// fails when the answer stays empty (IO-9, D176). A local file is read as
    /// it is.
    pub(crate) fn open_unit(&self, location: &Location) -> Result<Arc<dyn ByteSource>, Error> {
        self.open_as(location, true)
    }

    #[cfg_attr(not(feature = "remote"), allow(unused_variables))]
    fn open_as(
        &self,
        location: &Location,
        never_empty: bool,
    ) -> Result<Arc<dyn ByteSource>, Error> {
        #[cfg(feature = "remote")]
        use crate::scheduler::ScheduledObject;
        #[cfg(feature = "remote")]
        let object = match location {
            Location::Local(path) => return LocalFile::open_with(path, &self.settings),
            Location::Http(url) => ScheduledObject::new(self.scheduler()?, url.clone()),
            Location::S3 { bucket, key } => {
                let object = self.s3()?.object(bucket, key)?;
                ScheduledObject::of_s3(self.scheduler()?, location.clone(), object)
            }
        };
        #[cfg(feature = "remote")]
        return Ok(Arc::new(if never_empty {
            object.never_empty()
        } else {
            object
        }));
        #[cfg(not(feature = "remote"))]
        match location {
            Location::Local(path) => LocalFile::open_with(path, &self.settings),
            Location::Http(_) | Location::S3 { .. } => Err(Error::NoNetwork {
                location: location.to_string(),
            }),
        }
    }

    /// The HTTP client of these sources, made on first use. Making it reads
    /// the certificate bundles named by the environment; when that fails,
    /// the next call tries again.
    #[cfg(feature = "remote")]
    pub fn http_client(&self) -> Result<Arc<crate::http::HttpClient>, Error> {
        let mut client = self
            .client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(client) = client.as_ref() {
            return Ok(Arc::clone(client));
        }
        let made = Arc::new(crate::http::HttpClient::new(&self.settings, &self.env)?);
        *client = Some(Arc::clone(&made));
        Ok(made)
    }

    /// The S3 access of these sources, made on first use: it reads the region
    /// and the endpoint, and the shared files when the environment does not
    /// give both. When that fails, the next call tries again.
    #[cfg(feature = "remote")]
    fn s3(&self) -> Result<Arc<crate::s3::S3Store>, Error> {
        let mut s3 = self
            .s3
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(s3) = s3.as_ref() {
            return Ok(Arc::clone(s3));
        }
        let made = Arc::new(crate::s3::S3Store::new(self.outside.clone())?);
        *s3 = Some(Arc::clone(&made));
        Ok(made)
    }

    /// What was tolerated for the run as a whole and not for one source: the
    /// settings of an AWS profile that S3 access passed over (D51), and each
    /// bucket that is not in the region that is set (D98), known once S3
    /// objects were read. Then the remote objects that may have been written
    /// again while they were read (IO-1), whichever reader met it. Each warning
    /// is there once, whatever the number of objects and of calls: the caller
    /// reports the list once, at the end.
    pub fn warnings(&self) -> Vec<crate::warning::Warning> {
        #[cfg(feature = "remote")]
        {
            use std::sync::PoisonError;
            let s3 = self.s3.lock().unwrap_or_else(PoisonError::into_inner);
            let mut warnings = s3.as_ref().map(|s3| s3.warnings()).unwrap_or_default();
            drop(s3);
            let scheduler = (self.scheduler.lock()).unwrap_or_else(PoisonError::into_inner);
            warnings.extend(scheduler.iter().flat_map(|scheduler| scheduler.warnings()));
            warnings
        }
        #[cfg(not(feature = "remote"))]
        Vec::new()
    }

    /// The region that the bucket of `location` reported when it refused a
    /// request signed for another one (IO-21): the requests for it are signed
    /// for this region since. `None` when it reported none, for a location
    /// that is not in S3, and for a name that is not written as those of AWS.
    #[cfg(feature = "remote")]
    pub fn reported_region(&self, location: &Location) -> Option<String> {
        let Location::S3 { bucket, .. } = location else {
            return None;
        };
        let s3 = self
            .s3
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        s3.as_ref()?.region(bucket)?.shown()
    }

    /// The I/O scheduler of these sources, made on first use with the
    /// client.
    #[cfg(feature = "remote")]
    fn scheduler(&self) -> Result<Arc<crate::scheduler::Scheduler>, Error> {
        let mut scheduler = self
            .scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(scheduler) = scheduler.as_ref() {
            return Ok(Arc::clone(scheduler));
        }
        let made = Arc::new(crate::scheduler::Scheduler::new(
            self.http_client()?,
            &self.settings,
        ));
        if self.cancelled.load(Ordering::SeqCst) {
            made.cancel();
        }
        *scheduler = Some(Arc::clone(&made));
        Ok(made)
    }

    /// Stops the remote I/O of the run, for good (EN-43, EN-45): no request
    /// starts any more, every read that waits, in a batch or alone, ends at
    /// once with [`Error::Cancelled`], and so does every later read of a
    /// remote source; with [`Error::SchedulerPanicked`] instead when a panic
    /// of the scheduler had cancelled the run before. The requests in flight
    /// are interrupted: one that waits on its connection, for bytes or to
    /// send them, a TLS handshake or a proxy's tunnel included, ends at once;
    /// one that resolves a name or opens a TCP connection ends within those
    /// timeouts (IO-8), and its result is dropped. Local files are not
    /// concerned.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        #[cfg(feature = "remote")]
        if let Some(scheduler) = self
            .scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            scheduler.cancel();
        }
    }

    /// [Cancels](Self::cancel) them, and waits until their threads are gone, up to so
    /// long: for a program that goes on after a run (BN-5). What can take longer is
    /// what a cancel does not interrupt, the lookup of a name and the opening of a
    /// connection, and on Windows a request whose server is silent (D177); such a thread
    /// ends by its timeout.
    pub fn end(&self, wait: Duration) {
        self.cancel();
        let until = Instant::now() + wait;
        self.threads.join(until);
        #[cfg(feature = "remote")]
        {
            use std::sync::PoisonError;
            let scheduler = self.scheduler.lock();
            let scheduler = scheduler.unwrap_or_else(PoisonError::into_inner).clone();
            scheduler.iter().for_each(|scheduler| scheduler.join(until));
        }
    }

    pub(crate) fn threads(&self) -> &Threads {
        &self.threads
    }

    /// Lets go of the metadata kept of a remote object, whichever source read
    /// it (IO-11): a caller that has made what it needs of a header, and
    /// reads thousands, does not hold them all. Read again, it is requested
    /// again. Does nothing for a source that the scheduler of these sources
    /// does not serve, a local file among them.
    pub fn forget_metadata(&self, source: &Arc<dyn ByteSource>) {
        forget_metadata(source);
    }

    /// The most requests that are ever in flight at once, the ceiling of
    /// IO-6: more reads than that waiting at once bring nothing.
    pub(crate) fn requests_at_once(&self) -> usize {
        #[cfg(feature = "remote")]
        return self.settings.scheduler.ceiling();
        #[cfg(not(feature = "remote"))]
        1
    }

    /// The I/O counters of the run so far (IO-13), empty until a remote
    /// location is opened.
    pub fn counts(&self) -> IoCounts {
        #[cfg(feature = "remote")]
        if let Some(scheduler) = self
            .scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            return scheduler.counts();
        }
        IoCounts::default()
    }
}

/// [`ByteSources::forget_metadata`], for a thread that holds the source alone.
pub(crate) fn forget_metadata(source: &Arc<dyn ByteSource>) {
    forget(source, None);
}

/// [`ByteSources::forget_metadata`], for what was read within `range` alone, a
/// page of a hierarchy that was parsed.
pub(crate) fn forget_metadata_range(source: &Arc<dyn ByteSource>, range: &Range<u64>) {
    forget(source, Some(range));
}

/// Counts a unit of `source` that is fetched again, by who reads it in parts and
/// not through [`Units`](crate::Units), which count by themselves (IO-13). One of a
/// source that no server serves is not counted.
pub fn count_refetched(source: &Arc<dyn ByteSource>) {
    #[cfg(feature = "remote")]
    if let Some((scheduler, object)) = crate::scheduler::scheduled(source) {
        scheduler.refetched(&object);
    }
    #[cfg(not(feature = "remote"))]
    let _ = source;
}

fn forget(source: &Arc<dyn ByteSource>, range: Option<&Range<u64>>) {
    #[cfg(feature = "remote")]
    if let Some((scheduler, object)) = crate::scheduler::scheduled(source) {
        scheduler.forget(&object, range);
    }
    #[cfg(not(feature = "remote"))]
    let _ = (source, range);
}

/// Reads metadata of `source` for the reader at `place` of `cutoff`, which
/// gives the read up when it is no longer needed: it then ends with
/// [`Error::Cancelled`]. Only a scheduler gives up a read: any other source
/// reads to its end.
pub(crate) fn read_metadata_until(
    source: &Arc<dyn ByteSource>,
    asked: Asked,
    cutoff: &Cutoff,
    place: usize,
) -> Result<Vec<u8>, Error> {
    #[cfg(feature = "remote")]
    if let Some(target) = crate::scheduler::scheduled(source) {
        let turn = Some((cutoff, place));
        return crate::scheduler::read_one(target, asked, ReadKind::Metadata, turn);
    }
    #[cfg(not(feature = "remote"))]
    let _ = (cutoff, place);
    match asked {
        Asked::Range(range) => source.read_metadata(range),
        Asked::Whole { most } => source.read_all_metadata(most),
    }
}

/// Tells `source` the length of its object, learned by another open of it,
/// unless it knows one: an answer that gives another is then an error (IO-1).
/// Only a source of the scheduler has something to learn.
pub(crate) fn expect_length(source: &Arc<dyn ByteSource>, length: u64) {
    #[cfg(feature = "remote")]
    if let Some((_, object)) = crate::scheduler::scheduled(source) {
        object.expect_length(length);
    }
    #[cfg(not(feature = "remote"))]
    let _ = (source, length);
}

/// What tells the object of a remote source from one that takes its place, once
/// its first bytes were read (D219); nothing for a server that sends neither
/// `ETag` nor `Last-Modified`.
#[cfg(feature = "remote")]
pub(crate) use crate::scheduler::Version;
/// Without remote sources none is ever made.
#[cfg(not(feature = "remote"))]
pub(crate) type Version = u64;

/// The [`Version`] of the object of `source`.
pub(crate) fn version(source: &Arc<dyn ByteSource>) -> Option<Version> {
    #[cfg(feature = "remote")]
    return crate::scheduler::scheduled(source).and_then(|(_, object)| object.version());
    #[cfg(not(feature = "remote"))]
    {
        let _ = source;
        None
    }
}

/// Tells `source` the version of its object, learned by another open of it: an
/// answer of another one is then an error (IO-1).
pub(crate) fn expect_version(source: &Arc<dyn ByteSource>, version: Version) {
    #[cfg(feature = "remote")]
    if let Some((_, object)) = crate::scheduler::scheduled(source) {
        object.expect_version(version);
    }
    #[cfg(not(feature = "remote"))]
    let _ = (source, version);
}

/// Whether an answer to `source` came after a redirect.
pub(crate) fn was_redirected(source: &Arc<dyn ByteSource>) -> bool {
    #[cfg(feature = "remote")]
    if let Some((_, object)) = crate::scheduler::scheduled(source) {
        return object.was_redirected();
    }
    #[cfg(not(feature = "remote"))]
    let _ = source;
    false
}

/// How far the last request to a source came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "remote"), allow(dead_code))]
pub(crate) enum Reached {
    /// It was not sent, for a reason that says nothing of a server: none was
    /// asked for, this machine has no file descriptor left for a connection, or
    /// lasr-rs panicked.
    Nobody,
    /// A server that did not answer: no connection, directly or through a proxy,
    /// no TLS, or no headers of an answer.
    NoAnswer,
    /// A server that answered, whatever it said, if only in part. A redirect
    /// that is followed is no answer: it leads to another request.
    Answer,
}

/// What became of the last request to a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LastRequest {
    pub(crate) reached: Reached,
    /// Whether a redirect had led to it, and so to another server.
    pub(crate) led_on: bool,
}

/// The last request to `source`, which this reader alone reads.
pub(crate) fn last_request(source: &Arc<dyn ByteSource>) -> LastRequest {
    #[cfg(feature = "remote")]
    if let Some((_, object)) = crate::scheduler::scheduled(source) {
        return object.last_request();
    }
    #[cfg(not(feature = "remote"))]
    let _ = source;
    LastRequest {
        reached: Reached::Nobody,
        led_on: false,
    }
}

impl fmt::Debug for ByteSources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("ByteSources");
        #[cfg(feature = "remote")]
        debug
            .field("settings", &self.settings)
            .field("env", &self.env);
        #[cfg(feature = "remote")]
        if let Ok(scheduler) = self.scheduler.try_lock() {
            debug.field("scheduler", &*scheduler);
        }
        debug.finish_non_exhaustive()
    }
}
