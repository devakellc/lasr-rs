//! Algorithms and spatial indexes of lasr-rs, working on columns.
//!
//! This crate depends only on lasr-core (AR-1). It performs no I/O and does
//! not depend on lasr-io (AR-2): an algorithm is a function of columns,
//! indexes and parameters.

#![forbid(unsafe_code)]

// Declared now so that the graph of AR-1 exists from the start; the code that
// uses it comes with later work packages.
use lasr_core as _;

/// Version of lasr-rs. Every crate of the workspace has the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_shared_with_core() {
        assert_eq!(super::VERSION, lasr_core::VERSION);
    }
}
