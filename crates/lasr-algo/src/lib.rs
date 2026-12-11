//! Algorithms and spatial indexes of lasr-rs, working on columns.
//!
//! This crate depends only on lasr-core (AR-1). It performs no I/O and does
//! not depend on lasr-io (AR-2): an algorithm is a function of columns,
//! indexes and parameters.

#![forbid(unsafe_code)]

/// Version of lasr-rs. Every crate of the workspace has the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_shared_with_core() {
        assert_eq!(super::VERSION, lasr_core::VERSION);
    }
}
