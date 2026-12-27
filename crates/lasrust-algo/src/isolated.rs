//! Points with few others around: the stage `classify_with_ivf`, the isolated
//! voxel filter.
//!
//! Ported from lasR at the reference commit `c16f7aa9`, tag `v0.23` (GPL-3.0):
//! what `LASRivf::process` of `src/LASRstages/ivf.cpp` counts, but not its
//! array of all the voxels of a box (see `THIRD_PARTY.md`).

use rayon::prelude::*;

use crate::mask::Mask;
use crate::voxels::{CellError, Cells, Coordinates, Lattice};

/// The points of `points` that are isolated: there are fewer than `n` of these
/// points in the 26 voxels around theirs. The stage `classify_with_ivf` gives
/// them its class, with
/// [`edit_attribute`](crate::attributes::edit_attribute).
///
/// The voxels have the sides `sizes` along X, Y and Z, on whole multiples of
/// them; a point on a side is in the voxel above, east or north of it. The
/// points of the voxel itself do not count, as in lasR, however many they are.
///
/// The voxels around a point reach less than twice their side from it, which
/// is the buffer that a chunk needs ([`buffer`]).
///
/// # Errors
///
/// When a size is not a finite number above 0, or too small to tell the voxels
/// of the coordinates apart.
///
/// # Panics
///
/// When the mask is not of as many points as the coordinates.
pub fn isolated(
    coordinates: &Coordinates,
    points: &Mask,
    sizes: [f64; 3],
    n: u32,
) -> Result<Mask, CellError> {
    let lattice = Lattice::voxels(sizes)?;
    let (cells, neighbours) = Cells::with_neighbours(&lattice, coordinates, points)?;
    let few: Vec<bool> = neighbours
        .par_iter()
        .enumerate()
        .with_min_len(1 << 10)
        .map(|(cell, around)| {
            let others = around.iter().filter(|&other| other != cell);
            let count: usize = others.map(|other| cells.range(other).len()).sum();
            count < n as usize
        })
        .collect();
    let mut isolated = Mask::none(coordinates.len());
    for cell in (0..cells.len()).filter(|&cell| few[cell]) {
        for &point in &cells.points[cells.range(cell)] {
            isolated.insert(point as usize);
        }
    }
    Ok(isolated)
}

/// The buffer with which every chunk finds the same points isolated: twice the
/// longer side of a voxel in the plane. lasR asks for one side. A chunk that is a disc
/// needs twice the diagonal (FX-17).
pub fn buffer(sizes: [f64; 3]) -> f64 {
    2.0 * sizes[0].max(sizes[1])
}
