//! What a run says while it goes on (EN-48): its progress, on standard error
//! and in the `progress_file`, the `log_file` and the `profile_file`.
//!
//! These files are written under their own names from the start, unlike the
//! outputs (EN-37): they are read while the run goes on, and stay after a
//! failure. The first error of each is given to the caller, who warns; the run
//! does not end for it, and nothing more is written to that file.
//!
//! The percentage is that of `write_progress` in `src/LASRapi/execute.cpp`,
//! and the columns of the timings those of `Profiler::write` in
//! `src/LASRcore/Profiler.cpp`, of lasR at `c16f7aa9` (GPL-3.0,
//! THIRD_PARTY.md).

use std::fmt::Write as _;
use std::io::Write;
use std::num::NonZeroUsize;
use std::time::Duration;

use crate::output::{LineFile, OutputError, OutputPath};
use crate::plan::{is_raised, of_pieces};
use crate::printable;
use crate::report::without_secrets;

/// What a run has done so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Done {
    /// The chunks that are finished, those that failed, were stopped or held no
    /// point included.
    pub chunks: usize,
    /// The points read.
    pub points: u64,
    /// The bytes fetched from the network.
    pub bytes: u64,
}

/// How far a run has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Step {
    /// What it has done.
    pub done: Done,
    /// Its chunks.
    pub chunks: usize,
    /// Whether this is the last that is said of it.
    pub is_last: bool,
    /// Whether it went through them all and its files have their names (D207).
    pub is_whole: bool,
}

/// Shows the progress of a run. It prints and rewrites at most ten times a
/// second, however often it is told, and reads no clock: the caller gives the
/// time since the run began.
pub struct Progress {
    chunks: usize,
    file: Option<OutputPath>,
    /// `file` when it is a pipe or a device, open.
    pipe: Option<LineFile>,
    /// The text that the file holds.
    written: String,
    file_at: Duration,
    screen: Option<Screen>,
}

/// Where the progress is shown.
struct Screen {
    out: Box<dyn Write + Send>,
    /// Whether a line can be written over.
    is_terminal: bool,
    /// The length of the line that stands on the terminal.
    line: usize,
    at: Option<Duration>,
    /// The tenths of the run that were printed where no line can be written
    /// over.
    tenths: Option<usize>,
}

const PAUSE: Duration = Duration::from_millis(100);

impl Progress {
    /// Starts at 0 of this many chunks. `screen` is standard error and whether
    /// it is a terminal, where one line is written over; elsewhere a line is
    /// printed for each tenth of the chunks. `None` shows nothing.
    ///
    /// # Errors
    ///
    /// A progress file that cannot be written.
    pub fn start(
        chunks: usize,
        file: Option<OutputPath>,
        screen: Option<(Box<dyn Write + Send>, bool)>,
    ) -> Result<Self, OutputError> {
        let mut progress = Self {
            chunks,
            file,
            pipe: None,
            written: String::new(),
            file_at: Duration::ZERO,
            screen: screen.map(|(out, is_terminal)| Screen {
                out,
                is_terminal,
                line: 0,
                at: None,
                tenths: None,
            }),
        };
        progress.rewrite("0")?;
        Ok(progress)
    }

    /// Says what is done, `at` this time.
    ///
    /// # Errors
    ///
    /// The first error of the progress file, which is not written to any more.
    pub fn update(&mut self, done: &Done, at: Duration) -> Result<(), OutputError> {
        let percent = percentage(done.chunks, self.chunks);
        if let Some(screen) = &mut self.screen {
            screen.show(done, self.chunks, &percent, at);
        }
        if at.saturating_sub(self.file_at) < PAUSE {
            return Ok(());
        }
        self.file_at = at;
        self.rewrite(&percent)
    }

    /// Prints a line of text, such as a warning, without mixing it with the
    /// progress. Nothing is printed when the progress is not shown: the caller
    /// prints it.
    ///
    /// Returns whether it was printed.
    pub fn message(&mut self, text: &str) -> bool {
        let Some(screen) = &mut self.screen else {
            return false;
        };
        screen.clear();
        writeln!(screen.out, "{text}").is_ok()
    }

    /// Calls `print`, which prints something on the same terminal, without mixing it
    /// with the progress. The line of the progress is there again with the next
    /// [`update`](Self::update).
    pub fn aside(&mut self, print: impl FnOnce()) {
        if let Some(screen) = &mut self.screen {
            screen.clear();
            let _ = screen.out.flush();
        }
        print();
    }

    /// Ends the progress of a run that went through its chunks, once its files
    /// have their names: 100 is written here alone, so that whoever waits for it
    /// finds them. Chunks that failed (`--keep-going`) are no reason to leave it
    /// out, or that wait has no end; a run that an error ended or that was
    /// interrupted does not call this.
    ///
    /// # Errors
    ///
    /// Those of [`update`](Self::update).
    pub fn finish(mut self, done: &Done) -> Result<(), OutputError> {
        if let Some(screen) = &mut self.screen {
            screen.print(done, self.chunks, "100");
            screen.end();
        }
        self.rewrite("100")
    }

    fn rewrite(&mut self, percent: &str) -> Result<(), OutputError> {
        let Some(file) = self.file.take_if(|_| self.written != percent) else {
            return Ok(());
        };
        match &self.pipe {
            Some(pipe) => pipe.add(percent)?,
            // As lasR: opened and emptied each time, without a line end.
            None => {
                let line = LineFile::create(&file)?;
                line.add(percent)?;
                // A pipe opened again would wait for ever once its reader left.
                self.pipe = file.in_place().then_some(line);
            }
        }
        percent.clone_into(&mut self.written);
        self.file = Some(file);
        Ok(())
    }
}

/// Leaves the last line where it is, a line end after it: that of a run that
/// failed says how far it came.
impl Drop for Progress {
    fn drop(&mut self) {
        if let Some(screen) = &mut self.screen {
            screen.end();
        }
    }
}

impl Screen {
    fn show(&mut self, done: &Done, chunks: usize, percent: &str, at: Duration) {
        if self.is_terminal {
            if self.at.is_some_and(|last| at.saturating_sub(last) < PAUSE) {
                return;
            }
            self.at = Some(at);
        } else {
            let tenths = done.chunks * 10 / chunks.max(1);
            // The last is for `finish`.
            if tenths >= 10 || self.tenths.is_some_and(|last| tenths <= last) {
                return;
            }
            self.tenths = Some(tenths);
        }
        self.print(done, chunks, percent);
    }

    /// Prints the line. What standard error refuses is lost: the run does not
    /// end for it.
    fn print(&mut self, done: &Done, chunks: usize, percent: &str) {
        let whole = percent.split('.').next().unwrap_or_default();
        let mut line = format!(
            "{whole:>3} %, chunk {} of {}, {} points",
            thousands(done.chunks as u64),
            thousands(chunks as u64),
            thousands(done.points)
        );
        if done.bytes > 0 {
            let _ = write!(line, ", {:.1} MB fetched", done.bytes as f64 / 1e6);
        }
        if self.is_terminal {
            let width = self.line;
            let _ = write!(self.out, "\r{line:<width$}");
            self.line = line.len();
        } else {
            let _ = writeln!(self.out, "{line}");
        }
        let _ = self.out.flush();
    }

    fn clear(&mut self) {
        if self.line > 0 {
            let _ = write!(self.out, "\r{:1$}\r", "", self.line);
            self.line = 0;
        }
    }

    fn end(&mut self) {
        if self.line > 0 {
            let _ = writeln!(self.out);
            self.line = 0;
        }
    }
}

/// The part of the chunks that is done, in percent, with the six digits that
/// C++ gives a `float`: `33.3333`. Less than 100: the last chunk is not the
/// end of the run.
fn percentage(done: usize, chunks: usize) -> String {
    let part = done as f64 / chunks.max(1) as f64;
    let percent = f64::from(part as f32 * 100.0);
    if percent == 0.0 {
        return "0".into();
    }
    // The power of ten of the number once it is rounded.
    let power = format!("{percent:.5e}");
    let power = power.split_once('e').and_then(|(_, e)| e.parse().ok());
    let places = usize::try_from(5 - power.unwrap_or(0)).unwrap_or(0);
    let text = format!("{percent:.places$}");
    match text.trim_end_matches('0').trim_end_matches('.') {
        _ if percent >= 100.0 || text.starts_with("100") => "99.9999".into(),
        text => text.into(),
    }
}

fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// What the log says of a run first.
#[derive(Clone, Copy, Debug)]
pub struct Processing {
    /// Whether a stage reads points.
    pub reads_points: bool,
    /// Whether the run is in streaming mode (EN-16).
    pub is_streaming: bool,
    /// The buffer of the run (EN-15).
    pub buffer: f64,
    /// That of the pieces of files that are run alone (D452).
    pub buffer_of_pieces: Option<f64>,
    /// The buffer that the user asked for, 0 for none.
    pub asked: f64,
    /// The threads of the pool.
    pub threads: NonZeroUsize,
    /// The memory budget in bytes (EN-22).
    pub memory: u64,
    /// The number of chunks.
    pub chunks: usize,
}

/// How a chunk ended.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum ChunkEnd<'a> {
    /// Every stage ran.
    Completed,
    /// It had no point left after a stage (EN-46).
    Empty,
    /// A `stop_if` stopped it (EN-47).
    Stopped,
    /// An earlier run has done it (EN-51).
    DoneBefore,
    /// It failed, with this error.
    Failed(&'a str),
}

/// The `log_file` (EN-48): the processing options, then one line for each chunk
/// as it ends. Each line is there as soon as it is written.
#[derive(Debug)]
pub struct LogFile {
    file: LineFile,
    chunks: usize,
}

impl LogFile {
    /// Starts the log.
    ///
    /// # Errors
    ///
    /// A file that cannot be written.
    pub fn create(file: &OutputPath, run: &Processing) -> Result<Self, OutputError> {
        let file = LineFile::create(file)?;
        let buffer = match is_raised(run.asked, run.buffer) {
            true => {
                let (width, asked) = (run.buffer, run.asked);
                format!("{width}, not the {asked} asked for: the stages need more")
            }
            false => format!("{:.1}{}", run.buffer, of_pieces(run.buffer_of_pieces)),
        };
        file.add(&format!(
            "File processing options:\n  Read points: {}\n  Streamable: {}\n  Buffer: {buffer}\n  \
             Threads: {}\n  Memory: {:.1} GiB\n  Chunks: {}\n\n",
            run.reads_points,
            run.is_streaming,
            run.threads,
            run.memory as f64 / f64::from(1 << 30),
            run.chunks
        ))?;
        Ok(Self {
            file,
            chunks: run.chunks,
        })
    }

    /// Adds the line of a chunk, by its index from 0: the log counts from 1, as
    /// lasR's does.
    ///
    /// # Errors
    ///
    /// The first error of the file, which is not written to any more.
    pub fn chunk(
        &self,
        index: usize,
        name: &str,
        end: ChunkEnd<'_>,
        points: u64,
        time: Duration,
    ) -> Result<(), OutputError> {
        let end = match end {
            ChunkEnd::Completed => "completed".into(),
            ChunkEnd::Empty => "completed without points".into(),
            ChunkEnd::Stopped => "stopped".into(),
            ChunkEnd::DoneBefore => "done before".into(),
            ChunkEnd::Failed(error) => format!("ERROR: {}", without_secrets(error)),
        };
        let line = format!(
            "Chunk {}/{} ({name}): {points} points, {:.2} s, {end}",
            index + 1,
            self.chunks,
            time.as_secs_f64()
        );
        self.line(&line)
    }

    /// Adds a line of text, such as a warning.
    ///
    /// # Errors
    ///
    /// Those of [`chunk`](Self::chunk).
    pub fn message(&self, text: &str) -> Result<(), OutputError> {
        self.line(&without_secrets(text))
    }

    /// One line, whatever the names in it hold.
    fn line(&self, text: &str) -> Result<(), OutputError> {
        self.file.add(&format!("{}\n", printable(text)))
    }
}

/// The time that a stage took over one chunk.
#[derive(Clone, Copy, Debug)]
pub struct StageTime<'a> {
    /// The `algoname` of the stage.
    pub stage: &'a str,
    /// From the start of the run.
    pub start: Duration,
    /// From the start of the run.
    pub end: Duration,
    /// The coordinator of the chunk, from 0.
    pub thread: usize,
    /// The index of the chunk.
    pub chunk: usize,
}

/// The `profile_file` (EN-48): a table of the timings of the stages, with the
/// columns of lasR, in seconds, and the chunk after them.
#[derive(Debug)]
pub struct ProfileFile(LineFile);

impl ProfileFile {
    /// Starts the table.
    ///
    /// # Errors
    ///
    /// A file that cannot be written.
    pub fn create(file: &OutputPath) -> Result<Self, OutputError> {
        let file = LineFile::create(file)?;
        file.add("name, start, end, thread, chunk\n")?;
        Ok(Self(file))
    }

    /// Adds a row.
    ///
    /// # Errors
    ///
    /// The first error of the file, which is not written to any more.
    pub fn stage(&self, time: &StageTime<'_>) -> Result<(), OutputError> {
        self.0.add(&format!(
            "{}, {:.2}, {:.2}, {}, {}\n",
            printable(time.stage),
            time.start.as_secs_f64(),
            time.end.as_secs_f64(),
            time.thread,
            time.chunk
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{percentage, thousands};

    /// The texts of `std::ostream << float` for `(float)(k / n) * 100`.
    #[test]
    fn percentages_are_written_as_lasr_writes_them() {
        for (done, chunks, text) in [
            (0, 7, "0"),
            (1, 3, "33.3333"),
            (2, 3, "66.6667"),
            (1, 4, "25"),
            (1, 7, "14.2857"),
            (3, 10, "30"),
            (7, 1000, "0.7"),
            (1, 9000, "0.0111111"),
            (999, 1000, "99.9"),
            // The end of the run is told by `finish` alone.
            (3, 3, "99.9999"),
            (9_999_999, 10_000_000, "99.9999"),
            (0, 0, "0"),
        ] {
            assert_eq!(percentage(done, chunks), text, "{done} of {chunks}");
        }
    }

    #[test]
    fn thousands_are_set_apart() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
