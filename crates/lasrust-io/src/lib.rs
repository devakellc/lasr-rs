//! Input and output of lasrust: byte sources, I/O scheduler, point formats,
//! GeoTIFF and vectors.
//!
//! This crate depends only on lasrust-core (AR-1) and is usable on its own as a
//! library (AR-3). Network access is behind the Cargo feature `remote`, on by
//! default (AR-4): without it the crate holds no native code, and opening a
//! remote location is an error that says so.
//!
//! What is built so far is sections 5.1 and 5.2: locations ([`Location`],
//! IO-2 to IO-4), byte sources ([`ByteSource`], IO-1, IO-5), batches of reads
//! ([`Batch`]) and the read units of the chunks of a run ([`Units`], IO-12),
//! bytes in memory read as a source ([`MemorySource`]), and, with `remote`,
//! the I/O scheduler that every remote read of a run goes through (IO-6, IO-9
//! to IO-11, IO-13, IO-14, IO-17), on the HTTP client
//! (`HttpClient`, IO-7, IO-8, IO-15, IO-16); and the LAS and LAZ reader of
//! sections 5.4 and 5.5 ([`las`], IO-22 to IO-24, IO-28 to IO-30), whose
//! tolerances come back to the caller as [`Warning`]s, with the `.lax` index
//! of IO-48; the COPC reader of section 5.6 ([`copc`], IO-32 to IO-36); the
//! reader of EPT datasets of section 5.7 ([`ept`], IO-37 to IO-42); and the
//! catalog of the sources of a run ([`catalog`], IO-43 to IO-47), for
//! local files, directories and virtual point clouds; and the schema of a
//! chunk of several sources, with the conversion of their points into it
//! ([`chunk_schema`], DM-9, DM-14); and the writer of GeoTIFF and VRT files of
//! section 5.11 ([`geotiff`], IO-55, IO-56, IO-58); and the writers of GeoJSON,
//! FlatGeobuf and GeoPackage files of section 5.12 ([`geojson`], [`flatgeobuf`],
//! [`geopackage`], IO-61, IO-62, IO-70, IO-72). What S3 needs of section 5.3 before its objects can be opened is in [`s3`] (IO-18 to
//! IO-21): signed requests, credentials, regions and endpoints.

#![forbid(unsafe_code)]

mod answer;
mod batch;
pub mod catalog;
pub mod chunk_schema;
pub mod copc;
mod counters;
mod cutoff;
mod env;
pub mod ept;
mod error;
pub mod flatgeobuf;
pub mod geojson;
pub mod geopackage;
pub mod geotiff;
#[cfg(feature = "remote")]
mod http;
mod json;
pub mod las;
mod location;
mod memory;
mod open_files;
mod runs;
pub mod s3;
#[cfg(feature = "remote")]
mod scheduler;
mod settings;
mod source;
mod threads;
mod units;
mod warning;

pub use batch::{Asked, Batch, BatchRead, ReadKind};
pub use catalog::{
    Catalog, CatalogOptions, CatalogSource, Readable, RecordHeader, SourceKind, SpatialIndex,
    Unreadable,
};
pub use chunk_schema::{Carry, ChunkSchema, ChunkSource, ChunkWarnings, SourceConversion};
pub use counters::{Counts, HostCounts, IoCounts};
pub use env::Environment;
pub use error::{Error, Failure, ServerFailures, literal_message};
#[cfg(feature = "remote")]
pub use http::{Answer, EndpointClient, HttpClient, HttpObject};
pub use location::{LocalPath, Location, Url};
pub use memory::MemorySource;
pub use open_files::{MAX_OPEN_FILES, open_files_lowered};
pub use settings::{HttpSettings, SchedulerSettings};
pub use source::{ByteSource, ByteSources, LocalFile, count_refetched};
pub use units::{ChunkUnits, UnitBytes, Units};
pub use warning::describe as describe_crs;
pub use warning::{AliasRenamed, MAX_LISTED_ALIASES, MAX_WARNINGS_PER_KIND, Warning, WarningKind};

/// Version of lasrust. Every crate of the workspace has the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether network access, the Cargo feature `remote`, is compiled in.
pub const REMOTE: bool = cfg!(feature = "remote");

#[cfg(test)]
#[path = "../tests/scratch/mod.rs"]
mod scratch;

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_shared_with_core() {
        assert_eq!(super::VERSION, lasrust_core::VERSION);
    }
}
