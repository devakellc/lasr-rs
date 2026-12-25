//! `lasr run` and `lasr plan` (section 9): their options, what both do before the
//! first point is read, and the run.

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::mem;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use lasr_engine::ending::{EndedBy, Ending};
use lasr_engine::engine::{Ended, Engine, Message, Outlook, RunKind, Settings};
use lasr_engine::listing::Listing;
use lasr_engine::output::{OutputPath, held_open, write_text};
use lasr_engine::platform::{Interrupt, limit_arenas, raise_open_files};
use lasr_engine::prepare::{MAX_IO_CONCURRENCY, MIN_MEMORY, Planned, Prepared, RunOptions};
use lasr_engine::report::{MAX_LISTED, not_printed};
use lasr_engine::result::to_json;
use lasr_engine::runner::Pool;
use lasr_engine::{Location, printable};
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

/// Ends the program with the status of a signal as soon as one comes, while there
/// is nothing to clean up: a run is planned, which can wait long for a server, or
/// what it made goes to a pipe, which somebody may never read (EN-45).
struct Watch {
    interrupt: Option<Arc<Interrupt>>,
    /// Whether a signal ends the program.
    watching: Arc<Mutex<bool>>,
}

impl Watch {
    /// Listens to the signals from now on, until the program ends. When the
    /// system refuses, a signal ends the program as if nobody listened.
    fn start() -> Self {
        Self::over(Interrupt::listen().ok().map(Arc::new))
    }

    /// A signal that came before ends the program here.
    fn over(interrupt: Option<Arc<Interrupt>>) -> Self {
        end_by_signal(interrupt.as_deref());
        let watching = Arc::new(Mutex::new(true));
        if let Some(interrupt) = interrupt.clone() {
            let watching = Arc::clone(&watching);
            let watch = move || {
                loop {
                    thread::sleep(Duration::from_millis(50));
                    // Held while the program ends, so that no run starts.
                    let watching = watching.lock().unwrap_or_else(PoisonError::into_inner);
                    if !*watching {
                        return;
                    }
                    end_by_signal(Some(&*interrupt));
                }
            };
            if thread::Builder::new().spawn(watch).is_err() {
                // Without the watch, a signal must end the program by itself.
                return Self {
                    interrupt: None,
                    watching: Arc::new(Mutex::new(false)),
                };
            }
        }
        Self {
            interrupt,
            watching,
        }
    }

    /// Ends the watch before a run starts, which looks for signals itself and
    /// cleans up after one. One that came just before is still there.
    fn end(self) -> Option<Arc<Interrupt>> {
        *self.watching.lock().unwrap_or_else(PoisonError::into_inner) = false;
        self.interrupt
    }
}

/// Ends the program when a signal came.
fn end_by_signal(interrupt: Option<&Interrupt>) {
    if let Some(signal) = interrupt.and_then(Interrupt::signal) {
        process::exit(i32::from(tell(&Ending {
            ended_by: Some(EndedBy::Signal(signal)),
            ..Ending::default()
        })));
    }
}

/// Warns of what was found before a run, and keeps it for the report (EN-49). Of many
/// the first are printed, as during the run, which goes on with the count.
fn warn(told: &mut Vec<String>, warnings: impl IntoIterator<Item = String>) {
    for warning in warnings {
        if told.len() < MAX_LISTED {
            say(&format!("warning: {warning}"));
        }
        told.push(warning);
    }
}

/// What the engine tells while a run goes on, one message at a time.
fn tell_of_run(message: Message<'_>) {
    match message {
        Message::Text(text) => {
            let lines: Vec<_> = text.lines().map(printable).collect();
            let _ = writeln!(io::stderr(), "{}", lines.join("\n"));
        }
        Message::Warning(warning) => say(&format!("warning: {warning}")),
        Message::Failed(error) => say(&format!("error: {error}")),
        // Whatever comes later is told by those who add it.
        _ => {}
    }
}

/// Says how a command ended, and gives its status.
fn tell(ending: &Ending) -> u8 {
    ending.messages().iter().for_each(|line| say(line));
    ending.status()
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
/// `then`, with the warnings, of which it leaves those that no run takes over.
fn planned(
    pipeline: &Path,
    options: RunOptions,
    then: impl FnOnce(&Planned<'_>, &mut Vec<String>) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let mut told = Vec::new();
    let prepared = Prepared::read(pipeline, options).map_err(refused)?;
    // The budget is known, and no thread was started for the files of the catalog.
    limit_arenas(prepared.settings.memory, prepared.settings.threads);
    warn(&mut told, prepared.warnings().iter().cloned());
    let catalog = prepared.catalog().map_err(refused)?;
    let done = match prepared.plan(&catalog) {
        Ok(planned) => then(&planned, &mut told),
        Err(error) => {
            let of_catalog = catalog.warnings();
            warn(&mut told, of_catalog.iter().map(ToString::to_string));
            Err(refused(error))
        }
    };
    // The engine has said it of a run.
    if let Some(others) = not_printed(told.len() as u64, "warnings") {
        say(&format!("warning: {others}"));
    }
    done
}

/// `lasr plan`: prints the plan (EN-17). The watch goes on until it is printed.
pub(crate) fn plan(pipeline: &Path, options: RunOptions, json: bool) -> Result<(), Failure> {
    let _watch = Watch::start();
    raise_open_files();
    planned(pipeline, options, |planned, told| {
        let (warnings, of_catalog) = planned.first_warnings();
        warn(told, warnings);
        let settings = &planned.prepared.settings;
        let run = RunKind {
            budget: settings.memory,
            keep_going: settings.keep_going,
        };
        let outlook = Outlook::new(&planned.reads, run, settings.threads.get());
        let outlook = outlook.map_err(refused)?;
        warn(told, outlook.warnings.iter().cloned());
        let listing = Listing::new(planned, &outlook);
        warn(told, planned.last_warnings(of_catalog));
        let listing = listing.map_err(refused)?;
        warn(told, listing.warning());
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

/// `lasr run`. The order, from the command line to the end:
///
/// 1. `main` sets the hook of panics, before anything can panic; the runner adds
///    its own in front.
/// 2. The command line is read: what is wrong there needs nothing of the system.
/// 3. Signals are listened to, before anything that can take long, and until the
///    end, since one often comes twice. As long as nothing was created, one ends
///    the program at once.
/// 4. The limit of open files is raised, before the first file is opened: what the
///    system refused once stays the bound.
/// 5. The pipeline, `--temp-dir`, the catalog, the plan and the names of all files
///    are checked, then the stages are made: whatever is refused until here is
///    refused with 2 and leaves nothing on the disk (EN-10).
/// 6. The pool is started. A log, a progress or a timings file that is a pipe is
///    opened, which waits for its reader, and held until the engine has run, so that
///    the engine does not wait.
/// 7. From here on a signal is the run's, which cleans up after it. The directories
///    of the result and the report are tried: a name that cannot be written costs
///    no run.
/// 8. The engine runs. It makes the files of EN-48 and tries the directories of the
///    outputs before it reads a point, tells the warnings of the run, ends its
///    files, and writes the result and the report to theirs before its progress
///    says 100 (D207).
/// 9. The user is told how the run ended. After a signal that is all.
/// 10. What goes to a pipe or a device, or to standard output, comes last, the
///     result before the report, which says when that could not be written: whoever
///     reads it may be slow, or gone, and everything else is done. A signal ends the
///     program at once again, also one that came since the last chunk: so the status
///     does not depend on how fast the reader is.
pub(crate) fn run(pipeline: &Path, options: RunOptions) -> Result<(), Failure> {
    let watch = Watch::start();
    raise_open_files();
    planned(pipeline, options, |planned, told| {
        warn(told, planned.first_warnings().0);
        let engine = Engine::new(&planned.reads).map_err(refused)?;
        warn(told, engine.warnings().iter().cloned());
        let (settings, files) = (&planned.prepared.settings, &planned.prepared.files);
        let (pool, warning) = Pool::global(settings.threads).map_err(failed)?;
        warn(told, warning.map(|warning| warning.to_string()));
        let texts = &planned.texts;
        let in_place = |text: &'_ &OutputPath| text.in_place();
        let logs = [&texts.log, &texts.progress, &texts.profile];
        let logs = logs.into_iter().flatten().filter(in_place);
        let held = (logs.map(held_open).collect::<Result<Vec<_>, _>>()).map_err(failed)?;
        let interrupt = watch.end();
        let signal = || interrupt.as_ref().and_then(|interrupt| interrupt.signal());
        for text in [&texts.result, &texts.report].into_iter().flatten() {
            // A pipe or a device has no directory to try.
            if !text.in_place()
                && let Err(error) = files.probe(text)
            {
                // Dropped, `files` takes the directories that it made with it.
                return Err(failed(error));
            }
        }

        let mut of_run = Settings::new(&pool, settings.memory, files);
        of_run.keep_going = settings.keep_going;
        of_run.interrupted = &signal;
        of_run.tell = &tell_of_run;
        of_run.screen = settings.progress.then(|| {
            let screen = io::stderr();
            let is_terminal = screen.is_terminal();
            (Box::new(screen) as Box<dyn Write + Send>, is_terminal)
        });
        of_run.progress_file = texts.progress.as_ref();
        of_run.log_file = texts.log.as_ref();
        of_run.profile_file = texts.profile.as_ref();
        of_run.result_file = texts.result.as_ref().filter(|text| !text.in_place());
        of_run.report_file = texts.report.as_ref().filter(|text| !text.in_place());
        of_run.warnings = mem::take(told);
        let mut ran = engine.run(of_run);
        // Whoever reads one of them to its end may read the result after it.
        drop(held);

        let ending = ending(&ran);
        let mut status = ended(&ending);
        if matches!(ending.ended_by, Some(EndedBy::Signal(_))) {
            return status;
        }
        let mut to_place = |text: &OutputPath, content: &str| {
            let watch = Watch::over(interrupt.clone());
            let error = write_text(text, content).err()?.to_string();
            watch.end();
            say(&format!("error: {error}"));
            status = Err(Failure::Told(1));
            Some(error)
        };
        let result = ending.has_result().then(|| to_json(&ran.results));
        if let (Some(result), Some(text)) = (&result, texts.result.as_ref().filter(in_place))
            && let Some(error) = to_place(text, result)
        {
            ran.report.warning(&error);
            // The engine has written it without that, if it could.
            if ran.unwritten.is_empty()
                && let Some(report) = texts.report.as_ref().filter(|text| !text.in_place())
                && let Err(error) = write_text(report, &ran.report.to_json())
            {
                say(&format!("error: {error}"));
            }
        }
        if let Some(text) = texts.report.as_ref().filter(in_place) {
            to_place(text, &ran.report.to_json());
        }
        if let Some(result) = result.filter(|_| texts.result.is_none()) {
            let _watch = Watch::over(interrupt.clone());
            print_with(|out| out.write_all(result.as_bytes()))?;
        }
        status
    })
}

/// An error before the run started that is of the system, and of nothing that the
/// user wrote.
fn failed(error: impl ToString) -> Failure {
    Failure::Failed(error.to_string())
}

/// How a run ended, in words.
fn ending(ran: &Ended) -> Ending {
    let ended_by = ran.error.as_ref().map(|failure| {
        match (EndedBy::from(&failure.error), &ran.message) {
            // The message names the chunk.
            (EndedBy::Failed(_), Some(message)) => EndedBy::Failed(message.clone()),
            (by, _) => by,
        }
    });
    let left = &ran.leftovers;
    Ending {
        told_of_failed: !ran.failed.is_empty(),
        ended_by,
        kept: left.kept.iter().map(|p| p.display().to_string()).collect(),
        not_removed: left.not_removed.iter().map(ToString::to_string).collect(),
        unwritten: ran.unwritten.clone(),
        ..Ending::default()
    }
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
