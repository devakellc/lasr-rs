//! Byte sources (IO-1): what every reader reads from, whether the bytes are
//! in a local file or behind a URL. Local files are read with positional
//! reads on the calling thread (IO-5); remote objects through the I/O
//! scheduler of the run (section 5.2).

use std::any::Any;
use std::fmt;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::counters::IoCounts;
use crate::env::Environment;
use crate::error::Error;
use crate::location::Location;
use crate::settings::HttpSettings;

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

    /// The whole object, read in one request for a remote object, as an EPT
    /// tile or a JSON file is (IO-40).
    fn read_all(&self) -> Result<Vec<u8>, Error>;

    /// Small metadata: `range`, or the whole object when `None`, as `read`
    /// and `read_all` read them (IO-11). A remote object keeps what it read
    /// this way for the run, so that asking again for the same bytes, or
    /// for bytes inside them, makes no request. The default reads as
    /// `read` and `read_all` do, which is right for local files.
    fn read_metadata(&self, range: Option<Range<u64>>) -> Result<Vec<u8>, Error> {
        match range {
            Some(range) => self.read(range),
            None => self.read_all(),
        }
    }
}

/// A local file, read with positional reads from the calling thread (IO-5):
/// any number of threads read it at once, without a lock and without moving
/// a shared file position.
pub struct LocalFile {
    location: Location,
    path: PathBuf,
    file: File,
    length: u64,
}

impl LocalFile {
    /// Opens a file. Its length is that of the file when it is opened: bytes
    /// added later are not read.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref().to_path_buf();
        let error = |error| Error::File {
            path: path.clone(),
            range: None,
            error,
        };
        let file = File::open(&path).map_err(error)?;
        let metadata = file.metadata().map_err(error)?;
        if metadata.is_dir() {
            return Err(error(io::Error::new(
                io::ErrorKind::IsADirectory,
                "a directory is not a file",
            )));
        }
        Ok(Self {
            location: Location::Local(path.clone()),
            path,
            file,
            length: metadata.len(),
        })
    }

    /// Fills `buf` from `offset` on, and returns how many bytes it read: fewer
    /// than asked only at the end of the file.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            match positional_read(&self.file, &mut buf[filled..], offset + filled as u64) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(filled)
    }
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
        Some(self.length)
    }

    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        let start = range.start.min(self.length);
        let end = range.end.clamp(start, self.length);
        let error = |error| Error::File {
            path: self.path.clone(),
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
        // The file shrank since it was opened.
        bytes.truncate(filled);
        Ok(bytes)
    }

    fn read_all(&self) -> Result<Vec<u8>, Error> {
        self.read(0..self.length)
    }
}

impl fmt::Debug for LocalFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalFile")
            .field("path", &self.path)
            .field("length", &self.length)
            .finish()
    }
}

/// Opens locations as byte sources: local files directly, `http` and `https`
/// URLs through one I/O scheduler, which sends every remote request of the
/// sources it opens through one HTTP client (section 5.2). Both are made
/// when the first remote location is opened, so that a run over local files
/// never reads the certificate bundles of IO-16 nor starts a thread.
///
/// Without the feature `remote`, a remote location is an error that says the
/// build has no network access (AR-4). S3 locations are an error until
/// signed requests are built (P1-6).
pub struct ByteSources {
    #[cfg(feature = "remote")]
    settings: HttpSettings,
    #[cfg(feature = "remote")]
    env: Environment,
    #[cfg(feature = "remote")]
    client: std::sync::Mutex<Option<Arc<crate::http::HttpClient>>>,
    #[cfg(feature = "remote")]
    scheduler: std::sync::Mutex<Option<Arc<crate::scheduler::Scheduler>>>,
    cancelled: AtomicBool,
}

impl ByteSources {
    /// Byte sources whose remote objects are read with `settings`, and with
    /// the proxies and trusted certificates that `env` gives (IO-16).
    pub fn new(settings: HttpSettings, env: Environment) -> Self {
        #[cfg(not(feature = "remote"))]
        let _ = (settings, env);
        Self {
            #[cfg(feature = "remote")]
            settings,
            #[cfg(feature = "remote")]
            env,
            #[cfg(feature = "remote")]
            client: std::sync::Mutex::new(None),
            #[cfg(feature = "remote")]
            scheduler: std::sync::Mutex::new(None),
            cancelled: AtomicBool::new(false),
        }
    }

    /// Opens a location. Nothing is requested yet. Each open makes a new
    /// source: two opens of one URL are two objects, whose ranges a batch
    /// never merges with each other and whose lengths are learned apart
    /// (IO-1, IO-10); the metadata they read is kept once, by URL (IO-11).
    pub fn open(&self, location: &Location) -> Result<Arc<dyn ByteSource>, Error> {
        self.open_at_most(location, None)
    }

    /// Opens a location as [`open`](Self::open) does, to be read whole: an
    /// object longer than `most` bytes is an error, so that a server that
    /// sends without end, or a file of any length, does not fill the memory
    /// (EN-42). A local file is refused here. A remote object is refused when
    /// it is read, by the `Content-Length` of its answer, before its body, or
    /// once `most` bytes and one more arrived; that is not retried. Ranges
    /// are not concerned. Metadata that another source of the same URL read
    /// or is reading is taken as it is.
    pub fn open_whole(&self, location: &Location, most: u64) -> Result<Arc<dyn ByteSource>, Error> {
        self.open_at_most(location, Some(most))
    }

    fn open_at_most(
        &self,
        location: &Location,
        most: Option<u64>,
    ) -> Result<Arc<dyn ByteSource>, Error> {
        match location {
            Location::Local(path) => {
                let file = LocalFile::open(path)?;
                if let Some(most) = most
                    && file.length > most
                {
                    return Err(Error::File {
                        path: path.clone(),
                        range: None,
                        error: io::Error::new(
                            io::ErrorKind::FileTooLarge,
                            format!(
                                "it is {} bytes long, more than the {most} read of a file of its \
                                 kind",
                                file.length
                            ),
                        ),
                    });
                }
                Ok(Arc::new(file))
            }
            #[cfg(feature = "remote")]
            Location::Http(url) => Ok(Arc::new(crate::scheduler::ScheduledObject::new(
                self.scheduler()?,
                url.clone(),
                most,
            ))),
            #[cfg(feature = "remote")]
            Location::S3 { .. } => Err(Error::S3NotBuilt {
                location: location.to_string(),
            }),
            #[cfg(not(feature = "remote"))]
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
    /// remote source. The requests in flight are interrupted: one that
    /// waits on its connection, for bytes or to send them, a TLS handshake
    /// or a proxy's tunnel included, ends at once; one that resolves a name
    /// or opens a TCP connection ends within those timeouts (IO-8), and its
    /// result is dropped. Local files are not concerned.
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

    /// Counts a read unit of `source` fetched again after the cache of read
    /// units dropped it (IO-12, IO-13): only that cache knows it did, and
    /// it says so here when it asks for the unit again. A source that the
    /// scheduler of these sources does not serve, a local file among them,
    /// is not counted.
    pub fn fetched_again(&self, source: &Arc<dyn ByteSource>) {
        #[cfg(feature = "remote")]
        if let Some((scheduler, object)) = crate::scheduler::scheduled(source) {
            scheduler.refetched(&object);
        }
        #[cfg(not(feature = "remote"))]
        let _ = source;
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
