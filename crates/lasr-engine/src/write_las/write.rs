//! The points of chunks, encoded on the pool and written in their order.

use std::io::BufWriter;

use lasr_algo::{Mask, core_points};
use lasr_core::PointCloud;
use lasr_core::cloud::GpsTimeType;
use lasr_core::flags::BUFFERED;
use lasr_io::las::{LasWriter, Mark, Piece, Run, Written};

use super::plan::LasFile;
use super::{WriteWarning, gather};
use crate::output::{OutputError, OutputFile, OutputFiles, OutputPath};
use crate::printable;
use crate::runner::{self, Chunk, Commit, Error, OrderedSink};

/// The bytes that a file gathers before it gives them to the system.
const BUFFER: usize = 1 << 20;

type Writer = LasWriter<BufWriter<OutputFile>>;

/// Points of the one file of a run, encoded: what its ordered output takes.
#[derive(Debug)]
pub struct LasPiece(Run);

impl runner::Piece for LasPiece {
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

/// The one file of a run, what its [`OrderedSink`] writes with.
#[derive(Debug)]
pub struct MergedLas {
    writer: Writer,
    /// Where the chunk began whose pieces come now.
    mark: Option<Mark>,
}

impl MergedLas {
    /// Creates the file, under a temporary name, with its header.
    ///
    /// # Errors
    ///
    /// Those of [`OutputFiles::create`], and of the disk.
    pub fn create(file: &LasFile<'_>, files: &OutputFiles) -> Result<Self, Error> {
        Ok(Self {
            writer: create(file, files)?,
            mark: None,
        })
    }

    /// Ends the file after the run. `points` is the sum of
    /// [`ChunkEnd::points`] over the chunks that did not fail: a file that holds
    /// others is a defect of lasr-rs that is found here (IO-31). A run without
    /// any point makes a file of 0 points (OQ-199).
    ///
    /// # Errors
    ///
    /// Those of [`LasWriter::finish`].
    pub fn finish(self, points: u64) -> Result<ReadyFile, Error> {
        let (file, written) = finish(self.writer, points)?;
        Ok(ReadyFile { file, written })
    }
}

impl Commit<LasPiece> for MergedLas {
    fn piece(&mut self, _chunk: usize, piece: LasPiece) -> Result<(), Error> {
        if self.mark.is_none() {
            self.mark = Some(self.writer.mark());
        }
        Ok(self.writer.write(&piece.0)?)
    }

    fn end_chunk(&mut self, _chunk: usize, complete: bool) -> Result<(), Error> {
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
pub struct ChunkWriter<'a, 's> {
    file: &'a LasFile<'a>,
    chunk: &'a Chunk<'a>,
    to: To<'a, 's>,
    /// The points that wait to be encoded, and the encoding of their GPS times.
    held: Vec<PointCloud>,
    waiting: usize,
    times: Option<GpsTimeType>,
    /// The runs and the points that were written.
    runs: u64,
    points: u64,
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
            held: Vec::new(),
            waiting: 0,
            times: None,
            runs: 0,
            points: 0,
            has_core: false,
            failed: false,
        }
    }

    /// Writes to the file of the run, whose ordered output is `sink`.
    pub fn to_run(
        file: &'a LasFile<'a>,
        chunk: &'a Chunk<'a>,
        sink: &'a OrderedSink<'s, LasPiece>,
    ) -> Self {
        Self::new(file, chunk, To::Run(sink))
    }

    /// Writes to a file of the chunk, which is made with its first point.
    pub fn to_own(file: &'a LasFile<'a>, chunk: &'a Chunk<'a>, files: &'a OutputFiles) -> Self {
        Self::new(file, chunk, To::Own(files, None))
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
        let file = self.file;
        let (mask, count, has_core) = self.chunk.compute(|| {
            let has_core = cloud.flags().iter().any(|flags| flags & BUFFERED == 0);
            let mut mask = if file.keep_buffer {
                Mask::all(cloud.len())
            } else {
                core_points(cloud)
            };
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
        let is_other = |held: &PointCloud| held.schema() != cloud.schema();
        if self.held.first().is_some_and(is_other) {
            return Err(Error::Misused("a file is given points of two schemas"));
        }
        if self.waiting > 0 && self.times != times {
            self.encode(None, true)?;
        }
        self.times = times;
        self.waiting += count;
        let most = file.plan.run_points();
        if self.waiting / most < self.chunk.batches() {
            let held = self.chunk.compute(|| {
                let runs = gather::runs(&[], Some((cloud, &mask)), usize::MAX);
                runs.first().map(gather::cloud).transpose()
            })?;
            self.held.extend(held.map_err(damaged)?);
            return Ok(());
        }
        self.encode(Some((cloud, &mask)), false)
    }

    /// Encodes the points that wait, then those of a cloud, in whole runs; `all`
    /// gives the rest too, which waits otherwise.
    fn encode(&mut self, cloud: Option<(&PointCloud, &Mask)>, all: bool) -> Result<(), Error> {
        self.usable()?;
        self.failed = true;
        let held = std::mem::take(&mut self.held);
        let (plan, times) = (&self.file.plan, self.times);
        let most = plan.run_points();
        let mut runs = self.chunk.compute(|| gather::runs(&held, cloud, most))?;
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
                self.points += run.points();
                match &mut self.to {
                    To::Run(sink) => self.chunk.push(sink, LasPiece(run)),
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
        self.waiting = rest.as_ref().map_or(0, gather::Parts::points);
        if let Some(rest) = rest {
            let rest = self.chunk.compute(|| gather::cloud(&rest))?;
            self.held.push(rest.map_err(damaged)?);
        }
        self.failed = false;
        Ok(())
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
    /// Those of [`add`](Self::add).
    pub fn end(mut self) -> Result<ChunkEnd, Error> {
        self.usable()?;
        if self.waiting > 0 {
            self.encode(None, true)?;
        }
        self.chunk.check()?;
        let file = match self.to {
            To::Own(_, Some(writer)) if self.has_core => {
                let (file, written) = finish(*writer, self.points)?;
                Some(ReadyFile { file, written })
            }
            To::Own(..) => {
                self.points = 0;
                None
            }
            To::Run(_) => None,
        };
        Ok(ChunkEnd {
            points: self.points,
            file,
        })
    }
}

/// Points that cannot be copied: a defect of lasr-rs.
fn damaged(error: lasr_core::Error) -> Error {
    Error::Stage(Box::new(error))
}
