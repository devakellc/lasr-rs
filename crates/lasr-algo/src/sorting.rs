//! Points in the order of the cells of a grid: the stage `sort`.
//!
//! Ported from lasR at the reference commit `c16f7aa9`, tag `v0.23` (GPL-3.0):
//! the order that `LASRsort::process` of `src/LASRstages/sort.cpp` gives (see
//! `THIRD_PARTY.md`).

use std::num::NonZeroU16;

use lasr_core::{Column, Error, PointCloud, Values};
use rayon::prelude::*;

use crate::cells::{CellError, Cells, Coordinates, Lattice};
use crate::mask::Mask;
use crate::removal::WORK;

/// The side of the cells of lasR's `sort`, in metres.
pub const CELL: f64 = 50.0;

/// The order of all points by cells of side `size`, those of DM-28 and DM-29:
/// row by row from the north, each from the west, and the points of a cell in
/// the order of the cloud. Element `i` is the point that comes to place `i`,
/// for [`reorder`]. Sorting twice changes nothing more.
///
/// # Errors
///
/// When `size` is not a finite number above 0, or too small to tell the cells
/// of the coordinates apart.
pub fn by_cells(coordinates: &Coordinates, size: f64) -> Result<Vec<u32>, CellError> {
    let all = Mask::all(coordinates.len());
    Ok(Cells::of(&Lattice::cells(size)?, coordinates, &all)?.points)
}

/// Puts the points of a cloud into an order, as [`by_cells`] gives it: all its
/// columns and flags. Beside the cloud it needs the memory of one column at a
/// time. Indexes built on the cloud no longer hold (DM-10).
///
/// # Errors
///
/// None that a cloud can give: those of [`PointCloud::replace_columns`].
///
/// # Panics
///
/// When the order is not of as many points as the cloud, or names one that is
/// not there. It is not checked that it names each once.
pub fn reorder(cloud: &mut PointCloud, order: &[u32]) -> Result<(), Error> {
    assert_eq!(order.len(), cloud.len(), "the order of another cloud");
    // Before the cloud is taken apart.
    let last = order.par_iter().max();
    assert!(
        last.is_none_or(|&last| (last as usize) < order.len()),
        "an order that names a point beyond the cloud"
    );
    let flags = gather(cloud.flags(), order);
    cloud.replace_columns(flags, |column| match column.values() {
        Values::U8(v) => gather(v, order).into(),
        Values::I8(v) => gather(v, order).into(),
        Values::U16(v) => gather(v, order).into(),
        Values::I16(v) => gather(v, order).into(),
        Values::U32(v) => gather(v, order).into(),
        Values::I32(v) => gather(v, order).into(),
        Values::U64(v) => gather(v, order).into(),
        Values::I64(v) => gather(v, order).into(),
        Values::F32(v) => gather(v, order).into(),
        Values::F64(v) => gather(v, order).into(),
        Values::Bytes { width, data } => gather_bytes(width, data, order),
    })
}

fn gather<T: Copy + Send + Sync>(values: &[T], order: &[u32]) -> Vec<T> {
    let order = order.par_iter().with_min_len(WORK);
    order.map(|&point| values[point as usize]).collect()
}

fn gather_bytes(width: NonZeroU16, data: &[u8], order: &[u32]) -> Column {
    let w = usize::from(width.get());
    let mut out = vec![0; data.len()];
    out.par_chunks_mut(WORK * w)
        .zip(order.par_chunks(WORK))
        .for_each(|(out, order)| {
            for (out, &point) in out.chunks_exact_mut(w).zip(order) {
                out.copy_from_slice(&data[point as usize * w..][..w]);
            }
        });
    // `out` holds whole values.
    Column::from_bytes(width, out).unwrap_or_else(|e| unreachable!("{e}"))
}
