//! Byte sources (IO-1): what every reader reads from, whether the bytes are
//! in a local file or behind a URL. Local files are read with positional
//! reads on the calling thread (IO-5).

use std::fmt;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::error::Error;
use crate::location::Location;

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
