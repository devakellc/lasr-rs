//! `spikefree` (ST-16): the surface of a canopy, of which `rasterize` writes the cells.

use std::fmt;

use lasrust_algo::spikefree::{self, Parameters, Surface};
use lasrust_algo::{Mask, StageFilter};
use lasrust_core::{BoundingBox, PointCloud, Scaling};

use super::densify;
use crate::describe::SURFACE_BUFFER;
use crate::engine::{Setup, StageChunk};
use crate::plan::Chunk;
use crate::raster::{ChunkCells, Layout, Moved, Patch, Regions, grown};
use crate::runner::Error;

/// How far outside the box of the run its coarse cells begin under a query, in metres:
/// lasR's buffer, which is in the box from which it counts them (D330).
const BEYOND_QUERIES: f64 = 2.0;

/// What makes the cells.
pub(super) struct Spikefree<'c> {
    filter: Option<&'c StageFilter>,
    parameters: Parameters,
    /// The box of the run, over which its coarse cells lie (D306, D325, D330).
    run: BoundingBox,
    /// The scales and offsets in which every chunk is triangulated (D308), those of the
    /// first source of the catalog that the run reads, and that source.
    scaling: Option<([Scaling; 3], String)>,
    reach: f64,
}

/// A point that has no place in the numbers of the run.
#[derive(Debug, PartialEq)]
struct Beyond {
    axis: &'static str,
    value: f64,
    scaling: Scaling,
    source: String,
}

impl fmt::Display for Beyond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a point has {} = {}, which does not fit in the scale {} and the offset {} of {}: \
             the surface of every chunk is made in those of the first source. Name a source of \
             a coarser scale first, or run the sources apart",
            self.axis,
            self.value,
            self.scaling.scale(),
            self.scaling.offset(),
            self.source
        )
    }
}

impl std::error::Error for Beyond {}

impl<'c> Spikefree<'c> {
    /// For points that `moved` has moved.
    pub(super) fn new(
        setup: &Setup<'_, 'c>,
        parameters: Parameters,
        moved: Option<&Moved>,
    ) -> Result<Self, lasrust_core::Error> {
        let (plan, stage) = (setup.plan(), setup.index());
        let comes = |chunk: &Chunk| {
            plan.reads(chunk) && plan.stopped_at(chunk).is_none_or(|stopped| stopped > stage)
        };
        // However the run is cut: the first chunk need not read the first of them.
        let read = plan.chunks().iter().filter(comes);
        let first = read.flat_map(|chunk| chunk.sources().iter().map(|s| s.index).min());
        let first = first.min().map(|index| &plan.catalog().sources()[index]);
        let scaling = first.and_then(|source| {
            let scaling = source.scaling()?;
            Some((scaling, source.location().to_string()))
        });
        let unit = plan.metres_of_unit(setup.index());
        let mut run = plan.chunks().raster_bounds();
        if let Some(moved) = moved {
            run = moved.around(&run)?;
        }
        if plan.chunks().by_query() {
            run = grown(&run, BEYOND_QUERIES / unit)?;
        }
        Ok(Self {
            filter: setup.stage().filter().of_stage(),
            parameters,
            run,
            scaling,
            reach: SURFACE_BUFFER / unit,
        })
    }

    /// How far around a cell the points count for it, as far as the stage asks for them
    /// (D307).
    pub(super) fn reach(&self) -> f64 {
        self.reach
    }

    /// The surface of the points of a chunk, those of its buffer included. With
    /// `by_sources` their X and Y are those of the sources; a matrix has moved them
    /// otherwise, in a run of one chunk (D251), whose scales are those of the run.
    pub(super) fn of(
        &self,
        chunk: &StageChunk<'_>,
        points: &PointCloud,
        by_sources: bool,
    ) -> Result<Surface, Error> {
        let filter = self.filter.filter(|filter| !filter.is_empty());
        let mask: Option<Mask> = filter.map(|filter| filter.evaluate(points));
        // The points can lie beyond the box that their source declares, by which the chunk
        // was let in.
        if let Some(bounds) = densify::around(points) {
            let sides = [bounds.xmax() - bounds.xmin(), bounds.ymax() - bounds.ymin()];
            let count = mask.as_ref().map_or(points.len(), Mask::count);
            let bytes = Surface::memory(count as u64, sides, &self.parameters);
            let more = bytes.saturating_sub(chunk.laid());
            chunk.runner().needs_more(more);
        }
        let stop = || chunk.runner().check().is_err();
        let surface = |columns, scaling| {
            let (mask, run) = (mask.as_ref(), Some(self.run));
            Surface::new(columns, scaling, mask, run, self.parameters, &stop)
        };
        let own = points.schema().coordinates();
        let made = match &self.scaling {
            Some((scaling, source)) if by_sources && *scaling != own => {
                let columns = converted(points, *scaling, source);
                let [x, y, z] = &columns.map_err(|error| Error::Stage(Box::new(error)))?;
                surface([x, y, z], *scaling)
            }
            _ => surface([points.x(), points.y(), points.z()], own),
        };
        let surface = match made {
            Ok(surface) => surface,
            Err(spikefree::Error::Stopped) => {
                chunk.runner().check()?;
                return Err(Error::Misused("a surface was stopped, and the run was not"));
            }
            Err(error) => return Err(Error::Stage(Box::new(error))),
        };
        if surface.refused() > 0 {
            chunk.warn(format!(
                "{} points are not in the surface: their X or Y is stored as the least or the \
                 greatest number there is",
                surface.refused()
            ));
        }
        Ok(surface)
    }
}

/// The heights of a surface at the centres of these cells, or of those in the region of a
/// chunk alone (D357), and whether there is one at any of these cells.
pub(super) fn patch(
    surface: &Surface,
    layout: &Layout,
    cells: &ChunkCells,
    regions: Option<&Regions>,
) -> (Patch, bool) {
    let block = cells.block().clone();
    let mut values = vec![0.0; block.len() as usize];
    let (rows, cols) = (block.rows.clone(), block.cols.clone());
    surface.fill(layout.grid(), rows, cols, &mut values);
    let has_value = values.iter().any(|&value| value != lasrust_core::NODATA);
    let mut patch = Patch::of_block(layout, block.clone());
    let is_in = regions.map(|regions| regions.of(&block));
    for (at, (cell, value)) in block.cells().zip(values).enumerate() {
        if is_in.as_ref().is_some_and(|is_in| !is_in[at]) {
            continue;
        }
        if let (Some(_), Some(slot)) = (cells.rank(cell), patch.slot(cell)) {
            patch.add(0, slot, value);
        }
    }
    (patch, has_value)
}

/// The columns of the points in these scales and offsets. X and Y are taken as the
/// sources give them, so that they are rounded once, whichever chunk reads them.
fn converted(
    points: &PointCloud,
    scaling: [Scaling; 3],
    source: &str,
) -> Result<[Vec<i32>; 3], Beyond> {
    let of = |axis: usize, value: f64| {
        scaling[axis].stored(value).ok_or_else(|| Beyond {
            axis: ["X", "Y", "Z"][axis],
            value,
            scaling: scaling[axis],
            source: source.to_owned(),
        })
    };
    let mut beyond = None;
    let mut columns = [const { Vec::new() }; 3];
    for column in &mut columns {
        column.reserve_exact(points.len());
    }
    points.for_each_place(0..points.len(), |_, x, y| {
        for (axis, value) in [x, y].into_iter().enumerate() {
            match of(axis, value) {
                Ok(stored) => columns[axis].push(stored),
                Err(error) => beyond = beyond.take().or(Some(error)),
            }
        }
    });
    if let Some(beyond) = beyond {
        return Err(beyond);
    }
    let own = points.schema().coordinates()[2];
    for &z in points.z() {
        columns[2].push(of(2, own.coordinate(z))?);
    }
    Ok(columns)
}

#[cfg(test)]
mod tests {
    use lasrust_core::{Schema, ValuesMut};

    use super::*;

    fn scaled(scale: f64, offset: f64) -> Scaling {
        Scaling::new(scale, offset).unwrap()
    }

    fn cloud(scaling: Scaling, stored: &[i32]) -> PointCloud {
        let schema = Schema::new(scaling, scaling, scaling);
        let mut cloud = PointCloud::new(schema, stored.len());
        for axis in 0..3 {
            let ValuesMut::I32(column) = cloud.values_mut(axis) else {
                unreachable!("a coordinate")
            };
            column.copy_from_slice(stored);
        }
        cloud
    }

    /// Each value is that of the nearest step of the other scale.
    #[test]
    fn coordinates_are_put_in_the_scale_of_the_run() {
        let points = cloud(scaled(0.01, 100.0), &[-100, 0, 13, 5000]);
        let to = [scaled(0.1, 90.0), scaled(0.001, 0.0), scaled(1.0, 0.0)];
        let made = converted(&points, to, "a.las").unwrap();
        assert_eq!(made[0], [90, 100, 101, 600]);
        assert_eq!(made[1], [99_000, 100_000, 100_130, 150_000]);
        assert_eq!(made[2], [99, 100, 100, 150]);
    }

    #[test]
    fn a_coordinate_that_has_no_place_there_is_an_error() {
        let points = cloud(scaled(1.0, 0.0), &[1, 3_000]);
        for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
            let mut to = [scaled(1.0, 0.0); 3];
            to[axis] = scaled(1e-6, 0.0);
            let error = converted(&points, to, "a.las").unwrap_err();
            let text = error.to_string();
            let start = format!("a point has {name} = 3000, which does not fit in the scale");
            assert!(text.starts_with(&start), "{text}");
            assert!(text.contains("of a.las"), "{text}");
        }
    }
}
