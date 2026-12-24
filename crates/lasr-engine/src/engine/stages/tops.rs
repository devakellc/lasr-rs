//! `local_maximum` (ST-31): the tops of trees among the points of a chunk, or among the
//! cells of a raster, as the product that later stages take (ST-30).
//!
//! The tops of the buffer are found like those of the core, so that a stage after this
//! one sees the trees of its neighbours. Which of them the chunk owns is said by the point
//! or by the cell alone, so that each tree of a run is one chunk's.

use std::collections::BTreeSet;
use std::error::Error as StdError;
use std::sync::Arc;

use lasr_algo::attributes::edit_attribute;
use lasr_algo::cells::Cells;
use lasr_algo::tops::{self, Tops};
use lasr_algo::{Mask, Matrix};
use lasr_core::attribute::canonical;
use lasr_core::flags::BUFFERED;
use lasr_core::{Cell, NODATA, PointCloud};

use super::interpolate::{Neighbours, Writer, Writes};
use super::rasterize::moved_before;
use super::triangulate::Values;
use crate::describe::RECORDED;
use crate::engine::{Execute, Setup, StageChunk, StageRun};
use crate::pipeline::{ConnectKey, Operation, Stage};
use crate::plan;
use crate::raster::MergedCells;
use crate::reads::{self, ReadPlan};
use crate::result::StageResult;
use crate::runner::Error;
use crate::trees::{Tree, TreeKey, Trees};

type Refusal = Box<dyn StdError + Send + Sync>;

fn failed(error: impl StdError + Send + Sync + 'static) -> Error {
    Error::Stage(Box::new(error))
}

/// Why the search ended without tops.
fn of_tops(found: Result<Option<Mask>, tops::Error>) -> Result<Mask, Error> {
    found.map_err(failed)?.ok_or(Error::Stopped)
}

/// The stage.
pub(super) struct LocalMaximum<'p> {
    stage: &'p Stage,
    tops: &'p Tops,
    of: Among<'p>,
    /// Whether anybody takes the trees.
    is_taken: bool,
}

/// What the tops are looked for among.
enum Among<'p> {
    Points {
        /// The attribute that is the highest at a top.
        attribute: &'p str,
        /// Those that a tree has of its point, which some points of the run have.
        recorded: Vec<String>,
        /// That which says of a point whether it is a top.
        store_in: Option<&'p str>,
        /// Whether the points lie where their sources have them, and no matrix moved them.
        goes_by_sources: bool,
    },
    Cells(Box<Raster<'p>>),
}

impl<'p> LocalMaximum<'p> {
    /// `None` when the operation is another one.
    pub(super) fn new(setup: &Setup<'p, '_>) -> Result<Option<Self>, Refusal> {
        let stage = setup.stage();
        let Operation::LocalMaximum {
            tops,
            attribute,
            record,
            store_in,
        } = stage.operation()
        else {
            return Ok(None);
        };
        let of = match setup.connection(ConnectKey::Connect) {
            Some(raster) => Among::Cells(Box::new(Raster::new(setup, raster.stage)?)),
            None => Among::Points {
                attribute,
                recorded: match record {
                    true => recorded(setup.plan(), setup.index(), attribute)?,
                    false => Vec::new(),
                },
                store_in: store_in.as_deref(),
                goes_by_sources: setup.moved().is_none(),
            },
        };
        Ok(Some(Self {
            stage,
            tops,
            of,
            is_taken: setup.is_taken(),
        }))
    }

    /// The trees among the points of a chunk, and the points that are their tops.
    fn among_points(
        &self,
        chunk: &StageChunk<'_>,
        cloud: &PointCloud,
        attribute: &str,
        recorded: &[String],
    ) -> Result<(Trees, Mask), Error> {
        let filter = self.stage.filter().of_stage().filter(|f| !f.is_empty());
        let matched = filter.map(|filter| filter.evaluate(cloud));
        let values = Values::new(cloud, attribute);
        let z = cloud.schema().coordinates()[2];
        let top = match attribute {
            canonical::Z => self.search(chunk, cloud, matched.as_ref(), |point| {
                z.coordinate(cloud.z()[point])
            }),
            _ => self.search(chunk, cloud, matched.as_ref(), |point| {
                values.of(point as u32)
            }),
        }?;
        let mut trees = Vec::with_capacity(top.count());
        for point in top.iter() {
            // The same whatever source the chunk begins with.
            let mut place = [0.0, 0.0, z.coordinate(cloud.z()[point])];
            cloud.for_each_place(point..point + 1, |_, x, y| [place[0], place[1]] = [x, y]);
            trees.push(Tree {
                key: TreeKey::of_point(place[0], place[1]),
                place,
                height: values.of(point as u32),
                is_owned: cloud.flags()[point] & BUFFERED == 0,
            });
        }
        let columns: Vec<_> = recorded
            .iter()
            .map(|name| cloud.schema().find(name))
            .collect();
        let mut recorded = Vec::with_capacity(trees.len() * columns.len());
        for point in top.iter() {
            recorded.extend(columns.iter().map(|column| {
                // No value where the points of this chunk do not have what others have.
                let mut value = [f64::NAN];
                let read = column.map(|column| cloud.read_f64(column, point, &mut value));
                match read {
                    Some(Ok(())) => value[0],
                    _ => f64::NAN,
                }
            }));
        }
        Ok((Trees::with_recorded(trees, recorded, columns.len()), top))
    }

    fn search(
        &self,
        chunk: &StageChunk<'_>,
        cloud: &PointCloud,
        matched: Option<&Mask>,
        value: impl Fn(usize) -> f64 + Sync,
    ) -> Result<Mask, Error> {
        let [x, y, _] = cloud.schema().coordinates();
        let columns = [cloud.x(), cloud.y()];
        let go_on = || !chunk.runner().is_stopped();
        of_tops((self.tops).of_points_while(columns, [x, y], matched, value, go_on))
    }
}

/// The attributes that `record_attributes` gives a tree: of the usual ones those that the
/// points of a chunk have where the stage is, and the one that is the highest at a top.
fn recorded(plan: &ReadPlan<'_>, stage: usize, attribute: &str) -> Result<Vec<String>, Refusal> {
    let mut names: Vec<&str> = RECORDED.iter().map(|of| of.name()).collect();
    if attribute != canonical::Z && !names.contains(&attribute) {
        names.push(attribute);
    }
    let mut there: BTreeSet<&str> = BTreeSet::new();
    let mut looked_at = BTreeSet::new();
    for chunk in plan.chunks().iter().filter(|chunk| plan.reads(chunk)) {
        // The schema is that of the first source.
        let first = chunk.sources().first().map(|source| source.index);
        if !looked_at.insert(first) {
            continue;
        }
        let read = plan.chunk_schema(&chunk)?;
        let schemas = reads::schemas(plan.pipeline(), read.schema.schema());
        if let Some(schema) = schemas.get(stage) {
            there.extend(names.iter().filter(|name| schema.find(name).is_some()));
        }
    }
    names.retain(|name| there.contains(name));
    Ok(names.into_iter().map(str::to_owned).collect())
}

/// The raster among whose cells the tops are.
struct Raster<'p> {
    /// The cells that the chunks write.
    cells: MergedCells,
    /// The chunks around a chunk, when there are several.
    neighbours: Option<Neighbours>,
    chunks: &'p plan::Chunks,
    /// Whether its cells have the values of a triangulation, of which one chunk writes
    /// each (ST-12), and not those of points (DM-32).
    is_interpolated: bool,
    moved: Option<Matrix>,
}

impl<'p> Raster<'p> {
    /// That of the stage at a place.
    fn new(setup: &Setup<'p, '_>, maker: usize) -> Result<Self, Refusal> {
        let plan = setup.plan();
        let (res, window, is_interpolated) = match plan.pipeline().stages()[maker].operation() {
            Operation::Rasterize { res, window, .. } => (*res, *window, false),
            Operation::RasterizeTriangulation { res } => (*res, *res, true),
            _ => return Err("the cells of this raster are not known to it".into()),
        };
        let independent = plan.pipeline().catalog().independent_files;
        // Nothing moves the points between the two (OQ-321).
        let moved = moved_before(setup)?;
        Ok(Self {
            cells: MergedCells::behind(plan.chunks(), moved, res, window, independent)?,
            neighbours: Neighbours::new(plan.chunks()),
            chunks: plan.chunks(),
            is_interpolated,
            moved: setup.moved(),
        })
    }

    /// The trees among the cells that a chunk has, its buffer included.
    fn trees(&self, chunk: &StageChunk<'_>, tops: &Tops) -> Result<Trees, Error> {
        let raster = chunk.connected_raster(ConnectKey::Connect)?;
        let (rows, cols) = (raster.rows(), raster.cols());
        let (nrows, ncols) = (rows.len(), cols.len());
        let owner = Owner::new(self, chunk.plan())?;
        let resolution = self.cells.grid().resolution();
        let go_on = || !chunk.runner().is_stopped();
        chunk.runner().compute(|| {
            let mut values = vec![NODATA; nrows * ncols];
            raster.copy_block(0, rows.clone(), cols.clone(), &mut values);
            let cells = Cells::new(&values, ncols, nrows, NODATA).map_err(failed)?;
            let top = of_tops(tops.of_cells_while(&cells, resolution, go_on))?;
            let tree = |at: usize| {
                // Within the window, whose numbers are `u32`.
                let cell = Cell {
                    row: rows.start + (at / ncols) as u32,
                    col: cols.start + (at % ncols) as u32,
                };
                let [x, y] = raster.centre(cell);
                let height = f64::from(values[at]);
                Tree {
                    key: TreeKey::of_cell(cell),
                    place: [x, y, height],
                    height,
                    is_owned: owner.has([x, y]),
                }
            };
            Ok(Trees::new(top.iter().map(tree).collect()))
        })?
    }
}

/// Which cells are those of a chunk: each is one chunk's, the first to write it.
struct Owner<'a> {
    of: &'a Raster<'a>,
    writer: Writer,
    others: Vec<Writer>,
}

impl<'a> Owner<'a> {
    fn new(of: &'a Raster<'_>, chunk: &plan::Chunk) -> Result<Self, Error> {
        let others = of.neighbours.as_ref();
        let others = others.map(|all| all.of(chunk, of.chunks, &of.cells));
        Ok(Self {
            of,
            writer: Writer::new(of.cells.of(chunk).map_err(failed)?, chunk),
            others: others.transpose()?.unwrap_or_default(),
        })
    }

    /// Whether the cell with this centre is one of the chunk. One beyond the raster of the
    /// run is nobody's.
    fn has(&self, [x, y]: [f64; 2]) -> bool {
        let cells = self.writer.cells();
        let Some(cell) = cells.cell(x, y) else {
            return false;
        };
        let writes = Writes::new(&self.writer, &self.others, self.of.moved.as_ref());
        if self.of.is_interpolated {
            return writes.has(cell);
        }
        let rank = |cells: &crate::raster::ChunkCells| {
            let rank = cells.rank(cell)?;
            Some((rank, cells.place()))
        };
        let Some(own) = rank(cells) else {
            return false;
        };
        let mut others = self.others.iter().map(|other| rank(other.cells()));
        !others.any(|other| other.is_some_and(|other| other < own)) && writes.touches(cell)
    }
}

impl Execute for LocalMaximum<'_> {
    type State = Trees;
    type Part = Trees;
    type Output = ();
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<Trees, Error> {
        Ok(Trees::default())
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Trees, Error> {
        let Among::Points {
            attribute,
            recorded,
            store_in,
            goes_by_sources,
        } = &self.of
        else {
            return Ok(Trees::default());
        };
        if !self.is_taken && store_in.is_none() {
            return Ok(Trees::default());
        }
        if *goes_by_sources && chunk.keeps_places() && points.source_places().is_none() {
            return Err(Error::Misused("points without the places of their sources"));
        }
        let (trees, top) = self.among_points(chunk, points, attribute, recorded)?;
        if let Some(name) = store_in {
            let cloud = Arc::make_mut(points);
            edit_attribute(cloud, name, 0.0, None).map_err(failed)?;
            edit_attribute(cloud, name, 1.0, Some(&top)).map_err(failed)?;
        }
        Ok(trees)
    }

    fn take(&self, _: &StageChunk<'_>, state: &mut Trees, part: Trees) -> Result<(), Error> {
        // Its points came in one call: the run is loaded.
        *state = part;
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, state: Trees) -> Result<(), Error> {
        if !self.is_taken {
            return Ok(());
        }
        chunk.give(match &self.of {
            Among::Points { .. } => state,
            Among::Cells(raster) => raster.trees(chunk, self.tops)?,
        })
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}
