//! Runs a [`ReadPlan`]: reads the units of each chunk, makes its points of them,
//! and hands them to the stages, loaded or in batches (6.4 of the
//! specification).
//!
//! [`run`] takes the plan, a [`Runner`] and what is done with the points, a
//! [`Stages`]. For each chunk it calls [`Stages::begin`], then [`Stages::points`]
//! on the pool: once with the cloud of the chunk in a loaded run, once for each
//! batch in a streaming one, several at a time; then [`Stages::take`] with what
//! each call gave, in reading order, and [`Stages::end`]. What `end` gives comes
//! back in [`RunOutcome`], in the order of the chunks.
//!
//! # The order of the steps
//!
//! The points that a chunk keeps, and their order, are the same in both modes and
//! for any number of threads (EN-40, FX-16). Each unit goes through these steps,
//! on its own and beside others, but for the last two:
//!
//! 1. Its points are decoded with the scale and offset of the source, those
//!    attributes that the run needs ([`SourceConversion::selection`]).
//! 2. Their stored X and Y say which of them are core points of the chunk, which
//!    are of its buffer, and which are dropped (DM-23). Before the conversion,
//!    since that rounds, and a point near an edge could have two owners or none
//!    (D136).
//! 3. `-keep_every_nth` tests the number of the record in its unit or file (FX-8).
//!    It has to see the numbers of the dropped points too, so before they go; the
//!    result is that of any other place, since it looks at nothing else.
//! 4. The dropped points go, and those of the buffer are marked. A point that the
//!    chunk does not keep then cannot fail the conversion, and one of the buffer is
//!    forgiven what nothing uses of it (D193).
//! 5. The points are converted into the schema of the chunk
//!    ([`SourceConversion::convert`]).
//! 6. The other flags and the conditions of the reader test them: after the
//!    conversion, as they name the attributes of the chunk and see its coordinates
//!    (DM-23).
//! 7. `head n` counts those that are left, in reading order: the sources of the
//!    chunk in theirs, the units of each in theirs, the records of each in theirs.
//!    It is the one test that depends on the points before, so it stands last, on
//!    the thread of the chunk, which takes the units one after the other. A unit
//!    after the one that fills it says nothing, not even that it cannot be read,
//!    since one thread alone would not have come to it.
//! 8. The stages: on the batch, or on all units together, one after the other. In a
//!    loaded run those that lead ([`ReadPlan::in_batches`]) get the batch, and the
//!    others the units with what these left.
//!
//! # Memory
//!
//! A chunk has as many units in work at once as its estimate counts, one at least
//! ([`RunSettings`]). The bytes of a unit go as soon as it is decoded.
//!
//! [`SourceConversion::selection`]: lasrust_io::SourceConversion::selection
//! [`SourceConversion::convert`]: lasrust_io::SourceConversion::convert

mod chunk;
mod damage;
mod decode;
mod first;
mod join;
mod memory;
mod seen;
mod shared;
mod strays;
mod supply;
#[cfg(test)]
mod tests;
mod times;
mod window;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use lasrust_algo::ReaderFilter;
use lasrust_core::{PointCloud, Schema};

use crate::pipeline::Operation;
use crate::plan;
use crate::reads::{Mode, ReadError, ReadPlan, WindowLimits};
use crate::runner::{self, Asked, Error, Ordered, Outcome, Runner, SmallerChunks};
use first::First;
use memory::Shortfalls;
pub(crate) use memory::least as least_memory;
use seen::Seen;
use strays::Tally;
use window::WindowRun;

pub use strays::Strays;
pub use times::TileTimes;

/// What is done with the points of a run. It is shared by all chunks; what
/// changes while a chunk runs is its [`State`](Self::State).
///
/// An error of any call is that of the chunk, in the order in which one thread
/// would meet it (EN-43), and so is a panic.
pub trait Stages: Sync {
    /// What a chunk keeps on its own thread while it runs.
    type State;
    /// What the stages leave of the points of one call of
    /// [`points`](Self::points).
    type Part: Send;
    /// What a chunk gives.
    type Output: Send;

    /// A chunk starts. On its thread, which may wait.
    ///
    /// # Errors
    ///
    /// Those of the stages.
    fn begin(&self, chunk: &RunningChunk<'_>) -> Result<Self::State, Error>;

    /// Points of the chunk, core and buffer, in reading order: all of them in a
    /// loaded run, those of one unit, or of a part of a large one, in a streaming
    /// one. It is not called without a point, so for a chunk without any not at
    /// all. On the pool, for several batches of a chunk at once: it must not wait
    /// (EN-19), and its loops of rayon use the whole pool.
    ///
    /// `batch` tells the batches of a chunk apart and grows with the reading order,
    /// with gaps; it is 0 in a loaded run. It does not depend on the threads, which
    /// [`RunningChunk::seed`] needs (EN-41).
    ///
    /// The cloud has no CRS and no header fields: [`RunningChunk::first`] says
    /// whose they are.
    ///
    /// # Errors
    ///
    /// Those of the stages.
    fn points(
        &self,
        chunk: &RunningChunk<'_>,
        batch: u64,
        points: PointCloud,
    ) -> Result<Self::Part, Error>;

    /// The stages that lead ([`ReadPlan::in_batches`]) in a loaded run: what they leave
    /// of a batch, which comes into the cloud of the chunk, and what they give of it.
    /// Called for each batch as [`points`](Self::points) is in a streaming run, and
    /// before it.
    ///
    /// # Errors
    ///
    /// Those of the stages.
    fn lead(
        &self,
        _chunk: &RunningChunk<'_>,
        _batch: u64,
        points: PointCloud,
    ) -> Result<(PointCloud, Option<Self::Part>), Error> {
        Ok((points, None))
    }

    /// Takes what [`points`](Self::points) gave, or [`lead`](Self::lead), batch after
    /// batch in reading order. On the thread of the chunk, which may wait: this is
    /// where a piece goes to an ordered output ([`runner::Chunk::push`]).
    ///
    /// # Errors
    ///
    /// Those of the stages and of [`runner::Chunk::push`].
    fn take(
        &self,
        chunk: &RunningChunk<'_>,
        state: &mut Self::State,
        part: Self::Part,
    ) -> Result<(), Error>;

    /// The chunk has no more points, or had none. On its thread. What takes long
    /// goes through [`runner::Chunk::compute`], and a file of the chunk is
    /// committed here, after [`runner::Chunk::check`].
    ///
    /// # Errors
    ///
    /// Those of the stages.
    fn end(&self, chunk: &RunningChunk<'_>, state: Self::State) -> Result<Self::Output, Error>;
}

/// A chunk that runs, as its stages see it.
pub struct RunningChunk<'r> {
    runner: &'r runner::Chunk<'r>,
    plan: &'r plan::Chunk,
    points: Option<(Arc<Schema>, usize)>,
    keeps_places: bool,
    keeps_owners: bool,
    spare: u64,
    /// What [`TileTimes`] holds.
    times: AtomicU8,
    /// The bytes that its estimate has for what one stage lays over its points.
    laid: u64,
}

impl<'r> RunningChunk<'r> {
    /// What it asks of the runner: to compute, to push a piece, whether to stop.
    pub fn runner(&self) -> &'r runner::Chunk<'r> {
        self.runner
    }

    /// The chunk of the plan: its name, its core region, its index.
    pub fn plan(&self) -> &'r plan::Chunk {
        self.plan
    }

    /// The bytes that its estimate has for what one stage lays over its points, a cloth
    /// or a triangulation of its own (ST-18, ST-19, AL-9).
    pub(crate) fn laid(&self) -> u64 {
        self.laid
    }

    /// Whether points of it are read. Not when no stage needs any, or the first
    /// that does is behind the one that stops the chunk ([`ReadPlan::reads`]).
    pub fn is_read(&self) -> bool {
        self.points.is_some()
    }

    /// The schema of its points; `None` when none are read.
    pub fn schema(&self) -> Option<&Arc<Schema>> {
        self.points.as_ref().map(|(schema, _)| schema)
    }

    /// The source that decides the schema, by its place in the catalog: the CRS
    /// and the header fields of the points are its own. `None` when no points are
    /// read.
    pub fn first(&self) -> Option<usize> {
        self.points.as_ref().map(|&(_, first)| first)
    }

    /// Whether its points hold the X and Y that their sources give
    /// ([`PointCloud::source_places`]): a stage puts them in cells or makes trees,
    /// and a source has another scale or offset than the chunk.
    pub fn keeps_places(&self) -> bool {
        self.keeps_places
    }

    /// Whether its points hold which chunk owns them ([`PointCloud::owners`]): a stage
    /// asks for it, and there are several chunks.
    pub fn keeps_owners(&self) -> bool {
        self.keeps_owners
    }

    /// The memory, in bytes, that the chunk was let in with to decode its units and that
    /// a stage may use while it has all points: 0 in a run that streams, and for a stage
    /// that gets batches ([`Stages::lead`]), as others are decoded beside it. It is free
    /// again when the stage returns.
    pub fn spare(&self) -> u64 {
        self.spare
    }

    /// The encodings of the GPS times of the points of the chunk that came from
    /// tiles of an EPT dataset. In [`Stages::take`] they are those of the points
    /// that it was called for so far, and in [`Stages::end`] of all; in a streaming
    /// run [`Stages::points`] cannot tell.
    pub fn tile_times(&self) -> TileTimes {
        TileTimes(self.times.load(Ordering::Relaxed))
    }

    /// The seed of what is drawn at random for a batch, by the number that
    /// [`Stages::points`] is given (EN-41).
    pub fn seed(&self, batch: u64) -> u64 {
        let piece = self.plan.piece().map_or(0, |piece| piece.number);
        self.runner
            .seed(self.plan.index() as u64, piece as u64, batch)
    }
}

impl fmt::Debug for RunningChunk<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunningChunk")
            .field("plan", self.plan)
            .field("is_read", &self.is_read())
            .finish_non_exhaustive()
    }
}

/// What of a run is a setting.
#[derive(Clone, Copy, Debug)]
pub struct RunSettings {
    /// The most memory for points that were decoded for chunks which have not come
    /// to them ([IO-50](self)): reserved from the budget, as the caches are
    /// (EN-23). Beyond it a piece is decoded again.
    pub shared_bytes: u64,
    /// How many chunks are listed at a time. The points do not depend on it.
    pub window: WindowLimits,
    /// The points of a batch of a file that is read in one pass, for want of a
    /// chunk table (IO-29), 1 at least. The points do not depend on it, but their
    /// batches do, and what is drawn at random for each (EN-41).
    pub cursor_points: u64,
    /// The bytes up to which the records of a piece of an uncompressed file are
    /// read together; one with longer records is read in several batches, on which
    /// it bears as [`cursor_points`](Self::cursor_points) does.
    pub record_bytes: u64,
    /// Below which part of a file, by the area of its box, that the chunks take which
    /// a piece is decoded for, a job looks at X and Y of a piece of an unknown box
    /// first, where they are stored apart: 0 for never. The points do not depend
    /// on it.
    pub look_below: f64,
    /// What every chunk which reads needs beside its estimate (EN-24).
    pub beside: Beside,
    /// Whether a streaming chunk gathers its cells
    /// ([`ChunkEstimate::gathered`](crate::reads::ChunkEstimate::gathered)).
    pub gathers: bool,
}

/// The bytes that the stages take for a chunk beside its points and its rasters
/// (EN-24).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Beside {
    /// Whatever the size of the chunk.
    pub chunk: u64,
    /// For each point that its units hold, up to [`at_most`](Self::at_most).
    pub point: u64,
    /// The most for its points.
    pub at_most: u64,
}

impl Beside {
    /// That of a chunk whose units hold so many points. It goes by those that are
    /// decoded, which are counted, and not by those that the chunk is estimated to
    /// keep, which a wrong box makes too few.
    pub fn of(&self, decoded: u64) -> u64 {
        let points = self.point.saturating_mul(decoded).min(self.at_most);
        self.chunk.saturating_add(points)
    }

    /// That of the largest chunk.
    pub fn most(&self) -> u64 {
        self.chunk.saturating_add(self.at_most)
    }
}

impl Default for RunSettings {
    fn default() -> Self {
        Self {
            shared_bytes: 256 << 20,
            window: WindowLimits::default(),
            cursor_points: 1 << 18,
            record_bytes: 64 << 20,
            look_below: 0.4,
            beside: Beside::default(),
            gathers: false,
        }
    }
}

impl RunSettings {
    /// These settings within `budget`, the memory budget of the run (EN-22): the
    /// points that wait take an eighth of it at most, and so do the lists of the
    /// units, of which two windows can be there at once.
    #[must_use]
    pub fn with_budget(mut self, budget: u64) -> Self {
        self.shared_bytes = self.shared_bytes.min(budget / 8);
        let units = budget / 8 / 2 / memory::OF_UNIT;
        let units = usize::try_from(units).unwrap_or(usize::MAX);
        self.window.units = self.window.units.min(units.max(1));
        self
    }

    /// What a run of this plan needs beside its chunks, to be taken off the budget
    /// with the caches and the outputs ([`runner::chunk_memory`]). It is an estimate
    /// and no bound (EN-23): the points that wait for the chunks of one window. While
    /// the last chunks of a window run beside the first of the next, those of the
    /// second come to it, and the lists of units of both.
    pub fn reserved_bytes(&self, plan: &ReadPlan<'_>) -> u64 {
        if window::shares(plan) {
            self.shared_bytes
        } else {
            0
        }
    }
}

/// What a run read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Decoded {
    /// The units, each counted as often as it was decoded; of a file that is read
    /// in one pass, each such pass.
    pub units: u64,
    /// Their points, before any was dropped.
    pub points: u64,
    /// The pieces of files of which X and Y were decoded first, to see where their
    /// points lie (IO-49). Those that the chunk needs count among the units too.
    pub looked: u64,
}

/// What the chunks of a run were expected to read, added up as each was about to
/// start (EN-13).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Expected {
    /// The points to decode, those of a unit once for each chunk that reads it.
    pub decoded: u64,
    /// Those that the chunks keep, core and buffer.
    pub kept: f64,
    /// The bytes to read.
    pub bytes: u64,
    /// The largest memory of a chunk.
    pub memory: u64,
}

/// How a run ended.
#[derive(Debug)]
pub struct RunOutcome<T> {
    /// What each chunk gave, the errors and the warnings of the runner.
    pub outcome: Outcome<T>,
    /// The points outside the boxes that their sources declare, by the places of
    /// the sources in the catalog, those that have any (DM-24).
    pub strays: BTreeMap<usize, Strays>,
    /// What was decoded. In a run that ended early, with `head n`, or in which
    /// chunks learn where the points of a file lie (IO-49), it depends on the
    /// threads.
    pub decoded: Decoded,
    /// What was expected of the chunks that the run came to, by what was known when
    /// it did. In a run that ended early these depend on the threads.
    pub expected: Expected,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Whatever it guards here is changed in one step.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An error of the plan as one of the runner: one of a source is that source's, and
/// of the others some are of the chunk and some of the run (EN-44).
pub(crate) fn error_of(error: ReadError) -> Error {
    match error {
        ReadError::Source(error) => Error::Io(error),
        ReadError::Unopened(error) => Error::Unopened(error),
        error if error.concerns_run() => Error::Run(Box::new(error)),
        error => Error::Stage(Box::new(error)),
    }
}

/// An error of a cloud, which is one of the program.
fn of_cloud(error: lasrust_core::Error) -> Error {
    Error::Stage(Box::new(error))
}

/// What the chunks of a run share.
struct Run<'r, 'c, S> {
    plan: &'r ReadPlan<'c>,
    stages: &'r S,
    settings: RunSettings,
    /// The memory for chunks.
    memory: u64,
    /// The share of each chunk of it, when as many run as may.
    little: u64,
    /// The most units of a chunk in work at once.
    batches: usize,
    filter: ReaderFilter,
    /// The windows of the chunks that run or are about to start.
    started: Mutex<BTreeMap<usize, Arc<WindowRun>>>,
    /// Which sources have the same attributes: a number for each, once asked for.
    alike: Vec<OnceLock<usize>>,
    kinds: Mutex<Vec<Arc<Schema>>>,
    tally: Tally,
    shortfalls: Mutex<Shortfalls>,
    first: First,
    /// Whether the units decoded are held against the boxes that the sources declare:
    /// when several chunks keep points of one.
    compares: bool,
    units: AtomicU64,
    points: AtomicU64,
    looked: AtomicU64,
    seen: Seen,
    expected: Mutex<Expected>,
}

/// Runs a plan: `stages` get the points of its chunks. `sinks` are the ordered
/// outputs that the stages push to.
///
/// [`Runner::release`], [`Runner::smaller`], [`Runner::revise`] and [`Runner::at_most`]
/// are set here. The memory of the runner is the budget less what [`RunSettings::reserved_bytes`],
/// the outputs and, when a source is remote, the I/O layer
/// ([`SchedulerSettings::reserved_bytes`](lasrust_io::SchedulerSettings::reserved_bytes))
/// take.
///
/// The warnings of the plan, of its sources ([`ReadPlan::warnings_of_sources`]), of
/// the catalog and of the I/O layer ([`ByteSources::warnings`](lasrust_io::ByteSources::warnings))
/// are the caller's to tell, and so are the units of an EPT dataset that were left
/// out ([`EptDataset::skipped`](lasrust_io::ept::EptDataset::skipped)): after the run,
/// since the last read can add to them.
///
/// The calling thread, none of the pool, waits until the run has ended.
pub fn run<S: Stages>(
    plan: &ReadPlan<'_>,
    runner: &Runner<'_>,
    settings: RunSettings,
    sinks: &[&dyn Ordered],
    stages: &S,
) -> RunOutcome<S::Output> {
    let mut readers = plan.pipeline().stages().iter();
    let filter = readers.find_map(|stage| match stage.operation() {
        Operation::Reader(_) => stage.filter().of_reader().cloned(),
        _ => None,
    });
    let state = Run {
        plan,
        stages,
        settings,
        memory: runner.memory,
        little: runner.memory / runner.most.get() as u64,
        batches: runner.pool.threads().get() + 1,
        filter: filter.unwrap_or_default(),
        started: Mutex::default(),
        alike: plan
            .catalog()
            .sources()
            .iter()
            .map(|_| OnceLock::new())
            .collect(),
        kinds: Mutex::default(),
        tally: Tally::default(),
        shortfalls: Mutex::default(),
        first: First::default(),
        compares: plan.mode() == Mode::Loaded && window::shares(plan),
        units: AtomicU64::new(0),
        points: AtomicU64::new(0),
        looked: AtomicU64::new(0),
        seen: Seen::default(),
        expected: Mutex::default(),
    };
    let release = || plan.sources().cancel();
    let mut runner = *runner;
    runner.release = &release;
    let revise = |place, known| state.revised(place).unwrap_or(known);
    runner.revise = &revise;
    let at_most = |place| state.at_most(place);
    runner.at_most = &at_most;
    // Where the stages may take all of it, fewer threads are the advice.
    if settings.beside.most() < runner.memory
        && let Some(chunk) = plan.chunks().get(0)
    {
        let is_alone = plan.pipeline().catalog().independent_files;
        runner.smaller = SmallerChunks::of(is_alone, chunk.query().is_some());
    }
    let mut current: Option<Arc<WindowRun>> = None;
    let outcome = runner.run_asking(
        plan.chunks().len(),
        |asked| state.estimate(asked, &mut current),
        sinks,
        |chunk| state.chunk(chunk),
    );
    // The lists of a window go with its last chunk, and not with the run.
    debug_assert!(outcome.error.is_some() || lock(&state.started).is_empty());
    RunOutcome {
        outcome,
        strays: state.tally.sums(),
        decoded: Decoded {
            units: state.units.load(Ordering::Relaxed),
            points: state.points.load(Ordering::Relaxed),
            looked: state.looked.load(Ordering::Relaxed),
        },
        expected: *lock(&state.expected),
    }
}

impl<S: Stages> Run<'_, '_, S> {
    /// The memory of a chunk whose turn comes, and with it the window that it is
    /// of. `current` is that of the chunk before. The chunk keeps its window until
    /// it ends, and no one else does.
    fn estimate(
        &self,
        asked: &Asked<'_>,
        current: &mut Option<Arc<WindowRun>>,
    ) -> Result<u64, Error> {
        let place = asked.place();
        if current
            .as_ref()
            .is_none_or(|w| !w.places().contains(&place))
        {
            // First, so that its lists go when its last chunk ends.
            *current = None;
            let window = self.plan.window(place, self.settings.window);
            asked.check()?;
            let window = window.ok_or(Error::Misused("a chunk that the plan does not have"))?;
            *current = Some(Arc::new(WindowRun::new(self.plan, window, self.settings)));
        }
        let Some(window) = current else {
            return Err(Error::Misused("no window"));
        };
        match window.admission(self.plan, place, self.batches, self.memory) {
            Ok(admission) => {
                lock(&self.started).insert(place, Arc::clone(window));
                if let Some(estimate) = window.expected(place) {
                    let sum = &mut *lock(&self.expected);
                    sum.decoded = sum.decoded.saturating_add(estimate.reads.decoded);
                    sum.kept += estimate.reads.kept;
                    sum.bytes = sum.bytes.saturating_add(estimate.reads.bytes);
                    let memory = estimate
                        .memory
                        .saturating_add(self.settings.beside.of(estimate.reads.decoded));
                    sum.memory = sum.memory.max(memory);
                }
                Ok(admission.estimate)
            }
            Err(error) => {
                if let Some(chunk) = self.plan.chunks().get(place) {
                    window.leave(place);
                    self.plan.done(&chunk);
                }
                Err(error_of(error))
            }
        }
    }
}

impl<S> Run<'_, '_, S> {
    /// The memory of a chunk that is about to start, by what is known now.
    fn revised(&self, place: usize) -> Option<u64> {
        let window = lock(&self.started).get(&place).cloned()?;
        let (batches, memory) = (self.batches, self.memory);
        let revised = window.revised(self.plan, place, batches, memory, &self.shortfalls);
        revised.map(|admission| admission.estimate)
    }

    /// The most memory that a chunk may take which runs or is about to start. One
    /// that streams holds batches, whose size is known.
    fn at_most(&self, place: usize) -> u64 {
        if self.plan.mode() != Mode::Loaded {
            return 0;
        }
        let window = lock(&self.started).get(&place).cloned();
        let most =
            window.and_then(|w| w.at_most(place, self.little, &self.shortfalls, &self.first));
        most.unwrap_or(0)
    }

    /// The number of the attributes that a source has, the same for all sources
    /// whose attributes are.
    fn kind(&self, source: usize) -> usize {
        *self.alike[source].get_or_init(|| {
            let Some(schema) = self.plan.catalog().sources()[source].schema() else {
                return usize::MAX;
            };
            let same = |known: &Arc<Schema>| {
                Arc::ptr_eq(known, schema)
                    || (known.attributes()[3..] == schema.attributes()[3..]
                        && known.flags().eq(schema.flags()))
            };
            let mut kinds = lock(&self.kinds);
            kinds.iter().position(same).unwrap_or_else(|| {
                kinds.push(Arc::clone(schema));
                kinds.len() - 1
            })
        })
    }
}
