//! What belongs to a program that has one run, and not to a run: its signals, its limits
//! of files, its terminal (BN-5, D406). `lasrust` uses it beside [`api`](crate::api).
//! Nothing here is under the promise of that module, and a program that has other work
//! than its run leaves it alone.

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::sync::Arc;
use std::time::Instant;

pub use crate::platform::{Interrupt, Signal, outlive_file_size_limit, raise_open_files};
pub use crate::printable::printable;

use crate::api::{Event, Options, Pipeline, Run};
use crate::progress::{Done, Progress};
use crate::runner::Error;

/// Starts a run on the pool of the process, which stops by the signals too.
/// `is_plan` makes the plan alone.
pub fn start(
    is_plan: bool,
    pipeline: Pipeline,
    options: Options,
    interrupt: Option<Arc<Interrupt>>,
) -> Run {
    Run::of_program(is_plan, pipeline, options, interrupt)
}

/// Says when the program may end at once.
#[derive(Clone)]
pub struct Rest(Arc<crate::api::Shared>);

impl Rest {
    /// That of a run.
    pub fn of(run: &Run) -> Self {
        Self(run.shared())
    }

    /// Calls `end` when nothing of the run is there that would have to be cleaned up:
    /// it is planned, or what it made goes to a pipe. It does not go on meanwhile.
    pub fn end(&self, end: impl FnOnce()) {
        self.0.at_rest(end);
    }
}

/// Sets an option that has a value, by its name without the dashes, one of `threads`,
/// `memory`, `io-concurrency`, `temp-dir`, `report` and `result`.
///
/// # Errors
///
/// What the value must be, for one that it cannot be.
pub fn set_option(options: &mut Options, name: &str, value: OsString) -> Result<(), String> {
    options.set(name, value)
}

/// What a program that ended by a signal says.
pub fn ended_by(signal: Signal) -> String {
    format!("error: {}", Error::Interrupted(signal))
}

/// Prints the events of a run on standard error, one line of progress among them when it
/// is shown.
pub struct Screen {
    shows_progress: bool,
    start: Instant,
    line: Option<Progress>,
}

impl Screen {
    /// One that shows the progress or not.
    pub fn new(shows_progress: bool) -> Self {
        Self {
            shows_progress,
            start: Instant::now(),
            line: None,
        }
    }

    /// Prints an event. There is nowhere to say that this failed.
    pub fn show(&mut self, event: &Event) {
        let Event::Progress(progress) = event else {
            let print = || {
                let _ = writeln!(io::stderr(), "{event}");
            };
            match &mut self.line {
                Some(line) => line.aside(print),
                None => print(),
            }
            return;
        };
        if !self.shows_progress {
            return;
        }
        let done = Done {
            chunks: progress.chunks,
            points: progress.points,
            bytes: progress.bytes,
        };
        let mut line = match self.line.take() {
            Some(line) => line,
            None => {
                let screen = io::stderr();
                let is_terminal = screen.is_terminal();
                let screen = Some((Box::new(screen) as Box<dyn Write + Send>, is_terminal));
                // It writes no file, and so has no error.
                let Ok(line) = Progress::start(progress.of, None, screen) else {
                    return;
                };
                line
            }
        };
        if !progress.is_last {
            let _ = line.update(&done, self.start.elapsed());
            self.line = Some(line);
        } else if progress.percent >= 100.0 {
            let _ = line.finish(&done);
        }
    }
}
