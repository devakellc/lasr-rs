//! Core types of lasr-rs: schema, attributes, columns, point cloud,
//! coordinates, raster grid, CRS metadata and errors (section 4 of the
//! specification).
//!
//! | Module | Content |
//! |---|---|
//! | [`attribute`] | Storage types (DM-1), the value of a stored number (DM-13), the canonical attributes (DM-2) |
//! | [`alias`] | The aliases of lasR for the canonical attributes (DM-5, appendix A) |
//! | [`flags`] | The flags column: the six LAS flags and the engine's marks, one byte per point |
//! | [`schema`] | The ordered attributes of a point cloud |
//! | [`column`](mod@column) | Columns as contiguous typed arrays (DM-11, BN-2) |
//! | [`cloud`] | The point cloud of a chunk and what it carries (DM-7, DM-8) |
//! | [`record`] | LAS records, as read |
//! | [`grid`] | Grid alignment (DM-28), the cell of a point (DM-29), the integer cell path (DM-16) |
//! | [`places`] | The coordinates of points as their sources give them (DM-29, D136) |
//! | [`raster`] | Rasters (DM-26) |
//! | [`vector`] | Layers of vector outputs and their features (DM-34) |
//! | [`crs`] | CRS metadata (DM-35, DM-36) and the EPSG table (DM-40) |
//!
//! This crate depends on no other crate of the workspace (AR-1).

#![deny(unsafe_code)]

pub mod alias;
pub mod attribute;
// The only module of this crate allowed to contain `unsafe` code (QR-15).
#[allow(unsafe_code)]
mod cast;
pub mod cloud;
pub mod column;
pub mod crs;
mod error;
pub mod flags;
pub mod grid;
pub mod places;
pub mod raster;
pub mod record;
pub mod schema;
pub mod vector;
mod whose;

pub use alias::canonical_of_alias;
pub use attribute::{Attribute, EXTRA_BYTES_DESCRIPTOR, Scaling, StorageType, extra_bytes_size};
pub use cloud::{GpsTimeType, Header, PointCloud};
pub use column::{Column, Element, Values, ValuesMut};
pub use crs::{Crs, CrsInfo, CrsKind, CrsSource, LinearUnit};
pub use error::Error;
pub use flags::Flag;
pub use grid::{BoundingBox, Cell, Grid, IntegerGrid, Refusal};
pub use places::SourcePlaces;
pub use raster::{Band, NODATA, Raster, RasterView, ReadTiles, TILE_CELLS, TILE_SIZE, Tile};
pub use record::{Payload, Record};
pub use schema::{AttributeId, Schema};
pub use vector::{Feature, Field, FieldType, FieldValue, Geometry, Layer, Polygon, Position};
pub use whose::{Owner, Whose};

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
