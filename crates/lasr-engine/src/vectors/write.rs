//! Features, encoded on the pool and written in the order of the chunks.

use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lasr_core::vector::{Feature, Layer};
use lasr_io::geojson::{Features, GeoJsonPlan, GeoJsonWriter, Mark, VectorFormat, Written};
use lasr_io::{Location, MAX_WARNINGS_PER_KIND, Warning};

use crate::engine::{Needs, StageChunk, StageRun};
use crate::output::{OutputError, OutputFile, OutputFiles, OutputPath};
use crate::printable;
use crate::reads::ReadPlan;
use crate::runner::{
    self, Commit, Error, Ordered, OrderedSink, SPILL_BYTES, Spill, WAITING_MEMORY,
};

/// The bytes that a file gathers before it gives them to the system.
const BUFFER: usize = 1 << 20;

/// The most features of a piece, and the positions after which it ends: a feature is
/// never cut.
const FEATURES: usize = 2_000;
const POSITIONS: usize = 10_000;

/// About the bytes of a position: three numbers of up to 20 characters.
const POSITION_BYTES: u64 = 64;

/// About the bytes that the encoded features of a point take while they are written: two
/// triangles, each of four positions.
pub(crate) const POINT_BYTES: u64 = 512;

type Writer = GeoJsonWriter<BufWriter<OutputFile>>;

/// Whether the features of a stage get numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Numbers {
    /// None but those that they have.
    None,
    /// Their places among the features of the run, from 0 (ST-30). They come without one.
    OfRun,
}

/// A piece of the file of the run.
struct Encoded(Features);

impl runner::Piece for Encoded {
    fn take_bytes(&mut self) -> Vec<u8> {
        self.0.take_bytes()
    }

    fn put_bytes(&mut self, bytes: Vec<u8>) {
        self.0.put_bytes(bytes);
    }

    fn held(&self) -> usize {
        self.0.held()
    }
}

/// An error of the files of a run, which no other chunk would do without.
fn of_run(error: OutputError) -> Error {
    Error::Run(Box::new(error))
}

fn plan_of(path: &OutputPath, layer: &Layer) -> GeoJsonPlan {
    let location = Location::Local(PathBuf::from(path.name()));
    GeoJsonPlan::new(&location, layer.clone())
}

fn create(plan: &GeoJsonPlan, path: &OutputPath, files: &OutputFiles) -> Result<Writer, Error> {
    let out = files.create(path).map_err(of_run)?;
    let out = BufWriter::with_capacity(BUFFER, out);
    Ok(GeoJsonWriter::create(plan, out)?)
}

/// A file that is whole and has only a temporary name.
#[derive(Debug)]
struct ReadyFile {
    file: OutputFile,
    warnings: Vec<Warning>,
}

impl ReadyFile {
    /// Ends a file, which is to hold so many features, and cuts what it holds after them.
    fn of(writer: Writer, features: u64) -> Result<Self, Error> {
        let (out, written) = writer.finish(features)?;
        let failed = |path: &OutputPath, error| {
            of_run(OutputError::File {
                doing: "write",
                name: printable(path.name()).into_owned(),
                error,
            })
        };
        let path = out.get_ref().output().clone();
        // Nothing is left in it: `finish` flushed it.
        let mut file = out
            .into_inner()
            .map_err(|error| failed(&path, error.into_error()))?;
        let Written {
            bytes, warnings, ..
        } = written;
        file.cut(bytes).map_err(|error| failed(&path, error))?;
        Ok(Self { file, warnings })
    }

    /// Gives it its name (EN-37), and says which. It waits for the disk.
    fn commit(self) -> Result<Named, Error> {
        let name = self.file.output().name().to_owned();
        self.file.commit().map_err(of_run)?;
        Ok(Named {
            name,
            warnings: self.warnings,
        })
    }
}

/// A file that has its name.
#[derive(Debug)]
struct Named {
    name: String,
    warnings: Vec<Warning>,
}

/// The file of the run while it is written: what its [`OrderedSink`] writes with. A clone
/// is the same file.
#[derive(Clone)]
struct Merged(Arc<Mutex<Option<OfRun>>>);

struct OfRun {
    writer: Writer,
    numbers: Numbers,
    /// The features that it holds.
    features: u64,
    /// The chunks that failed.
    failed: u64,
    /// Where the chunk began whose pieces come now, and the features before it.
    mark: Option<(Mark, u64)>,
}

const FINISHED: Error = Error::Misused("the vector file of the run was finished");

impl Merged {
    /// Creates the file, under a temporary name.
    fn create(
        plan: &GeoJsonPlan,
        path: &OutputPath,
        files: &OutputFiles,
        numbers: Numbers,
    ) -> Result<Self, Error> {
        Ok(Self(Arc::new(Mutex::new(Some(OfRun {
            writer: create(plan, path, files)?,
            numbers,
            features: 0,
            failed: 0,
            mark: None,
        })))))
    }

    fn file(&self) -> MutexGuard<'_, Option<OfRun>> {
        // After a panic while a piece was written the run ends without `finish`.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Commit<Encoded> for Merged {
    fn piece(&mut self, _: usize, Encoded(features): Encoded) -> Result<(), Error> {
        let mut file = self.file();
        let file = file.as_mut().ok_or(FINISHED)?;
        if file.mark.is_none() {
            file.mark = Some((file.writer.mark(), file.features));
        }
        match file.numbers {
            Numbers::None => file.writer.write(&features)?,
            Numbers::OfRun => file.writer.write_numbered(&features, file.features)?,
        }
        file.features += features.count();
        Ok(())
    }

    fn end_chunk(&mut self, _: usize, complete: bool) -> Result<(), Error> {
        let mut file = self.file();
        let file = file.as_mut().ok_or(FINISHED)?;
        let mark = file.mark.take();
        if !complete {
            file.failed += 1;
            if let Some((mark, features)) = mark {
                file.writer.take_back(&mark)?;
                file.features = features;
            }
        }
        Ok(())
    }
}

/// Where the features of a stage go.
enum Target {
    /// To the file of the run; what writes it is there once the stage is prepared.
    Run {
        path: OutputPath,
        plan: GeoJsonPlan,
        open: Option<Box<(Merged, OrderedSink<'static, Encoded>)>>,
    },
    /// To a file of each chunk.
    Chunks,
}

/// The vector files of a stage. See the [module](super).
pub struct VectorOutput {
    layer: Layer,
    numbers: Numbers,
    target: Target,
    warnings: Vec<String>,
}

/// The features of one chunk, while it gives them.
#[derive(Debug, Default)]
#[must_use = "dropped without `end`, its features are missing"]
pub struct ChunkVectors {
    /// The plan of the file of the chunk, once a feature came.
    plan: Option<GeoJsonPlan>,
    /// The file of the chunk, once a feature came.
    writer: Option<Writer>,
    /// The features that wait for the numbers of the chunks before.
    waiting: Vec<Features>,
    /// The features that were given.
    given: u64,
    /// Whether a call failed, with which features can be lost: the chunk cannot end well.
    failed: bool,
}

/// What a chunk gave, once it has ended.
#[derive(Debug, Default)]
#[must_use = "a file of the chunk is to be committed"]
pub struct VectorsOfChunk {
    features: u64,
    /// The file of the chunk, until it has its name.
    ready: Option<ReadyFile>,
    named: Option<Named>,
    /// Where the features go that wait for their numbers, and these.
    waiting: Option<(OutputPath, GeoJsonPlan, Vec<Features>)>,
}

impl VectorsOfChunk {
    /// The number of its features.
    pub fn features(&self) -> u64 {
        self.features
    }
}

/// What the chunks gave together.
#[derive(Debug, Default)]
pub struct VectorSum {
    features: u64,
    /// The files that have their names, in the order of the chunks.
    files: Vec<String>,
    /// The file of the run, until it has its name.
    ready: Option<ReadyFile>,
    /// The warnings of files, those beyond the first ones only counted.
    warned: usize,
}

impl VectorSum {
    /// The features of the chunks that were joined: the number of the first feature of the
    /// next one.
    pub fn features(&self) -> u64 {
        self.features
    }

    fn name(&mut self, run: &StageRun<'_>, named: Named) {
        self.files.push(named.name);
        for warning in named.warnings {
            self.warned += 1;
            if self.warned <= MAX_WARNINGS_PER_KIND {
                run.warn(warning);
            }
        }
    }
}

impl VectorOutput {
    /// The vector files of a stage, by its place in the pipeline; `None` when it has no
    /// `output`. Nothing is created yet.
    ///
    /// # Errors
    ///
    /// An extension that no format has (IO-61), which the plan of the run refuses too.
    pub fn new(
        plan: &ReadPlan<'_>,
        stage: usize,
        layer: Layer,
        numbers: Numbers,
    ) -> Result<Option<Self>, lasr_io::Error> {
        let output = plan.pipeline().stages().get(stage).and_then(|s| s.output());
        let Some(output) = output else {
            return Ok(None);
        };
        let location = Location::Local(PathBuf::from(output));
        let _: VectorFormat = VectorFormat::of(&location)?;
        // What is to say of the layer is the same for every file.
        let of_stage = GeoJsonPlan::new(&location, layer.clone());
        let warnings = of_stage.warnings().iter().map(ToString::to_string);
        let target = match plan.outputs().of_run(stage) {
            Some(path) => Target::Run {
                path: path.clone(),
                plan: plan_of(path, &layer),
                open: None,
            },
            None => Target::Chunks,
        };
        Ok(Some(Self {
            warnings: warnings.collect(),
            layer,
            numbers,
            target,
        }))
    }

    /// Whether all chunks write to one file.
    pub fn is_of_run(&self) -> bool {
        matches!(self.target, Target::Run { .. })
    }

    /// What other programs make of the files, once for the stage: for the setup.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// What writing takes beside the features that the stage makes, whose largest has about
    /// so many positions: 1 for points. Those that wait for their numbers are counted as
    /// they come.
    pub fn needs(&self, threads: usize, positions: usize) -> Needs {
        let piece = POSITION_BYTES.saturating_mul((POSITIONS + positions) as u64);
        let pieces = piece.saturating_mul(threads as u64 + 1);
        let (run, file) = match self.target {
            Target::Run { .. } => (WAITING_MEMORY + BUFFER as u64, 0),
            Target::Chunks => (0, BUFFER as u64),
        };
        Needs {
            run,
            chunk: file,
            point: POINT_BYTES,
            at_most: pieces,
        }
    }

    /// Creates the file of the run and its spill file.
    ///
    /// # Errors
    ///
    /// Those of [`OutputFiles::create`], and of the disk.
    pub fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        let numbers = self.numbers;
        let Target::Run { path, plan, open } = &mut self.target else {
            return Ok(());
        };
        let spill = files.scratch(path).map_err(of_run)?;
        let merged = Merged::create(plan, path, files, numbers)?;
        let sink = OrderedSink::owning(
            Box::new(merged.clone()),
            WAITING_MEMORY,
            Some(Spill::new(spill, SPILL_BYTES)),
        );
        *open = Some(Box::new((merged, sink)));
        Ok(())
    }

    /// The ordered output of the file of the run.
    pub fn sink(&self) -> Option<&dyn Ordered> {
        match &self.target {
            Target::Run { open, .. } => open.as_ref().map(|open| &open.1 as _),
            Target::Chunks => None,
        }
    }

    /// Writes the next features of a chunk. The call is for the thread of the chunk; the
    /// work is done on the pool.
    ///
    /// # Errors
    ///
    /// A feature that is none of the layer, or that GeoJSON cannot hold; those of
    /// [`runner::Chunk::push`] and of the disk.
    pub fn add(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut ChunkVectors,
        features: Vec<Feature>,
    ) -> Result<(), Error> {
        if state.failed {
            return Err(LOST);
        }
        if features.is_empty() {
            return Ok(());
        }
        state.failed = true;
        self.write(chunk, state, features)?;
        state.failed = false;
        Ok(())
    }

    fn write(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut ChunkVectors,
        features: Vec<Feature>,
    ) -> Result<(), Error> {
        let runner = chunk.runner();
        let plan = match &self.target {
            Target::Run { plan, .. } => plan.clone(),
            Target::Chunks => {
                let Some(path) = chunk.output() else {
                    return Err(Error::Misused("a chunk without a file has features"));
                };
                let plan = state.plan.get_or_insert_with(|| plan_of(path, &self.layer));
                if self.numbers == Numbers::None && state.writer.is_none() {
                    state.writer = Some(create(plan, path, chunk.files())?);
                }
                plan.clone()
            }
        };
        let ChunkVectors {
            writer,
            waiting,
            given,
            ..
        } = state;
        let mut rest = features.into_iter();
        runner.in_order(
            || Ok(piece(&mut rest)),
            |_, features| Ok(plan.encode(&features)?),
            |_, features| {
                *given += features.count();
                match (&self.target, &mut *writer) {
                    (Target::Run { open, .. }, _) => {
                        let (_, sink) = &**open.as_ref().ok_or(UNPREPARED)?;
                        runner.push(sink, Encoded(features))
                    }
                    (Target::Chunks, Some(writer)) => Ok(writer.write(&features)?),
                    (Target::Chunks, None) => {
                        runner.needs_more(features.held() as u64);
                        waiting.push(features);
                        Ok(())
                    }
                }
            },
        )
    }

    /// Ends the features of a chunk. A file of its own is written here, but for one whose
    /// numbers wait.
    ///
    /// # Errors
    ///
    /// An earlier call for the chunk failed; those of the disk.
    pub fn end(
        &self,
        chunk: &StageChunk<'_>,
        state: ChunkVectors,
    ) -> Result<VectorsOfChunk, Error> {
        if state.failed {
            return Err(LOST);
        }
        let mut of_chunk = VectorsOfChunk {
            features: state.given,
            ..VectorsOfChunk::default()
        };
        // None for a chunk whose core region is empty.
        let (Target::Chunks, Some(path)) = (&self.target, chunk.output()) else {
            return Ok(of_chunk);
        };
        let plan = state.plan.unwrap_or_else(|| plan_of(path, &self.layer));
        match self.numbers {
            Numbers::None => {
                let writer = match state.writer {
                    Some(writer) => writer,
                    None => create(&plan, path, chunk.files())?,
                };
                of_chunk.ready = Some(ReadyFile::of(writer, state.given)?);
            }
            Numbers::OfRun => of_chunk.waiting = Some((path.clone(), plan, state.waiting)),
        }
        Ok(of_chunk)
    }

    /// Gives the file of a chunk its name, once the chunk is complete (EN-37).
    ///
    /// # Errors
    ///
    /// Those of [`OutputFile::commit`].
    pub fn commit(&self, of_chunk: &mut VectorsOfChunk) -> Result<(), Error> {
        if let Some(ready) = of_chunk.ready.take() {
            of_chunk.named = Some(ready.commit()?);
        }
        Ok(())
    }

    /// The bytes that wait with a chunk.
    pub fn held(&self, of_chunk: &VectorsOfChunk) -> usize {
        let waiting = of_chunk
            .waiting
            .iter()
            .flat_map(|(_, _, features)| features);
        waiting.map(|f| f.held() + size_of::<Features>()).sum()
    }

    /// Adds what the next chunk gave; `None` for one that failed or was stopped. A file
    /// of the chunk whose features are numbered is written here, and gets its name.
    ///
    /// # Errors
    ///
    /// Those of the files.
    pub fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut VectorSum,
        of_chunk: Option<VectorsOfChunk>,
    ) -> Result<(), Error> {
        let Some(of_chunk) = of_chunk else {
            // The file of the run learns of it from the sink.
            return Ok(());
        };
        let first = sum.features;
        sum.features += of_chunk.features;
        let mut named = of_chunk.named;
        if let Some((path, plan, waiting)) = of_chunk.waiting {
            let mut writer = create(&plan, &path, run.files())?;
            let mut next = first;
            for features in waiting {
                writer.write_numbered(&features, next)?;
                next += features.count();
            }
            named = Some(ReadyFile::of(writer, of_chunk.features)?.commit()?);
        }
        if let Some(named) = named {
            sum.name(run, named);
        }
        Ok(())
    }

    /// Ends the file of the run. One without a feature is written, unless chunks failed,
    /// which might have given some: then an earlier file of that name stays (OQ-199).
    ///
    /// # Errors
    ///
    /// Those of the disk; a file that does not hold the features that the chunks gave.
    pub fn finish(&self, run: &StageRun<'_>, sum: &mut VectorSum) -> Result<(), Error> {
        let Target::Run { open, .. } = &self.target else {
            return Ok(());
        };
        let (merged, _) = &**open.as_ref().ok_or(UNPREPARED)?;
        let merged = merged.file().take().ok_or(FINISHED)?;
        let ready = ReadyFile::of(merged.writer, sum.features)?;
        if sum.features == 0 && merged.failed > 0 {
            run.warn(format_args!(
                "{} was not written: no chunk gave it a feature, and {} failed; a file that \
                 had the name before was left as it was",
                printable(ready.file.output().name()),
                merged.failed
            ));
            ready.file.discard();
        } else {
            sum.ready = Some(ready);
        }
        Ok(())
    }

    /// Gives the file of the run its name, and gives the files that were written, in the
    /// order of the chunks, as the result of the stage names them.
    ///
    /// # Errors
    ///
    /// Those of [`OutputFile::commit`].
    pub fn result(&self, run: &StageRun<'_>, mut sum: VectorSum) -> Result<Vec<String>, Error> {
        if let Some(ready) = sum.ready.take() {
            let named = ready.commit()?;
            sum.name(run, named);
        }
        let more = sum.warned.saturating_sub(MAX_WARNINGS_PER_KIND);
        if more > 0 {
            run.warn(format_args!("{more} more vector files have such a warning"));
        }
        Ok(sum.files)
    }
}

const LOST: Error = Error::Misused("a chunk whose features could not be written goes on");
const UNPREPARED: Error = Error::Misused("a vector file is written before it is prepared");

/// The next features to encode together.
fn piece(rest: &mut impl Iterator<Item = Feature>) -> Option<Vec<Feature>> {
    let mut piece = Vec::new();
    let mut held = 0;
    while piece.len() < FEATURES && held < POSITIONS {
        let Some(feature) = rest.next() else { break };
        held += feature.geometry.lines().map(<[_]>::len).sum::<usize>();
        piece.push(feature);
    }
    (!piece.is_empty()).then_some(piece)
}

#[cfg(all(test, not(miri)))]
#[path = "tests.rs"]
mod tests;
