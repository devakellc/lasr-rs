//! What the catalog keeps of the header of a file, and the reading of many
//! headers.
//!
//! [`read_all`] is where the headers of a catalog are read, and the only
//! place: today one after the other on the calling thread. The second half of
//! work package P1-9 reads them in parallel through the I/O scheduler
//! (IO-45) by changing this function alone; its callers rely on the order of
//! its answers and on nothing about when a file is opened.

use std::fs::Metadata;
use std::io;
use std::path::Path;
use std::sync::Arc;

use lasr_core::crs::Crs;
use lasr_core::grid::BoundingBox;
use lasr_core::schema::Schema;

use crate::error::Error;
use crate::las::{LasFile, PointFormat};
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

impl SourceKind {
    /// The name of the kind, as `lasr info` gives it (CL-4).
    pub fn name(self) -> &'static str {
        match self {
            Self::Las => "las",
            Self::Laz => "laz",
            Self::Copc => "copc",
        }
    }
}

impl SpatialIndex {
    /// The name of the index, as `lasr info` gives it (CL-4).
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Lax => "lax",
            Self::Copc => "copc",
        }
    }
}

/// The header of a variable-length or extended record, without what it holds:
/// what `lasr info` prints of it (CL-4).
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
    pub(super) version: (u8, u8),
    pub(super) point_format: PointFormat,
    /// Its records, when the catalog was asked for them.
    pub(super) records: Option<Vec<RecordHeader>>,
    pub(super) bounds: [f64; 6],
    pub(super) point_count: u64,
    pub(super) schema: Arc<Schema>,
    pub(super) crs: Option<Arc<Crs>>,
    pub(super) index: SpatialIndex,
    pub(super) warnings: Vec<Warning>,
}

impl SourceHeader {
    /// What the catalog keeps of an open file. Its CRS may cost the requests
    /// of [`LasFile::crs`], those of [`LasFile::extended_records`] when its
    /// `records` are asked for, and a local file is looked at for its `.lax`.
    pub(super) fn of(file: &LasFile, records: bool) -> Result<Self, Error> {
        let crs = file.crs()?.map(Arc::new);
        let records = if records {
            let extended = file.extended_records()?;
            let all = file.records().iter().chain(extended);
            Some(
                all.map(|r| RecordHeader {
                    user_id: r.user().to_vec(),
                    record_id: r.record_id,
                    description: r.description().to_vec(),
                    length: r.payload.len(),
                })
                .collect(),
            )
        } else {
            None
        };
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
            version: file.header().version(),
            point_format: file.header().point_format(),
            records,
            bounds: file.header().bounds(),
            point_count: file.point_count(),
            schema: Arc::new(file.schema().clone()),
            crs,
            index,
            // After the CRS and the records, which list the extended ones.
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

/// The headers of files, in the order of their locations, with the headers of
/// their `records` when they are asked for.
///
/// # Errors
///
/// That of the first location, in this order, whose file cannot be read; it
/// names the file (IO-44).
pub(super) fn read_all(
    sources: &ByteSources,
    locations: &[&Location],
    records: bool,
) -> Result<Vec<SourceHeader>, Error> {
    locations
        .iter()
        .map(|location| {
            if let Location::Local(path) = location {
                regular(path)?;
            }
            SourceHeader::of(&LasFile::open(sources.open(location)?)?, records)
        })
        .collect()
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
