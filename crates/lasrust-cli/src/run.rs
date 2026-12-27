//! `lasrust run` and `lasrust plan` (section 9): their options, the signals of the program, and
//! what goes to standard output and standard error. The run itself is that of the library
//! interface.

use std::ffi::OsString;
use std::path::Path;
use std::process;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use lasrust_engine::api::{Options, Outcome, Pipeline, Run};
use lasrust_engine::process::{
    Interrupt, Rest, Screen, ended_by, raise_open_files, set_option, start,
};
use lexopt::Parser;

use crate::{
    Command, Failure, Given, location, next, print_with, say, status, unknown_option, usage,
};

/// The options that take a value.
const VALUED: &[&str] = &[
    "--threads",
    "--memory",
    "--io-concurrency",
    "--temp-dir",
    "--report",
    "--result",
    "--checkpoint",
];

/// The arguments of `lasrust run` and `lasrust plan`, in any order.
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
                        "`lasrust run` takes no `--json`: its result is always JSON",
                    ));
                }
                "--allow-missing" => options.allow_missing = true,
                "--keep-going" => options.keep_going = true,
                "--keep-partial" => options.keep_partial = true,
                "--resume" => options.resume = true,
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
                    return Err(usage(format!("`lasrust {name}` takes one pipeline")));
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
            "`lasrust {name}` needs a pipeline, a JSON file"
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

    /// Starts a run, which from then on says when there is nothing to clean up. No signal
    /// ends the program between the two.
    fn over(&self, start: impl FnOnce() -> Run) -> Run {
        let mut watched = lock(&self.run);
        let run = start();
        *watched = Some(Rest::of(&run));
        run
    }

    /// The run has ended, and what is printed now is no part of it. A signal that came
    /// before ends the program here.
    fn after(&self) {
        let mut watched = lock(&self.run);
        *watched = None;
        if let Some(interrupt) = &self.interrupt {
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
    let interrupt = watch.interrupt.clone();
    let run = watch.over(|| start(is_plan, pipeline, options, interrupt));
    let outcome = run.wait_with(|event| screen.show(&event));
    Ok((watch, outcome))
}

/// `lasrust plan`: prints the plan (EN-17).
pub(crate) fn plan(
    pipeline: &Path,
    options: Options,
    progress: Option<bool>,
    json: bool,
) -> Result<(), Failure> {
    let (watch, outcome) = done(true, pipeline, options, progress)?;
    if let Some(plan) = outcome.plan() {
        watch.after();
        print_with(|out| match json {
            true => out.write_all(plan.to_json().as_bytes()),
            false => write!(out, "{plan}"),
        })?;
    }
    status(&outcome)
}

/// `lasrust run`. The run writes its files, those of `--result` and `--report` too; the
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
        watch.after();
        print_with(|out| out.write_all(result.as_bytes()))?;
    }
    status(&outcome)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const PIPELINE: &str = r#"{"pipeline": [{"algoname": "build_catalog",
        "files": ["../../tests/data/synthetic/edges/tiles/west.las"]},
        {"algoname": "reader"}, {"algoname": "summarise"}]}"#;

    /// What the test below runs in a process of its own.
    #[test]
    #[ignore = "it is run by another test, in a process of its own"]
    fn a_signal_in_the_middle_of_a_start() {
        let watch = Watch::start();
        let interrupt = watch.interrupt.clone().unwrap();
        let run = watch.over(|| {
            let id = process::id().to_string();
            // Not SIGINT, which a shell has its jobs in the background ignore.
            let sent = process::Command::new("kill").args(["-TERM", &id]).status();
            assert!(sent.unwrap().success());
            while interrupt.signal().is_none() {
                thread::yield_now();
            }
            // The watch cannot look, and the program not end, before it knows the run.
            assert!(watch.run.try_lock().is_err());
            say("held");
            let pipeline = Pipeline::from_text(PIPELINE).unwrap();
            start(false, pipeline, Options::default(), Some(interrupt.clone()))
        });
        assert!(lock(&watch.run).is_some());
        let mut screen = Screen::new(false);
        let outcome = run.wait_with(|event| screen.show(&event));
        process::exit(outcome.exit_status().into());
    }

    /// A signal that comes while a run is started waits for the run, which either has
    /// nothing to clean up or cleans up itself.
    #[test]
    fn a_signal_does_not_come_between_a_run_and_its_watch() {
        let name = "run::tests::a_signal_in_the_middle_of_a_start";
        let output = process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--ignored", "--nocapture"])
            .output()
            .unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(143), "{error}");
        assert!(error.contains("held\n"), "{error}");
        assert!(
            error.ends_with("error: the run was told to terminate\n"),
            "{error}"
        );
    }
}
