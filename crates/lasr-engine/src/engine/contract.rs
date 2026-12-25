//! What a stage does in a run, and what it is told: [`Execute`].

use std::any::Any;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use lasr_algo::Matrix;
use lasr_algo::sampling::Order;
use lasr_core::{Crs, PointCloud, RasterView, ReadTiles, Schema};

use crate::describe::Description;
use crate::output::{OutputFiles, OutputPath};
use crate::pipeline::{self, ConnectKey, Operation, Pipeline, ProductKind, StageName};
use crate::plan;
use crate::platform::Signal;
use crate::reads::{Outputs, ReadPlan};
use crate::result::StageResult;
use crate::run::{Beside, RunningChunk, TileTimes};
use crate::runner::{self, Error, Ordered, Pool};
use crate::trees::{Numbers, Trees};

/// How a stage does its work in a run.
///
/// # Before the run
///
/// The stage is made of a [`Setup`]: a function in `engine/stages` that knows the
/// pipeline, the catalog, the chunks and the names of the files, all claimed. It
/// refuses what can be refused without a point (EN-10), and creates nothing, since
/// `lasr plan` makes the stages too. The object holds parameters. It is shared by
/// all chunks and never changed: what changes is a [`State`](Self::State), a
/// [`Sum`](Self::Sum), or behind the [sink](Self::sink) of the stage.
///
/// When the run is about to start, [`needs`](Self::needs) says what memory is to be
/// set aside, and [`prepare`](Self::prepare) creates the files of the run.
///
/// # In a chunk
///
/// The same calls serve a loaded run and a streaming one:
///
/// | Call | Where | Loaded, not leading | Streaming, or leading |
/// |---|---|---|---|
/// | [`begin`](Self::begin) | thread of the chunk | once | once |
/// | [`points`](Self::points) | pool | once, with all points | for each batch, several at once |
/// | [`take`](Self::take) | thread of the chunk | after it | for each batch, in reading order |
/// | [`end`](Self::end) | thread of the chunk | once | once |
/// | [`commit`](Self::commit) | thread of the chunk | when every stage of the chunk has ended | the same |
/// | [`merge`](Self::merge) | thread of the chunk | when every stage has committed | the same |
///
/// On the pool nothing may wait (EN-19): not for a file, not for an output, and not
/// for the pool itself but through a loop of rayon. The thread of the chunk may; what
/// takes it long goes through [`StageChunk::runner`] to the pool.
///
/// In a loaded run a stage goes from `begin` to `end` before the next begins, so
/// that what it holds of the points can go, and its
/// [product](#products) is there for every call of the later ones. In a streaming run
/// all stages begin, then get the batches, then end one after the other.
///
/// The stages of a loaded run up to the first that
/// [cannot lead](Description::can_lead) get their calls as in a streaming run, with the
/// batches as these are decoded, so that what they remove never comes into the chunk
/// (EN-26). They have ended, and their products are there, before the first of the
/// others begins with what they left. So a stage that streams has to give the same
/// whether its points come at once or in batches, and says so in its description when
/// it does not: that it needs their order, or what it makes. A
/// [warning](StageChunk::warn) from `points` would come for each batch.
///
/// # What is not called
///
/// - `points` is never given a cloud without points, those of the buffer counted.
///   When a stage leaves none, those after it do not get the batch, and those that get
///   the whole chunk just begin and end (EN-46). So `end` without a `take` before it is a chunk
///   without points: `summarise` counts its area there, a raster writes its empty
///   file, and `write_las` nothing.
/// - A chunk that `stop_if` stops does not exist for the stages from there on: none of
///   these calls, and no [`join`](Self::join) (EN-47).
/// - After an error, or a panic, of any stage or of the reader, the chunk ends: no
///   call follows, and the state is dropped, which removes a file that was not
///   committed. With `--keep-going` the run goes on, and
///   [`join`](Self::join) gets `None` for the chunk. Otherwise the run ends without
///   `finish`.
///
/// # After the chunks
///
/// [`join`](Self::join) gets the output of each chunk in the order of the chunks,
/// while the run goes on. When the last has ended and no error ended the run,
/// [`finish`](Self::finish) is called for each stage, then [`result`](Self::result)
/// for each, on the thread that started the run. An error of [`prepare`](Self::prepare),
/// `join`, `finish` or `result`, or a panic in one, ends the run, also with
/// `--keep-going`.
///
/// A stage that changes the points of a chunk and does nothing else is a [`Points`].
///
/// # Products
///
/// What a stage makes for later ones is a [`Connectable`]: a type that says its
/// [kind](ProductKind) and the bytes that it holds. Which stages make and take which
/// kind is said in one place, `LINKS` in `pipeline/connect.rs`, the table of 8.3 of
/// the specification. The pipeline checks each `connect` against it, so a stage never
/// asks whether its maker is there or is the right one. A product does not change once
/// it is given (EN-32), and is read without a lock: a stage that "modifies" one makes
/// another.
///
/// To make a product of a chunk, such as a triangulation:
///
/// 1. [`Setup::is_taken`] tells whether a later stage takes it. When none does, there
///    is nothing to make.
/// 2. Collect what it is made of in the parts and the state, and give it with
///    [`StageChunk::give`], at the latest in [`end`](Self::end), for *every* chunk: one
///    without points gives a product that is empty. The engine refuses a stage that
///    forgets it. What takes long to compute goes to the pool. The product holds
///    nothing of the points but copies: a stage between the two may change them.
/// 3. Say in [`Description::memory`] what the product takes for each point
///    ([`product_per_point`](crate::describe::Memory::product_per_point)) or for each
///    unit of area ([`product_per_area`](crate::describe::Memory::product_per_area)).
///    It stays until the chunk ends, and what it holds beyond that is added to the need
///    of the chunk when it is given: later chunks wait for it, but the budget may be
///    exceeded meanwhile. The plan counts all points of a chunk, also
///    when the filter of the stage lets few pass.
/// 4. Say in [`Description::buffer`] what buffer the stage needs for itself, a fixed
///    length with [`BufferNeed::of_metres`](crate::describe::BufferNeed::of_metres).
///    That of the stage it reads from is added by the plan. A need of whole cells says
///    how large they are ([`BufferNeed::cell`](crate::describe::BufferNeed::cell)): it
///    grows where a matrix has turned the points (D323).
///
/// A product of the run, such as a matrix, is made in [`prepare`](Self::prepare), or
/// before, and shown by [`product`](Self::product). It counts in the reservations of
/// the run (EN-23).
///
/// To take one: [`Setup::connection`] tells what the stage is connected to, before the
/// run. A raster has several makers, each with a type of its own: it is asked for by
/// [`StageChunk::connected_raster`], as a [`RasterView`], and never by type, and the type
/// of each maker says how it is one ([`Connectable::raster`]). How many bands it has and
/// what they are called is known before the run, also to the checks of the plan:
/// [`Pipeline::bands`](pipeline::Pipeline::bands) of the stage that the connection names,
/// or of the stage itself for those of the raster that it makes. A triangulation has one
/// type for all makers, [`Triangulation`](super::Triangulation), as a matrix has, and trees,
/// [`Trees`], and [`StageChunk::connected`] gives it; [`Known`](crate::plan::Known) says
/// what of the plane the chunk knows (ST-11). A stage names the [key](ConnectKey) by which
/// it takes a product, since `region_growing` has two. The
/// product of the run is there in every call, also in a streaming run; that of a chunk
/// makes the run load its chunks ([`Loads::Connection`](crate::describe::Loads)), and
/// is there from [`begin`](Self::begin) on. Both live longer than every state.
///
/// ```
/// use std::ops::Range;
/// use lasr_core::{Cell, PointCloud, RasterView};
/// use lasr_engine::engine::{Connectable, Execute, Points, StageChunk};
/// use lasr_engine::pipeline::{ConnectKey, ProductKind};
///
/// /// The mean height of the points of a chunk, as a raster of one cell.
/// struct OneCell(Option<f64>);
///
/// impl Connectable for OneCell {
///     fn kind(&self) -> ProductKind {
///         ProductKind::Raster
///     }
///     fn held(&self) -> usize {
///         size_of::<Self>()
///     }
///
///     fn raster(&self) -> Option<&dyn RasterView> {
///         Some(self)
///     }
/// }
///
/// impl RasterView for OneCell {
///     fn bands(&self) -> usize {
///         1
///     }
///     fn value(&self, band: usize, cell: Cell) -> Option<f32> {
///         assert_eq!(band, 0, "a raster without this band");
///         self.0.map(|mean| mean as f32).filter(|_| cell == Cell { row: 0, col: 0 })
///     }
///     // ...
/// #     fn cell(&self, _: f64, _: f64) -> Option<Cell> { Some(Cell { row: 0, col: 0 }) }
/// #     fn centre(&self, _: Cell) -> [f64; 2] { [0.0; 2] }
/// #     fn raster_size(&self) -> [u32; 2] { [1; 2] }
/// #     fn rows(&self) -> Range<u32> { 0..1 }
/// #     fn cols(&self) -> Range<u32> { 0..1 }
/// #     fn complete(&self) -> [Range<u32>; 2] { [0..1, 0..1] }
/// }
///
/// /// A stage that takes it.
/// fn take() -> impl Execute {
///     Points(|chunk: &StageChunk<'_>, points: &mut PointCloud| {
///         let raster = chunk.connected_raster(ConnectKey::Connect)?;
///         // ...
/// #       let _ = (raster.value(0, Cell { row: 0, col: 0 }), points);
///         Ok(())
///     })
/// }
/// ```
pub trait Execute: Sync {
    /// What a chunk keeps of the stage on its thread.
    type State;
    /// What is made of the points of one call of [`points`](Self::points).
    type Part: Send + 'static;
    /// What a chunk gives to the result of the run. It waits in memory for the chunks
    /// before it: one of more than about 1 KiB says so in [`held`](Self::held).
    type Output: Send + 'static;
    /// What the outputs of the chunks are joined into.
    type Sum: Default + Send;

    /// What the run is, before anything else is asked of the stage. It comes with
    /// [`needs`](Self::needs), and creates nothing.
    fn told(&mut self, _run: RunKind) {}

    /// The memory to set aside for the stage in a run with so many threads.
    fn needs(&self, _threads: usize) -> Needs {
        Needs::default()
    }

    /// What the stage takes in [`finish`](Self::finish) in a run with so many threads, when
    /// that much memory is [left](StageRun::spare) for it. It is asked after
    /// [`needs`](Self::needs).
    fn ending(&self, _threads: usize, _spare: u64) -> Ending {
        Ending::default()
    }

    /// Creates what is there for the whole run: the merged file, under its temporary
    /// name, the spill file of its [sink](Self::sink)
    /// ([`OutputFiles::scratch`]). Before anything is read, not on the pool.
    ///
    /// # Errors
    ///
    /// What the system refuses.
    fn prepare(&mut self, _files: &OutputFiles) -> Result<(), Error> {
        Ok(())
    }

    /// The product of the stage for the whole run, there once it is
    /// [prepared](Self::prepare): for a stage that makes one
    /// ([`Links::of_run`](crate::pipeline::Links::of_run)), and `None` for any other.
    fn product(&self) -> Option<&dyn Connectable> {
        None
    }

    /// The ordered output of the stage, made in [`prepare`](Self::prepare), with
    /// [`OrderedSink::owning`](runner::OrderedSink::owning): chunks push pieces to it
    /// in [`take`](Self::take) and [`end`](Self::end), and it writes them in the order
    /// of the chunks (EN-30).
    fn sink(&self) -> Option<&dyn Ordered> {
        None
    }

    /// The bytes that the stage holds for the run and that grow with it, so that no
    /// [need](Self::needs) says them: they are taken off the memory for chunks as they are
    /// (EN-23). Asked for often, from any thread.
    fn grown(&self) -> u64 {
        0
    }

    /// The key by which the stage takes trees whose [`Numbers`] it writes before they are
    /// known: the engine then has the table of them for the run, which
    /// [`StageChunk::numbers`] and [`StageRun::numbers`] give. A stage whose features get
    /// their numbers when their turn comes needs none, and counts them with
    /// [`Features`](crate::trees::Features).
    fn numbers(&self) -> Option<ConnectKey> {
        None
    }

    /// The stage begins with a chunk.
    ///
    /// # Errors
    ///
    /// Those of the stage, which are the chunk's, as from every call for a chunk.
    fn begin(&self, chunk: &StageChunk<'_>) -> Result<Self::State, Error>;

    /// Does the work of the stage on points of the chunk, core and buffer, in reading
    /// order. [`Arc::make_mut`] changes them for the stages after it. A stage that
    /// needs them on the thread of the chunk, as they are here, clones the `Arc`
    /// into its part: nothing is copied then, unless a later stage changes the
    /// batch before the part is taken.
    ///
    /// Removed points are gone: a stage that removes some
    /// [compacts](lasr_algo::removal::compact) before it returns.
    ///
    /// # Errors
    ///
    /// Those of the stage.
    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Self::Part, Error>;

    /// Takes a part, in reading order.
    ///
    /// # Errors
    ///
    /// Those of the stage, and of [`runner::Chunk::push`].
    fn take(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut Self::State,
        part: Self::Part,
    ) -> Result<(), Error>;

    /// The stage gets no more points of the chunk, or got none. A file of the chunk
    /// is ended here, and goes with the output, still under its temporary name.
    ///
    /// # Errors
    ///
    /// Those of the stage.
    fn end(&self, chunk: &StageChunk<'_>, state: Self::State) -> Result<Self::Output, Error>;

    /// Gives the file of the chunk its name: every stage has ended well, so the chunk
    /// is complete (EN-37). A file that the stage created for the chunk and does not
    /// want is [discarded](crate::output::OutputFile::discard), here or before: one that
    /// is neither fails the chunk.
    ///
    /// # Errors
    ///
    /// What the system refuses.
    fn commit(&self, _chunk: &StageChunk<'_>, _output: &mut Self::Output) -> Result<(), Error> {
        Ok(())
    }

    /// Every stage of the chunk has [committed](Self::commit): nothing of the chunk can
    /// fail any more but with the run. Adds to what chunks make together in any order,
    /// such as the cells of a raster (D269).
    ///
    /// # Errors
    ///
    /// Any ends the run, also when it keeps going: chunks may be there in part.
    fn merge(&self, _chunk: &StageChunk<'_>, _output: &mut Self::Output) -> Result<(), Error> {
        Ok(())
    }

    /// The memory that an output keeps while it waits for the chunks before it, in
    /// bytes, beyond the first KiB or so, which is counted for every chunk. When the
    /// outputs that wait have no room left, a chunk waits with its own, which its
    /// estimate counts ([`Needs::chunk`]), but for the first that has not ended.
    /// Called once, after [`merge`](Self::merge): a panic ends the run, as there.
    ///
    /// The room is a sixteenth of the budget: outputs that are large beside it and
    /// should not hold the chunks back go through a [sink](Self::sink), which has a
    /// spill file.
    fn held(&self, _output: &Self::Output) -> usize {
        0
    }

    /// Adds a chunk to the sum. Called for every chunk that comes to the stage, in
    /// their order, by one thread at a time; `output` is `None` for a chunk that
    /// failed (EN-44). The other chunks wait for it: it only adds up.
    ///
    /// # Errors
    ///
    /// Any ends the run, also when it keeps going.
    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut Self::Sum,
        chunk: &plan::Chunk,
        output: Option<Self::Output>,
    ) -> Result<(), Error>;

    /// Every chunk was joined: ends the file of the run, still under its temporary
    /// name.
    ///
    /// # Errors
    ///
    /// Any ends the run, and no merged file gets its name.
    fn finish(&self, _run: &StageRun<'_>, _sum: &mut Self::Sum) -> Result<(), Error> {
        Ok(())
    }

    /// The raster of the run, once the stage has [finished](Self::finish): what a stage
    /// that takes it [at the end](crate::pipeline::Links::at_end) gets from
    /// [`StageRun::connected_raster`] in its own `finish`. [`Pipeline::taken_at_end`]
    /// tells that there is one. `None` when no chunk came to the stage, or when some
    /// failed and the others gave it no value.
    ///
    /// [`Pipeline::taken_at_end`]: pipeline::Pipeline::taken_at_end
    fn raster(&self, _sum: &Self::Sum) -> Option<&dyn ReadTiles> {
        None
    }

    /// Gives the file of the run its name, now that every stage has finished, and the
    /// element of the stage in the result of the run (EN-9). It
    /// [discards](crate::output::OutputFile::discard) a file that is not to be there.
    ///
    /// # Errors
    ///
    /// What the system refuses.
    fn result(&self, run: &StageRun<'_>, sum: Self::Sum) -> Result<Option<StageResult>, Error>;
}

/// What a stage is told of the run that is to begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunKind {
    /// The memory of the run, in bytes (EN-22).
    pub budget: u64,
    /// Whether it goes on after a chunk that failed (EN-44).
    pub keep_going: bool,
}

/// What a stage makes for later stages that connect to it (EN-32): see
/// [`Execute`](Execute#products).
pub trait Connectable: Any + Send + Sync {
    /// What it is.
    fn kind(&self) -> ProductKind;

    /// The bytes of memory that it holds.
    fn held(&self) -> usize;

    /// The product as the window of a raster when its [`kind`](Self::kind) is
    /// [`ProductKind::Raster`], else `None`: the stages that take a raster read it by
    /// [`StageChunk::connected_raster`] alone, and [`StageChunk::give`] refuses one that
    /// is `None` here.
    fn raster(&self) -> Option<&dyn RasterView>;
}

/// The stage whose product a stage takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Connection {
    /// Its place in the pipeline.
    pub stage: usize,
    /// The kind of its product.
    pub kind: ProductKind,
    /// Whether the product is one for the run, and not one for each chunk.
    pub of_run: bool,
}

/// The memory that a stage has beside the points of the chunks, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    /// For the whole run, taken off the budget before the chunks (EN-23): the pieces
    /// that wait at its output ([`WAITING_MEMORY`](runner::WAITING_MEMORY)), a store.
    /// A [product of the run](Execute::product) is part of it: the larger of this and of
    /// what the product [holds](Connectable::held) counts, not their sum.
    pub run: u64,
    /// For each chunk that runs, whatever its size, added to its estimate (EN-24).
    /// What goes by the points that a chunk keeps or the area is in
    /// [`Description::memory`].
    pub chunk: u64,
    /// For each point that the units of a chunk hold, whether the chunk keeps it or
    /// not: what a stage takes for a chunk of few points, up to
    /// [`at_most`](Self::at_most).
    pub point: u64,
    /// The most that a chunk takes for its points, however many they are: those
    /// that a stage holds at once.
    pub at_most: u64,
}

/// What a stage takes when the last chunk has ended, and on the disk (EN-23), in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ending {
    /// The memory beside [`Needs::run`]. The chunks are gone then and leave theirs, so it
    /// is not taken off the budget; the stages end one after the other.
    pub memory: u64,
    /// The most that its scratch files take, whenever they are there.
    pub scratch: u64,
}

impl Needs {
    /// Those of two stages. For some numbers of points it is more than the two take,
    /// and for none less.
    pub(super) fn and(self, other: Self) -> Self {
        Self {
            run: self.run.saturating_add(other.run),
            chunk: self.chunk.saturating_add(other.chunk),
            point: self.point.saturating_add(other.point),
            at_most: self.at_most.saturating_add(other.at_most),
        }
    }

    /// What the chunks count of it.
    pub(super) fn beside(self) -> Beside {
        Beside {
            chunk: self.chunk,
            point: self.point,
            at_most: self.at_most,
        }
    }
}

/// A stage that changes the points and does nothing else: a function of a chunk and
/// its points, on the pool. The types of a closure have to be written out.
///
/// ```
/// use lasr_core::PointCloud;
/// use lasr_engine::engine::{Execute, Points, StageChunk};
///
/// /// Marks every point as one of the buffer.
/// fn mark() -> impl Execute {
///     Points(|_: &StageChunk<'_>, points: &mut PointCloud| {
///         let flags = points.flags_mut().iter_mut();
///         flags.for_each(|flags| *flags |= lasr_core::flags::BUFFERED);
///         Ok(())
///     })
/// }
/// ```
pub struct Points<F>(pub F);

impl<F> Execute for Points<F>
where
    F: Fn(&StageChunk<'_>, &mut PointCloud) -> Result<(), Error> + Sync,
{
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, chunk: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<(), Error> {
        self.0(chunk, Arc::make_mut(points))
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        Ok(())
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

/// What a stage is made of, before a run.
#[derive(Clone, Copy, Debug)]
pub struct Setup<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    index: usize,
}

impl<'p, 'c> Setup<'p, 'c> {
    pub(super) fn of(plan: &'p ReadPlan<'c>, index: usize) -> Self {
        Self { plan, index }
    }

    /// The plan of the run: the pipeline, the catalog, the chunks, which of them stop
    /// before a stage ([`ReadPlan::stopped_at`]), their schemas
    /// ([`ReadPlan::chunk_schema`]) and the files claimed for them
    /// ([`ReadPlan::outputs`]).
    pub fn plan(&self) -> &'p ReadPlan<'c> {
        self.plan
    }

    /// The place of the stage in the pipeline, by which plan and outputs know it.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The stage of the pipeline: its parameters, its filter, its output.
    pub fn stage(&self) -> &'c pipeline::Stage {
        &self.plan.pipeline().stages()[self.index]
    }

    /// The stage whose product this one takes by a key, `connect` for all but
    /// `region_growing`; `None` when it does not have the key.
    pub fn connection(&self, key: ConnectKey) -> Option<Connection> {
        connection(self.plan.pipeline(), self.index, key)
    }

    /// Whether a later stage takes the product of this one.
    pub fn is_taken(&self) -> bool {
        self.plan.pipeline().is_taken(self.index)
    }

    /// The matrix from the coordinates that are read, in which the plan has the chunks,
    /// their core regions and the box of the catalog, to those that the stage gets;
    /// `None` when they are the same. Whoever compares a place with a region takes it
    /// back first, by [`Matrix::inverse`] (ST-11).
    pub fn moved(&self) -> Option<Matrix> {
        self.plan.pipeline().moved_before(self.index)
    }

    /// What it says of itself.
    pub fn description(&self) -> &'p Description {
        &self.plan.descriptions()[self.index]
    }

    /// Its name, for messages.
    pub fn name(&self) -> StageName {
        name(self.plan.pipeline(), self.index)
    }

    /// The CRS of the points where the stage is, as [`StageRun::crs`] gives it.
    ///
    /// # Errors
    ///
    /// None in a pipeline that was planned.
    pub fn crs(&self) -> Result<Option<Crs>, lasr_core::Error> {
        crs_at(self.plan.pipeline(), self.index, self.plan.catalog().crs())
    }
}

/// The CRS of the points where a stage is, of which `first` is that of the first
/// source: that of the last `set_crs` before it, when there is one.
fn crs_at(
    pipeline: &Pipeline,
    stage: usize,
    first: Option<&Crs>,
) -> Result<Option<Crs>, lasr_core::Error> {
    let before = pipeline.stages().iter().take(stage);
    let set = before.rev().find_map(|stage| match stage.operation() {
        Operation::SetCrs { epsg, wkt } => Some(Crs::given(*epsg, wkt.as_deref())),
        _ => None,
    });
    match set {
        Some(given) => Ok(given?.map(|given| given.crs)),
        None => Ok(first.cloned()),
    }
}

pub(super) fn name(pipeline: &Pipeline, stage: usize) -> StageName {
    pipeline.stage_name(stage).unwrap_or(StageName {
        number: None,
        algoname: String::new(),
    })
}

pub(super) fn connection(pipeline: &Pipeline, stage: usize, key: ConnectKey) -> Option<Connection> {
    let stage = pipeline.connection(stage, key)?;
    let links = pipeline.stages()[stage].operation().links();
    Some(Connection {
        stage,
        kind: links.makes?,
        of_run: links.of_run,
    })
}

/// The products of the stages of a chunk, by the places of the stages (EN-32).
pub(super) type Products = Vec<OnceLock<Box<dyn Connectable>>>;

/// The products of the run, by the places of the stages.
pub(super) type OfRun<'p> = [Option<&'p dyn Connectable>];

/// The numbers of the trees of the stages that make some, by the places of these stages:
/// `None` where nobody [asks](Execute::numbers) for them.
pub(super) type OfTrees = [Option<Numbers>];

/// Those of the trees that a stage takes by a key.
fn numbers<'n>(
    pipeline: &Pipeline,
    all: &'n OfTrees,
    stage: usize,
    key: ConnectKey,
) -> Result<&'n Numbers, Error> {
    let from = pipeline.connection(stage, key);
    let numbers = from.and_then(|from| all.get(from)?.as_ref());
    numbers.ok_or(Error::Misused(
        "a stage takes the numbers of trees that it did not ask for",
    ))
}

/// A chunk, as a stage sees it.
#[derive(Clone, Copy)]
pub struct StageChunk<'c> {
    pub(super) running: &'c RunningChunk<'c>,
    /// The place of the stage in the pipeline.
    pub(super) stage: usize,
    pub(super) batch: u64,
    pub(super) outputs: &'c Outputs,
    pub(super) files: &'c OutputFiles,
    pub(super) pipeline: &'c Pipeline,
    /// `None` where the products of the chunk are not made yet.
    pub(super) products: Option<&'c Products>,
    pub(super) of_run: &'c OfRun<'c>,
    pub(super) numbers: &'c OfTrees,
    /// The bytes that the estimate of the chunk has for the product of the stage.
    pub(super) allowed: u64,
    /// The raster file that the stage takes with the cells that its points need beside the
    /// window of the chunk, once they are known.
    pub(super) wider: Option<&'c dyn RasterView>,
    /// Whether the stage may give its product: not with the points.
    pub(super) is_giving: bool,
    pub(super) warnings: &'c Mutex<Vec<String>>,
}

impl<'c> StageChunk<'c> {
    /// What it asks of the runner: to compute, to push a piece, whether to stop. Work
    /// that takes long asks [`check`](runner::Chunk::check) now and then.
    pub fn runner(&self) -> &'c runner::Chunk<'c> {
        self.running.runner()
    }

    /// The bytes that the estimate of the chunk has for what one stage lays over its
    /// points: the largest cloth, or triangulation of a stage's own.
    pub(super) fn laid(&self) -> u64 {
        self.running.laid()
    }

    /// The chunk of the plan: its name, its place, its core region.
    pub fn plan(&self) -> &'c plan::Chunk {
        self.running.plan()
    }

    /// The schema of the points that are read; where the stage is they may have
    /// another. `None` when none are read.
    pub fn schema(&self) -> Option<&Arc<Schema>> {
        self.running.schema()
    }

    /// The source whose header fields are those of the points, which have none
    /// themselves, by its place in the catalog. `None` when no points are read.
    pub fn first(&self) -> Option<usize> {
        self.running.first()
    }

    /// Whether the points hold the X and Y that their sources give, which decide on
    /// their cells and are the keys of trees ([`PointCloud::source_places`]).
    pub fn keeps_places(&self) -> bool {
        self.running.keeps_places()
    }

    /// See [`RunningChunk::keeps_owners`].
    pub fn keeps_owners(&self) -> bool {
        self.running.keeps_owners()
    }

    /// See [`RunningChunk::spare`].
    pub fn spare(&self) -> u64 {
        self.running.spare()
    }

    /// The encodings of the GPS times of the points of the chunk that came from
    /// tiles of an EPT dataset, which can differ from that of the dataset
    /// ([`first`](Self::first)): in [`Execute::take`] of the points taken so far,
    /// in [`Execute::end`] of all, and not known in [`Execute::points`].
    pub fn tile_times(&self) -> TileTimes {
        self.running.tile_times()
    }

    /// The seed of what is drawn at random for the points of this call of
    /// [`Execute::points`] (EN-41).
    pub fn seed(&self) -> u64 {
        self.running.seed(self.batch)
    }

    /// The random order in which the stage looks at points, the same for every chunk
    /// of the run (D271), so that two agree on a voxel that they share.
    pub fn random_order(&self) -> Order {
        // Pipelines are shorter than that.
        let stage = u32::try_from(self.stage).unwrap_or(u32::MAX);
        Order::of_stage(self.running.runner().seed_of_run(), stage)
    }

    /// The file that the stage writes for this chunk, or for the run; `None` when it
    /// writes none.
    pub fn output(&self) -> Option<&'c OutputPath> {
        self.outputs.of(self.stage, self.running.plan().place())
    }

    /// Creates the files of the run.
    pub fn files(&self) -> &'c OutputFiles {
        self.files
    }

    /// Gives the product of the stage in this chunk to the stages that connect to it
    /// (EN-32), at the latest in [`Execute::end`]. It lives as long as the chunk, and
    /// does not change. One that no stage takes is dropped. The bytes that it holds
    /// beyond what [`Description::memory`] says count in the need of the chunk from
    /// now on.
    ///
    /// # Errors
    ///
    /// A second one, one of another kind than the stage makes for a chunk, trees that are
    /// no [`Trees`], a raster that
    /// is none or has other bands than [`Pipeline::bands`](pipeline::Pipeline::bands)
    /// says, and one given from [`Execute::points`]: defects of the stage.
    pub fn give(&self, product: impl Connectable) -> Result<(), Error> {
        let products = self.products.filter(|_| self.is_giving);
        let slot = products.and_then(|all| all.get(self.stage));
        let slot = slot.ok_or(Error::Misused("a product is given with the points"))?;
        let links = self.pipeline.stages()[self.stage].operation().links();
        if links.of_run || links.makes != Some(product.kind()) {
            return Err(Error::Misused(
                "a stage gives a product that it does not make",
            ));
        }
        if product.kind() == ProductKind::Raster {
            let bands = product
                .raster()
                .map(RasterView::bands)
                .ok_or(Error::Misused(
                    "a stage gives a raster that cannot be read as one",
                ))?;
            if bands != self.pipeline.bands(self.stage).len() {
                return Err(Error::Misused(
                    "a stage gives a raster with another number of bands than it makes",
                ));
            }
        }
        if product.kind() == ProductKind::Trees && !(&product as &dyn Any).is::<Trees>() {
            return Err(Error::Misused("a stage gives trees of a type of its own"));
        }
        if !self.pipeline.is_taken(self.stage) {
            return Ok(());
        }
        let held = product.held() as u64;
        slot.set(Box::new(product))
            .map_err(|_| Error::Misused("a stage gives a second product"))?;
        self.runner().needs_more(held.saturating_sub(self.allowed));
        Ok(())
    }

    /// The product that the stage takes by a key, of this chunk or of the run: that of the
    /// stage that the key names ([`Setup::connection`]).
    ///
    /// # Errors
    ///
    /// The stage does not have the key, asks before the product is there, or for another
    /// type than its maker gave: a defect of lasr-rs.
    pub fn connected<T: Connectable>(&self, key: ConnectKey) -> Result<&'c T, Error> {
        let product: &dyn Any = self.taken(key)?;
        product
            .downcast_ref()
            .ok_or(Error::Misused("a stage takes a product as another type"))
    }

    /// The raster that the stage takes by a key, whichever stage made it.
    ///
    /// Points can lie in the raster and beside the window, which goes by the boxes that
    /// the headers declare: when one is too small (DM-24), and when a stage changed Z
    /// before a matrix that tilts. For a stage that makes no raster itself, the engine
    /// then reads more of a raster file (EN-33): in [`Execute::points`] and after it
    /// [`RasterView::value`] knows of each point that the stage gets the cell that holds
    /// it, and the four whose centres are around it, also beyond [`RasterView::rows`] and
    /// [`RasterView::cols`]. So `None` for a cell of a file that a point is in, or is
    /// next to, says that it has no data. Of a raster that a stage made in the chunk, a
    /// cell beside the window is known to nobody.
    ///
    /// # Errors
    ///
    /// The stage does not have the key, asks before the product is there, or takes one of
    /// another kind: a defect of lasr-rs.
    pub fn connected_raster(&self, key: ConnectKey) -> Result<&'c dyn RasterView, Error> {
        // For a stage that takes one product alone.
        if let Some(wider) = self.wider.filter(|_| key == ConnectKey::Connect) {
            return Ok(wider);
        }
        let raster = self.taken(key)?.raster();
        raster.ok_or(Error::Misused(
            "a stage takes a product that is no raster as one",
        ))
    }

    /// The numbers of the trees that the stage takes by this key ([`Execute::numbers`]).
    ///
    /// # Errors
    ///
    /// The stage does not say that it needs them: a defect of lasr-rs.
    pub fn numbers(&self, key: ConnectKey) -> Result<&'c Numbers, Error> {
        numbers(self.pipeline, self.numbers, self.stage, key)
    }

    /// The product that the stage takes by a key.
    fn taken(&self, key: ConnectKey) -> Result<&'c dyn Connectable, Error> {
        let from = connection(self.pipeline, self.stage, key);
        let from = from.ok_or(Error::Misused("a stage without `connect` takes a product"))?;
        let product = match from.of_run {
            true => self.of_run.get(from.stage).copied().flatten(),
            false => {
                let slot = self.products.and_then(|all| all.get(from.stage));
                slot.and_then(|slot| slot.get()).map(|product| &**product)
            }
        };
        product.ok_or(Error::Misused("a stage takes a product that is not there"))
    }

    /// Something that the user should know of the chunk, once it has ended. The
    /// warnings are told in the order of the chunks; one that is true of many should
    /// come from [`Execute::join`], once.
    pub fn warn(&self, warning: impl fmt::Display) {
        lock(self.warnings).push(warning.to_string());
    }
}

impl fmt::Debug for StageChunk<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StageChunk")
            .field("chunk", self.plan())
            .field("stage", &self.stage)
            .finish_non_exhaustive()
    }
}

/// What a run tells the user while it goes on, on standard error (CL-2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Message<'m> {
    /// The text of a stage such as `info` (ST-2), of one or more lines, without a line
    /// end at its end.
    Text(&'m str),
    /// Something to warn of.
    Warning(&'m str),
    /// A chunk that failed while the run goes on (EN-44).
    Failed(&'m str),
}

/// The run, as a stage sees it beside its chunks.
#[derive(Clone, Copy)]
pub struct StageRun<'r> {
    pub(super) pipeline: &'r Pipeline,
    pub(super) stage: usize,
    pub(super) numbers: &'r OfTrees,
    /// The CRS of the first source (DM-39).
    pub(super) crs: Option<&'r Crs>,
    pub(super) interrupted: &'r (dyn Fn() -> Option<Signal> + Sync),
    pub(super) pool: &'r Pool,
    pub(super) files: &'r OutputFiles,
    pub(super) tell: &'r (dyn Fn(Message<'_>) + Sync),
    pub(super) spare: u64,
    /// The raster that the stage takes at the end, there in [`Execute::finish`] alone.
    pub(super) raster: Option<&'r dyn ReadTiles>,
}

impl<'r> StageRun<'r> {
    /// The numbers of the trees that the stage takes by this key ([`Execute::numbers`]).
    ///
    /// # Errors
    ///
    /// The stage does not say that it needs them: a defect of lasr-rs.
    pub fn numbers(&self, key: ConnectKey) -> Result<&'r Numbers, Error> {
        numbers(self.pipeline, self.numbers, self.stage, key)
    }

    /// The threads that compute. [`Execute::finish`] gives them what takes long;
    /// [`Execute::join`] nothing.
    pub fn pool(&self) -> &'r Pool {
        self.pool
    }

    /// Creates the files of the run.
    pub fn files(&self) -> &'r OutputFiles {
        self.files
    }

    /// The memory for [`Execute::finish`], in bytes: what the chunks had, of which none is
    /// left.
    pub fn spare(&self) -> u64 {
        self.spare
    }

    /// The raster of the run that the stage takes, which its maker has finished: in
    /// [`Execute::finish`]. `None` when there is none ([`Execute::raster`]), and for a
    /// stage that does not take one at the end.
    pub fn connected_raster(&self) -> Option<&'r dyn ReadTiles> {
        self.raster
    }

    /// Whether the run is to stop: for work that takes long in
    /// [`Execute::finish`], which asks now and then. No file of the run has its name
    /// yet there; in [`Execute::result`] some have, and nobody asks.
    ///
    /// # Errors
    ///
    /// [`Error::Interrupted`], which is to be given back.
    pub fn check(&self) -> Result<(), Error> {
        match (self.interrupted)() {
            Some(signal) => Err(Error::Interrupted(signal)),
            None => Ok(()),
        }
    }

    /// The name of the stage, for messages.
    pub fn name(&self) -> StageName {
        name(self.pipeline, self.stage)
    }

    /// The CRS of the points where the stage is: that of the first source (DM-39),
    /// or that of the last `set_crs` before it.
    ///
    /// # Errors
    ///
    /// None in a pipeline that was planned.
    pub fn crs(&self) -> Result<Option<Crs>, Error> {
        crs_at(self.pipeline, self.stage, self.crs).map_err(|error| Error::Run(Box::new(error)))
    }

    /// Prints a text on standard error now, such as that of `info`.
    pub fn print(&self, text: &str) {
        (self.tell)(Message::Text(text));
    }

    /// Warns the user now, and in the report.
    pub fn warn(&self, warning: impl fmt::Display) {
        (self.tell)(Message::Warning(&warning.to_string()));
    }
}

impl fmt::Debug for StageRun<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StageRun")
            .field("stage", &self.name())
            .finish_non_exhaustive()
    }
}

/// What a list of a mutex holds, whatever happened to its thread.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::Needs;

    /// EN-24: for a chunk of any size two stages take no more than their needs together
    /// say, and for none where both grow, or neither does, any less.
    #[test]
    fn the_needs_of_two_stages() {
        let [run, chunk] = [7, 11];
        let one = Needs {
            run,
            chunk,
            point: 2,
            at_most: 100,
        };
        let other = Needs {
            run,
            chunk,
            point: 30,
            at_most: 60,
        };
        let both = one.and(other);
        assert_eq!(both.run, 2 * run);
        for points in 0..100 {
            let apart = one.beside().of(points) + other.beside().of(points);
            let sum = both.beside().of(points);
            assert!(sum >= apart, "{points}: {sum} {apart}");
            if !(2..50).contains(&points) {
                assert_eq!(sum, apart, "{points}");
            }
        }
    }
}
