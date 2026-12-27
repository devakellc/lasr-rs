//! The encodings of the GPS times of the tiles of an EPT dataset, which only their
//! own headers say (D137).

use lasrust_core::PointCloud;
use lasrust_core::cloud::GpsTimeType;
use lasrust_core::flags::BUFFERED;
use lasrust_io::las::LasFile;

/// The encodings of the GPS times that points of an EPT dataset have, by the headers
/// of their tiles. Of other sources there are none here: the catalog knows theirs
/// ([`Source::gps_encoding`](lasrust_io::CatalogSource::gps_encoding)), and the plan has
/// compared them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileTimes(pub(super) u8);

/// How far the bits of the points of the buffer lie from those of the core.
const OF_BUFFER: u32 = 2;

fn bit(encoding: GpsTimeType) -> u8 {
    match encoding {
        GpsTimeType::Week => 1,
        GpsTimeType::AdjustedStandard => 2,
    }
}

impl TileTimes {
    /// Whether there are points with times of this encoding: core points or, when
    /// `buffer` says so, points of the buffer too.
    pub fn has(self, encoding: GpsTimeType, buffer: bool) -> bool {
        let all = if buffer {
            self.0 | self.0 >> OF_BUFFER
        } else {
            self.0
        };
        all & bit(encoding) != 0
    }

    /// Notes on the points of a tile what its header says, for
    /// [`taken`](Self::taken): a cloud keeps its header while its points are picked
    /// and converted.
    pub(super) fn note(points: &mut PointCloud, tile: &LasFile) {
        let header = points.header_mut();
        header.has_gps_times = tile.header().point_format().has_gps_time();
        header.gps_time_type = tile.header().gps_time_type();
    }

    /// Those of a batch, before the stages get it, and without a header.
    pub(super) fn taken(points: &mut PointCloud) -> Self {
        let Some(encoding) = points.header().gps_encoding() else {
            return Self::default();
        };
        *points.header_mut() = Default::default();
        let buffered = points.flags().iter().filter(|&f| f & BUFFERED != 0).count();
        let core = u8::from(buffered < points.len()) * bit(encoding);
        let of_buffer = u8::from(buffered > 0) * bit(encoding);
        Self(core | of_buffer << OF_BUFFER)
    }
}
