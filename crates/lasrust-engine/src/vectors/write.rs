//! Features, encoded on the pool and written in the order of the chunks.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lasrust_core::vector::{Feature, Layer};
use lasrust_io::geojson::{VectorFormat, Written};
use lasrust_io::{MAX_WARNINGS_PER_KIND, Warning};

use super::format::{self, Features, Mark, Plan, Writer};
use crate::engine::{Needs, StageChunk, StageRun};
use crate::output::{OutputError, OutputFile, OutputFiles, OutputPath};
use crate::printable;
use crate::reads::ReadPlan;
use crate::runner::{
    self, Commit, Error, Ordered, OrderedSink, SPILL_BYTES, Spill, WAITING_MEMORY,
};
use crate::trees::{self, TreeKey};

/// The most features of a piece, and the positions after which it ends: a feature is
/// never cut.
const FEATURES: usize = 2_000;
const POSITIONS: usize = 10_000;

/// About the bytes of a position: three numbers of up to 20 characters.
const POSITION_BYTES: u64 = 64;

/// About the bytes of a feature beside its positions and attributes, and of the value of
/// an attribute.
const FEATURE_BYTES: u64 = 128;
const VALUE_BYTES: u64 = 24;

/// About the bytes that the encoded features of a point take while they are written: two
/// triangles, each of four positions.
pub(crate) const POINT_BYTES: u64 = 512;

/// Whether the features of a stage get numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Numbers {
    /// None but those that they have.
    None,
    /// They are of trees, and get the numbers of these: the places among the features of
    /// the run, from 0 (ST-30). They come without one, by [`VectorOutput::add_trees`], and
    /// every FlatGeobuf file has the attribute for them (D411).
    OfRun,
}

/// The file of a chunk.
#[derive(Debug)]
struct OfChunk {
    path: OutputPath,
    plan: Plan,
}

/// Features that are written in the order of the chunks.
struct Encoded {
    features: Features,
    /// The trees that they are of, where one can be there twice (D408).
    keys: Vec<TreeKey>,
    /// The file that they are for, unless that is the file of the run.
    file: Option<Arc<OfChunk>>,
}

impl runner::Piece for Encoded {
    fn take_bytes(&mut self) -> Vec<u8> {
        let mut bytes = self.features.take_bytes();
        // The keys wait behind the features.
        for key in std::mem::take(&mut self.keys) {
            bytes.extend_from_slice(&key.to_bytes());
        }
        bytes
    }

    fn put_bytes(&mut self, mut bytes: Vec<u8>) {
        let keys = bytes.split_off(self.features.len().min(bytes.len()));
        let (keys, _) = keys.as_chunks();
        self.keys = keys.iter().map(|key| TreeKey::from_bytes(*key)).collect();
        self.features.put_bytes(bytes);
    }

    fn held(&self) -> usize {
        self.features.held() + self.keys.capacity() * size_of::<TreeKey>()
    }
}

/// An error of a file, that of a chunk too, which ends the run (D419).
pub(super) fn of_file(error: OutputError) -> Error {
    Error::Run(Box::new(error))
}

/// A file that is whole and has only a temporary name.
#[derive(Debug)]
struct ReadyFile {
    file: OutputFile,
    warnings: Vec<Warning>,
}

impl ReadyFile {
    /// Ends a file, which is to hold so many features, and cuts what it holds after them,
    /// unless `check` says to stop.
    fn of(
        writer: Writer,
        features: u64,
        is_of_run: bool,
        check: impl FnMut() -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let (out, written) = writer.finish(features, is_of_run, check)?;
        let failed = |path: &OutputPath, error| {
            of_file(OutputError::File {
                doing: "write",
                name: printable(path.name()).into_owned(),
                error,
            })
        };
        let mut file = out.map_err(|error| {
            let (error, out) = error.into_parts();
            failed(out.get_ref().output(), error)
        })?;
        let Written {
            bytes, warnings, ..
        } = written;
        let cut = file.cut(bytes);
        cut.map_err(|error| failed(file.output(), error))?;
        Ok(Self { file, warnings })
    }

    /// Gives it its name (EN-37), and says which. It waits for the disk.
    fn commit(self) -> Result<Named, Error> {
        let name = self.file.output().name().to_owned();
        self.file.commit().map_err(of_file)?;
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

/// The numbers of features of trees, as they are written.
struct OfTrees {
    numbers: trees::Features,
    /// The bytes that these hold, for the engine.
    grown: Arc<AtomicU64>,
}

impl OfTrees {
    /// Writes features with the numbers of their trees. A repeat has that of the first, and
    /// is left out unless `with_repeats`. Gives the number of repeats.
    fn write(
        &mut self,
        writer: &mut Writer,
        features: &Features,
        keys: &[TreeKey],
        with_repeats: bool,
    ) -> Result<u64, Error> {
        if !self.numbers.can_repeat() {
            writer.write_numbered(features, self.numbers.count())?;
            self.numbers.follow(features.count());
            return Ok(0);
        }
        let mut repeats = 0;
        let numbers = keys.iter().map(|&key| {
            let found = self.numbers.number(key);
            repeats += u64::from(found.is_repeat);
            (with_repeats || !found.is_repeat).then_some(found.number)
        });
        let numbers: Vec<_> = numbers.collect();
        writer.write_as(features, &numbers)?;
        Ok(repeats)
    }

    fn end_chunk(&mut self, complete: bool) {
        self.numbers.end_chunk(complete);
        self.grown.store(self.numbers.held(), Ordering::Relaxed);
    }
}

/// The file of the run while it is written: what its [`OrderedSink`] writes with. A clone
/// is the same file.
#[derive(Clone)]
struct Merged(Arc<Mutex<Option<OfRun>>>);

struct OfRun {
    writer: Writer,
    /// What numbers the features, when they are of trees.
    trees: Option<OfTrees>,
    /// The features that came, each repeat of a tree too.
    features: u64,
    /// Those of them that it does not hold, since it has their trees.
    repeats: u64,
    /// The chunks that failed.
    failed: u64,
    /// Where the chunk began whose pieces come now, and the features and the repeats before
    /// it.
    mark: Option<(Mark, u64, u64)>,
}

const FINISHED: Error = Error::Misused("the vector file of the run was finished");

impl Merged {
    /// Creates the file, under a temporary name.
    fn create(
        plan: &Plan,
        path: &OutputPath,
        files: &OutputFiles,
        trees: Option<OfTrees>,
    ) -> Result<Self, Error> {
        Ok(Self(Arc::new(Mutex::new(Some(OfRun {
            writer: plan.create(path, files)?,
            trees,
            features: 0,
            repeats: 0,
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
    fn piece(&mut self, _: usize, piece: Encoded) -> Result<(), Error> {
        let Encoded { features, keys, .. } = piece;
        let mut file = self.file();
        let file = file.as_mut().ok_or(FINISHED)?;
        if file.mark.is_none() {
            file.mark = Some((file.writer.mark(), file.features, file.repeats));
        }
        match &mut file.trees {
            None => file.writer.write(&features)?,
            Some(trees) => {
                file.repeats += trees.write(&mut file.writer, &features, &keys, false)?
            }
        }
        file.features += features.count();
        Ok(())
    }

    fn end_chunk(&mut self, _: usize, complete: bool) -> Result<(), Error> {
        let mut file = self.file();
        let file = file.as_mut().ok_or(FINISHED)?;
        let mark = file.mark.take();
        if let Some(trees) = &mut file.trees {
            trees.end_chunk(complete);
        }
        if !complete {
            file.failed += 1;
            if let Some((mark, features, repeats)) = mark {
                file.writer.take_back(&mark)?;
                (file.features, file.repeats) = (features, repeats);
            }
        }
        Ok(())
    }
}

/// The files of chunks whose features have the numbers of the run, each written when the
/// chunks before have ended (D391). A clone writes the same files.
#[derive(Clone)]
struct InTurn(Arc<Mutex<Turns>>);

struct Turns {
    files: OutputFiles,
    trees: OfTrees,
    /// The file of the chunk whose pieces come now, and its features.
    open: Option<(Writer, u64)>,
    /// The features of the chunks before, each repeat of a tree too.
    features: u64,
    /// The files that have their names, since the last [`InTurn::take`].
    named: Vec<Named>,
}

impl InTurn {
    fn new(files: OutputFiles, trees: OfTrees) -> Self {
        Self(Arc::new(Mutex::new(Turns {
            files,
            trees,
            open: None,
            features: 0,
            named: Vec::new(),
        })))
    }

    fn turns(&self) -> MutexGuard<'_, Turns> {
        // After a panic while a piece was written the run ends without `finish`.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The files that were written, and the features in them.
    fn take(&self) -> (Vec<Named>, u64) {
        let mut turns = self.turns();
        (std::mem::take(&mut turns.named), turns.features)
    }
}

impl Turns {
    fn write(&mut self, piece: Encoded) -> Result<(), Error> {
        let Encoded {
            features,
            keys,
            file,
        } = piece;
        let (writer, written) = match &mut self.open {
            Some(open) => open,
            None => {
                let file = file.ok_or(Error::Misused("features for no file of a chunk"))?;
                let writer = file.plan.create(&file.path, &self.files)?;
                self.open.insert((writer, 0))
            }
        };
        self.trees.write(writer, &features, &keys, true)?;
        *written += features.count();
        Ok(())
    }

    fn end(
        &mut self,
        complete: bool,
        check: impl FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.trees.end_chunk(complete);
        // That of a chunk that failed goes, and one without a core region has none.
        if let Some((writer, written)) = self.open.take().filter(|_| complete) {
            self.named
                .push(ReadyFile::of(writer, written, false, check)?.commit()?);
            self.features += written;
        }
        Ok(())
    }

    /// Says what is there of a run that ends here (D393), unless a signal ends it.
    fn failed(&self, error: Error) -> Error {
        if matches!(error, Error::Interrupted(_)) {
            return error;
        }
        Error::Run(Box::new(FileInTurn {
            error,
            files: self.named.len(),
            last: self.named.last().map(|named| named.name.clone()),
        }))
    }
}

impl Commit<Encoded> for InTurn {
    fn piece(&mut self, _: usize, piece: Encoded) -> Result<(), Error> {
        let mut turns = self.turns();
        let written = turns.write(piece);
        written.map_err(|error| turns.failed(error))
    }

    fn end_chunk(&mut self, chunk: usize, complete: bool) -> Result<(), Error> {
        self.end_chunk_asking(chunk, complete, &|| Ok(()))
    }

    fn end_chunk_asking(
        &mut self,
        _: usize,
        complete: bool,
        check: &dyn Fn() -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut turns = self.turns();
        let ended = turns.end(complete, check);
        ended.map_err(|error| turns.failed(error))
    }
}

/// A file of a chunk could not be written when its turn came.
#[derive(Debug)]
struct FileInTurn {
    /// It names the file.
    error: Error,
    /// The files of the chunks before, and the last of them.
    files: usize,
    last: Option<String>,
}

impl fmt::Display for FileInTurn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { error, files, last } = self;
        write!(
            f,
            "{error}; the run ends, since its features are numbered: "
        )?;
        match last.as_deref().map(printable) {
            None => write!(f, "no file of a chunk before is there"),
            Some(last) if *files == 1 => {
                write!(f, "of the chunks before one file is there, '{last}'")
            }
            Some(last) => write!(
                f,
                "of the chunks before {files} files are there, the last '{last}'"
            ),
        }
    }
}

impl std::error::Error for FileInTurn {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

type Sink = OrderedSink<'static, Encoded>;

/// An ordered output whose pieces wait in so much memory, then in a file beside `path`.
fn ordered(
    commit: Box<dyn Commit<Encoded>>,
    memory: u64,
    files: &OutputFiles,
    path: &OutputPath,
) -> Result<Sink, Error> {
    let spill = Spill::new(files.scratch(path).map_err(of_file)?, SPILL_BYTES);
    Ok(OrderedSink::owning(commit, memory, Some(spill)))
}

/// Where the features of a stage go.
enum Target {
    /// To the file of the run; what writes it is there once the stage is prepared.
    Run {
        path: OutputPath,
        plan: Plan,
        open: Option<Box<(Merged, Sink)>>,
    },
    /// To a file of each chunk.
    Chunks,
    /// To a file of each chunk, in their turn. The spill file is beside `first`, the first
    /// of them; no chunk has a file when there is none.
    InTurn {
        first: Option<OutputPath>,
        open: Option<Box<(InTurn, Sink)>>,
    },
}

/// The vector files of a stage. See the [module](super).
pub struct VectorOutput {
    layer: Layer,
    format: VectorFormat,
    /// Of features of trees, their numbers, until the stage is prepared.
    trees: Option<trees::Features>,
    /// Whether two chunks can have a feature of one tree: then its key goes with it.
    can_repeat: bool,
    numbers: Numbers,
    /// What the numbers hold.
    grown: Arc<AtomicU64>,
    target: Target,
    warnings: Vec<String>,
}

/// The features of one chunk, while it gives them.
#[derive(Debug, Default)]
#[must_use = "dropped without `end`, its features are missing"]
pub struct ChunkVectors {
    /// The file of the chunk, once a feature came.
    file: Option<Arc<OfChunk>>,
    /// What writes it, unless that is done in its turn.
    writer: Option<Writer>,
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
    /// The features of the chunks that were joined. A tree that several queries own has one
    /// in each of their chunks, also where the file of the run has it once (D408).
    pub fn features(&self) -> u64 {
        self.features
    }

    fn name(&mut self, run: &StageRun<'_>, named: Named) {
        self.files.push(named.name);
        for warning in named.warnings {
            if self.is_told() {
                run.warn(warning);
            }
        }
    }

    /// Counts a warning, and says whether it is one of the first.
    fn is_told(&mut self) -> bool {
        self.warned += 1;
        self.warned <= MAX_WARNINGS_PER_KIND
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
    ) -> Result<Option<Self>, lasrust_io::Error> {
        let output = plan.pipeline().stages().get(stage).and_then(|s| s.output());
        let Some(output) = output else {
            return Ok(None);
        };
        let numbered = numbers == Numbers::OfRun;
        // What is to say of the layer is the same for every file.
        let of_stage = Plan::new(output, &layer, numbered)?;
        let warnings = of_stage.warnings().iter().map(ToString::to_string);
        let target = match plan.outputs().of_run(stage) {
            Some(path) => Target::Run {
                path: path.clone(),
                plan: Plan::new(path.name(), &layer, numbered)?,
                open: None,
            },
            None if numbers == Numbers::OfRun => {
                let mut places = plan.chunks().iter().map(|chunk| chunk.place());
                let first = places.find_map(|place| plan.outputs().of_chunk(stage, place));
                Target::InTurn {
                    first: first.cloned(),
                    open: None,
                }
            }
            None => Target::Chunks,
        };
        let trees = (numbers == Numbers::OfRun).then(|| trees::Features::new(plan));
        Ok(Some(Self {
            warnings: warnings.collect(),
            format: of_stage.format(),
            layer,
            can_repeat: trees.as_ref().is_some_and(trees::Features::can_repeat),
            trees,
            numbers,
            grown: Arc::default(),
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
    /// so many positions: 1 for points.
    pub fn needs(&self, threads: usize, positions: usize) -> Needs {
        let fields = self.layer.fields().iter();
        let values: u64 = fields.map(|f| f.name.len() as u64 + VALUE_BYTES).sum();
        let positions = POSITION_BYTES.saturating_mul((POSITIONS + positions) as u64);
        let piece = positions.saturating_add(FEATURES as u64 * (FEATURE_BYTES + values));
        // The memory of a piece grows by doubling.
        let pieces = piece.saturating_mul(2 * (threads as u64 + 1));
        let (run, file) = match self.target {
            Target::Run { .. } => (WAITING_MEMORY + format::needs(self.format, true), 0),
            // Others wait while one is ended.
            Target::InTurn { .. } => (WAITING_MEMORY + format::needs(self.format, false), 0),
            Target::Chunks => (0, format::needs(self.format, false)),
        };
        Needs {
            run,
            chunk: file,
            point: POINT_BYTES + 2 * values,
            at_most: pieces,
        }
    }

    /// Creates the file of the run, and the spill file of features that wait.
    ///
    /// # Errors
    ///
    /// Those of [`OutputFiles::create`], and of the disk.
    pub fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        let trees = self.trees.take().map(|numbers| OfTrees {
            numbers,
            grown: Arc::clone(&self.grown),
        });
        match &mut self.target {
            Target::Run { path, plan, open } => {
                if self.numbers == Numbers::OfRun && trees.is_none() {
                    return Err(Error::Misused("a vector output is prepared twice"));
                }
                let merged = Merged::create(plan, path, files, trees)?;
                let sink = ordered(Box::new(merged.clone()), WAITING_MEMORY, files, path)?;
                *open = Some(Box::new((merged, sink)));
            }
            Target::InTurn {
                first: Some(first),
                open,
            } => {
                let trees = trees.ok_or(Error::Misused("a vector output is prepared twice"))?;
                let turns = InTurn::new(files.in_turn(), trees);
                let sink = ordered(Box::new(turns.clone()), WAITING_MEMORY, files, first)?;
                *open = Some(Box::new((turns, sink)));
            }
            Target::Chunks | Target::InTurn { first: None, .. } => {}
        }
        Ok(())
    }

    /// The ordered output of the file of the run, or of files whose features are numbered.
    pub fn sink(&self) -> Option<&dyn Ordered> {
        match &self.target {
            Target::Run { open, .. } => open.as_ref().map(|open| &open.1 as _),
            Target::InTurn { open, .. } => open.as_ref().map(|open| &open.1 as _),
            Target::Chunks => None,
        }
    }

    /// The bytes that the output holds for the run, which grow with it: for
    /// [`Execute::grown`](crate::engine::Execute::grown).
    pub fn grown(&self) -> u64 {
        self.grown.load(Ordering::Relaxed)
    }

    /// Writes the next features of a chunk, which are of no trees. The call is for the
    /// thread of the chunk; the work is done on the pool.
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
        if self.numbers == Numbers::OfRun {
            return Err(Error::Misused("a feature of a tree comes without its key"));
        }
        self.add_keyed(chunk, state, features.into_iter().map(|f| (None, f)))
    }

    /// As [`add`](Self::add), for [`Numbers::OfRun`]: a feature of each tree that the chunk
    /// owns, in the order of [`Trees::owned`](trees::Trees::owned), with the key of the
    /// tree. All of them come, and no other: the numbers of the crowns count them too.
    ///
    /// # Errors
    ///
    /// Those of [`add`](Self::add); a feature that has a number.
    pub fn add_trees(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut ChunkVectors,
        trees: Vec<(TreeKey, Feature)>,
    ) -> Result<(), Error> {
        if self.numbers == Numbers::None {
            return Err(Error::Misused(
                "features of trees go where none is numbered",
            ));
        }
        self.add_keyed(chunk, state, trees.into_iter().map(|(k, f)| (Some(k), f)))
    }

    fn add_keyed(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut ChunkVectors,
        features: impl ExactSizeIterator<Item = Keyed>,
    ) -> Result<(), Error> {
        if state.failed {
            return Err(LOST);
        }
        if features.len() == 0 {
            return Ok(());
        }
        state.failed = true;
        self.write(chunk, state, features)?;
        state.failed = false;
        Ok(())
    }

    /// The file of a chunk; `None` for one whose core region is empty, and where the run has
    /// one file.
    fn file_of(&self, chunk: &StageChunk<'_>) -> Result<Option<Arc<OfChunk>>, Error> {
        let Some(path) = chunk.output() else {
            return Ok(None);
        };
        Ok(Some(Arc::new(OfChunk {
            path: path.clone(),
            plan: Plan::new(path.name(), &self.layer, self.numbers == Numbers::OfRun)?,
        })))
    }

    fn write(
        &self,
        chunk: &StageChunk<'_>,
        state: &mut ChunkVectors,
        mut features: impl Iterator<Item = Keyed>,
    ) -> Result<(), Error> {
        let runner = chunk.runner();
        let plan = match &self.target {
            Target::Run { plan, .. } => plan.clone(),
            Target::Chunks | Target::InTurn { .. } => {
                if state.file.is_none() {
                    state.file = self.file_of(chunk)?;
                }
                let file = state.file.as_ref();
                let file = file.ok_or(Error::Misused("a chunk without a file has features"))?;
                if matches!(self.target, Target::Chunks) && state.writer.is_none() {
                    state.writer = Some(file.plan.create(&file.path, chunk.files())?);
                }
                file.plan.clone()
            }
        };
        let ChunkVectors {
            file,
            writer,
            given,
            ..
        } = state;
        runner.in_order(
            || Ok(piece(&mut features, self.can_repeat)),
            |_, (keys, features)| Ok((keys, plan.encode(&features)?)),
            |_, (keys, features)| {
                *given += features.count();
                match (self.ordered_sink()?, &mut *writer) {
                    (Some(sink), _) => {
                        let file = file.clone();
                        let piece = Encoded {
                            features,
                            keys,
                            file,
                        };
                        runner.push(sink, piece)
                    }
                    (None, Some(writer)) => Ok(writer.write(&features)?),
                    (None, None) => Err(UNPREPARED),
                }
            },
        )
    }

    /// The output that features go to in the order of the chunks, where there is one.
    fn ordered_sink(&self) -> Result<Option<&Sink>, Error> {
        match &self.target {
            Target::Run { open, .. } => Ok(Some(&open.as_ref().ok_or(UNPREPARED)?.1)),
            Target::InTurn { open, .. } => Ok(Some(&open.as_ref().ok_or(UNPREPARED)?.1)),
            Target::Chunks => Ok(None),
        }
    }

    /// Ends the features of a chunk. A file of its own is written here, but for one that is
    /// written in its turn.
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
        match &self.target {
            Target::Run { .. } => {}
            Target::Chunks => {
                let writer = match (state.writer, self.file_of(chunk)?) {
                    (Some(writer), _) => writer,
                    (None, Some(file)) => file.plan.create(&file.path, chunk.files())?,
                    (None, None) => return Ok(of_chunk),
                };
                of_chunk.ready = Some(ReadyFile::of(writer, state.given, false, || {
                    chunk.runner().check()
                })?);
            }
            // A piece without a feature, for the file of a chunk that gave none.
            Target::InTurn { .. } if state.given == 0 => {
                // Without a file of any chunk there is no sink either.
                let Some(file) = self.file_of(chunk)? else {
                    return Ok(of_chunk);
                };
                if let Some(sink) = self.ordered_sink()? {
                    let piece = Encoded {
                        features: file.plan.encode(&[])?,
                        keys: Vec::new(),
                        file: Some(file),
                    };
                    chunk.runner().push(sink, piece)?;
                }
            }
            Target::InTurn { .. } => {}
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

    /// Adds what the next chunk gave; `None` for one that failed or was stopped.
    ///
    /// # Errors
    ///
    /// None yet.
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
        sum.features += of_chunk.features;
        if let Some(named) = of_chunk.named {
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
        let open = match &self.target {
            Target::Run { open, .. } => open,
            Target::Chunks | Target::InTurn { first: None, .. } => return Ok(()),
            Target::InTurn { open, .. } => {
                let (files, features) = open.as_ref().ok_or(UNPREPARED)?.0.take();
                if features != sum.features {
                    return Err(Error::Misused("vector files of chunks lack features"));
                }
                files.into_iter().for_each(|named| sum.name(run, named));
                return Ok(());
            }
        };
        let (merged, _) = &**open.as_ref().ok_or(UNPREPARED)?;
        let merged = merged.file().take().ok_or(FINISHED)?;
        // Repeats that it left out were given too.
        let held = sum.features.saturating_sub(merged.repeats);
        let ready = ReadyFile::of(merged.writer, held, true, || run.check())?;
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

/// A feature, with the key of its tree when it is of one.
type Keyed = (Option<TreeKey>, Feature);

/// The next features to encode together, and their keys if these are wanted.
fn piece(
    rest: &mut impl Iterator<Item = Keyed>,
    with_keys: bool,
) -> Option<(Vec<TreeKey>, Vec<Feature>)> {
    let (mut keys, mut piece) = (Vec::new(), Vec::new());
    let mut held = 0;
    while piece.len() < FEATURES && held < POSITIONS {
        let Some((key, feature)) = rest.next() else {
            break;
        };
        keys.extend(key.filter(|_| with_keys));
        held += feature.geometry.lines().map(<[_]>::len).sum::<usize>();
        piece.push(feature);
    }
    (!piece.is_empty()).then_some((keys, piece))
}

#[cfg(all(test, not(miri)))]
#[path = "tests.rs"]
mod tests;
