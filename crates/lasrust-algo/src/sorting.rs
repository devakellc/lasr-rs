//! Points in the order of the cells of a grid: the stage `sort`.
//!
//! Ported from lasR at the reference commit `c16f7aa9`, tag `v0.23` (GPL-3.0):
//! the order that `LASRsort::process` of `src/LASRstages/sort.cpp` gives (see
//! `THIRD_PARTY.md`).

use std::num::NonZeroU16;

use lasrust_core::{Column, Error, PointCloud, Values};
use rayon::prelude::*;

use crate::mask::Mask;
use crate::removal::WORK;
use crate::voxels::{CellError, Cells, Coordinates, Lattice};

/// The side of the cells of the stage `sort`, in metres. The caller converts it
/// to the unit of the CRS: 164.04 for feet, where lasR takes 15.24 (FX-22).
pub const CELL: f64 = 50.0;

/// The order of all points by cells of side `size`, in the unit of the
/// coordinates ([`CELL`] is in metres), those of DM-28 and DM-29:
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
/// columns, its flags, the places that its sources give and the owners. Beside the cloud it needs the memory of one column at a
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
    let mut places = cloud.take_source_places();
    if let Some(places) = &mut places {
        places.reorder(order);
    }
    let owners = cloud.take_owners().map(|owners| gather(&owners, order));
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
    })?;
    cloud.set_source_places(places);
    cloud.set_owners(owners);
    Ok(())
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

#[cfg(test)]
mod tests {
    use lasrust_core::{Scaling, SourcePlaces};

    use super::*;
    use crate::removal::tests::{cloud, picked};

    #[test]
    fn a_cloud_is_put_into_an_order_with_all_its_columns() {
        for n in [0, 1, 1000, WORK + 5] {
            let mut sorted = cloud(n);
            // X and Y are the numbers of the points: rows from the greatest Y.
            let order = by_cells(&Coordinates::of(&sorted), 10.0).unwrap();
            reorder(&mut sorted, &order).unwrap();
            // Rows are closed to the north.
            let mut expected: Vec<usize> = (0..n).collect();
            expected.sort_by_key(|&i| std::cmp::Reverse(i.div_ceil(10)));
            assert_eq!(sorted, picked(&cloud(n), &expected), "{n}");
            let again = by_cells(&Coordinates::of(&sorted), 10.0).unwrap();
            assert!(again.into_iter().eq(0..n as u32));
        }
    }

    #[test]
    fn the_places_of_the_sources_go_along() {
        let mut moved = cloud(3);
        let of = |stored: Vec<i32>, scale| {
            SourcePlaces::new(
                stored.clone(),
                stored,
                [Scaling::new(scale, 0.0).unwrap(); 2],
            )
        };
        let places = [of(vec![1, 2], 0.5), of(vec![3], 0.25)];
        moved.set_source_places(Some(SourcePlaces::joined(&places)));
        reorder(&mut moved, &[1, 2, 0]).unwrap();
        let expected = [of(vec![2], 0.5), of(vec![3], 0.25), of(vec![1], 0.5)];
        assert_eq!(
            moved.source_places(),
            Some(&SourcePlaces::joined(&expected))
        );
    }

    #[test]
    #[should_panic(expected = "beyond the cloud")]
    fn an_order_of_other_points_panics() {
        let _ = reorder(&mut cloud(2), &[0, 2]);
    }
}
