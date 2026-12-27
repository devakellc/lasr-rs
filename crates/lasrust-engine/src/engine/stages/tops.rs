//! `local_maximum` (ST-31): the tops of trees among the points of a chunk, or among the
//! cells of a raster, as the product that later stages take (ST-30) and as features; and
//! `multichm` (ST-39), which finds them in the layers of the canopy.
//!
//! The tops of the buffer are found like those of the core, so that a stage after this
//! one sees the trees of its neighbours. Which of them the chunk owns is said by the point
//! or by the cell alone, so that each tree of a run is one chunk's.

use std::collections::BTreeSet;
use std::error::Error as StdError;
use std::sync::Arc;

use lasrust_algo::attributes::edit_attribute;
use lasrust_algo::cells::Cells;
use lasrust_algo::tops::{self, Tops};
use lasrust_algo::{Coordinates, Mask, Motion, layers};
use lasrust_core::attribute::canonical;
use lasrust_core::flags::BUFFERED;
use lasrust_core::vector::{Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer};
use lasrust_core::vector::{Position, shortest};
use lasrust_core::{Attribute, AttributeId, Cell, NODATA, PointCloud, Scaling, StorageType};
use rayon::prelude::*;

use super::interpolate::{Neighbours, Writer, Writes};
use super::rasterize::moved_before;
use super::triangulate::Values;
use crate::describe::RECORDED;
use crate::engine::{Execute, Needs, Setup, StageChunk, StageRun};
use crate::output::OutputFiles;
use crate::pipeline::{Area, ConnectKey, Operation, Stage};
use crate::plan::{self, Core};
use crate::raster::{ChunkCells, MergedCells};
use crate::reads::{self, ReadPlan};
use crate::result::StageResult;
use crate::runner::{Error, Ordered};
use crate::trees::{Tree, TreeKey, Trees};
use crate::vectors::{ChunkVectors, Numbers, VectorOutput, VectorSum, VectorsOfChunk};

type Refusal = Box<dyn StdError + Send + Sync>;

fn failed(error: impl StdError + Send + Sync + 'static) -> Error {
    Error::Stage(Box::new(error))
}

/// The name of the layer, that of lasR.
const LAYER: &str = "layer";

/// The trees that are made features at a time, which are larger.
const FEATURES: usize = 1 << 12;

/// Why the search ended without tops.
fn of_tops(found: Result<Option<Mask>, tops::Error>) -> Result<Mask, Error> {
    found.map_err(failed)?.ok_or(Error::Stopped)
}

/// The stage.
pub(super) struct LocalMaximum<'p> {
    stage: &'p Stage,
    of: Among<'p>,
    /// The files of the features, when it has an `output`.
    vectors: Option<VectorOutput>,
    /// The name of its result.
    key: Option<&'static str>,
    /// Whether anybody takes the trees.
    is_taken: bool,
}

/// An attribute of the points that a tree has.
#[derive(Clone, Debug, PartialEq)]
struct Recorded {
    name: String,
    of: Kind,
}

/// What the `f64` of a recorded value was made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// A whole number.
    Integer,
    /// An `f32`, which is written with its own digits (IO-62).
    Single,
    /// Another number.
    Real,
}

impl Kind {
    fn of(attribute: &Attribute) -> Self {
        // It is whole in some point formats only: one type for all, that of lasR.
        if attribute.name() == canonical::SCAN_ANGLE.name() {
            return Self::Real;
        }
        match (
            attribute.storage(),
            attribute.scaling() == Scaling::IDENTITY,
        ) {
            (StorageType::F32, true) => Self::Single,
            (storage, true) if FieldType::of(storage) == Some(FieldType::Integer) => Self::Integer,
            _ => Self::Real,
        }
    }

    fn field(self) -> FieldType {
        match self {
            Self::Integer => FieldType::Integer,
            Self::Single | Self::Real => FieldType::Real,
        }
    }

    /// NaN is no value.
    fn value(self, value: f64) -> FieldValue {
        match self {
            _ if value.is_nan() => FieldValue::Missing,
            Self::Integer => FieldValue::Integer(value as i64),
            Self::Single => FieldValue::Real(shortest(value as f32)),
            Self::Real => FieldValue::Real(value),
        }
    }
}

/// What the tops are looked for among.
enum Among<'p> {
    Points {
        tops: &'p Tops,
        /// The attribute that is the highest at a top.
        attribute: &'p str,
        /// Those that a tree has of its point, which some points of the run have.
        recorded: Vec<Recorded>,
        /// That which says of a point whether it is a top.
        store_in: Option<&'p str>,
        /// Whether the points lie where their sources have them, and no matrix moved them.
        goes_by_sources: bool,
    },
    Cells(&'p Tops, Box<Raster<'p>>),
    Layers(Box<Layers<'p>>),
}

impl<'p> LocalMaximum<'p> {
    /// `None` when the operation is another one.
    pub(super) fn new(
        setup: &Setup<'p, '_>,
        warnings: &mut Vec<String>,
    ) -> Result<Option<Self>, Refusal> {
        let stage = setup.stage();
        let of = match stage.operation() {
            Operation::Multichm { res, parameters } => {
                Among::Layers(Box::new(Layers::new(setup, *res, parameters)?))
            }
            Operation::LocalMaximum {
                tops,
                attribute,
                record,
                store_in,
            } => match setup.connection(ConnectKey::Connect) {
                Some(raster) => Among::Cells(tops, Box::new(Raster::new(setup, raster.stage)?)),
                None => Among::Points {
                    tops,
                    attribute,
                    recorded: match record {
                        true => recorded(setup.plan(), setup.index(), attribute)?,
                        false => Vec::new(),
                    },
                    store_in: store_in.as_deref(),
                    goes_by_sources: setup.moved().is_none(),
                },
            },
            _ => return Ok(None),
        };
        let fields = match &of {
            Among::Points { recorded, .. } => recorded.as_slice(),
            Among::Cells(..) | Among::Layers(_) => &[],
        };
        let fields = fields
            .iter()
            .map(|r| Field::new(r.name.as_str(), r.of.field()));
        let crs = setup.crs()?;
        let layer = Layer::new(LAYER, GeometryType::Point, true, fields.collect(), crs)?;
        // The number of a tree is its place among the features (ST-30).
        let vectors = VectorOutput::new(setup.plan(), setup.index(), layer, Numbers::OfRun)?;
        let told = vectors.iter().flat_map(VectorOutput::warnings);
        warnings.extend(told.map(|text| format!("{}: {text}", setup.name())));
        Ok(Some(Self {
            stage,
            of,
            vectors,
            key: setup.description().result_key,
            is_taken: setup.is_taken(),
        }))
    }

    /// The trees among the points of a chunk, and the points that are their tops.
    fn among_points(
        &self,
        chunk: &StageChunk<'_>,
        cloud: &PointCloud,
        tops: &Tops,
        attribute: &str,
        recorded: &[Recorded],
    ) -> Result<(Trees, Mask), Error> {
        let filter = self.stage.filter().of_stage().filter(|f| !f.is_empty());
        let matched = filter.map(|filter| filter.evaluate(cloud));
        let values = Values::new(cloud, attribute);
        let z = cloud.schema().coordinates()[2];
        let top = match attribute {
            canonical::Z => search(chunk, cloud, tops, matched.as_ref(), |point| {
                z.coordinate(cloud.z()[point])
            }),
            _ => search(chunk, cloud, tops, matched.as_ref(), |point| {
                values.of(point as u32)
            }),
        }?;
        self.count(chunk, top.count(), recorded.len());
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
            .map(|of| cloud.schema().find(&of.name))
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

    /// Counts trees that are about to be written, each with so many recorded values: the
    /// plan cannot know how many there are. Those that are given are counted there too.
    fn count(&self, chunk: &StageChunk<'_>, trees: usize, values: usize) {
        if self.vectors.is_some() {
            let each = size_of::<Tree>() + values * size_of::<f64>();
            chunk.runner().needs_more((trees * each) as u64);
        }
    }

    /// The feature of a tree.
    fn feature(&self, trees: &Trees, (index, tree): (usize, &Tree)) -> Feature {
        let [x, y, z] = tree.place;
        let (z, values) = match &self.of {
            Among::Points { recorded, .. } => {
                let values = recorded.iter().zip(trees.recorded(index));
                (z, values.map(|(of, &value)| of.of.value(value)).collect())
            }
            Among::Cells(..) => (shortest(z as f32), Vec::new()),
            Among::Layers(_) => (z, Vec::new()),
        };
        Feature {
            id: None,
            geometry: Geometry::Point(Position::with_z(x, y, z)),
            values,
        }
    }

    /// Writes the trees that a chunk owns, in their order.
    fn write(
        &self,
        chunk: &StageChunk<'_>,
        vectors: &VectorOutput,
        trees: &Trees,
    ) -> Result<VectorsOfChunk, Error> {
        let mut state = ChunkVectors::default();
        let owned = trees.owned().map(|(index, tree)| {
            let feature = self.feature(trees, (index, tree));
            (tree.key, feature)
        });
        let mut owned = owned.peekable();
        while owned.peek().is_some() {
            chunk.runner().check()?;
            let features = owned.by_ref().take(FEATURES).collect();
            vectors.add_trees(chunk, &mut state, features)?;
        }
        vectors.end(chunk, state)
    }
}

fn search(
    chunk: &StageChunk<'_>,
    cloud: &PointCloud,
    tops: &Tops,
    matched: Option<&Mask>,
    value: impl Fn(usize) -> f64 + Sync,
) -> Result<Mask, Error> {
    let [x, y, _] = cloud.schema().coordinates();
    let columns = [cloud.x(), cloud.y()];
    let go_on = || !chunk.runner().is_stopped();
    of_tops(tops.of_points_while(columns, [x, y], matched, value, go_on))
}

/// The attributes that `record_attributes` gives a tree: of the usual ones those that the
/// points of a chunk have where the stage is, and the one that is the highest at a top.
fn recorded(plan: &ReadPlan<'_>, stage: usize, attribute: &str) -> Result<Vec<Recorded>, Refusal> {
    let mut names: Vec<&str> = RECORDED.iter().map(Attribute::name).collect();
    if attribute != canonical::Z && !names.contains(&attribute) {
        names.push(attribute);
    }
    let mut there: Vec<Option<Kind>> = vec![None; names.len()];
    let mut looked_at = BTreeSet::new();
    for chunk in plan.chunks().iter().filter(|chunk| plan.reads(chunk)) {
        // The schema is that of the first source.
        let first = chunk.sources().first().map(|source| source.index);
        if !looked_at.insert(first) {
            continue;
        }
        let read = plan.chunk_schema(&chunk)?;
        let schemas = reads::schemas(plan.pipeline(), plan.moves(), read.schema.schema());
        let Some(schema) = schemas.get(stage) else {
            continue;
        };
        for (name, there) in names.iter().zip(&mut there) {
            let of = match schema.find(name) {
                Some(AttributeId::Column(column)) => Kind::of(&schema.attributes()[column]),
                Some(AttributeId::Flag(_)) => Kind::Integer,
                None => continue,
            };
            // The type that holds those of all chunks.
            *there = Some(there.map_or(of, |before| match before == of {
                true => of,
                false => Kind::Real,
            }));
        }
    }
    let all = names.into_iter().zip(there);
    let there = all.filter_map(|(name, of)| {
        let name = name.to_owned();
        Some(Recorded { name, of: of? })
    });
    Ok(there.collect())
}

/// The raster among whose cells the tops are.
struct Raster<'p> {
    cells: Of,
    /// The width and the height of a cell.
    size: [f64; 2],
    /// The chunks around a chunk that share its trees, when there are several.
    neighbours: Option<Neighbours>,
    chunks: &'p plan::Chunks,
    moved: Option<Motion>,
}

/// Whose cells they are.
enum Of {
    /// Those that the chunks of the run write.
    Run {
        cells: Box<MergedCells>,
        /// Whether they have the values of a triangulation, of which one chunk writes each
        /// (ST-12), and not those of points (DM-32).
        is_interpolated: bool,
        /// How many cells beside its region a chunk may write, for a filter of cells.
        beside: Option<u32>,
    },
    /// Those of a file, which no chunk writes.
    File,
}

impl<'p> Raster<'p> {
    /// That of the stage at a place.
    fn new(setup: &Setup<'p, '_>, maker: usize) -> Result<Self, Refusal> {
        let plan = setup.plan();
        let pipeline = plan.pipeline();
        let of_run = |res: f64, window: f64, is_interpolated| -> Result<_, Refusal> {
            let independent = pipeline.catalog().independent_files;
            // Nothing moves the points between the two (OQ-321).
            let moved = moved_before(setup)?;
            let cells = MergedCells::behind(plan.chunks(), moved, res, window, independent)?;
            // As the stage itself has them.
            let (cells, beside) = match pipeline.stages()[maker].operation() {
                Operation::Focal { .. } | Operation::PitFill { .. } => {
                    let beside = plan.cells_beyond(maker);
                    (cells.reaching(beside, plan.chunks())?, Some(beside))
                }
                _ => (cells, None),
            };
            let of = Of::Run {
                cells: Box::new(cells),
                is_interpolated,
                beside,
            };
            Ok((of, [res; 2]))
        };
        let (cells, size) = match pipeline.stages()[maker].operation() {
            Operation::Rasterize { res, window, .. } => of_run(*res, *window, false)?,
            Operation::RasterizeTriangulation { res } => of_run(*res, *res, true)?,
            Operation::Spikefree { res, .. } => of_run(*res, *res, false)?,
            Operation::Focal { .. } | Operation::PitFill { .. } => {
                let res = plan.cell(maker).ok_or("its cells are not known")?;
                let first = pipeline.stages()[pipeline.maker(maker)].operation();
                let is_interpolated = matches!(first, Operation::RasterizeTriangulation { .. });
                of_run(res, res, is_interpolated)?
            }
            Operation::LoadRaster { .. } => {
                let file = plan.raster(maker).ok_or("its raster was not opened")?;
                let placement = file.grid().placement();
                (Of::File, [placement.width, placement.height])
            }
            _ => return Err("the cells of its raster are not known".into()),
        };
        Ok(Self {
            cells,
            size,
            neighbours: Neighbours::of_trees(
                plan.chunks(),
                pipeline.catalog().independent_files,
                |place| plan.gets_to(place, setup.index()),
            ),
            chunks: plan.chunks(),
            moved: setup.moved().cloned(),
        })
    }

    /// The trees among the cells that a chunk has, its buffer included.
    /// `count` is told how many, before they are there.
    fn trees(
        &self,
        chunk: &StageChunk<'_>,
        tops: &Tops,
        count: impl Fn(usize) + Sync,
    ) -> Result<Trees, Error> {
        let raster = chunk.connected_raster(ConnectKey::Connect)?;
        let (rows, cols) = (raster.rows(), raster.cols());
        let (nrows, ncols) = (rows.len(), cols.len());
        let owner = self.owner(chunk.plan())?;
        let go_on = || !chunk.runner().is_stopped();
        chunk.runner().compute(|| {
            let mut values = vec![NODATA; nrows * ncols];
            raster.copy_block(0, rows.clone(), cols.clone(), &mut values);
            let cells = Cells::new(&values, ncols, nrows, NODATA).map_err(failed)?;
            let top = of_tops(tops.of_cells_while(&cells, self.size, go_on))?;
            count(top.count());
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
                    is_owned: match raster.beyond(cell) {
                        Some(is_own) => is_own && owner.is_nearest([x, y]),
                        None => owner.has([x, y]),
                    },
                }
            };
            // As many as were counted, where growing takes up to twice that.
            let mut trees = Vec::with_capacity(top.count());
            trees.extend(top.iter().map(tree));
            Ok(Trees::new(trees))
        })?
    }

    fn owner(&self, chunk: &plan::Chunk) -> Result<Owner, Error> {
        let others = self.neighbours.as_ref();
        Ok(match &self.cells {
            Of::Run {
                cells,
                is_interpolated,
                beside,
            } => {
                let others = others.map(|all| all.of(chunk, self.chunks, cells, *beside));
                Owner::Writer {
                    writer: Box::new(Writer::new(
                        cells.of(chunk).map_err(failed)?,
                        chunk,
                        beside.is_some(),
                    )),
                    others: others.transpose()?.unwrap_or_default(),
                    is_interpolated: *is_interpolated,
                    moved: self.moved.clone(),
                }
            }
            Of::File => {
                let by = 2.0 * self.size[0].max(self.size[1]);
                let others = others.map(|all| all.around(chunk, self.chunks, by));
                let others = others.transpose()?.unwrap_or_default();
                Owner::Nearest {
                    core: (chunk.place(), chunk.core()),
                    area: chunk.clip().map(|clip| clip.area),
                    others: others.iter().map(|c| (c.place(), c.core())).collect(),
                    half: self.size.map(|side| side / 2.0),
                    back: self.moved.as_ref().and_then(Motion::inverse),
                }
            }
        })
    }
}

/// The cells in which a `multichm` finds layers.
struct Layers<'p> {
    parameters: &'p layers::Parameters,
    /// As those of a `rasterize` of the points, so that each is one chunk's.
    raster: Raster<'p>,
    /// Whether the points lie where their sources have them, and no matrix moved them.
    goes_by_sources: bool,
}

impl<'p> Layers<'p> {
    fn new(
        setup: &Setup<'p, '_>,
        res: f64,
        parameters: &'p layers::Parameters,
    ) -> Result<Self, Refusal> {
        let plan = setup.plan();
        let independent = plan.pipeline().catalog().independent_files;
        let moved = moved_before(setup)?;
        let cells = MergedCells::behind(plan.chunks(), moved, res, res, independent)?;
        cells.window_grid()?;
        let of = Of::Run {
            cells: Box::new(cells),
            is_interpolated: false,
            beside: None,
        };
        Ok(Self {
            parameters,
            raster: Raster {
                cells: of,
                size: [res; 2],
                neighbours: Neighbours::of_trees(plan.chunks(), independent, |place| {
                    plan.gets_to(place, setup.index())
                }),
                chunks: plan.chunks(),
                moved: setup.moved().cloned(),
            },
            goes_by_sources: setup.moved().is_none(),
        })
    }

    /// The trees in the cells that a chunk has, its buffer included. `count` is told how
    /// many, before they are there.
    fn trees(
        &self,
        chunk: &StageChunk<'_>,
        cloud: &PointCloud,
        matched: Option<Mask>,
        count: impl Fn(usize) + Sync,
    ) -> Result<Trees, Error> {
        if self.goes_by_sources && chunk.keeps_places() && cloud.source_places().is_none() {
            return Err(Error::Misused("points without the places of their sources"));
        }
        let Of::Run { cells, .. } = &self.raster.cells else {
            return Err(Error::Misused("layers in the cells of a file"));
        };
        let cells = cells.around(chunk.plan()).map_err(failed)?;
        let (block, grid) = (cells.block(), cells.grid());
        if block.is_empty() {
            return Ok(Trees::default());
        }
        if block.len() >= u64::from(layers::BESIDE) {
            return Err(Error::Stage(
                "its cells are too many: a larger `res` has less".into(),
            ));
        }
        let owner = self.raster.owner(chunk.plan())?;
        let frame = layers::Frame {
            corner: [grid.xmin(), grid.ymax()],
            res: grid.resolution(),
            first: [block.rows.start, block.cols.start],
            ncols: block.cols.len(),
            nrows: block.rows.len(),
        };
        let is_core = |point: usize| cloud.flags()[point] & BUFFERED == 0;
        let stop = || chunk.runner().is_stopped();
        chunk.runner().compute(|| {
            const POINTS: usize = 1 << 16;
            let mut of_points = vec![layers::BESIDE; cloud.len()];
            // The cells beyond the region of a query that are its own (DM-29).
            let of_block = |(at, to): (usize, &mut [u32])| {
                let first = at * POINTS;
                let mut own = Vec::new();
                cloud.for_each_place(first..first + to.len(), |point, x, y| {
                    let cell = cells.cell(x, y).filter(|&cell| block.contains(cell));
                    let Some(cell) = cell else { return };
                    let row = (cell.row - block.rows.start) as usize;
                    let col = (cell.col - block.cols.start) as usize;
                    to[point - first] = (row * frame.ncols + col) as u32;
                    if is_core(point) && !cells.is_of_region(cell) {
                        own.push(TreeKey::of_cell(cell));
                    }
                });
                own.sort_unstable();
                own.dedup();
                own
            };
            let own = of_points.par_chunks_mut(POINTS).enumerate();
            let own: BTreeSet<TreeKey> = own.map(of_block).flatten_iter().collect();

            let points = matched.unwrap_or_else(|| Mask::all(cloud.len()));
            let is_used = self.parameters.depth.is_used();
            let of_returns = is_used.then(|| -> Result<_, Error> {
                let core = Mask::from_fn(cloud.len(), is_core);
                Ok((first_returns(cloud)?, core))
            });
            let of_returns = of_returns.transpose()?;
            let first = (of_returns.as_ref()).map(|(are, core)| layers::FirstReturns {
                are: are.as_ref(),
                core,
                area: chunk.plan().area() * self.stretch(chunk.plan()),
            });
            let coordinates = Coordinates::of(cloud);
            let tops = layers::find(
                &coordinates,
                &points,
                first,
                &frame,
                of_points,
                self.parameters,
                &stop,
            );
            let tops = tops.map_err(|error| match error {
                layers::Error::Stopped => Error::Stopped,
                error => failed(error),
            })?;
            count(tops.len());
            let tree = |top: &layers::Top| {
                let at = top.cell as usize;
                let cell = Cell {
                    row: block.rows.start + (at / frame.ncols) as u32,
                    col: block.cols.start + (at % frame.ncols) as u32,
                };
                let [x, y] = grid.centre(cell);
                let key = TreeKey::of_cell(cell);
                Tree {
                    key,
                    place: [x, y, top.height],
                    height: top.height,
                    is_owned: match cells.has_region() && !cells.is_of_region(cell) {
                        true => own.contains(&key) && owner.is_nearest([x, y]),
                        false => owner.has([x, y]),
                    },
                }
            };
            Ok(Trees::new(tops.iter().map(tree).collect()))
        })?
    }

    /// By how much what moved the points before the stage stretches an area in x and y.
    fn stretch(&self, chunk: &plan::Chunk) -> f64 {
        let (Some(moved), Some(b)) = (&self.raster.moved, chunk.core().bounds()) else {
            return 1.0;
        };
        moved.area([
            f64::midpoint(b.xmin(), b.xmax()),
            f64::midpoint(b.ymin(), b.ymax()),
        ])
    }
}

/// Which points are first returns; `None` when they do not say.
fn first_returns(cloud: &PointCloud) -> Result<Option<Mask>, Error> {
    let Some(number) = cloud.schema().find(canonical::RETURN_NUMBER.name()) else {
        return Ok(None);
    };
    let mut values = vec![0.0; cloud.len()];
    cloud.read_f64(number, 0, &mut values).map_err(failed)?;
    Ok(Some(Mask::from_fn(cloud.len(), |point| {
        values[point] == 1.0
    })))
}

/// Which cells are those of a chunk: each is one chunk's, or one of each query and of
/// each file that is run alone.
enum Owner {
    /// The first that writes a cell has it.
    Writer {
        writer: Box<Writer>,
        others: Vec<Writer>,
        is_interpolated: bool,
        moved: Option<Motion>,
    },
    /// Nobody writes the cells. One is that of the first chunk whose core region holds its
    /// centre, or else of the first whose region touches it.
    Nearest {
        core: (usize, Core),
        /// The area of the reader, in which the centre lies then.
        area: Option<Arc<Area>>,
        others: Vec<(usize, Core)>,
        half: [f64; 2],
        back: Option<Motion>,
    },
}

impl Owner {
    /// Whether no other piece of the query is nearer to a cell beyond its region, nor as
    /// near and before this one.
    fn is_nearest(&self, centre: [f64; 2]) -> bool {
        match self {
            Self::Writer { writer, others, .. } => {
                let key = |writer: &Writer| (writer.away(centre), writer.cells().place());
                let own = key(writer);
                others.iter().all(|other| own < key(other))
            }
            Self::Nearest { .. } => self.has(centre),
        }
    }

    /// Whether the cell with this centre is one of the chunk. One that no chunk writes or
    /// touches is nobody's.
    fn has(&self, [x, y]: [f64; 2]) -> bool {
        match self {
            Self::Writer {
                writer,
                others,
                is_interpolated,
                moved,
            } => {
                let cells = writer.cells();
                let Some(cell) = cells.cell(x, y) else {
                    return false;
                };
                let writes = Writes::new(writer, others, moved.as_ref());
                if *is_interpolated {
                    return writes.has(cell);
                }
                let rank = |cells: &ChunkCells| Some((cells.rank(cell)?, cells.place()));
                let Some(own) = rank(cells) else {
                    return false;
                };
                let mut others = others.iter().filter_map(|other| rank(other.cells()));
                others.all(|other| own < other) && writes.touches(cell)
            }
            Self::Nearest {
                core,
                area,
                others,
                half,
                back,
            } => {
                let (centre, half) = match back {
                    // The run has one chunk. A cell that was turned back lies in the square
                    // around its corners.
                    Some(back) => {
                        let Some([a, b, _]) = back.point([x, y, 0.0]) else {
                            return false;
                        };
                        let mut around = [0.0_f64; 2];
                        for [dx, dy] in [[half[0], half[1]], [half[0], -half[1]]] {
                            for by in [-1.0, 1.0] {
                                let corner = [x + by * dx, y + by * dy, 0.0];
                                let Some([c, d, _]) = back.point(corner) else {
                                    return false;
                                };
                                around[0] = around[0].max((c - a).abs());
                                around[1] = around[1].max((d - b).abs());
                            }
                        }
                        ([a, b], around)
                    }
                    None => ([x, y], *half),
                };
                if area
                    .as_ref()
                    .is_some_and(|area| !area.contains(centre[0], centre[1]))
                {
                    return false;
                }
                let rank = |(place, core): &(usize, Core)| {
                    let away = beside(core, centre, half)?;
                    Some((away, *place))
                };
                let Some(own) = rank(core) else {
                    return false;
                };
                others.iter().filter_map(rank).all(|other| own < other)
            }
        }
    }
}

/// Whether the centre of a cell with these halves of its sides lies beside a core region;
/// `None` when the region does not touch the cell.
fn beside(core: &Core, [x, y]: [f64; 2], [width, height]: [f64; 2]) -> Option<bool> {
    let away = |v: f64, low: f64, high: f64| (low - v).max(v - high).max(0.0);
    match *core {
        Core::Rectangle(b) => {
            let by = [away(x, b.xmin(), b.xmax()), away(y, b.ymin(), b.ymax())];
            (by[0] <= width && by[1] <= height).then_some(by != [0.0; 2])
        }
        Core::Disc {
            x: centre_x,
            y: centre_y,
            radius,
        } => {
            // From the centre of the disc to the nearest place of the cell.
            let by = [
                away(centre_x, x - width, x + width),
                away(centre_y, y - height, y + height),
            ];
            let is_beside = (x - centre_x).hypot(y - centre_y) > radius;
            (by[0].hypot(by[1]) <= radius).then_some(is_beside)
        }
        Core::Empty => None,
    }
}

impl Execute for LocalMaximum<'_> {
    type State = Trees;
    type Part = Trees;
    type Output = VectorsOfChunk;
    type Sum = VectorSum;

    fn needs(&self, threads: usize) -> Needs {
        let vectors = self.vectors.as_ref();
        vectors.map_or_else(Needs::default, |vectors| {
            let mut needs = vectors.needs(threads, 1);
            // Those that are made at a time.
            let values = match &self.of {
                Among::Points { recorded, .. } => recorded.len(),
                Among::Cells(..) | Among::Layers(_) => 0,
            };
            let each = size_of::<(TreeKey, Feature)>() + values * size_of::<FieldValue>();
            needs.chunk += (FEATURES * each) as u64;
            needs
        })
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        self.vectors.as_mut().map_or(Ok(()), |v| v.prepare(files))
    }

    fn sink(&self) -> Option<&dyn Ordered> {
        self.vectors.as_ref()?.sink()
    }

    fn grown(&self) -> u64 {
        self.vectors.as_ref().map_or(0, VectorOutput::grown)
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<Trees, Error> {
        Ok(Trees::default())
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Trees, Error> {
        let (tops, attribute, recorded, store_in, goes_by_sources) = match &self.of {
            Among::Points {
                tops,
                attribute,
                recorded,
                store_in,
                goes_by_sources,
            } => (tops, attribute, recorded, store_in, goes_by_sources),
            Among::Layers(layers) if self.is_taken || self.vectors.is_some() => {
                let filter = self.stage.filter().of_stage().filter(|f| !f.is_empty());
                let matched = filter.map(|filter| filter.evaluate(points));
                return layers.trees(chunk, points, matched, |trees| self.count(chunk, trees, 0));
            }
            Among::Cells(..) | Among::Layers(_) => return Ok(Trees::default()),
        };
        if !self.is_taken && store_in.is_none() && self.vectors.is_none() {
            return Ok(Trees::default());
        }
        if *goes_by_sources && chunk.keeps_places() && points.source_places().is_none() {
            return Err(Error::Misused("points without the places of their sources"));
        }
        let (trees, top) = self.among_points(chunk, points, tops, attribute, recorded)?;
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

    fn end(&self, chunk: &StageChunk<'_>, state: Trees) -> Result<VectorsOfChunk, Error> {
        if !self.is_taken && self.vectors.is_none() {
            return Ok(VectorsOfChunk::default());
        }
        let trees = match &self.of {
            Among::Points { .. } | Among::Layers(_) => state,
            Among::Cells(tops, raster) => {
                raster.trees(chunk, tops, |trees| self.count(chunk, trees, 0))?
            }
        };
        let written = match &self.vectors {
            Some(vectors) => self.write(chunk, vectors, &trees)?,
            None => VectorsOfChunk::default(),
        };
        if self.is_taken {
            chunk.give(trees)?;
        }
        Ok(written)
    }

    fn commit(&self, _: &StageChunk<'_>, output: &mut VectorsOfChunk) -> Result<(), Error> {
        self.vectors.as_ref().map_or(Ok(()), |v| v.commit(output))
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut VectorSum,
        _: &plan::Chunk,
        output: Option<VectorsOfChunk>,
    ) -> Result<(), Error> {
        let vectors = self.vectors.as_ref();
        vectors.map_or(Ok(()), |v| v.join(run, sum, output))
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut VectorSum) -> Result<(), Error> {
        self.vectors.as_ref().map_or(Ok(()), |v| v.finish(run, sum))
    }

    fn result(&self, run: &StageRun<'_>, sum: VectorSum) -> Result<Option<StageResult>, Error> {
        let (Some(vectors), Some(key)) = (&self.vectors, self.key) else {
            return Ok(None);
        };
        let files = vectors.result(run, sum)?;
        Ok(Some(StageResult::Vectors { key, files }))
    }
}

#[cfg(test)]
mod tests {
    use lasrust_core::BoundingBox;

    use super::*;
    use crate::pipeline::Query;
    use crate::plan::random::Random;
    use crate::plan::{Buffer, Chunks, Cutting, Source};

    /// However a run is cut, each cell that a chunk can write, and each cell of a file that
    /// a core region touches, is one chunk's, of a query or of a file that is run alone one
    /// of each, and no other cell is anybody's.
    #[test]
    fn each_cell_has_one_owner() {
        let mut r = Random::new(5);
        let bounds = |b: [f64; 4]| BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap();
        // The cells that several could have.
        let (mut shared, mut apart) = ([0_i32; 3], 0);
        for round in 0..if cfg!(miri) { 4 } else { 96 } {
            let area = |r: &mut Random| {
                let [x, y, w, h] = [40.0, 40.0, 25.0, 25.0].map(|most| most * r.unit());
                [x, y, x + w, y + h]
            };
            let sources = (0..1 + r.below(4)).map(|_| Source {
                stem: "s".into(),
                bounds: bounds(area(&mut r)),
            });
            let sources = sources.collect();
            let queries: Vec<Query> = match round % 4 {
                0 => (0..3)
                    .map(|_| Query::Circle {
                        x: 60.0 * r.unit(),
                        y: 60.0 * r.unit(),
                        radius: 15.0 * r.unit(),
                    })
                    .collect(),
                1 => (0..3)
                    .map(|_| Query::Rectangle(bounds(area(&mut r))))
                    .collect(),
                _ => Vec::new(),
            };
            let cutting = Cutting {
                chunk: if round % 4 == 2 { 11.3 } else { 0.0 },
                queries: &queries,
                noprocess: None,
                buffer: Buffer::new(2.0, []).unwrap(),
            };
            let Ok(chunks) = Chunks::new(sources, &cutting) else {
                continue;
            };
            let kind = round / 4 % 3;
            // By file, each alone or with the others.
            let independent = round % 8 == 7;
            let (cells, size) = match kind {
                // The windows of points reach other chunks.
                0 | 1 => {
                    let (res, window) = [(1.0, 1.0), (1.5, 9.0)][kind];
                    let cells = MergedCells::new(&chunks, res, window, independent);
                    let of = Of::Run {
                        cells: Box::new(cells.unwrap()),
                        is_interpolated: false,
                        beside: None,
                    };
                    (of, [res; 2])
                }
                _ => (Of::File, [1.3, 0.7]),
            };
            let raster = Raster {
                cells,
                size,
                neighbours: Neighbours::of_trees(&chunks, independent, |_| true),
                chunks: &chunks,
                moved: None,
            };
            let owners = chunks.iter().map(|chunk| raster.owner(&chunk).unwrap());
            let owners: Vec<Owner> = owners.collect();
            let indices: Vec<usize> = chunks.iter().map(|chunk| chunk.index()).collect();
            // Every cell far around all chunks.
            let origin = match &raster.cells {
                Of::Run { cells, .. } => [cells.grid().xmin(), cells.grid().ymax()],
                Of::File => [0.4, 64.3],
            };
            let around =
                |at: f64, size: f64| ((at - 40.0) / size) as i32..((at + 40.0) / size) as i32;
            for col in around(30.0 - origin[0], size[0]) {
                for row in around(origin[1] - 30.0, size[1]) {
                    let centre = [
                        origin[0] + (f64::from(col) + 0.5) * size[0],
                        origin[1] - (f64::from(row) + 0.5) * size[1],
                    ];
                    let can = |owner: &Owner| match owner {
                        Owner::Writer { writer, .. } => {
                            let cells = writer.cells();
                            let cell = cells.cell(centre[0], centre[1]);
                            cell.is_some_and(|cell| cells.rank(cell).is_some())
                        }
                        Owner::Nearest { core, half, .. } => {
                            beside(&core.1, centre, *half).is_some()
                        }
                    };
                    let which = |is: &dyn Fn(&Owner) -> bool| -> Vec<usize> {
                        let all = indices.iter().zip(&owners);
                        all.filter(|(_, owner)| is(owner))
                            .map(|(of, _)| *of)
                            .collect()
                    };
                    let (can, have) = (which(&can), which(&|owner| owner.has(centre)));
                    if independent || !queries.is_empty() {
                        assert_eq!(have, can, "{round}: {centre:?}");
                        apart += i32::from(can.len() > 1);
                    } else {
                        assert_eq!(have.len(), can.len().min(1), "{round}: {centre:?}, {can:?}");
                        shared[kind] += i32::from(can.len() > 1);
                    }
                }
            }
        }
        assert!(
            cfg!(miri) || shared.iter().all(|&n| n > 200) && apart > 200,
            "{shared:?} {apart}"
        );
    }

    /// The centre decides, and where none holds it the first that touches the cell.
    #[test]
    fn a_cell_of_a_file_is_that_of_the_region_that_holds_its_centre() {
        let of = |b: [f64; 4]| Core::Rectangle(BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap());
        let half = [1.0, 0.5];
        let region = of([0.0, 0.0, 10.0, 10.0]);
        assert_eq!(beside(&region, [10.0, 5.0], half), Some(false));
        assert_eq!(beside(&region, [10.9, 5.0], half), Some(true));
        assert_eq!(beside(&region, [11.1, 5.0], half), None);
        assert_eq!(beside(&region, [5.0, 10.4], half), Some(true));
        assert_eq!(beside(&region, [5.0, 10.6], half), None);
        let disc = Core::Disc {
            x: 0.0,
            y: 0.0,
            radius: 5.0,
        };
        assert_eq!(beside(&disc, [3.0, 4.0], half), Some(false));
        assert_eq!(beside(&disc, [3.5, 4.0], half), Some(true));
        assert_eq!(beside(&disc, [5.0, 4.0], half), None);
        // Near its rim: the centre inside, beside it, and the nearest side alone inside.
        assert_eq!(beside(&disc, [4.8, 0.0], half), Some(false));
        assert_eq!(beside(&disc, [5.9, 0.0], half), Some(true));
        assert_eq!(beside(&disc, [6.1, 0.0], half), None);
        assert_eq!(beside(&Core::Empty, [0.0; 2], half), None);
    }
}
