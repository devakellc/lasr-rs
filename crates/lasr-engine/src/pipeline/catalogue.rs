//! The stages of lasR that lasr-rs does not support, and what it says of each
//! (EN-8, section 8 of the specification).

use std::fmt;

/// Why a stage of a pipeline is refused by name (EN-8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unsupported {
    /// Planned: the phase of the plan that delivers it.
    Planned(u8),
    /// Planned if there is room for it: the phase that may deliver it.
    Optional(u8),
    /// Left to a later version than the first.
    Deferred(&'static str),
    /// Not planned at all.
    NotPlanned(&'static str),
    /// No stage of lasR has this name.
    Unknown,
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Planned(phase) => write!(
                f,
                "is not supported yet: it is planned for phase {phase} of lasr-rs"
            ),
            Self::Optional(phase) => write!(
                f,
                "is not supported: it is optional in phase {phase} of lasr-rs"
            ),
            Self::Deferred(why) => {
                write!(
                    f,
                    "is not supported: it is deferred to a later version ({why})"
                )
            }
            Self::NotPlanned(why) => write!(f, "is not supported and not planned: {why}"),
            Self::Unknown => f.write_str("is not a stage of lasR"),
        }
    }
}

const USER_CODE: Unsupported = Unsupported::NotPlanned("it runs R or Python code");

/// Of the readers of R objects, which a `build_catalog` asks for by its
/// `type`.
pub(super) const R_OBJECTS: Unsupported = Unsupported::NotPlanned("it reads an object of R");

/// Of `rasterize` with `connect`.
pub(super) const TRIANGULATION: Unsupported = Unsupported::Planned(3);

/// Of `triangulate` with an `output`.
pub(super) const VECTORS: Unsupported = Unsupported::Planned(4);

/// Of `write_las` to a `.copc.laz` file.
pub(super) const COPC: Unsupported = Unsupported::Planned(5);

/// Why the stage of this `algoname`, which is none of those supported, is
/// refused: the table of section 8.
pub(super) fn unsupported(algoname: &str) -> Unsupported {
    match algoname {
        "sort" | "sampling_voxel" | "sampling_pixel" | "sampling_poisson" | "filter_grid"
        | "load_raster" | "focal" | "pit_fill" | "spikefree" | "classify_with_sor"
        | "classify_with_ipf" | "classify_with_ivf" | "classify_with_csf" | "classify_with_ptd" => {
            Unsupported::Planned(3)
        }
        "local_maximum" | "region_growing" | "hulls" | "svd" | "neighborhood_metrics" => {
            Unsupported::Planned(4)
        }
        "write_cog" => Unsupported::Planned(5),
        "write_lax" => Unsupported::Optional(5),
        "write_vpc" => Unsupported::Deferred("it needs the footprints of the files in WGS 84"),
        "write_pcd" => Unsupported::Deferred("PCD files"),
        "aggregate" | "callback" => USER_CODE,
        "xptr" => R_OBJECTS,
        _ => Unsupported::Unknown,
    }
}
