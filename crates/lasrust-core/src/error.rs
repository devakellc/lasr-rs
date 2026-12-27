//! The error type of lasrust-core. The crates above wrap it, adding what this
//! crate cannot know, such as the source a value came from.

use std::fmt;

use crate::attribute::StorageType;

/// An error of lasrust-core. Each message names the attribute, the value or the
/// code at fault.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// A scale that is zero or not finite, or an offset that is not finite.
    InvalidScaling {
        /// The scale given.
        scale: f64,
        /// The offset given.
        offset: f64,
    },
    /// Two attributes of a schema with the same name.
    DuplicateAttribute {
        /// The name.
        name: String,
    },
    /// An attribute of a vector layer without a name (DM-34).
    UnnamedAttribute,
    /// A feature that departs from what its layer declares, or whose geometry
    /// is none (DM-34).
    InvalidFeature {
        /// What it has, and what it should have.
        reason: String,
    },
    /// Columns that do not match the schema in number (DM-7).
    ColumnCount {
        /// The number of attributes of the schema.
        expected: usize,
        /// The number of columns given.
        found: usize,
    },
    /// A column whose length differs from the cloud's (DM-7).
    ColumnLength {
        /// The attribute of the column; `flags` for the flags column.
        attribute: String,
        /// The number of points of the cloud.
        expected: usize,
        /// The number of values of the column.
        found: usize,
    },
    /// A column whose storage differs from its attribute's.
    ColumnStorage {
        /// The attribute of the column.
        attribute: String,
        /// The storage of the attribute.
        expected: StorageType,
        /// The storage of the column.
        found: StorageType,
    },
    /// Opaque bytes whose length is not a whole number of values.
    OpaqueLength {
        /// The width of one value, in bytes.
        width: u16,
        /// The number of bytes given.
        length: usize,
    },
    /// More points than a cloud holds (DM-12):
    /// [`MAX_POINTS`](crate::cloud::MAX_POINTS).
    TooManyPoints {
        /// The number of points given.
        points: u64,
    },
    /// A numeric value asked of an attribute that holds opaque bytes.
    NotNumeric {
        /// The attribute.
        attribute: String,
    },
    /// A bounding box with an edge that is not finite or a minimum above its
    /// maximum.
    InvalidBox {
        /// West edge.
        xmin: f64,
        /// South edge.
        ymin: f64,
        /// East edge.
        xmax: f64,
        /// North edge.
        ymax: f64,
    },
    /// A raster resolution that is not finite and positive.
    InvalidResolution {
        /// The resolution given.
        resolution: f64,
    },
    /// A box and a resolution that make no usable grid: the aligned edges
    /// overflow `f64`, the resolution is too fine for coordinates so large
    /// that `f64` cannot tell the edges of a cell apart, or the grid would
    /// have more columns or rows than `u32` holds.
    InvalidGrid {
        /// West edge of the box.
        xmin: f64,
        /// South edge of the box.
        ymin: f64,
        /// East edge of the box.
        xmax: f64,
        /// North edge of the box.
        ymax: f64,
        /// The resolution given.
        resolution: f64,
        /// What is wrong.
        reason: &'static str,
    },
    /// A raster whose cells cannot be held in memory on this platform.
    RasterTooLarge {
        /// The number of columns.
        ncols: u32,
        /// The number of rows.
        nrows: u32,
    },
    /// A raster without band (DM-26).
    NoBand,
    /// A WKT string that cannot be parsed.
    Wkt {
        /// Byte offset of the fault in the string.
        position: usize,
        /// What is wrong there.
        reason: &'static str,
    },
    /// A WKT string longer than
    /// [`MAX_PARSED_WKT`](crate::crs::MAX_PARSED_WKT), which is not parsed
    /// (D75).
    WktTooLong {
        /// Its length in bytes.
        length: usize,
    },
    /// A GeoTIFF key directory that cannot be parsed.
    GeoKeys {
        /// What is wrong.
        reason: &'static str,
    },
    /// An EPSG code that the EPSG table does not hold (DM-40).
    EpsgNotInTable {
        /// The code.
        code: u32,
    },
    /// An EPSG code given for heights that the EPSG table holds, which has no vertical one
    /// (DM-37).
    EpsgNotVertical {
        /// The code.
        code: u32,
    },
    /// Opaque extra bytes whose descriptor describes another number of
    /// bytes (DM-3).
    DescriptorWidth {
        /// The width of the attribute.
        width: u16,
        /// The bytes its descriptor describes.
        size: usize,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidScaling { scale, offset } => write!(
                f,
                "invalid scale {scale} with offset {offset}: a scale must be finite and not \
                 zero, an offset finite"
            ),
            Self::DuplicateAttribute { name } => {
                write!(f, "the attribute '{name}' is defined twice")
            }
            Self::UnnamedAttribute => write!(f, "an attribute has no name"),
            Self::InvalidFeature { reason } => {
                write!(f, "a feature is not one of its layer: {reason}")
            }
            Self::ColumnCount { expected, found } => write!(
                f,
                "{found} columns given for a schema of {expected} attributes"
            ),
            Self::ColumnLength {
                attribute,
                expected,
                found,
            } => write!(
                f,
                "the column '{attribute}' holds {found} values, the point cloud {expected} points"
            ),
            Self::ColumnStorage {
                attribute,
                expected,
                found,
            } => write!(
                f,
                "the column '{attribute}' holds {found} values, its attribute is stored as {expected}"
            ),
            Self::OpaqueLength { width, length } => write!(
                f,
                "{length} bytes are not a whole number of values of {width} bytes"
            ),
            Self::TooManyPoints { points } => write!(
                f,
                "a point cloud holds at most {} points, not {points}",
                crate::cloud::MAX_POINTS
            ),
            Self::NotNumeric { attribute } => write!(
                f,
                "the attribute '{attribute}' holds opaque bytes, which have no numeric value"
            ),
            Self::InvalidBox {
                xmin,
                ymin,
                xmax,
                ymax,
            } => write!(
                f,
                "invalid bounding box [{xmin}, {ymin}, {xmax}, {ymax}]: edges must be finite and \
                 each minimum at most its maximum"
            ),
            Self::InvalidResolution { resolution } => write!(
                f,
                "invalid resolution {resolution}: a resolution must be finite and positive"
            ),
            Self::InvalidGrid {
                xmin,
                ymin,
                xmax,
                ymax,
                resolution,
                reason,
            } => write!(
                f,
                "no grid of resolution {resolution} over [{xmin}, {ymin}, {xmax}, {ymax}]: {reason}"
            ),
            Self::RasterTooLarge { ncols, nrows } => write!(
                f,
                "a raster of {ncols} columns and {nrows} rows does not fit in memory"
            ),
            Self::NoBand => write!(f, "a raster needs at least one band"),
            Self::Wkt { position, reason } => {
                write!(f, "malformed WKT at byte {position}: {reason}")
            }
            Self::WktTooLong { length } => write!(
                f,
                "the WKT is {length} bytes long; one of more than {} bytes is not parsed",
                crate::crs::MAX_PARSED_WKT
            ),
            Self::GeoKeys { reason } => write!(f, "malformed GeoTIFF key directory: {reason}"),
            Self::EpsgNotVertical { code } => {
                write!(f, "EPSG:{code}, given for the heights, is no vertical CRS")
            }
            Self::EpsgNotInTable { code } => {
                write!(
                    f,
                    "EPSG code {code} is not in the EPSG table of lasrust, which has no vertical \
                     CRS: give the WKT of the CRS"
                )
            }
            Self::DescriptorWidth { width, size } => write!(
                f,
                "an extra-bytes descriptor of {size} bytes cannot describe an attribute of \
                 {width} bytes"
            ),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_name_the_attribute_the_value_and_the_code() {
        let cases = [
            (
                Error::NotNumeric {
                    attribute: "raw".into(),
                },
                "'raw'",
            ),
            (
                Error::InvalidScaling {
                    scale: 0.0,
                    offset: 5.0,
                },
                "scale 0 with offset 5",
            ),
            (
                Error::InvalidResolution { resolution: -1.5 },
                "resolution -1.5",
            ),
            (Error::EpsgNotInTable { code: 5703 }, "EPSG code 5703"),
            (Error::EpsgNotVertical { code: 4326 }, "EPSG:4326"),
            (
                Error::ColumnStorage {
                    attribute: "Intensity".into(),
                    expected: StorageType::U16,
                    found: StorageType::I32,
                },
                "'Intensity' holds i32 values, its attribute is stored as u16",
            ),
            (
                Error::Wkt {
                    position: 12,
                    reason: "unterminated quoted text",
                },
                "byte 12: unterminated quoted text",
            ),
            (
                Error::WktTooLong { length: 100_001 },
                "100001 bytes long; one of more than 100000 bytes is not parsed",
            ),
        ];
        for (error, expected) in cases {
            let message = error.to_string();
            assert!(message.contains(expected), "{message}");
        }
    }
}
