//! The stages on voxels and cells: `sampling_voxel`, `sampling_pixel`,
//! `sampling_poisson`, `filter_grid`, `classify_with_ivf` and `sort` (FX-17 to FX-22),
//! and `keep_latest` (FX-36).
//!
//! What they do to a point goes by those around it, those of the buffer included, so
//! that they need a chunk loaded and a buffer (EN-15). The points of the buffer are
//! treated like those of the core: a chunk does to them what the chunk that owns them
//! does, as far as the buffer lets it see, and the stages after it find them so.

use lasrust_algo::attributes::edit_attribute;
use lasrust_algo::removal::{compact, mark_removed};
use lasrust_algo::sampling::{self, Choice, Order};
use lasrust_algo::{Coordinates, Mask, Operand, isolated as kernel, sorting};
use lasrust_core::attribute::canonical;
use lasrust_core::{Crs, CrsKind, PointCloud};
use rayon::prelude::*;

use super::Refused;
use crate::engine::{Execute, Points, Setup, StageChunk};
use crate::pipeline::{Operation, PixelMethod, Stage};
use crate::runner::Error;

fn failed(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Stage(Box::new(error))
}

/// The points that the filter of a stage matches: all without one.
fn matched(stage: &Stage, cloud: &PointCloud) -> Mask {
    let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
    filter.map_or_else(|| Mask::all(cloud.len()), |filter| filter.evaluate(cloud))
}

/// The order of the points that a `shuffle_size` asks for.
fn order(chunk: &StageChunk<'_>, shuffle_size: i32) -> Order {
    if shuffle_size > 0 {
        chunk.random_order()
    } else {
        Order::Cloud
    }
}

/// The value of an attribute of every point.
fn values(cloud: &PointCloud, attribute: &str) -> Vec<f64> {
    const BLOCK: usize = 1 << 16;
    let mut values = vec![0.0; cloud.len()];
    // A name without attribute was refused with the pipeline.
    if let Some(operand) = Operand::parse(attribute) {
        let blocks = values.par_chunks_mut(BLOCK).enumerate();
        blocks.for_each(|(block, out)| operand.read(cloud, block * BLOCK, out));
    }
    values
}

/// The stages that keep some points of those that their filter matches: `sampling_*`,
/// `keep_latest`, and `filter_grid`, which deletes the others too (EN-29).
pub(super) fn keep<'p>(setup: &Setup<'p, '_>) -> impl Execute + use<'p> {
    let stage: &'p Stage = setup.stage();
    Points(move |chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
        let points = matched(stage, cloud);
        let coordinates = Coordinates::of(cloud);
        let gone = match stage.operation() {
            Operation::SamplingVoxel { res, shuffle_size } => {
                sampling::voxels(&coordinates, &points, *res, order(chunk, *shuffle_size))
            }
            Operation::SamplingPoisson {
                distance,
                shuffle_size,
            } => {
                let order = order(chunk, *shuffle_size);
                sampling::poisson(&coordinates, &points, *distance, order)
            }
            Operation::SamplingPixel {
                res,
                method,
                use_attribute,
                shuffle_size,
            } => {
                let compared;
                let choice = match method {
                    PixelMethod::Random => Choice::First(order(chunk, *shuffle_size)),
                    PixelMethod::Min => {
                        compared = values(cloud, use_attribute);
                        Choice::Lowest(&compared)
                    }
                    PixelMethod::Max => {
                        compared = values(cloud, use_attribute);
                        Choice::Highest(&compared)
                    }
                };
                sampling::pixels(&coordinates, &points, *res, choice)
            }
            Operation::FilterGrid { res, operator } => {
                sampling::grid(&coordinates, &points, *res, *operator)
            }
            Operation::KeepLatest {
                res,
                window,
                use_attribute,
            } => {
                let times = values(cloud, use_attribute);
                sampling::latest(&coordinates, &points, *res, &times, *window)
            }
            _ => return Err(Error::Misused("a stage that keeps no points of cells")),
        };
        let gone = gone.map_err(failed)?;
        if matches!(stage.operation(), Operation::FilterGrid { .. }) {
            let left_out = Mask::from_fn(cloud.len(), |point| !points.contains(point));
            mark_removed(cloud, &left_out);
        }
        mark_removed(cloud, &gone);
        compact(cloud).map_err(failed)?;
        Ok(())
    })
}

/// `classify_with_ivf`: gives a class to the points that its filter matches and that
/// have fewer than `n` of these in the voxels around theirs.
pub(super) fn isolated<'p>(
    setup: &Setup<'p, '_>,
    res: [f64; 3],
    n: u32,
    class: u8,
) -> impl Execute + use<'p> {
    let stage: &'p Stage = setup.stage();
    Points(move |_: &StageChunk<'_>, cloud: &mut PointCloud| {
        let points = matched(stage, cloud);
        let coordinates = Coordinates::of(cloud);
        let isolated = kernel::isolated(&coordinates, &points, res, n).map_err(failed)?;
        let attribute = canonical::CLASSIFICATION;
        edit_attribute(cloud, attribute.name(), f64::from(class), Some(&isolated)).map_err(failed)
    })
}

/// `sort`: puts the points in the order of cells of 50 m.
pub(super) fn sort<'p>(setup: &Setup<'p, '_>) -> Result<impl Execute + use<'p>, Refused> {
    let crs = setup.crs().map_err(|error| Refused {
        stage: setup.name(),
        error: Box::new(error),
    })?;
    let side = side(crs.as_ref());
    Ok(Points(move |_: &StageChunk<'_>, cloud: &mut PointCloud| {
        let order = sorting::by_cells(&Coordinates::of(cloud), side).map_err(failed)?;
        sorting::reorder(cloud, &order).map_err(failed)
    }))
}

/// 50 m along the equator in degrees (D274).
const DEGREES: f64 = 0.00045;

/// The side of the cells of `sort` in the unit of the coordinates (FX-22): of metres
/// where the CRS says nothing.
fn side(crs: Option<&Crs>) -> f64 {
    let Some(info) = crs.map(Crs::info) else {
        return sorting::CELL;
    };
    match &info.linear_unit {
        Some(unit) => sorting::CELL / unit.factor,
        None if info.horizontal_kind == Some(CrsKind::Geographic) => DEGREES,
        None => sorting::CELL,
    }
}

#[cfg(test)]
mod tests {
    use lasrust_core::{Column, Scaling, Schema};

    use super::*;

    /// They are read in blocks.
    #[test]
    fn values_of_many_points_are_their_own() {
        let x: Vec<i32> = (0..150_000).collect();
        let column = || Column::from(x.clone());
        let schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY);
        let columns = vec![column(), column(), column()];
        let cloud = PointCloud::from_columns(schema, columns, vec![0; x.len()]).unwrap();
        let expected: Vec<f64> = x.iter().copied().map(f64::from).collect();
        assert!(values(&cloud, "Z") == expected);
    }

    #[test]
    fn a_cell_of_sort_is_50_m_in_the_unit_of_the_crs() {
        let of = |epsg| side(Some(&Crs::given(Some(epsg), None).unwrap().unwrap().crs));
        assert_eq!(side(None), 50.0);
        assert_eq!(of(2949), 50.0);
        // Feet, US survey feet, degrees.
        assert!((of(2222) - 164.041_995).abs() < 1e-6);
        assert!((of(2225) - 164.041_667).abs() < 1e-6);
        assert_eq!(of(4326), 0.00045);
        // One that does not say.
        let local = Crs::given(None, Some("LOCAL_CS[\"here\"]"))
            .unwrap()
            .unwrap();
        assert_eq!(local.crs.info().linear_unit, None);
        assert_eq!(side(Some(&local.crs)), 50.0);
    }
}
