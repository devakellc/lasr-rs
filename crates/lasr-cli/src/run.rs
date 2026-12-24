//! `lasr run` and `lasr plan` (section 9): their options, and what both do
//! before the first point is read.

use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use lasr_engine::Location;
use lasr_engine::ending::{EndedBy, Ending};
use lasr_engine::listing::Listing;
use lasr_engine::platform::Interrupt;
use lasr_engine::prepare::{MAX_IO_CONCURRENCY, MIN_MEMORY, Planned, Prepared, RunOptions};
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
    let mut options = RunOptions::default();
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
                    if options.progress.is_some_and(|before| before != shown) {
                        return Err(usage("`--progress` and `--no-progress` exclude each other"));
                    }
                    options.progress = Some(shown);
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
                let Location::Local(path) = location(value)? else {
                    return Err(usage(
                        "the pipeline must be a local file, and this is a URL",
                    ));
                };
                pipeline = Some(path);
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
            json,
        }
    } else {
        Command::Run { pipeline, options }
    })
}

/// Sets an option that takes a value. The messages never repeat the value.
fn set(options: &mut RunOptions, option: &str, value: OsString) -> Result<(), Failure> {
    let text = value.to_str();
    let must = |what: String| usage(format!("`{option}` must be {what}"));
    match option {
        "--threads" => {
            let threads = text.and_then(number).and_then(|n| usize::try_from(n).ok());
            let what = "a number of threads, 0 for every one there is";
            options.threads = Some(threads.ok_or_else(|| must(what.into()))?);
        }
        "--memory" => {
            let bytes = text.and_then(size).filter(|&bytes| bytes >= MIN_MEMORY);
            options.memory = Some(bytes.ok_or_else(|| {
                must(
                    "a whole number with a suffix, `K`, `M`, `G` or `T`, or a number of bytes, \
                     and `1M` at least"
                        .into(),
                )
            })?);
        }
        "--io-concurrency" => {
            let requests = text.and_then(number).and_then(|n| usize::try_from(n).ok());
            let requests = requests.filter(|&n| n <= MAX_IO_CONCURRENCY);
            let requests = requests.and_then(NonZeroUsize::new);
            let what = format!("a number of requests from 1 to {MAX_IO_CONCURRENCY}");
            options.io_concurrency = Some(requests.ok_or_else(|| must(what))?);
        }
        _ => {
            if value.is_empty() {
                let what = if option == "--temp-dir" {
                    "the name of a directory"
                } else {
                    "the name of a file"
                };
                return Err(must(what.into()));
            }
            let path = Some(PathBuf::from(value));
            match option {
                "--temp-dir" => options.temp_dir = path,
                "--report" => options.report = path,
                "--result" => options.result = path,
                _ => return Err(unknown_option(option)),
            }
        }
    }
    Ok(())
}

/// A number of digits alone.
fn number(text: &str) -> Option<u64> {
    let is_number = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    is_number.then(|| text.parse().ok()).flatten()
}

/// A size in bytes, with a suffix of a power of 1024.
fn size(text: &str) -> Option<u64> {
    let powers = [('K', 10), ('M', 20), ('G', 30), ('T', 40)];
    let found = powers
        .iter()
        .find_map(|&(suffix, power)| Some((text.strip_suffix(suffix)?, 1u64 << power)));
    let (digits, unit) = found.unwrap_or((text, 1));
    number(digits)?.checked_mul(unit)
}

/// Ends the program with the status of a signal as soon as one comes, while a run
/// is planned: that writes nothing, so that nothing is to be cleaned up, and
/// can wait long for a server (EN-45).
struct Watch {
    interrupt: Option<Arc<Interrupt>>,
    /// Whether the run is still planned.
    planning: Arc<Mutex<bool>>,
}

impl Watch {
    /// Listens to the signals from now on, until the program ends. When the
    /// system refuses, a signal ends the program as if nobody listened.
    fn start() -> Self {
        let planning = Arc::new(Mutex::new(true));
        let interrupt = Interrupt::listen().ok().map(Arc::new);
        if let Some(interrupt) = interrupt.clone() {
            let planning = Arc::clone(&planning);
            let watch = move || {
                loop {
                    thread::sleep(Duration::from_millis(50));
                    // Held while the program ends, so that no run starts.
                    let planning = planning.lock().unwrap_or_else(PoisonError::into_inner);
                    if !*planning {
                        return;
                    }
                    if let Some(signal) = interrupt.signal() {
                        process::exit(i32::from(tell(&Ending {
                            ended_by: Some(EndedBy::Signal(signal)),
                            ..Ending::default()
                        })));
                    }
                }
            };
            if thread::Builder::new().spawn(watch).is_err() {
                // Without the watch, a signal must end the program by itself.
                return Self {
                    interrupt: None,
                    planning: Arc::new(Mutex::new(false)),
                };
            }
        }
        Self {
            interrupt,
            planning,
        }
    }

    /// Ends the watch before a run starts, which looks for signals itself and
    /// cleans up after one. One that came just before is still there.
    fn end(self) -> Option<Arc<Interrupt>> {
        *self.planning.lock().unwrap_or_else(PoisonError::into_inner) = false;
        self.interrupt
    }
}

/// Says how a command ended, and gives its status.
fn tell(ending: &Ending) -> u8 {
    ending.messages().iter().for_each(|line| say(line));
    ending.status()
}

fn warn(warnings: impl IntoIterator<Item = String>) {
    for warning in warnings {
        say(&format!("warning: {warning}"));
    }
}

fn ended(ending: &Ending) -> Result<(), Failure> {
    match tell(ending) {
        0 => Ok(()),
        status => Err(Failure::Told(status)),
    }
}

/// A refusal at plan time.
fn refused(error: impl ToString) -> Failure {
    Failure::Told(tell(&Ending {
        ended_by: Some(EndedBy::Refused(error.to_string())),
        ..Ending::default()
    }))
}

/// Makes every check of plan time, tells the warnings, and gives the plan to
/// `then`.
fn planned(
    pipeline: &Path,
    options: RunOptions,
    then: impl FnOnce(&Planned<'_>) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let prepared = Prepared::read(pipeline, options).map_err(refused)?;
    warn(prepared.warnings().iter().cloned());
    let catalog = prepared.catalog().map_err(refused)?;
    match prepared.plan(&catalog) {
        Ok(planned) => then(&planned),
        Err(error) => {
            warn(catalog.warnings().iter().map(ToString::to_string));
            Err(refused(error))
        }
    }
}

/// `lasr plan`: prints the plan (EN-17). The watch goes on until it is printed.
pub(crate) fn plan(pipeline: &Path, options: RunOptions, json: bool) -> Result<(), Failure> {
    let _watch = Watch::start();
    planned(pipeline, options, |planned| {
        let (warnings, told) = planned.first_warnings();
        warn(warnings);
        let listing = Listing::new(planned);
        warn(planned.last_warnings(told));
        let listing = listing.map_err(refused)?;
        warn(listing.warning());
        print_with(|out| match json {
            true => listing.write_json(out),
            false => listing.write_text(out),
        })?;
        ended(&Ending {
            failed: listing.failed().cloned().collect(),
            ..Ending::default()
        })
    })
}

/// `lasr run`, as far as it is built: every check of plan time.
pub(crate) fn run(pipeline: &Path, options: RunOptions) -> Result<(), Failure> {
    let watch = Watch::start();
    planned(pipeline, options, |planned| {
        let (warnings, _) = planned.first_warnings();
        warn(warnings);
        // P2a-8b: the run, with this for `Runner::interrupted`.
        let _interrupt = watch.end();
        ended(&Ending {
            ended_by: Some(EndedBy::Failed(
                "this version of lasr-rs does not run pipelines yet: no point was read and no \
                 file written. The pipeline passed the checks before a run; `lasr plan` prints \
                 what a run would do"
                    .into(),
            )),
            ..Ending::default()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        for (text, bytes) in [
            ("16G", Some(16 << 30)),
            ("1M", Some(1 << 20)),
            ("3K", Some(3072)),
            ("2T", Some(2 << 40)),
            ("1048576", Some(1 << 20)),
            ("16777215T", Some(16_777_215 << 40)),
            ("16777216T", None),
            ("99999999999999999999", None),
            ("", None),
            ("G", None),
            ("1.5G", None),
            ("-1G", None),
            ("+1G", None),
            ("1 G", None),
            ("1g", None),
            ("1GB", None),
            ("1GK", None),
            ("\u{0661}G", None),
        ] {
            assert_eq!(size(text), bytes, "{text}");
        }
    }
}
