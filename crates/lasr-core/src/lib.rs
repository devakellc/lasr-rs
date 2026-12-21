//! Core types of lasr-rs: schema, columns, point cloud, regions, raster grid,
//! CRS metadata and errors.
//!
//! This crate depends on no other crate of the workspace (AR-1).

#![deny(unsafe_code)]

// The only module of this crate allowed to contain `unsafe` code (QR-15).
#[allow(unsafe_code)]
mod cast;

/// Version of lasr-rs. Every crate of the workspace has the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_has_three_numeric_parts() {
        let parts: Vec<&str> = VERSION.split('.').collect();
        assert_eq!(parts.len(), 3, "{VERSION}");
        for part in parts {
            assert!(!part.is_empty(), "{VERSION}");
            assert!(part.bytes().all(|b| b.is_ascii_digit()), "{VERSION}");
        }
    }
}
