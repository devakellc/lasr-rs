//! The stages of a pipeline over one chunk, loaded or batch by batch: the
//! [`run::Stages`](crate::run::Stages) of the engine.

use std::any::Any;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use lasrust_core::{PointCloud, RasterView};

use super::contract::{OfRun, OfTrees, Products, StageChunk, lock, name};
use super::dynamic::{AnyStage, InChunk, Made};
use super::telling::Telling;
use crate::checkpoint::Checkpoint;
use crate::output::{OutputError, OutputFiles, OutputPath};
use crate::pipeline::{ConnectKey, StageName};
use crate::platform::Signal;
use crate::printable;
use crate::raster_file::{PART, RasterWindow, Wider};
use crate::reads::{Mode, ReadPlan};
use crate::run::{RunningChunk, Stages};
use crate::runner::{Error, Ordered, OrderedSink, caught, chunks_written};
use crate::trees::{TreeKey, Trees};

/// A stage that a run has; `None` for one that does nothing while it goes on: the
/// reader, whose work the reading does, `stop_if` and `set_crs`.
pub(super) type Slot<'p> = Option<Box<dyn AnyStage + 'p>>;

/// The error as one that ends the run, also when it keeps going.
fn of_run(error: Error) -> Error {
    match error.concerns_run() {
        true => error,
        false => Error::Run(Box::new(error)),
    }
}

/// What a stage did in a chunk, or in all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counted {
    pub(super) points_in: u64,
    pub(super) points_out: u64,
    /// The time that its calls took, those that go on side by side added up.
    pub(super) time: Duration,
    /// When the first call began and the last ended, since the run did.
    pub(super) from: Option<Duration>,
    pub(super) to: Duration,
}

impl Counted {
    pub(super) fn add(&mut self, other: &Self) {
        self.points_in += other.points_in;
        self.points_out += other.points_out;
        self.time += other.time;
        self.from = match (self.from, other.from) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.to = self.to.max(other.to);
    }
}

/// What a chunk gives to the run.
pub(super) struct OfChunk {
    /// The output of each stage that the chunk came to, by its place; `None` for
    /// one that has nothing to do.
    pub(super) outputs: Vec<Option<Made>>,
    /// The trees that it owns, in their order, by the place of the stage that found them:
    /// of the stages whose trees get numbers.
    pub(super) owned: Vec<(usize, Vec<TreeKey>)>,
    pub(super) counted: Vec<Counted>,
    pub(super) warnings: Vec<String>,
    /// The bytes of the outputs, as the stages say, of the trees and of the warnings.
    pub(super) held: usize,
}

impl OfChunk {
    /// Of a chunk whose outputs hold so many bytes.
    fn new(
        outputs: Vec<Option<Made>>,
        of_outputs: usize,
        owned: Vec<(usize, Vec<TreeKey>)>,
        counted: Vec<Counted>,
        warnings: Vec<String>,
    ) -> Self {
        let texts = warnings.iter().map(String::capacity).sum::<usize>();
        let keys = owned.iter().map(|(_, keys)| keys.capacity()).sum::<usize>();
        let beside = texts.saturating_add(keys.saturating_mul(size_of::<TreeKey>()));
        Self {
            outputs,
            owned,
            counted,
            warnings,
            held: beside.saturating_add(of_outputs),
        }
    }
}

/// An error of a stage, with its name.
#[derive(Debug)]
struct InStage {
    stage: StageName,
    error: Box<dyn std::error::Error + Send + Sync>,
}

impl std::fmt::Display for InStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.stage, self.error)
    }
}

impl std::error::Error for InStage {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

/// Whether an error says that an output could not be created, written or given its name.
pub(super) fn is_of_output(error: &Error) -> bool {
    let of_io = |error: &lasrust_io::Error| matches!(error, lasrust_io::Error::Output { .. });
    match error {
        Error::Io(error) => of_io(error),
        Error::Run(error) => {
            let named = error.downcast_ref::<InStage>();
            let error = named.map_or(error, |named| &named.error);
            error.is::<OutputError>() || error.downcast_ref().is_some_and(of_io)
        }
        _ => false,
    }
}

/// Names the stage in its error.
pub(super) fn named(error: Error, stage: impl FnOnce() -> StageName) -> Error {
    let of = |error| -> Box<dyn std::error::Error + Send + Sync> {
        Box::new(InStage {
            stage: stage(),
            error,
        })
    };
    match error {
        Error::Stage(error) => Error::Stage(of(error)),
        Error::Run(error) => Error::Run(of(error)),
        // A defect ends the run, and is easier to find with the name.
        Error::Misused(_) => Error::Run(of(Box::new(error))),
        error => error,
    }
}

/// The names of files that one message says.
const NAMED: usize = 5;

/// An error after which some of the files that get their names together have them.
#[derive(Debug)]
struct PartlyNamed {
    error: Box<dyn std::error::Error + Send + Sync>,
    /// The first of those that have their names, and how many have them.
    first: Vec<String>,
    new: usize,
    all: usize,
}

impl std::fmt::Display for PartlyNamed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            error,
            first,
            new,
            all,
        } = self;
        write!(
            f,
            "{error}; {new} of {all} files are new, {}",
            first.join(", ")
        )?;
        match new - first.len() {
            0 => {}
            more => write!(f, " and {more} more")?,
        }
        f.write_str(", and the others did not get their names")
    }
}

impl std::error::Error for PartlyNamed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

/// Says in an error which of these files, that get their names together, have them.
pub(super) fn partly_named<'o>(
    error: Error,
    files: &OutputFiles,
    outputs: impl Iterator<Item = &'o OutputPath>,
) -> Error {
    let (mut first, mut new, mut all) = (Vec::new(), 0, 0);
    for output in outputs {
        let is_named = files.is_named(output);
        all += usize::from(is_named || files.is_unnamed(output));
        if is_named {
            new += 1;
            if first.len() < NAMED {
                first.push(format!("'{}'", printable(output.name())));
            }
        }
    }
    if new == 0 {
        return error;
    }
    let of = |error| -> Box<dyn std::error::Error + Send + Sync> {
        Box::new(PartlyNamed {
            error,
            first,
            new,
            all,
        })
    };
    match error {
        Error::Stage(error) => Error::Stage(of(error)),
        Error::Run(error) => Error::Run(of(error)),
        error => error,
    }
}

/// The window of a raster file that a stage takes, with the cells that these points need
/// beside it (EN-33); `None` when there are none. A stage that makes a raster out of it
/// needs none for its points, and one that takes a raster by another key than `connect`
/// reads none.
fn wider<'c>(chunk: &StageChunk<'c>, points: &PointCloud) -> Result<Option<Wider<'c>>, Error> {
    let operation = chunk.pipeline.stages()[chunk.stage].operation();
    let is_looked_up = operation.links().makes.is_none();
    let window = is_looked_up.then(|| chunk.connected::<RasterWindow>(ConnectKey::Connect).ok());
    let Some(window) = window.flatten() else {
        return Ok(None);
    };
    let runner = chunk.runner();
    let cells = runner.compute(|| window.beside(points))?;
    let cells = cells.map_err(|error| Error::Stage(Box::new(error)))?;
    match cells.is_empty() {
        true => Ok(None),
        false => {
            let needs = |bytes| runner.needs_more(bytes);
            window.with(cells, PART, needs, || runner.check()).map(Some)
        }
    }
}

/// The stages of a run, for its chunks.
pub(super) struct Work<'e, 'c, 's> {
    pub(super) plan: &'e ReadPlan<'c>,
    pub(super) stages: &'e [Slot<'e>],
    pub(super) files: &'e OutputFiles,
    pub(super) interrupted: &'e (dyn Fn() -> Option<Signal> + Sync),
    /// The products of the run.
    pub(super) of_run: &'e OfRun<'e>,
    pub(super) numbers: &'e OfTrees,
    /// Takes what each chunk gives.
    pub(super) joined: &'e OrderedSink<'s, OfChunk>,
    /// All ordered outputs of the run, that one too.
    pub(super) sinks: &'e [&'e dyn Ordered],
    /// The chunks that ended well while an ordered output may still fail for them, by
    /// their places, each with the number of stages that it came to.
    pub(super) ended: Mutex<BTreeMap<usize, usize>>,
    pub(super) telling: &'e Telling<'e, 'c>,
    /// Where a chunk that is done is noted (EN-51).
    pub(super) checkpoint: Option<&'e Checkpoint>,
}

/// A chunk while it runs.
pub(super) struct Running<'e> {
    /// Of the stages that began: those that get batches, and all once the chunk ended.
    states: Vec<Option<Box<dyn InChunk + 'e>>>,
    /// The points of a loaded chunk that the leading stages left, until its end.
    points: Option<PointCloud>,
    /// The points of a loaded chunk that were read, which are told when all are there.
    read: u64,
    /// Those that came together: what the leading stages left of them.
    held: u64,
    products: Products,
    warnings: Mutex<Vec<String>>,
    counted: Vec<Counted>,
}

/// What the stages made of the points of a loaded chunk, or of a batch.
pub(super) enum Passed {
    /// Nothing yet: the points of a loaded chunk, as the leading stages left them.
    Points(Box<PointCloud>),
    Batch {
        /// The points that it had.
        read: u64,
        /// The part of each stage that got the batch, by the place of the stage.
        parts: Vec<(usize, Made)>,
        counted: Vec<Counted>,
        warnings: Vec<String>,
    },
}

impl<'e> Work<'e, '_, '_> {
    /// Settles the files of the chunks that nothing can fail for any more. This one, which
    /// came to so many stages, has yet to be written by the ordered outputs, and its entry
    /// names its files when one of these fails for it: so a later chunk settles it, or
    /// nobody.
    fn settle(&self, place: usize, stages: usize) {
        let mut ended = lock(&self.ended);
        ended.insert(place, stages);
        let written = chunks_written(self.sinks);
        let waiting = ended.split_off(&written);
        for (place, stages) in std::mem::replace(&mut *ended, waiting) {
            for stage in 0..stages {
                if let Some(file) = self.plan.outputs().of_chunk(stage, place) {
                    self.files.settle(file, place, stage);
                }
            }
        }
    }

    /// How many stages the chunk comes to.
    fn until(&self, chunk: &RunningChunk<'_>) -> usize {
        let all = self.stages.len();
        self.plan.runs_to(chunk.plan()).unwrap_or(all).min(all)
    }

    /// The stages that get the batches of a chunk, by their places. The first of the
    /// others, if any, gets the points that these leave.
    fn in_batches(&self, chunk: &RunningChunk<'_>) -> Range<usize> {
        let Range { start, end } = self.plan.in_batches();
        start..end.min(self.until(chunk))
    }

    /// Counts the points that the reader passed on.
    fn count_reader(&self, running: &mut Running<'e>, points: u64) {
        let reader = self.plan.reader();
        if let Some(counted) = reader.and_then(|reader| running.counted.get_mut(reader)) {
            counted.points_out += points;
        }
    }

    /// A chunk, as the stage at this place sees it.
    fn of<'a>(
        &'a self,
        running: &'a RunningChunk<'a>,
        stage: usize,
        files: &'a OutputFiles,
        products: Option<&'a Products>,
        warnings: &'a Mutex<Vec<String>>,
        read: u64,
    ) -> StageChunk<'a> {
        StageChunk {
            running,
            stage,
            batch: 0,
            wider: None,
            is_giving: true,
            outputs: self.plan.outputs(),
            files,
            pipeline: self.plan.pipeline(),
            products,
            of_run: self.of_run,
            numbers: self.numbers,
            allowed: self.plan.product_memory(stage, running.plan(), read),
            warnings,
        }
    }

    /// That a stage which has ended gave the product that a later one takes.
    fn has_given(&self, stage: usize, products: &Products) -> Result<(), Error> {
        let pipeline = self.plan.pipeline();
        let is_missing = pipeline.is_taken(stage)
            && !pipeline.stages()[stage].operation().links().of_run
            && products.get(stage).is_some_and(|slot| slot.get().is_none());
        match is_missing {
            true => Err(Error::Misused("a stage does not give its product")),
            false => Ok(()),
        }
    }

    /// The trees that a chunk owns, by the place of the stage that found them, where their
    /// numbers are asked for.
    fn owned(&self, products: &Products) -> Result<Vec<(usize, Vec<TreeKey>)>, Error> {
        let mut all = Vec::new();
        for (stage, slot) in products.iter().enumerate() {
            if self.numbers[stage].is_none() {
                continue;
            }
            let Some(product) = slot.get() else { continue };
            let product: &dyn Any = &**product;
            let trees: &Trees = product
                .downcast_ref()
                .ok_or(Error::Misused("the numbers of what are no trees"))?;
            all.push((stage, trees.owned().map(|(_, tree)| tree.key).collect()));
        }
        Ok(all)
    }

    /// Runs a call of a stage: its error gets the name of the stage, and its time is
    /// counted.
    fn timed<T>(
        &self,
        stage: usize,
        counted: &mut Counted,
        call: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, Error> {
        let start = self.telling.start;
        let from = start.elapsed();
        let result = call();
        let to = start.elapsed();
        counted.add(&Counted {
            time: to.saturating_sub(from),
            from: Some(from),
            to,
            ..Counted::default()
        });
        result.map_err(|error| named(error, || name(self.plan.pipeline(), stage)))
    }

    /// Gives points to a stage, and counts them.
    fn pass(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
        counted: &mut Counted,
    ) -> Result<Option<Made>, Error> {
        counted.points_in += points.len() as u64;
        let part = match &self.stages[chunk.stage] {
            None => None,
            Some(stage) => Some(self.timed(chunk.stage, counted, || stage.points(chunk, points))?),
        };
        counted.points_out += points.len() as u64;
        Ok(part)
    }

    /// The stages that get batches one after the other over one. They are not called
    /// without a point.
    fn batch(
        &self,
        chunk: &RunningChunk<'_>,
        batch: u64,
        points: &mut Arc<PointCloud>,
    ) -> Result<Passed, Error> {
        let read = points.len() as u64;
        let mut parts = Vec::new();
        let files = self.files.of_chunk(chunk.plan().place());
        let mut counted = vec![Counted::default(); self.until(chunk)];
        let warnings = Mutex::default();
        for stage in self.in_batches(chunk) {
            let of = StageChunk {
                batch,
                is_giving: false,
                ..self.of(chunk, stage, &files, None, &warnings, 0)
            };
            let part = self.pass(&of, points, &mut counted[stage])?;
            parts.extend(part.map(|part| (stage, part)));
            if points.is_empty() {
                break;
            }
        }
        Ok(Passed::Batch {
            read,
            parts,
            counted,
            warnings: std::mem::take(&mut *lock(&warnings)),
        })
    }

    /// The end of a chunk: the stages that got its batches end one after the other, and
    /// then each of the others goes over what they left of it, from begin to end.
    fn whole(&self, chunk: &RunningChunk<'_>, running: &mut Running<'e>) -> Result<(), Error> {
        if running.read > 0 {
            self.telling.read(chunk.plan().place(), running.read);
        }
        let mut points = running.points.take().map(Arc::new);
        let files = self.files.of_chunk(chunk.plan().place());
        let first = self.in_batches(chunk).end;
        for stage in 0..running.states.len() {
            if let Some(state) = &mut running.states[stage] {
                let (products, warnings) = (&running.products, &running.warnings);
                let of = self.of(chunk, stage, &files, Some(products), warnings, running.held);
                self.timed(stage, &mut running.counted[stage], || {
                    state.end(&of)?;
                    // Of those that lead a `load_raster` makes one, when it begins.
                    self.has_given(stage, products)
                })?;
            }
        }
        for stage in running.states.len()..self.until(chunk) {
            let Running {
                products,
                held,
                warnings,
                counted,
                ..
            } = &mut *running;
            let (products, warnings, counted) = (&*products, &*warnings, &mut counted[stage]);
            let of = self.of(chunk, stage, &files, Some(products), warnings, *held);
            let mut state = match &self.stages[stage] {
                Some(stage) => Some(self.timed(of.stage, counted, || stage.begin(&of))?),
                None => None,
            };
            let wider = match points.as_ref().filter(|_| stage >= first) {
                Some(points) => self.timed(stage, counted, || wider(&of, points))?,
                None => None,
            };
            let of = StageChunk {
                wider: wider.as_ref().map(|wider| wider as &dyn RasterView),
                ..of
            };
            if let Some(points) = points.as_mut().filter(|_| stage >= first) {
                let runner = chunk.runner();
                // As in a streaming run, where no product can be given with a batch.
                let with_points = StageChunk {
                    is_giving: false,
                    ..of
                };
                let part = runner.compute(|| self.pass(&with_points, points, counted))??;
                if let Some((state, part)) = state.as_mut().zip(part) {
                    self.timed(stage, counted, || state.take(&of, part))?;
                }
            }
            // The memory of a cloud that lost its points goes now.
            points = points.filter(|points| !points.is_empty());
            if let Some(state) = &mut state {
                self.timed(stage, counted, || {
                    state.end(&of)?;
                    self.has_given(stage, products)
                })?;
            }
            running.states.push(state);
        }
        Ok(())
    }
}

impl<'e> Stages for Work<'e, '_, '_> {
    type State = Running<'e>;
    type Part = Passed;
    type Output = ();

    fn begin(&self, chunk: &RunningChunk<'_>) -> Result<Running<'e>, Error> {
        let until = self.until(chunk);
        self.telling.begin(chunk.plan().place());
        let mut running = Running {
            states: Vec::with_capacity(until),
            points: None,
            read: 0,
            held: 0,
            products: (0..until).map(|_| OnceLock::new()).collect(),
            warnings: Mutex::default(),
            counted: vec![Counted::default(); until],
        };
        let in_batches = self.in_batches(chunk);
        if in_batches.is_empty() {
            return Ok(running);
        }
        let files = self.files.of_chunk(chunk.plan().place());
        for index in 0..in_batches.end {
            let state = match &self.stages[index] {
                None => None,
                Some(stage) => {
                    let of = self.of(
                        chunk,
                        index,
                        &files,
                        Some(&running.products),
                        &running.warnings,
                        0,
                    );
                    let counted = &mut running.counted[index];
                    Some(self.timed(index, counted, || stage.begin(&of))?)
                }
            };
            running.states.push(state);
        }
        Ok(running)
    }

    fn points(
        &self,
        chunk: &RunningChunk<'_>,
        batch: u64,
        points: PointCloud,
    ) -> Result<Passed, Error> {
        if self.plan.mode() != Mode::Streaming {
            return Ok(Passed::Points(points.into()));
        }
        self.batch(chunk, batch, &mut Arc::new(points))
    }

    fn lead(
        &self,
        chunk: &RunningChunk<'_>,
        batch: u64,
        points: PointCloud,
    ) -> Result<(PointCloud, Option<Passed>), Error> {
        if self.in_batches(chunk).is_empty() {
            return Ok((points, None));
        }
        let mut points = Arc::new(points);
        let part = self.batch(chunk, batch, &mut points)?;
        // Copied when a stage kept them for its part.
        Ok((Arc::unwrap_or_clone(points), Some(part)))
    }

    fn take(
        &self,
        chunk: &RunningChunk<'_>,
        running: &mut Running<'e>,
        part: Passed,
    ) -> Result<(), Error> {
        let files = self.files.of_chunk(chunk.plan().place());
        let (parts, counted, warnings) = match part {
            Passed::Points(points) => {
                // Else they were counted as they came to the stages that lead.
                if self.in_batches(chunk).is_empty() {
                    running.read = points.len() as u64;
                    self.count_reader(running, running.read);
                }
                // To the end, when what was read for them is gone.
                running.held = points.len() as u64;
                running.points = Some(*points);
                return Ok(());
            }
            Passed::Batch {
                read,
                parts,
                counted,
                warnings,
            } => {
                match self.plan.mode() {
                    Mode::Loaded => running.read += read,
                    _ => self.telling.read(chunk.plan().place(), read),
                }
                self.count_reader(running, read);
                (parts, counted, warnings)
            }
        };
        lock(&running.warnings).extend(warnings);
        for (sum, counted) in running.counted.iter_mut().zip(&counted) {
            sum.add(counted);
        }
        for (stage, part) in parts {
            let state = running.states.get_mut(stage).and_then(Option::as_mut);
            let state = state.ok_or(Error::Misused("a stage gets points before it begins"))?;
            let of = self.of(
                chunk,
                stage,
                &files,
                Some(&running.products),
                &running.warnings,
                0,
            );
            let counted = &mut running.counted[stage];
            self.timed(stage, counted, || state.take(&of, part))?;
        }
        Ok(())
    }

    fn end(&self, chunk: &RunningChunk<'_>, mut running: Running<'e>) -> Result<(), Error> {
        let files = self.files.of_chunk(chunk.plan().place());
        self.whole(chunk, &mut running)?;
        let Running {
            mut states,
            products,
            held,
            warnings,
            mut counted,
            ..
        } = running;
        let (place, outputs, until) = (chunk.plan().place(), self.plan.outputs(), states.len());
        let of_stages = || (0..until).filter_map(|stage| outputs.of_chunk(stage, place));
        // Every stage has ended, and all files of the chunk are on the disk, before the
        // first gets its name (EN-37).
        let check = || {
            // The runner asks for a signal only now and then.
            if let Some(signal) = (self.interrupted)() {
                chunk.runner().interrupt(signal);
            }
            chunk.runner().check()
        };
        files.sync(&check, &|error, output| {
            let mut stages = 0..until;
            match stages.find(|&k| outputs.of_chunk(k, place) == Some(output)) {
                Some(stage) => named(error, || name(self.plan.pipeline(), stage)),
                None => error,
            }
        })?;
        for (stage, state) in states.iter_mut().enumerate() {
            let Some(state) = state else { continue };
            let of = self.of(chunk, stage, &files, Some(&products), &warnings, held);
            self.timed(stage, &mut counted[stage], || state.commit(&of))
                .map_err(|error| partly_named(error, self.files, of_stages()))?;
        }
        let owned = self.owned(&products)?;
        // Before the chunks that wait for the memory.
        drop(products);
        // Else the result would list a file that is not there.
        // A stage with an ordered output gives the file its name there, in its turn.
        let has_sink = |stage: usize| {
            let stage = self.stages[stage].as_ref();
            stage.is_some_and(|stage| stage.sink().is_some())
        };
        let mut own = (0..until)
            .filter(|&stage| !has_sink(stage))
            .filter_map(|stage| outputs.of_chunk(stage, place));
        if own.any(|file| self.files.is_unnamed(file)) {
            return Err(Error::Misused(
                "a stage neither commits nor discards the file of a chunk",
            ));
        }
        // Nothing of the chunk can fail any more (D269): what fails from here on ends the
        // run, since what the chunk has merged cannot be taken back.
        let merged = caught(|| {
            for (stage, state) in states.iter_mut().enumerate() {
                let Some(state) = state else { continue };
                let of = self.of(chunk, stage, &files, None, &warnings, held);
                self.timed(stage, &mut counted[stage], || state.merge(&of))?;
            }
            Ok(())
        });
        merged.flatten().map_err(of_run)?;
        self.telling.stages(place, &counted);
        let warnings = std::mem::take(&mut *lock(&warnings));
        // Asked here, once: at the output it is asked for under a lock.
        let mut held = 0_usize;
        let mut outputs = Vec::with_capacity(states.len());
        for state in states {
            let output = caught(|| state.map(InChunk::output).transpose());
            let output = output.flatten().map_err(of_run)?;
            outputs.push(output.map(|(output, bytes)| {
                held = held.saturating_add(bytes);
                output
            }));
        }
        let made = OfChunk::new(outputs, held, owned, counted, warnings);
        chunk.runner().push(self.joined, made)?;
        if let Some(checkpoint) = self.checkpoint
            && !self.plan.done_before().contains_key(&place)
        {
            let files = (0..until)
                .filter_map(|stage| Some((stage, self.plan.outputs().of_chunk(stage, place)?)));
            let named = files.filter(|(_, file)| self.files.is_named(file));
            let added = checkpoint.add(place, named);
            added.map_err(|error| Error::Run(Box::new(error)))?;
        }
        self.settle(place, until);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EN-23: what waits for the chunks before is counted with the trees.
    #[test]
    fn what_a_chunk_gives_counts_its_trees() {
        let keys = |count: usize| vec![TreeKey::of_point(1.0, 2.0); count];
        let owned = vec![(2, keys(100)), (5, keys(10))];
        let warnings = vec!["twelve bytes".to_owned()];
        let made = OfChunk::new(Vec::new(), 7, owned, Vec::new(), warnings);
        assert_eq!(made.held, 7 + 110 * 16 + 12);
    }
}
