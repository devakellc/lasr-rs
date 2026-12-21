//! Input and output of lasr-rs: byte sources, I/O scheduler, point formats,
//! GeoTIFF and vectors.
//!
//! This crate depends only on lasr-core (AR-1) and is usable on its own as a
//! library (AR-3). Network access is behind the Cargo feature `remote`, on by
//! default (AR-4).
//!
//! What is built so far: locations ([`Location`], IO-2 to IO-4) and byte
//! sources ([`ByteSource`], IO-1, IO-5).

#![forbid(unsafe_code)]

mod error;
mod location;
mod source;

// Declared now so that the graph of AR-1 exists from the start; the code that
// uses it comes with later work packages.
use lasr_core as _;

pub use error::{Error, Failure};
pub use location::{Location, Url};
pub use source::{ByteSource, LocalFile};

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
