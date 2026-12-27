//! The points of chunks, encoded on the pool and written in their order.

use std::io::BufWriter;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lasrust_algo::Mask;
use lasrust_algo::octree::Check;
use lasrust_core::PointCloud;
use lasrust_core::flags::{BUFFERED, REMOVED};
use lasrust_io::las::{LasWriter, Mark, Piece, Run, Written};

use super::copc::{Copc, CopcMemory, Points, Records, Told};
use super::gather::{self, Held};
use super::plan::LasFile;
use super::{WriteError, WriteWarning};
use crate::output::{OutputError, OutputFile, OutputFiles, OutputPath};
use crate::printable;
use crate::run::TileTimes;
use crate::runner::{self, Chunk, Commit, Error, OrderedSink, Pool};

/// The bytes that a file gathers before it gives them to the system.
pub(super) const BUFFER: usize = 1 << 20;

type LasOut = LasWriter<BufWriter<OutputFile>>;

/// What writes a file.
#[derive(Debug)]
enum Writer {
    /// LAS or LAZ, run after run.
    Las(Box<LasOut>),
    /// COPC, once all points have come.
    Copc(Box<Copc>),
}

impl Writer {
    fn create(
        file: &LasFile<'_>,
        files: &OutputFiles,
        memory: CopcMemory,
        keep_going: bool,
    ) -> Result<Self, Error> {
        if let Some(copc) = &file.copc {
            let copc = Copc::create(copc, &file.path, files, memory, keep_going)?;
            return Ok(Self::Copc(Box::new(copc)));
        }
        let out = files.create(&file.path).map_err(of_run)?;
        let out = BufWriter::with_capacity(BUFFER, out);
        Ok(Self::Las(Box::new(LasWriter::create(&file.plan, out)?)))
    }

    /// What takes the points of a COPC file.
    fn points(&self) -> Option<Arc<Points>> {
        match self {
            Self::Las(_) => None,
            Self::Copc(copc) => Some(Arc::clone(copc.points())),
        }
    }

    fn write(&mut self, points: Encoded) -> Result<(), Error> {
        match (self, points) {
            (Self::Las(writer), Encoded::Run(run)) => Ok(writer.write(&run)?),
            (Self::Copc(copc), Encoded::Records(records)) => copc.add(records),
            _ => Err(Error::Misused("points were encoded for another file")),
        }
    }

    /// Writes the end and the header of a file, and cuts what it holds after them.
    fn finish(
        self,
        points: u64,
        pool: &Pool,
        check: &Check<'_, Error>,
    ) -> Result<ReadyFile, Error> {
        let (file, written, told) = match self {
            Self::Las(writer) => {
                let (out, written) = writer.finish(points)?;
                let path = out.get_ref().output().clone();
                let (file, written) = ready(out, &path, written)?;
                (file, written, Told::default())
            }
            Self::Copc(copc) => copc.finish(points, pool, check)?,
        };
        Ok(ReadyFile {
            file,
            written,
            told,
        })
    }
}

/// Points as a file takes them.
#[derive(Debug)]
enum Encoded {
    Run(Run),
    /// Those that a COPC file has already, but does not count.
    Records(Records),
}

impl Encoded {
    fn points(&self) -> u64 {
        match self {
            Self::Run(run) => run.points(),
            Self::Records(records) => records.points(),
        }
    }
}

/// What the ordered output of the one file of a run takes.
#[derive(Debug)]
pub struct LasPiece(Part);

#[derive(Debug)]
enum Part {
    /// A chunk has points for the file, and will say when it gave the last.
    Begins,
    /// Points, encoded.
    Points(Box<Encoded>),
    /// The chunk gave all.
    Ends,
}

impl runner::Piece for LasPiece {
    fn take_bytes(&mut self) -> Vec<u8> {
        match &mut self.0 {
            Part::Points(points) => match &mut **points {
                Encoded::Run(run) => run.take_bytes(),
                Encoded::Records(_) => Vec::new(),
            },
            Part::Begins | Part::Ends => Vec::new(),
        }
    }

    fn put_bytes(&mut self, bytes: Vec<u8>) {
        if let Part::Points(points) = &mut self.0 {
            match &mut **points {
                Encoded::Run(run) => run.put_bytes(bytes),
                Encoded::Records(_) => {}
            }
        }
    }

    fn held(&self) -> usize {
        match &self.0 {
            Part::Points(points) => match &**points {
                Encoded::Run(run) => run.held(),
                Encoded::Records(_) => 0,
            },
            Part::Begins | Part::Ends => 0,
        }
    }
}

/// An error of the files of a run, which no other chunk would do without.
pub(super) fn of_run(error: OutputError) -> Error {
    Error::Run(Box::new(error))
}

/// The file of a writer that finished, cut to what it is to hold.
pub(super) fn ready(
    out: BufWriter<OutputFile>,
    path: &OutputPath,
    written: Written,
) -> Result<(OutputFile, Written), Error> {
    let failed = |path: &OutputPath, error| {
        of_run(OutputError::File {
            doing: "write",
            name: printable(path.name()).into_owned(),
            error,
        })
    };
    // Nothing is left in it: `finish` flushed it.
    let mut out = out
        .into_inner()
        .map_err(|error| failed(path, error.into_error()))?;
    out.cut(written.bytes)
        .map_err(|error| failed(path, error))?;
    Ok((out, written))
}

/// A file that is whole and has only a temporary name.
#[derive(Debug)]
#[must_use = "dropped, the file is removed"]
pub struct ReadyFile {
    file: OutputFile,
    written: Written,
    /// What there is to say of a COPC file.
    told: Told,
}

impl ReadyFile {
    /// That the memory was too little for a COPC file, which may have taken more
    /// (IO-66).
    pub fn warning(&self) -> Option<WriteWarning> {
        (self.told.over > 0).then(|| WriteWarning::Memory {
            file: printable(self.path().name()).into_owned(),
            more: self.told.over,
        })
    }

    /// That nodes of a COPC file have more points than were asked for (IO-63).
    pub fn crowded(&self) -> Option<WriteWarning> {
        self.told.crowded.map(|crowded| WriteWarning::Crowded {
            file: printable(self.path().name()).into_owned(),
            nodes: crowded.nodes,
            largest: crowded.largest,
            most: crowded.most,
            deepest: crowded.deepest,
        })
    }

    /// What it holds.
    pub fn written(&self) -> &Written {
        &self.written
    }

    /// Where it will be.
    pub fn path(&self) -> &OutputPath {
        self.file.output()
    }

    /// Gives it its name (EN-37). It waits for the disk: not for a thread of
    /// the pool (EN-19). A warning when a `.lax` index lies beside it, which is
    /// of the file that had the name before (D206).
    ///
    /// # Errors
    ///
    /// Those of [`OutputFile::commit`].
    pub fn commit(self) -> Result<Option<WriteWarning>, Error> {
        let path = self.path().clone();
        self.file.commit().map_err(of_run)?;
        let index = path.target().with_extension("lax");
        Ok(index.is_file().then(|| WriteWarning::IndexLeft {
            file: printable(path.name()).into_owned(),
            index: printable(&index.to_string_lossy()).into_owned(),
        }))
    }
}

/// How the file of a run ended.
#[derive(Debug)]
#[must_use = "a file that is ready is to be committed, and a warning told"]
pub enum MergedEnd {
    /// It is whole, and is to be [committed](ReadyFile::commit).
    Ready(ReadyFile),
    /// It was removed, since it held no point and chunks failed. What had its
    /// name before stays. The warning says so, for the report of the run.
    NotWritten(WriteWarning),
}

/// The one file of a run, what its [`OrderedSink`] writes with.
///
/// A run without a point to write makes a file of 0 points, unless chunks failed
/// in it (`--keep-going`): the points can be missing for that alone, and an
/// earlier good file is not to be replaced (OQ-199). The writer is told of the
/// chunks that failed by its [`OrderedSink`], which ends every chunk of the run
/// with [`Commit::end_chunk`]; the engine says nothing more. A chunk that failed
/// counts also when `stop_if` would have kept it from the stage.
///
/// A clone is the same file: one goes to the [`OrderedSink`], and the stage keeps
/// one to [finish](Self::finish) it.
#[derive(Clone, Debug)]
pub struct MergedLas(Arc<Mutex<Option<Merged>>>);

/// The file of a run while it is written.
#[derive(Debug)]
struct Merged {
    writer: Writer,
    /// The chunks that failed.
    failed: u64,
    /// Whether the chunk whose pieces come now has not said that it gave all.
    is_open: bool,
    /// Where the chunk began whose pieces come now.
    mark: Option<Mark>,
}

impl MergedLas {
    /// Creates the file, under a temporary name, with its header.
    ///
    /// # Errors
    ///
    /// Those of [`OutputFiles::create`], and of the disk; a file that is of a
    /// chunk: [`Error::Misused`].
    pub fn create(file: &LasFile<'_>, files: &OutputFiles) -> Result<Self, Error> {
        Self::create_within(file, files, CopcMemory::default(), true)
    }

    /// [`create`](Self::create) in a run that gives a COPC file this memory, and
    /// that ends with the first chunk that fails unless it is to `keep_going`: what
    /// such a file took of a chunk cannot be taken out of it otherwise.
    ///
    /// # Errors
    ///
    /// Those of [`create`](Self::create).
    pub fn create_within(
        file: &LasFile<'_>,
        files: &OutputFiles,
        memory: CopcMemory,
        keep_going: bool,
    ) -> Result<Self, Error> {
        if !file.is_merged {
            return Err(Error::Misused("the file of a chunk is written by the run"));
        }
        Ok(Self(Arc::new(Mutex::new(Some(Merged {
            failed: 0,
            is_open: false,
            writer: Writer::create(file, files, memory, keep_going)?,
            mark: None,
        })))))
    }

    fn file(&self) -> MutexGuard<'_, Option<Merged>> {
        // After a panic while a piece was written the run ends without `finish`.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What takes the points of a COPC file.
    fn points(&self) -> Result<Option<Arc<Points>>, Error> {
        Ok(self.file().as_ref().ok_or(FINISHED)?.writer.points())
    }

    /// Ends the file after the run. `points` is the sum of
    /// [`ChunkEnd::points`] over the chunks that did not fail: a file that holds
    /// others is a defect of lasrust that is found here (IO-31). A COPC file is
    /// made here, on `pool`, unless `check` says that the run is to stop. Not for a
    /// thread of the pool.
    ///
    /// # Errors
    ///
    /// Those of [`LasWriter::finish`] and of `check`; points outside of the `bbox`
    /// of a COPC file; a file that was finished: [`Error::Misused`].
    pub fn finish(
        &self,
        points: u64,
        pool: &Pool,
        check: &Check<'_, Error>,
    ) -> Result<MergedEnd, Error> {
        let merged = self.file().take().ok_or(FINISHED)?;
        let ready = merged.writer.finish(points, pool, check)?;
        if points == 0 && merged.failed > 0 {
            let name = printable(ready.path().name()).into_owned();
            ready.file.discard();
            return Ok(MergedEnd::NotWritten(WriteWarning::NotWritten {
                file: name,
                failed: merged.failed,
            }));
        }
        Ok(MergedEnd::Ready(ready))
    }
}

const FINISHED: Error = Error::Misused("the file of the run was finished");

impl Commit<LasPiece> for MergedLas {
    fn piece(&mut self, _chunk: usize, piece: LasPiece) -> Result<(), Error> {
        let mut file = self.file();
        let file = file.as_mut().ok_or(FINISHED)?;
        let run = match piece.0 {
            Part::Begins => {
                file.is_open = true;
                return Ok(());
            }
            Part::Ends => {
                file.is_open = false;
                return Ok(());
            }
            Part::Points(run) => run,
        };
        if let (Writer::Las(writer), None) = (&file.writer, &file.mark) {
            file.mark = Some(writer.mark());
        }
        file.writer.write(*run)
    }

    fn end_chunk(&mut self, _chunk: usize, complete: bool) -> Result<(), Error> {
        let mut file = self.file();
        let file = file.as_mut().ok_or(FINISHED)?;
        file.failed += u64::from(!complete);
        if std::mem::take(&mut file.is_open) && complete {
            return Err(Error::Misused("a chunk did not end its part of a file"));
        }
        match (&mut file.writer, file.mark.take()) {
            (Writer::Las(writer), Some(mark)) if !complete => Ok(writer.take_back(&mark)?),
            (Writer::Las(_), _) => Ok(()),
            (Writer::Copc(copc), _) => copc.end_chunk(complete),
        }
    }
}

/// Where the points of a chunk go, as its [`LasFile`] is one of the run or of the
/// chunk: the same for every call for one chunk.
#[derive(Clone, Copy, Debug)]
pub enum LasOutput<'a, 's> {
    /// The file of the run, and its ordered output. The points of a COPC file go to
    /// the file itself, and what the output orders is only what it counts.
    Run(&'a MergedLas, &'a OrderedSink<'s, LasPiece>),
    /// A file of the chunk, which is made here with its first point.
    Chunk(&'a OutputFiles),
}

/// What a chunk gave to a file.
#[derive(Debug)]
#[must_use = "a file of the chunk is to be committed"]
pub struct ChunkEnd {
    /// The points that were written.
    pub points: u64,
    /// The file of the chunk, to be [committed](ReadyFile::commit) when the
    /// chunk is complete (EN-37). `None` when the points went to the file of the
    /// run, when no point was written, and for a chunk without core points
    /// (V35).
    pub file: Option<ReadyFile>,
}

/// Writes the points of one chunk to a [`LasFile`], in the order in which they
/// come: what a stage keeps of the chunk. It borrows nothing of the chunk, which
/// every call gets, with where the points go. The calls are for the thread of the
/// chunk; the work is done on the pool.
///
/// Whoever makes one ends it with [`end`](Self::end), or fails the chunk:
/// dropped, it loses the points that still wait. The file of a run finds that,
/// and ends the run with an error; a file of the chunk is then not there.
#[derive(Debug)]
#[must_use = "dropped without `end`, it loses the points that wait"]
pub struct ChunkWriter<'c> {
    file: Arc<LasFile<'c>>,
    /// The file of the chunk, made with its first run.
    own: Option<Writer>,
    /// That of a COPC file of the chunk.
    memory: CopcMemory,
    /// The points that wait to be encoded.
    held: Held,
    /// The points that are to be written, counted when they come.
    given: u64,
    /// The runs and the points that were written.
    runs: u64,
    written: u64,
    /// Whether a core point came.
    has_core: bool,
    /// Whether a call failed, with which points can be lost: the chunk cannot end
    /// well.
    failed: bool,
}

impl<'c> ChunkWriter<'c> {
    /// Begins with a chunk. Nothing is created yet.
    pub fn new(file: Arc<LasFile<'c>>) -> Self {
        Self::within(file, CopcMemory::default())
    }

    /// [`new`](Self::new) with this memory for a COPC file of the chunk.
    pub fn within(file: Arc<LasFile<'c>>, memory: CopcMemory) -> Self {
        Self {
            file,
            memory,
            own: None,
            held: Held::default(),
            given: 0,
            runs: 0,
            written: 0,
            has_core: false,
            failed: false,
        }
    }

    /// Writes the points of a cloud, the whole chunk or its next batch: those
    /// that meet the condition of the stage and are no buffer points, unless it
    /// keeps them (IO-53). They are encoded once enough of them wait to give
    /// work to every thread.
    ///
    /// `tiles` has the encodings of the GPS times of the points of the chunk that
    /// came from tiles of an EPT dataset, so far
    /// ([`RunningChunk::tile_times`](crate::run::RunningChunk::tile_times)); the plan
    /// of the run has compared those of the other sources (D137). What the header of
    /// the cloud says is not looked at.
    ///
    /// # Errors
    ///
    /// A value that a field of the file cannot hold (IO-25); GPS times of another
    /// encoding than those of the file ([`WriteError::TileTimes`]); a cloud that the
    /// file was not planned for; an output of the other kind, by which each chunk
    /// would put its own file in the place of that of the run
    /// ([`Error::Misused`]); those of [`Chunk::push`] and of the disk.
    pub fn add(
        &mut self,
        chunk: &Chunk<'_>,
        to: LasOutput<'_, '_>,
        cloud: &PointCloud,
        tiles: TileTimes,
    ) -> Result<(), Error> {
        self.usable(to)?;
        self.failed = true;
        self.add_points(chunk, to, cloud, tiles)?;
        self.failed = false;
        Ok(())
    }

    fn add_points(
        &mut self,
        chunk: &Chunk<'_>,
        to: LasOutput<'_, '_>,
        cloud: &PointCloud,
        tiles: TileTimes,
    ) -> Result<(), Error> {
        let file = Arc::clone(&self.file);
        let (mask, count, has_core) = chunk.compute(|| {
            let flags = cloud.flags();
            let is_core = |flags: &u8| flags & (BUFFERED | REMOVED) == 0;
            let has_core = flags.iter().any(is_core);
            let left_out = if file.keep_buffer {
                REMOVED
            } else {
                BUFFERED | REMOVED
            };
            let mut mask = Mask::from_fn(cloud.len(), |i| flags[i] & left_out == 0);
            if let Some(filter) = file.filter {
                mask.and(&filter.evaluate(cloud));
            }
            let count = mask.count();
            (mask, count, has_core)
        })?;
        self.has_core |= has_core;
        if count == 0 {
            return Ok(());
        }
        self.check_times(count as u64, tiles)?;
        let first = self.held.clouds().first();
        if first.is_some_and(|held| held.schema() != cloud.schema()) {
            return Err(Error::Misused("a file is given points of two schemas"));
        }
        if self.given == 0 {
            tell(chunk, to, Part::Begins)?;
        }
        self.given += count as u64;
        let most = file.plan.run_points();
        if (self.held.points() + count) / most < chunk.batches() {
            let held = &mut self.held;
            let held = chunk.compute(|| held.push(cloud, &mask, most))?;
            return held.map_err(damaged);
        }
        self.encode(chunk, to, Some((cloud, &mask)), false)
    }

    /// Encodes the points that wait, then those of a cloud, in whole runs; `all`
    /// gives the rest too, which waits otherwise.
    fn encode(
        &mut self,
        chunk: &Chunk<'_>,
        to: LasOutput<'_, '_>,
        cloud: Option<(&PointCloud, &Mask)>,
        all: bool,
    ) -> Result<(), Error> {
        let held = std::mem::take(&mut self.held);
        let file = &*self.file;
        let (plan, times) = (&file.plan, file.times());
        let most = plan.run_points();
        let mut runs = chunk.compute(|| gather::runs(held.clouds(), cloud, most))?;
        let rest = if all {
            None
        } else {
            runs.pop_if(|run| run.points() < most)
        };
        let copc = match (&file.copc, to) {
            (None, _) => None,
            (Some(_), LasOutput::Run(merged, _)) => merged.points()?,
            (Some(_), LasOutput::Chunk(files)) => {
                let writer = match &mut self.own {
                    Some(writer) => writer,
                    own => own.insert(Writer::create(file, files, self.memory, false)?),
                };
                writer.points()
            }
        };
        let (place, first) = (chunk.place() as u64, self.runs);
        self.runs += runs.len() as u64;
        let mut runs = runs.into_iter();
        chunk.in_order(
            || Ok(runs.next()),
            |number, run| {
                let points = gather::cloud(&run).map_err(damaged)?;
                if let (Some(planned), Some(copc)) = (&file.copc, &copc) {
                    let records = planned.plan.records(&points, 0..points.len(), times)?;
                    return Ok(Encoded::Records(copc.take(&points, records)?));
                }
                let piece = Piece::new(place, first + number as u64);
                let run = plan.encode_timed(piece, &points, 0..points.len(), times)?;
                Ok(Encoded::Run(run))
            },
            |_, run| {
                self.written += run.points();
                if let Some(copc) = &copc {
                    copc.settle()?;
                }
                match to {
                    LasOutput::Run(_, sink) => {
                        chunk.push(sink, LasPiece(Part::Points(Box::new(run))))
                    }
                    LasOutput::Chunk(files) => {
                        let writer = match &mut self.own {
                            Some(writer) => writer,
                            own => own.insert(Writer::create(file, files, self.memory, false)?),
                        };
                        writer.write(run)
                    }
                }
            },
        )?;
        if let Some(rest) = rest {
            let rest = chunk.compute(|| gather::cloud(&rest))?;
            self.held = Held::of(rest.map_err(damaged)?);
        }
        Ok(())
    }

    fn usable(&self, to: LasOutput<'_, '_>) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Misused(
                "a file that lost points to an error goes on",
            ));
        }
        if self.file.is_merged != matches!(to, LasOutput::Run(..)) {
            return Err(Error::Misused(
                "the file of the run and one of a chunk are taken for each other",
            ));
        }
        Ok(())
    }

    /// That a file which is to hold this many points of the chunk may hold their GPS
    /// times. The same is refused whether the points come at once or in batches: a
    /// tile counts whose points the reader kept, whatever a stage left of them.
    fn check_times(&self, points: u64, tiles: TileTimes) -> Result<(), Error> {
        let file = &self.file;
        match file.times() {
            Some(encoding) if points > 0 && file.refuses(tiles) => {
                Err(Error::Stage(Box::new(WriteError::TileTimes {
                    file: printable(file.path.name()).into_owned(),
                    encoding,
                })))
            }
            _ => Ok(()),
        }
    }

    /// Writes the points that still wait, and ends the file of the chunk. `tiles` is
    /// that of all points of the chunk, as for [`add`](Self::add).
    ///
    /// # Errors
    ///
    /// Those of [`add`](Self::add); points that came and were not written, a
    /// defect of lasrust (IO-31).
    pub fn end(
        mut self,
        chunk: &Chunk<'_>,
        to: LasOutput<'_, '_>,
        tiles: TileTimes,
    ) -> Result<ChunkEnd, Error> {
        self.usable(to)?;
        self.check_times(self.given, tiles)?;
        if self.held.points() > 0 {
            self.encode(chunk, to, None, true)?;
        }
        if self.written != self.given {
            return Err(Error::Misused("points given to a file were not written"));
        }
        chunk.check()?;
        if self.given > 0 {
            tell(chunk, to, Part::Ends)?;
        }
        if self.file.is_merged {
            return Ok(ChunkEnd {
                points: self.given,
                file: None,
            });
        }
        let none = ChunkEnd {
            points: 0,
            file: None,
        };
        let Some(writer) = self.own else {
            return Ok(none);
        };
        let ready = writer.finish(self.given, chunk.pool(), &|| chunk.check())?;
        if !self.has_core {
            // Begun with points of the buffer, before it was known (V35).
            ready.file.discard();
            return Ok(none);
        }
        Ok(ChunkEnd {
            points: self.given,
            file: Some(ready),
        })
    }
}

/// Tells the file of the run where a chunk is.
fn tell(chunk: &Chunk<'_>, to: LasOutput<'_, '_>, part: Part) -> Result<(), Error> {
    match to {
        LasOutput::Run(_, sink) => chunk.push(sink, LasPiece(part)),
        LasOutput::Chunk(_) => Ok(()),
    }
}

/// Points that cannot be copied: a defect of lasrust.
fn damaged(error: lasrust_core::Error) -> Error {
    Error::Stage(Box::new(error))
}
