//! Input and output of lasr-rs: byte sources, I/O scheduler, point formats,
//! GeoTIFF and vectors.
//!
//! This crate depends only on lasr-core (AR-1) and is usable on its own as a
//! library (AR-3). Network access is behind the Cargo feature `remote`, on by
//! default (AR-4).

#![forbid(unsafe_code)]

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
