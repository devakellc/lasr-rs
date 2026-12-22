//! Byte sources (IO-1): what every reader reads from, whether the bytes are
//! in a local file or behind a URL. Local files are read with positional
//! reads on the calling thread (IO-5).

use std::fmt;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
pub trait ByteSource: Send + Sync + fmt::Debug {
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
/// URLs through one HTTP client shared by every source it opens. The client
/// is made when the first remote location is opened, so that a run over
/// local files never reads the certificate bundles of IO-16.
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
        }
    }

    /// Opens a location.
    pub fn open(&self, location: &Location) -> Result<Arc<dyn ByteSource>, Error> {
        match location {
            Location::Local(path) => Ok(Arc::new(LocalFile::open(path)?)),
            #[cfg(feature = "remote")]
            Location::Http(url) => Ok(Arc::new(crate::http::HttpObject::new(
                self.http_client()?,
                url.clone(),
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
}

impl fmt::Debug for ByteSources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("ByteSources");
        #[cfg(feature = "remote")]
        debug
            .field("settings", &self.settings)
            .field("env", &self.env);
        debug.finish_non_exhaustive()
    }
}
