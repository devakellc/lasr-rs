//! `neighborhood_metrics` (ST-36): the metrics of the points around each tree, a feature
//! with the number of the tree for each that the chunk owns.

use std::error::Error as StdError;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use lasrust_algo::index::{KdTree, Neighbour, Points as Neighbours};
use lasrust_algo::shape::Near;
use lasrust_algo::{Mask, Sample};
use lasrust_core::vector::{Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer};
use lasrust_core::vector::{Position, shortest};
use lasrust_core::{NODATA, PointCloud};
use rayon::prelude::*;

use super::shape::Beyond;
use crate::engine::{Execute, Needs, Setup, StageChunk, StageRun};
use crate::output::OutputFiles;
use crate::pipeline::{ConnectKey, Metrics, Stage};
use crate::plan;
use crate::result::StageResult;
use crate::runner::{self, Error, Ordered};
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
            let count = |(): &mut (), of: &Tree| {
                tree.count_within(&tree.at(of.place), radius, usize::MAX) as u64
            };
            let counts = each(runner, &owned, count)?;
            let most = counts.into_iter().max().unwrap_or(0);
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
            let of = |(found, sample): &mut (Vec<Neighbour>, Sample), of: &Tree| {
                let kth = self.near.find(&tree, &tree.at(of.place), found);
                // In the order of the points, in which a sum has the same last bit in every
                // chunk.
                found.sort_unstable_by_key(|neighbour| neighbour.point);
                let points = found.iter().map(|neighbour| neighbour.point);
                let is_open = (known.as_ref()).is_some_and(|k| {
                    let distance = kth.unwrap_or(f64::INFINITY);
                    self.beyond.is_open(k, of.place, distance)
                });
                (set.evaluate_points(cloud, points, sample), is_open)
            };
            let made = each(runner, some, of)?;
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

/// What `of` makes of each tree, in their order, with something that a thread keeps from
/// one to the next: nothing more once the chunk is to stop (EN-45).
fn each<S: Default, T: Send>(
    runner: &runner::Chunk<'_>,
    trees: &[&Tree],
    of: impl Fn(&mut S, &Tree) -> T + Sync,
) -> Result<Vec<T>, Error> {
    let of = |kept: &mut S, tree: &&Tree| {
        runner.check()?;
        Ok(of(kept, tree))
    };
    trees.par_iter().map_init(S::default, of).collect()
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
                    (known.as_ref())
                        .is_some_and(|known| self.beyond.is_open(known, tree.place, f64::INFINITY))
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

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

    use super::*;
    use crate::platform::Signal;
    use crate::runner::Pool;
    use crate::trees::TreeKey;

    /// EN-45: the signal comes with the hundredth tree, and no thread takes another one
    /// after the run has heard it.
    #[test]
    fn no_tree_is_looked_at_after_a_stop() {
        const THREADS: usize = 3;
        let tree = |i: u32| Tree {
            key: TreeKey::of_point(i.into(), 0.0),
            place: [i.into(), 0.0, 0.0],
            height: 0.0,
            is_owned: true,
        };
        let trees: Vec<Tree> = (0..10_000).map(tree).collect();
        let trees: Vec<&Tree> = trees.iter().collect();
        let pool = Pool::separate(NonZeroUsize::new(THREADS).unwrap()).unwrap();
        for stops in [false, true] {
            let (has_signal, seen) = (AtomicBool::new(false), AtomicUsize::new(0));
            let mut runner = runner::Runner::new(&pool, 1);
            let interrupted = || has_signal.load(SeqCst).then_some(Signal::Interrupt);
            runner.interrupted = &interrupted;
            let outcome = runner.run(&[1], &[], |chunk| {
                let look = |(): &mut (), tree: &Tree| {
                    if seen.fetch_add(1, SeqCst) + 1 >= 100 && stops {
                        has_signal.store(true, SeqCst);
                        while !chunk.is_stopped() {
                            std::thread::yield_now();
                        }
                    }
                    tree.place[0]
                };
                chunk.compute(|| each(chunk, &trees, look))?
            });
            let seen = seen.into_inner();
            if stops {
                let error = outcome.error.unwrap().error;
                assert!(matches!(error, Error::Interrupted(_)), "{error:?}");
                assert!((100..100 + THREADS).contains(&seen), "{seen}");
            } else {
                assert!(outcome.error.is_none() && seen == trees.len());
                let places = outcome.results[0].as_ref().unwrap();
                assert!(places.iter().copied().eq((0..10_000).map(f64::from)));
            }
        }
    }
}
