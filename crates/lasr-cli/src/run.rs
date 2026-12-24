//! `lasr run` and `lasr plan` (section 9): their options, the signals of the program, and
//! what goes to standard output and standard error. The run itself is that of the library
//! interface.

use std::ffi::OsString;
use std::path::Path;
use std::process;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use lasr_engine::api::{Options, Outcome, Pipeline, Run};
use lasr_engine::process::{
    Interrupt, Rest, Screen, ended_by, raise_open_files, set_option, start,
};
use lexopt::Parser;

use crate::{Command, Failure, Given, location, next, print_with, say, unknown_option, usage};

/// The options that take a value.
const VALUED: &[&str] = &[
    "--threads",
    "--memory",
    "--io-concurrency",
    "--temp-dir",
    "--report",
    "--result",
];

/// The arguments of `lasr run` and `lasr plan`, in any order.
pub(crate) fn parse(parser: &mut Parser, is_plan: bool) -> Result<Command, Failure> {
    let name = if is_plan { "plan" } else { "run" };
    let mut pipeline = None;
    let mut options = Options::default();
    let mut progress = None;
    let mut json = false;
    let mut given = Vec::new();
    while let Some(argument) = next(parser, VALUED)? {
        match argument {
            Given::Option(option) => match option.as_str() {
                "-h" | "--help" => return Ok(Command::Help),
                "--json" if is_plan => json = true,
                "--json" => {
                    return Err(usage(
                        "`lasr run` takes no `--json`: its result is always JSON",
                    ));
                }
                "--allow-missing" => options.allow_missing = true,
                "--keep-going" => options.keep_going = true,
                "--keep-partial" => options.keep_partial = true,
                "--progress" | "--no-progress" => {
                    let shown = option == "--progress";
                    if progress.is_some_and(|before| before != shown) {
                        return Err(usage("`--progress` and `--no-progress` exclude each other"));
                    }
                    progress = Some(shown);
                }
                _ => return Err(unknown_option(&option)),
            },
            Given::Valued(option, value) => {
                if given.contains(&option) {
                    return Err(usage(format!("the option `{option}` is given twice")));
                }
                set(&mut options, &option, value)?;
                given.push(option);
            }
            Given::Value(value) => {
                if pipeline.is_some() {
                    return Err(usage(format!("`lasr {name}` takes one pipeline")));
                }
                let file = location(value)?;
                let Some(path) = file.as_path() else {
                    return Err(usage(
                        "the pipeline must be a local file, and this is a URL",
                    ));
                };
                pipeline = Some(path.to_owned());
            }
        }
    }
    let Some(pipeline) = pipeline else {
        return Err(usage(format!(
            "`lasr {name}` needs a pipeline, a JSON file"
        )));
    };
    Ok(if is_plan {
        Command::Plan {
            pipeline,
            options,
            progress,
            json,
        }
    } else {
        Command::Run {
            pipeline,
            options,
            progress,
        }
    })
}

/// Sets an option that takes a value. The messages never repeat the value.
fn set(options: &mut Options, option: &str, value: OsString) -> Result<(), Failure> {
    let name = option.trim_start_matches('-');
    set_option(options, name, value).map_err(|what| usage(format!("`{option}` must be {what}")))
}

/// Ends the program with the status of a signal as soon as one comes, while there is
/// nothing to clean up: the pipeline is read, or a run is planned, which can wait long for
/// a server, or what it made goes to a pipe, which somebody may never read (EN-45). At
/// other times the run stops by the signal, and cleans up.
struct Watch {
    interrupt: Option<Arc<Interrupt>>,
    /// The run that says when there is nothing; `None` while there is no run.
    run: Arc<Mutex<Option<Rest>>>,
}

impl Watch {
    /// Listens to the signals from now on, until the program ends: one often comes twice.
    /// When the system refuses, a signal ends the program as if nobody listened.
    fn start() -> Self {
        let run = Arc::new(Mutex::new(None));
        let interrupt = Interrupt::listen().ok().map(Arc::new);
        if let Some(interrupt) = interrupt.clone() {
            let run = Arc::clone(&run);
            let watch = move || {
                loop {
                    thread::sleep(Duration::from_millis(50));
                    end_by_signal(&interrupt, &lock(&run));
                }
            };
            if thread::Builder::new().spawn(watch).is_err() {
                // Without the watch, a signal must end the program by itself.
                return Self {
                    interrupt: None,
                    run: Arc::default(),
                };
            }
        }
        Self { interrupt, run }
    }

    /// From now on this run says when there is nothing to clean up. Without one there is
    /// nothing, and a signal that came before ends the program here.
    fn of(&self, run: Option<&Run>) {
        let mut watched = lock(&self.run);
        *watched = run.map(Rest::of);
        if let (Some(interrupt), None) = (&self.interrupt, &*watched) {
            end_by_signal(interrupt, &watched);
        }
    }
}

fn lock(run: &Mutex<Option<Rest>>) -> MutexGuard<'_, Option<Rest>> {
    run.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends the program when a signal came and nothing is to be cleaned up.
fn end_by_signal(interrupt: &Interrupt, run: &Option<Rest>) {
    let Some(signal) = interrupt.signal() else {
        return;
    };
    let end = || {
        say(&ended_by(signal));
        process::exit(i32::from(signal.exit_status()));
    };
    match run {
        Some(run) => run.end(end),
        None => end(),
    }
}

/// Reads the pipeline, starts a run or a plan of it, and prints what it says until it has
/// ended.
fn done(
    is_plan: bool,
    pipeline: &Path,
    options: Options,
    progress: Option<bool>,
) -> Result<(Watch, Outcome), Failure> {
    let watch = Watch::start();
    // Before the first file is opened: what the system refused once stays the bound.
    raise_open_files();
    let pipeline = match Pipeline::from_file(pipeline) {
        Ok(pipeline) => pipeline,
        Err(error) => {
            say(&format!("error: {error}"));
            return Err(Failure::Told(2));
        }
    };
    let shows_progress = progress.unwrap_or_else(|| pipeline.asks_for_progress());
    let mut screen = Screen::new(shows_progress);
    let run = start(is_plan, pipeline, options, watch.interrupt.clone());
    watch.of(Some(&run));
    let outcome = run.wait_with(|event| screen.show(&event));
    Ok((watch, outcome))
}

fn status(outcome: &Outcome) -> Result<(), Failure> {
    match outcome.exit_status() {
        0 => Ok(()),
        status => Err(Failure::Told(status)),
    }
}

/// `lasr plan`: prints the plan (EN-17).
pub(crate) fn plan(
    pipeline: &Path,
    options: Options,
    progress: Option<bool>,
    json: bool,
) -> Result<(), Failure> {
    let (watch, outcome) = done(true, pipeline, options, progress)?;
    if let Some(plan) = outcome.plan() {
        watch.of(None);
        print_with(|out| match json {
            true => out.write_all(plan.to_json().as_bytes()),
            false => write!(out, "{plan}"),
        })?;
    }
    status(&outcome)
}

/// `lasr run`. The run writes its files, those of `--result` and `--report` too; the
/// result that goes to standard output comes last: whoever reads it may be slow, or gone,
/// and everything else is done. A signal ends the program at once then, also one that came
/// since the last chunk: so the status does not depend on how fast the reader is.
pub(crate) fn run(
    pipeline: &Path,
    options: Options,
    progress: Option<bool>,
) -> Result<(), Failure> {
    let is_printed = options.result.is_none();
    let (watch, outcome) = done(false, pipeline, options, progress)?;
    if let Some(result) = outcome.result().filter(|_| is_printed) {
        watch.of(None);
        print_with(|out| out.write_all(result.as_bytes()))?;
    }
    status(&outcome)
}
