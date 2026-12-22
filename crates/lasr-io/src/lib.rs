//! Input and output of lasr-rs: byte sources, I/O scheduler, point formats,
//! GeoTIFF and vectors.
//!
//! This crate depends only on lasr-core (AR-1) and is usable on its own as a
//! library (AR-3). Network access is behind the Cargo feature `remote`, on by
//! default (AR-4): without it the crate holds no native code, and opening a
//! remote location is an error that says so.
//!
//! What is built so far is the ground of section 5.1 and of part of 5.2:
//! locations ([`Location`], IO-2 to IO-4), byte sources ([`ByteSource`],
//! IO-1, IO-5) and, with `remote`, the HTTP client that remote sources read
//! through (`HttpClient`, IO-7, IO-8, IO-15, IO-16 and the connections of
//! IO-13); bytes in memory read as a source ([`MemorySource`]); and the LAS
//! reader of section 5.4 ([`las`], IO-22 to IO-24), whose tolerances come
//! back to the caller as [`Warning`]s. With `remote` there is also what S3
//! needs of section 5.3 before its objects can be opened (`s3`, IO-18 to
//! IO-21): signed requests, credentials, regions and endpoints.

#![forbid(unsafe_code)]

mod env;
mod error;
#[cfg(feature = "remote")]
mod http;
pub mod las;
mod location;
mod memory;
#[cfg(feature = "remote")]
pub mod s3;
mod settings;
mod source;
mod warning;

pub use env::Environment;
pub use error::{Error, Failure};
#[cfg(feature = "remote")]
pub use http::{Answer, EndpointClient, HttpClient, HttpObject};
pub use location::{Location, Url};
pub use memory::MemorySource;
pub use settings::HttpSettings;
pub use source::{ByteSource, ByteSources, LocalFile};
pub use warning::{MAX_WARNINGS_PER_KIND, Warning, WarningKind};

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
