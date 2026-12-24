//! The points of chunks, encoded on the pool and written in their order.

use std::io::BufWriter;

use lasr_algo::Mask;
use lasr_core::PointCloud;
use lasr_core::cloud::GpsTimeType;
use lasr_core::flags::{BUFFERED, REMOVED};
use lasr_io::las::{LasWriter, Mark, Piece, Run, Written};

use super::WriteWarning;
use super::gather::{self, Held};
use super::plan::LasFile;
use crate::output::{OutputError, OutputFile, OutputFiles, OutputPath};
use crate::printable;
use crate::runner::{self, Chunk, Commit, Error, OrderedSink};

/// The bytes that a file gathers before it gives them to the system.
const BUFFER: usize = 1 << 20;

type Writer = LasWriter<BufWriter<OutputFile>>;

/// What the ordered output of the one file of a run takes.
#[derive(Debug)]
pub struct LasPiece(Part);

#[derive(Debug)]
enum Part {
    /// A chunk has points for the file, and will say when it gave the last.
    Begins,
    /// Points, encoded.
    Points(Box<Run>),
    /// The chunk gave all.
    Ends,
}

impl runner::Piece for LasPiece {
    fn take_bytes(&mut self) -> Vec<u8> {
        match &mut self.0 {
            Part::Points(run) => run.take_bytes(),
            Part::Begins | Part::Ends => Vec::new(),
        }
    }

    fn put_bytes(&mut self, bytes: Vec<u8>) {
        if let Part::Points(run) = &mut self.0 {
            run.put_bytes(bytes);
        }
    }

    fn held(&self) -> usize {
        match &self.0 {
            Part::Points(run) => run.held(),
            Part::Begins | Part::Ends => 0,
        }
    }
}

/// An error of the files of a run, which no other chunk would do without.
fn of_run(error: OutputError) -> Error {
    Error::Run(Box::new(error))
}

fn create(file: &LasFile<'_>, files: &OutputFiles) -> Result<Writer, Error> {
    let out = files.create(&file.path).map_err(of_run)?;
    Ok(LasWriter::create(
        &file.plan,
        BufWriter::with_capacity(BUFFER, out),
    )?)
}

/// Writes the end and the header of a file, and cuts what it holds after them.
fn finish(writer: Writer, points: u64) -> Result<(OutputFile, Written), Error> {
    let (out, written) = writer.finish(points)?;
    let failed = |path: &OutputPath, error| {
        of_run(OutputError::File {
            doing: "write",
            name: printable(path.name()).into_owned(),
            error,
        })
    };
    let path = out.get_ref().output().clone();
    // Nothing is left in it: `finish` flushed it.
    let mut out = out
        .into_inner()
        .map_err(|error| failed(&path, error.into_error()))?;
    out.cut(written.bytes)
        .map_err(|error| failed(&path, error))?;
    Ok((out, written))
}

/// A file that is whole and has only a temporary name.
#[derive(Debug)]
#[must_use = "dropped, the file is removed"]
pub struct ReadyFile {
    file: OutputFile,
    written: Written,
}

impl ReadyFile {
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

/// That a file is the one of the run.
fn of_the_run(file: &LasFile<'_>) -> Result<(), Error> {
    if file.is_merged {
        return Ok(());
    }
    Err(Error::Misused("the file of a chunk is written by the run"))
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
#[derive(Debug)]
pub struct MergedLas {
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
        of_the_run(file)?;
        Ok(Self {
            failed: 0,
            is_open: false,
            writer: create(file, files)?,
            mark: None,
        })
    }

    /// Ends the file after the run. `points` is the sum of
    /// [`ChunkEnd::points`] over the chunks that did not fail: a file that holds
    /// others is a defect of lasr-rs that is found here (IO-31).
    ///
    /// # Errors
    ///
    /// Those of [`LasWriter::finish`].
    pub fn finish(self, points: u64) -> Result<MergedEnd, Error> {
        let (file, written) = finish(self.writer, points)?;
        if points == 0 && self.failed > 0 {
            return Ok(MergedEnd::NotWritten(WriteWarning::NotWritten {
                file: printable(file.output().name()).into_owned(),
                failed: self.failed,
            }));
        }
        Ok(MergedEnd::Ready(ReadyFile { file, written }))
    }
}

impl Commit<LasPiece> for MergedLas {
    fn piece(&mut self, _chunk: usize, piece: LasPiece) -> Result<(), Error> {
        let run = match piece.0 {
            Part::Begins => {
                self.is_open = true;
                return Ok(());
            }
            Part::Ends => {
                self.is_open = false;
                return Ok(());
            }
            Part::Points(run) => run,
        };
        if self.mark.is_none() {
            self.mark = Some(self.writer.mark());
        }
        Ok(self.writer.write(&run)?)
    }

    fn end_chunk(&mut self, _chunk: usize, complete: bool) -> Result<(), Error> {
        self.failed += u64::from(!complete);
        if std::mem::take(&mut self.is_open) && complete {
            return Err(Error::Misused("a chunk did not end its part of a file"));
        }
        match self.mark.take() {
            Some(mark) if !complete => Ok(self.writer.take_back(&mark)?),
            _ => Ok(()),
        }
    }
}

/// Where the runs of a chunk go.
enum To<'a, 's> {
    Run(&'a OrderedSink<'s, LasPiece>),
    /// A file of its own, made with the first of them.
    Own(&'a OutputFiles, Option<Box<Writer>>),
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

/// Writes the points of one chunk to a [`LasFile`], in the order in which
/// they come. It runs on the thread of the chunk, and does the work on the
/// pool.
///
/// Whoever makes one ends it with [`end`](Self::end), or fails the chunk:
/// dropped, it loses the points that still wait. The file of a run finds that,
/// and ends the run with an error; a file of the chunk is then not there.
#[must_use = "dropped without `end`, it loses the points that wait"]
pub struct ChunkWriter<'a, 's> {
    file: &'a LasFile<'a>,
    chunk: &'a Chunk<'a>,
    to: To<'a, 's>,
    /// The points that wait to be encoded, and the encoding of their GPS times.
    held: Held,
    times: Option<GpsTimeType>,
    /// The points that are to be written, counted when they come.
    given: u64,
    /// The runs and the points that were written.
    runs: u64,
    written: u64,
    /// Whether a core point came.
    has_core: bool,
    /// Whether points were lost to an error: the chunk cannot end well.
    failed: bool,
}

impl<'a, 's> ChunkWriter<'a, 's> {
    fn new(file: &'a LasFile<'a>, chunk: &'a Chunk<'a>, to: To<'a, 's>) -> Self {
        Self {
            file,
            chunk,
            to,
            held: Held::default(),
            times: None,
            given: 0,
            runs: 0,
            written: 0,
            has_core: false,
            failed: false,
        }
    }

    /// Writes to the file of the run, whose ordered output is `sink`.
    ///
    /// # Errors
    ///
    /// A file that is of a chunk: [`Error::Misused`].
    pub fn to_run(
        file: &'a LasFile<'a>,
        chunk: &'a Chunk<'a>,
        sink: &'a OrderedSink<'s, LasPiece>,
    ) -> Result<Self, Error> {
        of_the_run(file)?;
        Ok(Self::new(file, chunk, To::Run(sink)))
    }

    /// Writes to a file of the chunk, which is made with its first point.
    ///
    /// # Errors
    ///
    /// The file of the run, which each chunk would put its own in the place of:
    /// [`Error::Misused`].
    pub fn to_own(
        file: &'a LasFile<'a>,
        chunk: &'a Chunk<'a>,
        files: &'a OutputFiles,
    ) -> Result<Self, Error> {
        if file.is_merged {
            return Err(Error::Misused("a chunk writes the file of the run alone"));
        }
        Ok(Self::new(file, chunk, To::Own(files, None)))
    }

    /// Writes the points of a cloud, the whole chunk or its next batch: those
    /// that meet the condition of the stage and are no buffer points, unless it
    /// keeps them (IO-53). They are encoded once enough of them wait to give
    /// work to every thread.
    ///
    /// # Errors
    ///
    /// A value that a field of the file cannot hold (IO-25); a cloud that the
    /// file was not planned for; those of [`Chunk::push`] and of the disk.
    pub fn add(&mut self, cloud: &PointCloud) -> Result<(), Error> {
        self.usable()?;
        let file = self.file;
        let (mask, count, has_core) = self.chunk.compute(|| {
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
        let times = file.times(cloud.header());
        let first = self.held.clouds().first();
        if first.is_some_and(|held| held.schema() != cloud.schema()) {
            return Err(Error::Misused("a file is given points of two schemas"));
        }
        // A run has times of one encoding, if it has any.
        if file.plan.keeps_gps_times() && self.held.points() > 0 && self.times != times {
            self.encode(None, true)?;
        }
        self.times = times;
        if self.given == 0 {
            self.tell(Part::Begins)?;
        }
        self.given += count as u64;
        let most = file.plan.run_points();
        if (self.held.points() + count) / most < self.chunk.batches() {
            let held = &mut self.held;
            let held = self.chunk.compute(|| held.push(cloud, &mask, most))?;
            return held.map_err(damaged);
        }
        self.encode(Some((cloud, &mask)), false)
    }

    /// Encodes the points that wait, then those of a cloud, in whole runs; `all`
    /// gives the rest too, which waits otherwise.
    fn encode(&mut self, cloud: Option<(&PointCloud, &Mask)>, all: bool) -> Result<(), Error> {
        self.failed = true;
        let held = std::mem::take(&mut self.held);
        let (plan, times) = (&self.file.plan, self.times);
        let most = plan.run_points();
        let mut runs = self
            .chunk
            .compute(|| gather::runs(held.clouds(), cloud, most))?;
        let rest = if all {
            None
        } else {
            runs.pop_if(|run| run.points() < most)
        };
        let (chunk, first) = (self.chunk.place() as u64, self.runs);
        self.runs += runs.len() as u64;
        let mut runs = runs.into_iter();
        self.chunk.in_order(
            || Ok(runs.next()),
            |number, run| {
                let points = gather::cloud(&run).map_err(damaged)?;
                let piece = Piece::new(chunk, first + number as u64);
                Ok(plan.encode_timed(piece, &points, 0..points.len(), times)?)
            },
            |_, run| {
                self.written += run.points();
                match &mut self.to {
                    To::Run(sink) => self.chunk.push(sink, LasPiece(Part::Points(Box::new(run)))),
                    To::Own(files, writer) => {
                        let writer = match writer {
                            Some(writer) => writer,
                            None => writer.insert(Box::new(create(self.file, files)?)),
                        };
                        Ok(writer.write(&run)?)
                    }
                }
            },
        )?;
        if let Some(rest) = rest {
            let rest = self.chunk.compute(|| gather::cloud(&rest))?;
            self.held = Held::of(rest.map_err(damaged)?);
        }
        self.failed = false;
        Ok(())
    }

    /// Tells the file of the run where the chunk is.
    fn tell(&self, part: Part) -> Result<(), Error> {
        match &self.to {
            To::Run(sink) => self.chunk.push(sink, LasPiece(part)),
            To::Own(..) => Ok(()),
        }
    }

    fn usable(&self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Misused(
                "a file that lost points to an error goes on",
            ));
        }
        Ok(())
    }

    /// Writes the points that still wait, and ends the file of the chunk.
    ///
    /// # Errors
    ///
    /// Those of [`add`](Self::add); points that came and were not written, a
    /// defect of lasr-rs (IO-31).
    pub fn end(mut self) -> Result<ChunkEnd, Error> {
        self.usable()?;
        if self.held.points() > 0 {
            self.encode(None, true)?;
        }
        if self.written != self.given {
            return Err(Error::Misused("points given to a file were not written"));
        }
        self.chunk.check()?;
        if self.given > 0 {
            self.tell(Part::Ends)?;
        }
        let file = match self.to {
            To::Own(_, Some(writer)) if self.has_core => {
                let (file, written) = finish(*writer, self.given)?;
                Some(ReadyFile { file, written })
            }
            To::Own(..) => {
                self.given = 0;
                None
            }
            To::Run(_) => None,
        };
        Ok(ChunkEnd {
            points: self.given,
            file,
        })
    }
}

/// Points that cannot be copied: a defect of lasr-rs.
fn damaged(error: lasr_core::Error) -> Error {
    Error::Stage(Box::new(error))
}
