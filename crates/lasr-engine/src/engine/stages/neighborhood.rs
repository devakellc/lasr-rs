//! `neighborhood_metrics` (ST-36): the metrics of the points around each tree, a feature
//! with the number of the tree for each that the chunk owns.

use std::error::Error as StdError;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use lasr_algo::index::{KdTree, Neighbour, Points as Neighbours};
use lasr_algo::shape::Near;
use lasr_algo::{Mask, Sample};
use lasr_core::vector::{Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer};
use lasr_core::vector::{Position, shortest};
use lasr_core::{NODATA, PointCloud};
use rayon::prelude::*;

use super::shape::Beyond;
use crate::engine::{Execute, Needs, Setup, StageChunk, StageRun};
use crate::output::OutputFiles;
use crate::pipeline::{ConnectKey, Metrics, Stage};
use crate::plan;
use crate::result::StageResult;
use crate::runner::{Error, Ordered};
use crate::trees::{Features, Owners, Tree, TreeKey, Trees};
use crate::vectors::{ChunkVectors, Numbers, VectorOutput, VectorSum, VectorsOfChunk};

/// The name of the layer, that of lasR.
const LAYER: &str = "layer";

/// The trees that are looked at, and made features, at a time.
const TREES: usize = 1 << 12;

/// The bytes of a neighbour while a tree is looked at: itself, its value, and the value
/// once more where they are sorted, in lists that grow to twice what they hold.
const OF_NEIGHBOUR: u64 = 2 * (size_of::<Neighbour>() as u64 + 16);

/// The stage.
pub(super) struct Neighborhood<'p> {
    stage: &'p Stage,
    near: Near,
    metrics: &'p Metrics,
    vectors: VectorOutput,
    /// Whether the trees are the tops of a raster, whose heights are those of its cells.
    of_cells: bool,
    /// The most points of a chunk.
    points: u64,
    beyond: Beyond,
    owners: Owners,
    /// The bytes of the trees that were told, which grow with the run.
    of_open: AtomicU64,
}

impl<'p> Neighborhood<'p> {
    /// `None` for a stage without an `output`, which gives nothing.
    pub(super) fn new(
        setup: &Setup<'p, '_>,
        near: Near,
        metrics: &'p Metrics,
        warnings: &mut Vec<String>,
    ) -> Result<Option<Self>, Box<dyn StdError + Send + Sync>> {
        let names = metrics.names().iter();
        let fields = names.map(|name| Field::new(name, FieldType::Real));
        let crs = setup.crs()?;
        let layer = Layer::new(LAYER, GeometryType::Point, true, fields.collect(), crs)?;
        // The number of a tree is its place among the features of the run (ST-30), those of
        // the stage that found it and these.
        let vectors = VectorOutput::new(setup.plan(), setup.index(), layer, Numbers::OfRun)?;
        let Some(vectors) = vectors else {
            return Ok(None);
        };
        let name = setup.name();
        warnings.extend(vectors.warnings().iter().map(|w| format!("{name}: {w}")));
        let maker = setup.connection(ConnectKey::Connect);
        let pipeline = setup.plan().pipeline();
        Ok(Some(Self {
            stage: setup.stage(),
            near,
            metrics,
            vectors,
            of_cells: maker.is_some_and(|maker| !pipeline.connections(maker.stage).is_empty()),
            points: setup.plan().catalog().point_count().unwrap_or(u64::MAX),
            beyond: Beyond::new(setup, near),
            owners: Owners::of(setup.plan()),
            of_open: AtomicU64::new(0),
        }))
    }

    /// The metrics of the trees that the chunk owns, and which of them may have nearer
    /// neighbours than those that were found.
    fn around(&self, chunk: &StageChunk<'_>, cloud: &PointCloud) -> Result<Found, Error> {
        let trees: &Trees = chunk.connected(ConnectKey::Connect)?;
        let owned: Vec<&Tree> = trees.owned().map(|(_, tree)| tree).collect();
        if owned.is_empty() {
            return Ok(Found::default());
        }
        let filter = self.stage.filter().of_stage().filter(|f| !f.is_empty());
        let matched: Option<Mask> = filter.map(|filter| filter.evaluate(cloud));
        let points = Neighbours::of(cloud, matched.as_ref());
        let tree = KdTree::<3>::new(&points.map_err(|error| Error::Stage(Box::new(error)))?);
        let runner = chunk.runner();
        if let Near::Within(radius) = self.near {
            // Nothing said how many there are.
            let count = |of: &&Tree| {
                (!runner.is_stopped())
                    .then(|| tree.count_within(&tree.at(of.place), radius, usize::MAX))
            };
            let most = (owned.par_iter().map(count)).try_reduce(|| 0, |a, b| Some(a.max(b)));
            let most = most.ok_or(Error::Stopped)? as u64;
            let threads = rayon::current_num_threads() as u64;
            runner.needs_more(most.saturating_mul(OF_NEIGHBOUR).saturating_mul(threads));
        }
        let set = self.metrics.set();
        let of_tree = size_of::<Option<f32>>() * set.metrics().len() + size_of::<TreeKey>();
        runner.needs_more((of_tree * owned.len()) as u64);
        let known = self.beyond.known(chunk.plan());
        let mut all = Found::default();
        all.values.reserve_exact(set.metrics().len() * owned.len());
        for some in owned.chunks(TREES) {
            let of = |(found, sample): &mut (Vec<Neighbour>, Sample), of: &&Tree| {
                if runner.is_stopped() {
                    return Err(Error::Stopped);
                }
                let kth = self.near.find(&tree, &tree.at(of.place), found);
                // In the order of the points, in which a sum has the same last bit in every
                // chunk.
                found.sort_unstable_by_key(|neighbour| neighbour.point);
                let points = found.iter().map(|neighbour| neighbour.point);
                let is_open = (known.as_ref())
                    .is_some_and(|k| !k.holds(of.place, kth.unwrap_or(f64::INFINITY)));
                Ok((set.evaluate_points(cloud, points, sample), is_open))
            };
            let made = some.par_iter().map_init(Default::default, of);
            let made = made.collect::<Result<Vec<_>, Error>>()?;
            for (tree, (values, is_open)) in some.iter().zip(made) {
                all.values.extend(values);
                all.open.extend(is_open.then_some(tree.key));
            }
        }
        Ok(all)
    }

    /// The features of trees and of their metrics.
    fn feature(&self, tree: &Tree, values: &[Option<f32>]) -> Feature {
        let [x, y, z] = tree.place;
        let z = if self.of_cells { shortest(z as f32) } else { z };
        let value = |value: &Option<f32>| match value {
            // What the values do not define is written as no data.
            Some(value) if *value != NODATA => FieldValue::Real(shortest(*value)),
            _ => FieldValue::Missing,
        };
        Feature {
            id: None,
            geometry: Geometry::Point(Position::with_z(x, y, z)),
            values: values.iter().map(value).collect(),
        }
    }
}

/// What the points around the trees of a chunk give.
#[derive(Debug, Default)]
pub(super) struct Found {
    /// The metrics of each tree, one tree after the other.
    values: Vec<Option<f32>>,
    /// The trees that may have nearer neighbours.
    open: Vec<TreeKey>,
}

impl Execute for Neighborhood<'_> {
    /// `None` until points came: a chunk without any can have trees, those of a raster file.
    type State = Option<Found>;
    type Part = Found;
    type Output = (VectorsOfChunk, Vec<TreeKey>);
    /// With the trees that may have nearer neighbours, each once (D408).
    type Sum = (VectorSum, Option<Features>);

    fn needs(&self, threads: usize) -> Needs {
        let mut needs = self.vectors.needs(threads, 1);
        if let Near::Nearest(k) | Near::NearestWithin(k, _) = self.near {
            // No thread holds more neighbours than there are points.
            let each = OF_NEIGHBOUR.saturating_mul(threads as u64);
            let most = self.points.min(k.get() as u64).saturating_mul(each);
            needs.point = needs.point.saturating_add(each);
            needs.at_most = needs.at_most.saturating_add(most);
        }
        needs
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        self.vectors.prepare(files)
    }

    fn grown(&self) -> u64 {
        self.vectors.grown() + self.of_open.load(Relaxed)
    }

    fn sink(&self) -> Option<&dyn Ordered> {
        self.vectors.sink()
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<Option<Found>, Error> {
        Ok(None)
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Found, Error> {
        self.around(chunk, points)
    }

    fn take(
        &self,
        _: &StageChunk<'_>,
        state: &mut Option<Found>,
        part: Found,
    ) -> Result<(), Error> {
        // The points came in one call: the run is loaded.
        *state = Some(part);
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, state: Option<Found>) -> Result<Self::Output, Error> {
        let trees: &Trees = chunk.connected(ConnectKey::Connect)?;
        let none = self.metrics.set().without_points();
        let width = none.len();
        let open = match &state {
            Some(found) => found.open.clone(),
            None => {
                let known = self.beyond.known(chunk.plan());
                let is_open = |tree: &Tree| {
                    (known.as_ref()).is_some_and(|known| !known.holds(tree.place, f64::INFINITY))
                };
                let owned = trees.owned().map(|(_, tree)| tree);
                owned.filter(|t| is_open(t)).map(|t| t.key).collect()
            }
        };
        let mut owned = (trees.owned().enumerate()).map(|(place, (_, tree))| {
            let values = match &state {
                Some(found) => &found.values[place * width..][..width],
                None => &none,
            };
            (tree.key, self.feature(tree, values))
        });
        let mut vectors = ChunkVectors::default();
        loop {
            let some: Vec<_> = owned.by_ref().take(TREES).collect();
            if some.is_empty() {
                break;
            }
            chunk.runner().check()?;
            self.vectors.add_trees(chunk, &mut vectors, some)?;
        }
        Ok((self.vectors.end(chunk, vectors)?, open))
    }

    fn commit(&self, _: &StageChunk<'_>, output: &mut Self::Output) -> Result<(), Error> {
        self.vectors.commit(&mut output.0)
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        (sum, open): &mut Self::Sum,
        _: &plan::Chunk,
        output: Option<Self::Output>,
    ) -> Result<(), Error> {
        let (vectors, of_chunk) = output.unzip();
        let open = open.get_or_insert_with(|| Features::with(self.owners));
        for tree in of_chunk.unwrap_or_default() {
            open.number(tree);
        }
        open.end_chunk(true);
        self.of_open.store(open.held(), Relaxed);
        self.vectors.join(run, sum, vectors)
    }

    fn finish(&self, run: &StageRun<'_>, (sum, open): &mut Self::Sum) -> Result<(), Error> {
        let open = open.as_ref().map_or(0, Features::count);
        self.beyond.warn(run, open, ["tree", "trees"]);
        self.vectors.finish(run, sum)
    }

    fn result(
        &self,
        run: &StageRun<'_>,
        (sum, _): Self::Sum,
    ) -> Result<Option<StageResult>, Error> {
        let files = self.vectors.result(run, sum)?;
        let key = "neighborhood_metrics";
        Ok(Some(StageResult::Vectors { key, files }))
    }
}
