//! Input and output of lasr-rs: byte sources, I/O scheduler, point formats,
//! GeoTIFF and vectors.
//!
//! This crate depends only on lasr-core (AR-1) and is usable on its own as a
//! library (AR-3). Network access is behind the Cargo feature `remote`, on by
//! default (AR-4): without it the crate holds no native code, and opening a
//! remote location is an error that says so.
//!
//! What is built so far is sections 5.1 and 5.2 but the cache of read units
//! and the read-ahead (IO-12, IO-14): locations ([`Location`], IO-2 to
//! IO-4), byte sources ([`ByteSource`], IO-1, IO-5) and batches of reads
//! ([`Batch`]), and, with `remote`, the I/O scheduler that every remote
//! read of a run goes through (IO-6, IO-9 to IO-11, IO-13, IO-17), on the
//! HTTP client (`HttpClient`, IO-7, IO-8, IO-15, IO-16).

#![forbid(unsafe_code)]

mod batch;
mod counters;
mod env;
mod error;
#[cfg(feature = "remote")]
mod http;
mod location;
#[cfg(feature = "remote")]
mod scheduler;
mod settings;
mod source;

// Declared now so that the graph of AR-1 exists from the start; the code that
// uses it comes with later work packages.
use lasr_core as _;

pub use batch::{Batch, BatchRead, ReadKind};
pub use counters::{Counts, HostCounts, IoCounts};
pub use env::Environment;
pub use error::{Error, Failure};
#[cfg(feature = "remote")]
pub use http::{Answer, HttpClient, HttpObject};
pub use location::{Location, Url};
pub use settings::{HttpSettings, SchedulerSettings};
pub use source::{ByteSource, ByteSources, LocalFile};

/// Version of lasr-rs. Every crate of the workspace has the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether network access, the Cargo feature `remote`, is compiled in.
pub const REMOTE: bool = cfg!(feature = "remote");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_shared_with_core() {
        assert_eq!(super::VERSION, lasr_core::VERSION);
    }
}
