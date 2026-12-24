//! The files that the `write_las` stages of a run write, from what is known
//! before it reads a point.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use lasr_algo::{Change, Descriptors, StageFilter, attributes};
use lasr_core::attribute::canonical;
use lasr_core::cloud::{GpsTimeType, Header};
use lasr_core::{Crs, Schema};
use lasr_io::las::{LasContent, LasOptions, LasPlan, TimedSource};
use lasr_io::{
    ByteSource, ByteSources, Catalog, Location, MAX_WARNINGS_PER_KIND, Warning, WarningKind,
};

use super::{FarSource, WriteError, WriteWarning};
use crate::output::OutputPath;
use crate::pipeline::{Operation, Pipeline, Stage, StageName};
use crate::plan::Chunk;
use crate::reads::ReadPlan;
use crate::runner::WAITING_MEMORY;

/// The most kinds of files whose headers and records are kept: those of a
/// source can take megabytes, and a run may have ten thousand sources.
const KEPT: usize = 32;
/// The most threads that read headers side by side.
const OPENERS: usize = 16;

/// The encoding of the GPS times that reach a stage (D137, D140).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Times {
    /// That of the file.
    file: Option<GpsTimeType>,
    /// What the user says, whatever a header does.
    stated: Option<GpsTimeType>,
    /// Whether no time of a source is left: a stage gave every point one, or
    /// removed them all.
    all_set: bool,
}

impl Times {
    /// The encoding of the times of points whose cloud has these. A header says
    /// that of one source: where it has none, the times of the others in the
    /// cloud, and those that a stage gave, are of the encoding of the file.
    fn of(&self, source: Option<GpsTimeType>) -> Option<GpsTimeType> {
        match source {
            _ if self.all_set => None,
            Some(encoding) => Some(self.stated.unwrap_or(encoding)),
            None => self.file,
        }
    }
}

/// A file that points are written to: how, which of them, and as what.
#[derive(Clone, Debug)]
pub struct LasFile<'c> {
    pub(super) plan: LasPlan,
    pub(super) path: OutputPath,
    /// The condition of the stage, `None` for every point.
    pub(super) filter: Option<&'c StageFilter>,
    pub(super) keep_buffer: bool,
    /// Whether it is the one file of the run.
    pub(super) is_merged: bool,
    times: Times,
}

impl LasFile<'_> {
    /// The format, the version and the layout of the file.
    pub fn plan(&self) -> &LasPlan {
        &self.plan
    }

    /// Where it is written.
    pub fn path(&self) -> &OutputPath {
        &self.path
    }

    /// The encoding of the GPS times of points of a source with this one.
    pub(super) fn times(&self, source: Option<GpsTimeType>) -> Option<GpsTimeType> {
        self.times.of(source)
    }
}

/// What decides a file beside the stage and its name: the files of one kind
/// differ in their points alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Kind {
    /// The place of the stage in the pipeline.
    stage: usize,
    /// The source that gives the schema, the header and the records.
    first: usize,
    extended_source: bool,
    single_source: bool,
    /// The encoding of the GPS times of the sources, as their headers say.
    encoding: Option<GpsTimeType>,
    /// Whether it may receive more points than a version below 1.4 counts.
    many: bool,
}

/// The memory of a stage beside the points of the chunks, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LasMemory {
    /// For the whole run, to take off the budget before the chunks (EN-23): the
    /// pieces of a merged file that wait ([`WAITING_MEMORY`], which its
    /// [`OrderedSink`](crate::runner::OrderedSink) is given); and, with the first
    /// stage that writes, what the threads of the pool take to encode a run each,
    /// for any stage.
    pub run: u64,
    /// For each chunk that runs, whatever its size (EN-24): the points that are
    /// gathered, and the records that wait for the one before them, of as many
    /// runs as a chunk encodes at once
    /// ([`Chunk::batches`](crate::runner::Chunk::batches)). No more than those of
    /// all points of the sources of the chunk that has the most.
    pub chunk: u64,
}

/// What waits of the points of a chunk for one stage.
#[derive(Clone, Copy, Debug, Default)]
struct Waiting {
    /// The bytes of a point and of its record.
    bytes: u64,
    /// The points of a run.
    run: u64,
    /// The most points that a chunk can give.
    most: u64,
}

/// What the files of one kind are written from.
#[derive(Debug)]
struct Content {
    schema: Schema,
    header: Header,
    source: Arc<dyn ByteSource>,
    timed: Vec<TimedSource>,
    times: Times,
}

/// A `write_las` of the pipeline.
#[derive(Debug)]
struct Writer<'c> {
    stage: usize,
    name: StageName,
    keep_buffer: bool,
    version: Option<u8>,
    pdrf: Option<u8>,
    stated: Option<GpsTimeType>,
    filter: Option<&'c StageFilter>,
    /// The CRS of the points there.
    crs: Option<Crs>,
    /// The attributes whose values a stage before it wrote.
    changed: Vec<String>,
    /// Whether a stage before it gave every point its GPS time, or removed them.
    all_set: bool,
    is_merged: bool,
}

/// The files that the `write_las` stages of a run write. See the
/// [module](super).
#[derive(Debug)]
pub struct LasOutputs<'c> {
    pipeline: &'c Pipeline,
    catalog: &'c Catalog,
    sources: &'c ByteSources,
    writers: Vec<Writer<'c>>,
    /// The file of the run of each stage that writes one.
    merged: HashMap<usize, Arc<LasFile<'c>>>,
    kept: Mutex<VecDeque<(Kind, Arc<Content>)>>,
    warnings: Vec<WriteWarning>,
    /// The most memory that a thread takes to encode a run, with the copy of its
    /// points.
    encoding: u64,
    /// What waits of the points of a chunk, for each stage.
    waiting: Vec<Waiting>,
}

impl<'c> LasOutputs<'c> {
    /// Decides the files that the stages of `pipeline` write, from the plan
    /// `reads` of the run over the same catalog. It reads the headers of the
    /// sources that give the files theirs, some at a time. Not for a thread of
    /// the computation pool (EN-19).
    ///
    /// # Errors
    ///
    /// What the points could not be written to (IO-25 to IO-27, DM-38), before
    /// anything is; a header that cannot be read.
    pub fn new(
        pipeline: &'c Pipeline,
        catalog: &'c Catalog,
        sources: &'c ByteSources,
        reads: &ReadPlan<'_>,
    ) -> Result<Self, WriteError> {
        let mut outputs = Self {
            pipeline,
            catalog,
            sources,
            writers: Vec::new(),
            merged: HashMap::new(),
            kept: Mutex::default(),
            warnings: Vec::new(),
            encoding: 0,
            waiting: Vec::new(),
        };
        let is_writer = |stage: &Stage| matches!(stage.operation(), Operation::WriteLas { .. });
        if !pipeline.stages().iter().any(is_writer) {
            return Ok(outputs);
        }
        // The CRS is that of the first source, whether it is read or not
        // (DM-39), which a VPC may not say.
        if catalog.sources().first().is_some_and(|s| !s.is_crs_known()) {
            catalog.fill_those(sources, |index| index == 0)?;
        }
        outputs.writers = outputs.writers(reads)?;
        let mut warnings = Told::default();
        for writer in 0..outputs.writers.len() {
            outputs.check(reads, writer, &mut warnings)?;
        }
        outputs.warnings = warnings.all;
        Ok(outputs)
    }

    /// The `write_las` stages, with what the stages before each do.
    fn writers(&self, reads: &ReadPlan<'_>) -> Result<Vec<Writer<'c>>, WriteError> {
        let gps = canonical::GPS_TIME;
        let mut crs = self.catalog.crs().cloned();
        let mut all_set = false;
        let mut changed: Vec<String> = Vec::new();
        let mut found = Vec::new();
        for (index, stage) in self.pipeline.stages().iter().enumerate() {
            let description = &reads.descriptions()[index];
            match stage.operation() {
                Operation::SetCrs { epsg, wkt } => {
                    let given = Crs::given(*epsg, wkt.as_deref()).map_err(WriteError::Crs)?;
                    crs = given.map(|given| given.crs);
                }
                Operation::WriteLas {
                    keep_buffer,
                    version,
                    pdrf,
                    gps_time_type,
                } => {
                    let output = crate::output::OutputName::of_las(
                        self.name(index),
                        stage.output().unwrap_or_default(),
                    );
                    found.push(Writer {
                        stage: index,
                        name: self.name(index),
                        keep_buffer: *keep_buffer,
                        version: *version,
                        pdrf: *pdrf,
                        stated: *gps_time_type,
                        filter: stage.filter().of_stage().filter(|f| !f.is_empty()),
                        crs: crs.clone(),
                        changed: changed.clone(),
                        all_set,
                        is_merged: output.is_ok_and(|name| !name.is_per_chunk()),
                    });
                }
                _ => {}
            }
            let attributes = &description.attributes;
            for name in &attributes.writes {
                if !changed.contains(name) {
                    changed.push(name.clone());
                }
            }
            let sets_all = attributes.writes.contains(gps.name()) && stage.filter().is_empty();
            all_set |= sets_all || attributes.removes.contains(gps.name());
        }
        Ok(found)
    }

    fn name(&self, stage: usize) -> StageName {
        self.pipeline.stage_name(stage).unwrap_or(StageName {
            number: None,
            algoname: "write_las".into(),
        })
    }

    /// The sources whose points a chunk gives to a stage, as far as the plan
    /// knows.
    fn receives<'k>(
        writer: &Writer<'_>,
        chunk: &'k Chunk,
    ) -> impl Iterator<Item = usize> + use<'k> {
        let keep_buffer = writer.keep_buffer;
        let own = chunk.sources().iter();
        own.filter(move |s| s.core || keep_buffer).map(|s| s.index)
    }

    /// Whether a chunk comes to a stage.
    fn reaches(reads: &ReadPlan<'_>, writer: &Writer<'_>, chunk: &Chunk) -> bool {
        let stopped = reads.stopped_at(chunk);
        reads.reads(chunk) && stopped.is_none_or(|stage| stage > writer.stage)
    }

    /// Whether a chunk that comes to a stage can give it a point that is written
    /// to a file of its own: one without core points makes none (V35).
    fn fills(chunk: &Chunk) -> bool {
        chunk.sources().iter().any(|source| source.core)
    }

    /// The kind of a file that receives the points of these sources.
    fn kind(&self, writer: &Writer<'_>, first: usize, from: impl Iterator<Item = usize>) -> Kind {
        let mut kind = Kind {
            stage: writer.stage,
            first,
            extended_source: false,
            single_source: true,
            encoding: None,
            many: false,
        };
        let mut points = 0u64;
        let mut from = from.peekable();
        // A file that gets no point is still as its first source.
        let none = from.peek().is_none().then_some(first);
        for index in from.chain(none) {
            let source = &self.catalog.sources()[index];
            kind.extended_source |= source.point_format().is_some_and(|f| f.is_extended());
            kind.single_source &= index == first && source.ept().is_none();
            kind.encoding = kind.encoding.or(source.gps_encoding());
            points = points.saturating_add(source.point_count().unwrap_or(0));
        }
        kind.many = points > u64::from(u32::MAX);
        kind
    }

    /// Plans a file of every kind that a stage writes, and the file of the run
    /// if it writes one.
    fn check(
        &mut self,
        reads: &ReadPlan<'_>,
        writer: usize,
        told: &mut Told,
    ) -> Result<(), WriteError> {
        let writer = &self.writers[writer];
        // Each kind once, by the first chunk that has it.
        let mut kinds: Vec<(Kind, Chunk, OutputPath)> = Vec::new();
        let mut seen = HashSet::new();
        let mut of_run: Option<(Chunk, OutputPath)> = None;
        let mut from = HashSet::new();
        let mut most_points = 0;
        let mut fit = Fit::new(self.pipeline, self.catalog);
        let has_merged = self.writers.iter().any(|writer| writer.is_merged);
        for chunk in reads.chunks().iter() {
            if !Self::reaches(reads, writer, &chunk) {
                fit.all_points = false;
                continue;
            }
            let Some(path) = reads.outputs().of(writer.stage, chunk.place()) else {
                continue;
            };
            most_points = most_points.max(self.points_of(&chunk));
            if has_merged && fit.first.is_none() {
                // The source that decides the schema of the run (D195), of its
                // files by chunk too.
                fit.first = Some(reads.chunk_schema(&chunk)?.first);
            }
            if writer.is_merged {
                from.extend(Self::receives(writer, &chunk));
                fit.chunk(writer, &chunk, fit.first.unwrap_or_default())?;
                if of_run.is_none() {
                    of_run = Some((chunk, path.clone()));
                }
                continue;
            }
            if !Self::fills(&chunk) {
                continue;
            }
            let kind = self.kind_of_chunk(writer, &chunk);
            fit.chunk(writer, &chunk, fit.first.unwrap_or(kind.first))?;
            if seen.insert(kind) {
                kinds.push((kind, chunk, path.clone()));
            }
        }
        if let Some((chunk, path)) = of_run {
            let first = fit.first.unwrap_or_default();
            if fit.all_points {
                fit.sources(writer, from.iter().copied(), first)?;
            }
            let mut from: Vec<usize> = from.into_iter().collect();
            from.sort_unstable();
            let kind = self.kind(writer, first, from.into_iter());
            kinds.push((kind, chunk, path));
        }

        // Side by side, since each may read a header; in their order after that.
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            while let Some((at, (kind, chunk, path))) = {
                let at = next.fetch_add(1, Ordering::Relaxed);
                kinds.get(at).map(|kind| (at, kind))
            } {
                let file = self.file(reads, writer, *kind, chunk, path);
                let failed = file.is_err();
                let small = file.map(|(file, schema_bytes)| {
                    let kept = writer.is_merged.then(|| file.clone());
                    (Told::of(&file), sizes(&file, schema_bytes), kept)
                });
                done.push((at, small));
                if failed {
                    break;
                }
            }
            done
        };
        let mut done = std::thread::scope(|scope| {
            let mut others = Vec::new();
            for _ in 1..kinds.len().min(OPENERS) {
                // One less when the system gives none.
                others.extend(std::thread::Builder::new().spawn_scoped(scope, work));
            }
            let mut done = work();
            for other in others {
                match other.join() {
                    Ok(more) => done.extend(more),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
            done
        });
        done.sort_by_key(|(at, _)| *at);
        let name = writer.name.clone();
        let (stage, stated) = (writer.stage, writer.stated);
        let mut held = Waiting {
            most: most_points,
            ..Waiting::default()
        };
        let mut timed = false;
        for (_, result) in done {
            let ((warnings, has_times), (encoding, waiting, run), file) = result?;
            timed |= has_times;
            told.add(&name, warnings);
            self.encoding = self.encoding.max(encoding);
            held.bytes = held.bytes.max(waiting);
            held.run = held.run.max(run);
            if let Some(file) = file {
                self.merged.insert(stage, Arc::new(file));
            }
        }
        if stated.is_some() && !kinds.is_empty() && !timed {
            told.all.push(WriteWarning::NoGpsTimes { stage: name });
        }
        self.waiting.push(held);
        Ok(())
    }

    /// The most points that a chunk can have: all of its sources, as far as the
    /// catalog counts them.
    fn points_of(&self, chunk: &Chunk) -> u64 {
        let counts = chunk.sources().iter().map(|source| {
            let source = &self.catalog.sources()[source.index];
            source.point_count().unwrap_or(u64::MAX)
        });
        counts.fold(0, u64::saturating_add)
    }

    fn kind_of_chunk(&self, writer: &Writer<'_>, chunk: &Chunk) -> Kind {
        // As the plan of the run decides the schema of a chunk (DM-9).
        let own = chunk.sources();
        let first = own.iter().find(|s| s.core).or(own.first());
        let first = first.map_or(0, |source| source.index);
        self.kind(writer, first, Self::receives(writer, chunk))
    }

    /// The file of a kind at `path`, and the bytes of a point in memory.
    fn file(
        &self,
        reads: &ReadPlan<'_>,
        writer: &Writer<'c>,
        kind: Kind,
        chunk: &Chunk,
        path: &OutputPath,
    ) -> Result<(LasFile<'c>, u64), WriteError> {
        let content = self.content(reads, writer, kind, chunk)?;
        let location = Location::Local(PathBuf::from(path.name()));
        let options = LasOptions {
            version: writer.version,
            pdrf: writer.pdrf,
            compressed: path.name().to_ascii_lowercase().ends_with(".laz"),
        };
        let plan = LasPlan::new(
            &options,
            &LasContent {
                location: &location,
                schema: &content.schema,
                crs: writer.crs.as_ref(),
                header: &content.header,
                source: Some(Arc::clone(&content.source)),
                extended_source: kind.extended_source,
                single_source: kind.single_source,
                timed_sources: &content.timed,
                most_points: kind.many.then_some(u64::MAX),
                changed: &writer.changed,
            },
        );
        let plan = plan.map_err(|error| WriteError::Refused {
            stage: writer.name.clone(),
            error: Box::new(error),
        })?;
        let columns = content.schema.attributes().iter();
        let width = columns.map(|a| a.storage().size() as u64).sum::<u64>() + 1;
        let file = LasFile {
            plan,
            path: path.clone(),
            filter: writer.filter,
            keep_buffer: writer.keep_buffer,
            is_merged: writer.is_merged,
            times: content.times,
        };
        Ok((file, width))
    }

    /// What the files of a kind are written from, made unless it is kept.
    fn content(
        &self,
        reads: &ReadPlan<'_>,
        writer: &Writer<'_>,
        kind: Kind,
        chunk: &Chunk,
    ) -> Result<Arc<Content>, WriteError> {
        let kept = || self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, content)) = kept().iter().find(|(of, _)| *of == kind) {
            return Ok(Arc::clone(content));
        }
        let first = &self.catalog.sources()[kind.first];
        let (mut header, source) = match first.ept() {
            Some(dataset) => {
                let (_, probe) = dataset.probe();
                (dataset.cloud_header()?, Arc::clone(probe.source()))
            }
            None => {
                let file = self.catalog.open(kind.first, self.sources)?;
                (file.cloud_header()?, Arc::clone(file.source()))
            }
        };
        let of_chunk = reads.chunk_schema(chunk)?;
        let mut schema = Schema::clone(of_chunk.schema.schema());
        for (index, stage) in self.pipeline.stages()[..writer.stage].iter().enumerate() {
            // What cannot be done is an error of the plan of the run.
            if let Ok(change) = change(stage, &schema) {
                let _ = change.apply_to_schema(&mut schema);
            }
            if let Some(matrix) = self.pipeline.moves_by(index) {
                let _ = matrix.schema(&mut schema);
            }
        }
        let times = Times {
            // The plan of the run found one encoding among the sources, or the
            // user says it of all.
            file: kind.encoding.map(|found| writer.stated.unwrap_or(found)),
            stated: writer.stated,
            all_set: writer.all_set,
        };
        let mut timed = Vec::new();
        if times.all_set {
            header.has_gps_times = false;
        } else if let Some(encoding) = times.file {
            timed.push(TimedSource {
                location: first.location().clone(),
                encoding,
            });
        }
        if let Some(stated) = writer.stated {
            header.gps_time_type = stated;
        }
        let content = Arc::new(Content {
            schema,
            header,
            source,
            timed,
            times,
        });
        let mut kept = kept();
        if !kept.iter().any(|(of, _)| *of == kind) {
            if kept.len() == KEPT {
                kept.pop_front();
            }
            kept.push_back((kind, Arc::clone(&content)));
        }
        Ok(content)
    }

    /// The places, in the pipeline, of the stages that write.
    pub fn stages(&self) -> impl Iterator<Item = usize> + '_ {
        self.writers.iter().map(|writer| writer.stage)
    }

    /// The one file that the stage at a place writes for the run; `None` for one
    /// that writes a file for each chunk, and when no chunk comes to it.
    pub fn merged(&self, stage: usize) -> Option<&Arc<LasFile<'c>>> {
        self.merged.get(&stage)
    }

    /// The file that the stage at a place writes for a chunk alone; `None` for a
    /// stage that writes one for the run, and for a chunk that does not come to
    /// it or that has no core points (V35), whose points it does not get. The
    /// header of its source is read again unless it is among the last that were:
    /// not for a thread of the pool (EN-19).
    ///
    /// # Errors
    ///
    /// A header that can no longer be read; else none that [`new`](Self::new)
    /// did not give.
    pub fn of_chunk(
        &self,
        reads: &ReadPlan<'_>,
        stage: usize,
        chunk: &Chunk,
    ) -> Result<Option<Arc<LasFile<'c>>>, WriteError> {
        let writer = self.writers.iter().find(|writer| writer.stage == stage);
        let Some(writer) =
            writer.filter(|w| !w.is_merged && Self::reaches(reads, w, chunk) && Self::fills(chunk))
        else {
            return Ok(None);
        };
        let Some(path) = reads.outputs().of(stage, chunk.place()) else {
            return Ok(None);
        };
        let kind = self.kind_of_chunk(writer, chunk);
        let (file, _) = self.file(reads, writer, kind, chunk, path)?;
        Ok(Some(Arc::new(file)))
    }

    /// What the files do not hold, each once for the run.
    pub fn warnings(&self) -> &[WriteWarning] {
        &self.warnings
    }

    /// What the stage at a place takes in a run with so many threads.
    pub fn memory(&self, stage: usize, threads: usize) -> LasMemory {
        let threads = threads as u64;
        let at = self.writers.iter().position(|writer| writer.stage == stage);
        let Some((at, waiting)) = at.and_then(|at| Some((at, self.waiting.get(at)?))) else {
            return LasMemory::default();
        };
        let mut run = 0;
        if at == 0 {
            run = self.encoding.saturating_mul(threads);
        }
        if self.merged.contains_key(&stage) {
            run = run.saturating_add(WAITING_MEMORY);
        }
        let runs = waiting.run.saturating_mul(threads.saturating_add(1));
        LasMemory {
            run,
            chunk: runs.min(waiting.most).saturating_mul(waiting.bytes),
        }
    }
}

/// Finds the sources whose points have no place in the 32-bit coordinates of a
/// file, whose scales and offsets are those of its first source (DM-14, IO-27):
/// before a point is read, where the declared boxes say so for certain. A header
/// that is wrong is found while its points are read.
struct Fit<'c> {
    catalog: &'c Catalog,
    /// The source that gives every file its scales, where the run writes a merged
    /// one.
    first: Option<usize>,
    /// Whether every point of the sources comes to the stage, but for conditions.
    all_points: bool,
}

impl<'c> Fit<'c> {
    fn new(pipeline: &Pipeline, catalog: &'c Catalog) -> Self {
        let has_queries = |stage: &Stage| matches!(stage.operation(), Operation::Reader(queries) if !queries.is_empty());
        Self {
            catalog,
            first: None,
            all_points: !pipeline.stages().iter().any(has_queries),
        }
    }

    /// The sources that a chunk reads whole.
    fn chunk(&self, writer: &Writer<'_>, chunk: &Chunk, first: usize) -> Result<(), WriteError> {
        let whole = |index: &usize| {
            let Some(region) = chunk.region(*index) else {
                return true;
            };
            let b = self.catalog.sources()[*index].bounds();
            // Not on its edge, where another chunk can own a point.
            let (x, y) = (
                [b.xmin() - SLACK, b.xmax() + SLACK],
                [b.ymin() - SLACK, b.ymax() + SLACK],
            );
            x.iter().all(|&x| y.iter().all(|&y| region.contains(x, y)))
        };
        let read = chunk.sources().iter().map(|source| source.index);
        self.sources(writer, read.filter(whole), first)
    }

    /// That sources all of whose points are read have some that fit.
    fn sources(
        &self,
        writer: &Writer<'_>,
        read: impl Iterator<Item = usize>,
        first: usize,
    ) -> Result<(), WriteError> {
        let all = self.catalog.sources();
        let Some(to) = all[first].scaling() else {
            return Ok(());
        };
        for source in read.map(|index| &all[index]) {
            if source.scaling() == Some(to) || source.point_count().is_none_or(|n| n == 0) {
                continue;
            }
            let b = source.bounds();
            let boxes = [
                Some([b.xmin(), b.xmax()]),
                Some([b.ymin(), b.ymax()]),
                source.z(),
            ];
            for ((axis, to), declared) in ["X", "Y", "Z"].into_iter().zip(to).zip(boxes) {
                let ends = [i32::MIN, i32::MAX].map(|end| to.coordinate(end));
                let held = [ends[0].min(ends[1]), ends[0].max(ends[1])];
                // The whole box, since an edge of it can lie beyond the points.
                let slack = SLACK + to.scale().abs();
                if let Some([low, high]) = declared
                    && (low > held[1] + slack || high < held[0] - slack)
                {
                    return Err(WriteError::Coordinates(Box::new(FarSource {
                        stage: writer.name.clone(),
                        source: source.location().to_string(),
                        first: all[first].location().to_string(),
                        axis,
                        scale: to.scale(),
                        offset: to.offset(),
                        held,
                        declared: [low, high],
                    })));
                }
            }
        }
        Ok(())
    }
}

/// How far the edge of a declared box is trusted: a VPC of lasR has 3 decimals.
const SLACK: f64 = 0.001;

/// What encoding a run of a file takes, the bytes of a point that waits and of
/// its record, and the points of a run.
fn sizes(file: &LasFile<'_>, width: u64) -> (u64, u64, u64) {
    let run = file.plan.run_points() as u64;
    // The list of the points of a run that are taken, where not all are.
    let list = size_of::<usize>() as u64;
    let encoding = file.plan.encoding_memory() + run * (width + list);
    (encoding, width + u64::from(file.plan.record_length()), run)
}

/// What a stage does to the attributes of points of this schema.
fn change(stage: &Stage, schema: &Schema) -> Result<Change, lasr_algo::AttributeError> {
    let all = Descriptors::AllRead;
    match stage.operation() {
        Operation::EditAttribute { attribute, .. } => {
            attributes::plan_edit(schema, attribute, stage.filter().is_empty(), all)
        }
        Operation::AddAttribute(added) => attributes::plan_add(schema, added, all),
        Operation::RemoveAttributes(names) => attributes::plan_remove(schema, names, all),
        Operation::KeepAttributes(names) => attributes::plan_keep(schema, names, all),
        Operation::AddRgb => Ok(attributes::plan_add_rgb(schema)),
        Operation::RemoveRgb => Ok(attributes::plan_remove_rgb(schema)),
        _ => Ok(Change::default()),
    }
}

/// The warnings of a run: each thing once, however many files it is true of.
#[derive(Default)]
struct Told {
    all: Vec<WriteWarning>,
    seen: HashSet<WarningKind>,
    /// How many of each kind were kept, and where the count of the others is.
    counts: HashMap<&'static str, (usize, Option<usize>)>,
    /// The names that PDAL takes for its own that were told, and where.
    of_pdal: (HashSet<String>, Option<usize>),
}

impl Told {
    /// The warnings of a file, and whether it has GPS times.
    fn of(file: &LasFile<'_>) -> (Vec<Warning>, bool) {
        (file.plan.warnings().to_vec(), file.plan.keeps_gps_times())
    }

    fn add(&mut self, stage: &StageName, warnings: Vec<Warning>) {
        for mut warning in warnings {
            if let WarningKind::AttributesOfPdal { names, count } = &mut warning.kind {
                self.add_of_pdal(names, count);
                let place = *self.of_pdal.1.get_or_insert(self.all.len());
                match self.all.get_mut(place) {
                    Some(WriteWarning::File { warning: told, .. }) => told.kind = warning.kind,
                    _ => self.all.push(WriteWarning::File {
                        stage: stage.clone(),
                        warning: Box::new(warning),
                    }),
                }
                continue;
            }
            if !self.seen.insert(warning.kind.clone()) {
                continue;
            }
            let kind = warning.kind.name();
            let (kept, others) = self.counts.entry(kind).or_default();
            if *kept < MAX_WARNINGS_PER_KIND {
                *kept += 1;
            } else if let Some(others) = *others {
                if let WriteWarning::File { warning, .. } = &mut self.all[others]
                    && let WarningKind::Omitted { count, .. } = &mut warning.kind
                {
                    *count += 1;
                }
                continue;
            } else {
                *others = Some(self.all.len());
                warning.kind = WarningKind::Omitted { kind, count: 1 };
            }
            self.all.push(WriteWarning::File {
                stage: stage.clone(),
                warning: Box::new(warning),
            });
        }
    }

    /// Makes the names of one file those of the run so far: one warning for the
    /// run (D141).
    fn add_of_pdal(&mut self, names: &mut Vec<String>, count: &mut u64) {
        // What the file does not name is counted once, as if other files had
        // the same.
        let unnamed = count.saturating_sub(names.len() as u64);
        self.of_pdal.0.extend(names.drain(..));
        let mut all: Vec<String> = self.of_pdal.0.iter().cloned().collect();
        all.sort();
        *count = (all.len() as u64).max(unnamed + 8 * u64::from(unnamed > 0));
        all.truncate(8);
        *names = all;
    }
}
