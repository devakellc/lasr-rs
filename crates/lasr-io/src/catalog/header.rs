//! What the catalog keeps of the header of a file, and the reading of many
//! headers.
//!
//! [`read_all`] is where the headers of a catalog are read, and the only
//! place: those of remote files in parallel, through the I/O scheduler of the
//! run (IO-45). Its callers get the same answers in the same order, and the
//! same error, whatever the number of threads and the order in which the
//! network answers.

use std::fs::Metadata;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use lasr_core::crs::Crs;
use lasr_core::grid::BoundingBox;
use lasr_core::schema::Schema;

use crate::error::Error;
use crate::las::LasFile;
use crate::location::Location;
use crate::source::{ByteSource, ByteSources, LocalFile};
use crate::warning::Warning;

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
}

/// The spatial index of a source (IO-47).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SpatialIndex {
    /// None: the file is read whole and filtered by position (IO-49).
    None,
    /// A `.lax` file beside a local file (IO-48).
    Lax,
    /// The octree of a COPC file.
    Copc,
}

/// What a file says of itself, kept once the file is closed: a catalog of
/// thousands of files holds none of them open.
#[derive(Clone, Debug)]
pub struct SourceHeader {
    pub(super) kind: SourceKind,
    pub(super) bounds: [f64; 6],
    pub(super) point_count: u64,
    pub(super) schema: Arc<Schema>,
    pub(super) crs: Option<Arc<Crs>>,
    pub(super) index: SpatialIndex,
    pub(super) warnings: Vec<Warning>,
}

impl SourceHeader {
    /// What the catalog keeps of an open file. Its CRS may cost the requests
    /// of [`LasFile::crs`], and a local file is looked at for its `.lax`.
    pub(super) fn of(file: &LasFile) -> Result<Self, Error> {
        let crs = file.crs()?.map(Arc::new);
        let kind = if is_copc(file) {
            SourceKind::Copc
        } else if file.is_compressed() {
            SourceKind::Laz
        } else {
            SourceKind::Las
        };
        let index = match (kind, file.location()) {
            (SourceKind::Copc, _) => SpatialIndex::Copc,
            (_, Location::Local(path)) if has_lax(path) => SpatialIndex::Lax,
            _ => SpatialIndex::None,
        };
        Ok(Self {
            kind,
            bounds: file.header().bounds(),
            point_count: file.point_count(),
            schema: Arc::new(file.schema().clone()),
            crs,
            index,
            // After the CRS, which may have listed the extended records.
            warnings: file.warnings(),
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

/// The headers of files, in the order of their locations. `accept` is asked
/// about each, with its index, on the thread that read it.
///
/// Local files are read one after the other on the calling thread (IO-5).
/// When there are remote ones, up to as many threads as the scheduler lets
/// requests be in flight take the files in their order, each opening one
/// after the other: so a header that needs a second request (IO-33) keeps no
/// other waiting, the scheduler alone decides how many requests go at once
/// (IO-6), and the bytes of at most that many headers are held, whatever the
/// number of files. These threads wait for the network, and the calling one is
/// among them: it is no thread of the computation pool (EN-19).
///
/// # Errors
///
/// That of the first location, in this order, whose file cannot be read or is
/// not accepted; it names the file (IO-44). No file after it is started once
/// it is known, and the requests on their way are waited for. When the run is
/// cancelled, [`Error::Cancelled`] at once, unless a file before the first
/// that was cancelled had failed.
pub(super) fn read_all(
    sources: &ByteSources,
    locations: &[&Location],
    accept: &(dyn Fn(usize, &SourceHeader) -> Result<(), Error> + Sync),
) -> Result<Vec<SourceHeader>, Error> {
    let one = |index: usize| {
        let header = read(sources, locations[index])?;
        accept(index, &header)?;
        Ok(header)
    };
    let remote = locations.iter().filter(|l| l.is_remote()).count();
    let threads = remote.min(sources.requests_at_once());
    if threads <= 1 {
        return (0..locations.len()).map(one).collect();
    }
    let next = AtomicUsize::new(0);
    // The first file known to have failed. The files are taken in order, so
    // every one before it was taken, and is finished before this returns.
    let failed = AtomicUsize::new(usize::MAX);
    let work = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= locations.len() || index > failed.load(Ordering::Relaxed) {
                return done;
            }
            let result = one(index);
            if result.is_err() {
                failed.fetch_min(index, Ordering::Relaxed);
            }
            done.push((index, result));
        }
    };
    let mut done = thread::scope(|scope| {
        // Threads that the system refuses are done without.
        let others: Vec<_> = (1..threads)
            .filter_map(|_| {
                thread::Builder::new()
                    .name("lasr-headers".into())
                    .spawn_scoped(scope, work)
                    .ok()
            })
            .collect();
        let mut done = work();
        for other in others {
            match other.join() {
                Ok(more) => done.extend(more),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        done
    });
    done.sort_unstable_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

/// Opens a file, keeps what the catalog needs, and lets go of the rest.
fn read(sources: &ByteSources, location: &Location) -> Result<SourceHeader, Error> {
    if let Location::Local(path) = location {
        regular(path)?;
    }
    let source = sources.open(location)?;
    let header = LasFile::open(Arc::new(AsMetadata(Arc::clone(&source))))
        .and_then(|file| SourceHeader::of(&file));
    // Kept for the run, the first 64 KiB of each of 10,000 files would hold
    // 640 MB (IO-11, OQ-72).
    sources.forget_metadata(&source);
    header
}

/// A source whose every read is one of metadata (IO-13): the catalog reads no
/// point, and [`LasFile`] reads through the calls that count as point data.
#[derive(Debug)]
struct AsMetadata(Arc<dyn ByteSource>);

impl ByteSource for AsMetadata {
    fn location(&self) -> &Location {
        self.0.location()
    }

    fn length(&self) -> Option<u64> {
        self.0.length()
    }

    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.0.read_metadata(Some(range))
    }

    fn read_all(&self) -> Result<Vec<u8>, Error> {
        self.0.read_metadata(None)
    }
}

/// Refuses what is not a regular file: opening a named pipe that the files of
/// a VPC may name would wait for ever (EN-42).
fn regular(path: &Path) -> Result<Metadata, Error> {
    let error = |error| Error::File {
        path: path.to_path_buf(),
        range: None,
        error,
    };
    let metadata = std::fs::metadata(path).map_err(error)?;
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
        let path = path.canonicalize().map_err(|error| Error::File {
            path: path.clone(),
            range: None,
            error,
        })?;
        Ok(Identity::Path(path))
    }
}

/// Whether a file is COPC (IO-32): its first variable-length record is the
/// COPC info record, right after a LAS 1.4 header of 375 bytes.
fn is_copc(file: &LasFile) -> bool {
    let header = file.header();
    header.version() == (1, 4)
        && header.header_size() == 375
        && file.is_compressed()
        && file.records().first().is_some_and(|r| r.is("copc", 1))
}

/// Whether a LAX file lies beside a file, its extension replaced by `.lax` as
/// LASlib replaces it (`LASindex::read`), and starts as one does. An index
/// is an optimisation: one that cannot be read is no index, as in lasR.
fn has_lax(path: &Path) -> bool {
    let path = path.with_extension("lax");
    regular(&path).is_ok()
        && LocalFile::open(&path)
            .and_then(|file| file.read(0..4))
            .is_ok_and(|start| start == b"LASX")
}

#[cfg(all(test, unix, not(miri)))]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    /// Two devices may each have a file of one number: both count.
    #[test]
    fn a_file_is_its_device_and_its_number() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let metadata = std::fs::metadata(&path).unwrap();
        assert_ne!(metadata.dev(), 0);
        assert_eq!(
            identity(&Location::Local(path)).unwrap(),
            Identity::Node(metadata.dev(), metadata.ino())
        );
    }
}
