//! What the thread of a run does, from the first check to the last file. The order:
//!
//! 1. The settings were made on the thread of the caller. The catalog, the plan and the
//!    names of all files are checked, then the stages are made: whatever is refused until
//!    here is refused with 2 and leaves nothing on the disk (EN-10). A stop cancels the
//!    sources meanwhile, and nothing is to be cleaned up.
//! 2. The pool is started. A log, a progress or a timings file that is a pipe is opened,
//!    which waits for its reader, and held until the engine has run, so that the engine
//!    does not wait.
//! 3. From here on a stop is the engine's, which cleans up after it. The directories of
//!    the result and the report are tried: a name that cannot be written costs no run.
//! 4. The engine runs. It makes the files of EN-48 and tries the directories of the
//!    outputs before it reads a point, tells the warnings of the run, ends its files, and
//!    writes the result and the report to theirs before its progress says 100 (D207).
//! 5. The caller is told how the run ended. After a stop that is all.
//! 6. What goes to a pipe or a device comes last, the result before the report, which
//!    says when that could not be written: whoever reads it may be slow, or gone, and
//!    everything else is done.

use std::mem;
use std::sync::Arc;

use lasrust_io::{ByteSources, Location};

use super::Info;
use super::run::{Event, Kind, Outcome, Plan, Progress, Shared};
use crate::ending::{EndedBy, Ending};
use crate::engine::{Callback, Ended, Engine, Message, Outlook, Own, RunKind, Settings};
use crate::info;
use crate::listing::Listing;
use crate::output::{OutputPath, held_open, write_text};
use crate::pipeline::{Operation, Stage, StageName};
use crate::platform::Signal;
use crate::prepare::{Planned, Prepared, beside_others};
use crate::progress::Step;
use crate::reads::ReadPlan;
use crate::report::{MAX_LISTED, not_printed};
use crate::result::to_json;
use crate::runner::{Error, Pool};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Job {
    Run,
    Plan,
}

/// The end of a run that an error of the system or a defect ended.
pub(super) fn failed(shared: &Shared, error: &Error) -> Outcome {
    let ended_by = EndedBy::Failed(error.to_string());
    ended(shared, &ended_by.into(), None)
}

impl From<EndedBy> for Ending {
    fn from(by: EndedBy) -> Self {
        Self {
            ended_by: Some(by),
            ..Self::default()
        }
    }
}

/// Tells how a run ended, and gives its outcome. `incomplete` says why one is that has a
/// result.
fn ended(shared: &Shared, ending: &Ending, incomplete: Option<String>) -> Outcome {
    for line in ending.messages() {
        shared.tell(match line.split_once(": ") {
            Some(("warning", text)) => Event::Warning(text.to_owned()),
            Some(("error", text)) => Event::Error(text.to_owned()),
            _ => Event::Error(line),
        });
    }
    let (kind, error) = match &ending.ended_by {
        Some(EndedBy::Refused(error)) => (Kind::Refused, Some(error.clone())),
        Some(EndedBy::Failed(error)) => (Kind::Failed, Some(error.clone())),
        Some(EndedBy::Signal(signal)) => {
            let error = Error::Interrupted(*signal).to_string();
            (Kind::Stopped, Some(error))
        }
        None if ending.status() == 0 => (Kind::Completed, None),
        None => (Kind::Incomplete, incomplete),
    };
    Outcome::of(kind, ending.status(), error)
}

/// Tells the warnings of the time before a run, and keeps them for its report (EN-49). Of
/// many the first are told, as during the run, which goes on with the count.
struct Told<'s> {
    shared: &'s Shared,
    warnings: Vec<String>,
}

impl Told<'_> {
    fn warn(&mut self, warnings: impl IntoIterator<Item = String>) {
        for warning in warnings {
            if self.warnings.len() < MAX_LISTED {
                self.shared.tell(Event::Warning(warning.clone()));
            }
            self.warnings.push(warning);
        }
    }
}

pub(super) fn work(
    shared: &Shared,
    prepared: Result<Arc<Prepared>, String>,
    job: Job,
    is_program: bool,
) -> Outcome {
    let done = planned(shared, prepared, |planned, told| match job {
        Job::Run => run(shared, planned, told, is_program),
        Job::Plan => plan(shared, planned, told),
    });
    match done {
        Ok(outcome) => outcome,
        Err(by) => ended(shared, &by.into(), None),
    }
}

/// A refusal at plan time. Sources that were cancelled refuse too.
fn refused(shared: &Shared) -> impl Fn(String) -> EndedBy {
    |error| match shared.asked() {
        Some(signal) => EndedBy::Signal(signal),
        None => EndedBy::Refused(error),
    }
}

fn unless_stopped(shared: &Shared) -> Result<(), EndedBy> {
    shared.asked().map_or(Ok(()), |s| Err(EndedBy::Signal(s)))
}

fn of_system(error: impl ToString) -> EndedBy {
    EndedBy::Failed(error.to_string())
}

/// Makes every check of plan time, tells the warnings, and gives the plan to `then`, with
/// the warnings, of which it leaves those that no run takes over.
fn planned(
    shared: &Shared,
    prepared: Result<Arc<Prepared>, String>,
    then: impl FnOnce(&Planned<'_>, &mut Told<'_>) -> Result<Outcome, EndedBy>,
) -> Result<Outcome, EndedBy> {
    let refused = refused(shared);
    let prepared = prepared.map_err(&refused)?;
    let mut told = Told {
        shared,
        warnings: Vec::new(),
    };
    told.warn(prepared.warnings().iter().cloned());
    unless_stopped(shared)?;
    let catalog = prepared.catalog().map_err(|e| refused(e.to_string()))?;
    unless_stopped(shared)?;
    let done = match prepared.plan(&catalog) {
        Ok(planned) => unless_stopped(shared).and_then(|()| then(&planned, &mut told)),
        Err(error) => {
            told.warn(catalog.warnings().iter().map(ToString::to_string));
            Err(refused(error.to_string()))
        }
    };
    // The engine has said it of a run.
    if let Some(others) = not_printed(told.warnings.len() as u64, "warnings") {
        shared.tell(Event::Warning(others));
    }
    done
}

fn plan(shared: &Shared, planned: &Planned<'_>, told: &mut Told<'_>) -> Result<Outcome, EndedBy> {
    let refused = refused(shared);
    let (warnings, of_catalog) = planned.first_warnings();
    told.warn(warnings);
    let settings = &planned.prepared.settings;
    let run = RunKind {
        budget: settings.memory,
        keep_going: settings.keep_going,
    };
    let outlook = Outlook::new(&planned.reads, run, settings.threads.get());
    let outlook = outlook.map_err(|e| refused(e.to_string()))?;
    told.warn(outlook.warnings.iter().cloned());
    let listing = Listing::new(planned, &outlook);
    told.warn(planned.last_warnings(of_catalog));
    let listing = listing.map_err(|e| refused(e.to_string()))?;
    unless_stopped(shared)?;
    let others = beside_others(settings.given);
    told.warn(listing.warning().map(|text| text + &others));
    let [mut text, mut json] = [Vec::new(), Vec::new()];
    listing.write_text(&mut text).map_err(of_system)?;
    listing.write_json(&mut json).map_err(of_system)?;
    let ending = Ending {
        failed: listing.failed().cloned().collect(),
        ..Ending::default()
    };
    let few = of_chunks(ending.failed.len(), planned.reads.chunks().len());
    let mut outcome = ended(shared, &ending, Some(few));
    outcome.plan = Some(Plan {
        text: String::from_utf8(text).map_err(of_system)?.into(),
        json: String::from_utf8(json).map_err(of_system)?.into(),
    });
    Ok(outcome)
}

/// Reads the headers of sources (CL-4).
pub(super) fn info(shared: &Shared, locations: &[Location], sources: &ByteSources) -> Outcome {
    let read = info::Info::read(locations, sources);
    // Sources that were cancelled are none that cannot be read.
    if let Err(by) = unless_stopped(shared) {
        return ended(shared, &by.into(), None);
    }
    let info = match read {
        Ok(info) => info,
        Err(error) => return ended(shared, &of_system(error).into(), None),
    };
    for warning in info.warnings() {
        shared.tell(Event::Warning(warning.to_string()));
    }
    let unreadable = info.unreadable().len();
    info.unreadable()
        .for_each(|error| shared.tell(Event::Error(error)));
    let mut outcome = Outcome::of(Kind::Completed, 0, None);
    if unreadable > 0 {
        let given = info.given();
        let error = format!("{unreadable} of {given} sources could not be read");
        outcome = Outcome::of(Kind::Incomplete, 1, Some(error));
    }
    outcome.info = Some(Info(Arc::new(info)));
    outcome
}

/// The first stage that gives points to the caller.
fn caller_of(reads: &ReadPlan<'_>) -> Option<StageName> {
    let pipeline = reads.pipeline();
    let is_such = |stage: &Stage| matches!(stage.operation(), Operation::Callback { .. });
    let index = pipeline.stages().iter().position(is_such)?;
    pipeline.stage_name(index)
}

fn of_chunks(failed: usize, chunks: usize) -> String {
    format!("{failed} of {chunks} chunks failed")
}

fn run(
    shared: &Shared,
    planned: &Planned<'_>,
    told: &mut Told<'_>,
    is_program: bool,
) -> Result<Outcome, EndedBy> {
    told.warn(planned.first_warnings().0);
    let reads = &planned.reads;
    if is_program && let Some(stage) = caller_of(reads) {
        let why = "the points of each chunk go to the program that has the run, and `lasrust` has \
                   no use for them: run it from Python";
        return Err(EndedBy::Refused(format!("{stage}: {why}")));
    }
    let give = |points| shared.tell(Event::Points(points));
    let engine = Engine::with(reads, |setup| Callback::new(setup, &give).map(Own::new));
    let engine = engine.map_err(|e| refused(shared)(e.to_string()))?;
    told.warn(engine.warnings().iter().cloned());
    let (settings, files) = (&planned.prepared.settings, &planned.prepared.files);
    let (pool, warning) = if is_program {
        Pool::global(settings.threads).map_err(of_system)?
    } else {
        (Pool::separate(settings.threads).map_err(of_system)?, None)
    };
    told.warn(warning.map(|warning| warning.to_string()));
    let texts = &planned.texts;
    let in_place = |text: &'_ &OutputPath| text.in_place();
    let logs = [&texts.log, &texts.progress, &texts.profile];
    let logs = logs.into_iter().flatten().filter(in_place);
    let held = (logs.map(held_open).collect::<Result<Vec<_>, _>>()).map_err(of_system)?;
    shared.begin().map_err(EndedBy::Signal)?;
    for text in [&texts.result, &texts.report].into_iter().flatten() {
        // A pipe or a device has no directory to try.
        if !text.in_place() {
            // `files`, dropped, takes the directories that it made with it.
            files.probe(text).map_err(of_system)?;
        }
    }

    let stopping = || shared.stopping();
    let is_stopped = || shared.asked().is_some();
    let tell = |message: Message<'_>| {
        shared.tell(match message {
            Message::Text(text) => Event::Text(text.to_owned()),
            Message::Warning(text) => Event::Warning(text.to_owned()),
            Message::Failed(text) => Event::Error(text.to_owned()),
        });
    };
    let progress = |step: &Step| shared.tell(Event::Progress(progress_of(step)));
    let mut of_run = Settings::new(&pool, settings.memory, files);
    of_run.given = settings.given;
    of_run.keep_going = settings.keep_going;
    of_run.interrupted = &stopping;
    of_run.is_stopped = &is_stopped;
    of_run.tell = &tell;
    of_run.progress = Some(&progress);
    of_run.progress_file = texts.progress.as_ref();
    of_run.log_file = texts.log.as_ref();
    of_run.profile_file = texts.profile.as_ref();
    of_run.result_file = texts.result.as_ref().filter(|text| !text.in_place());
    of_run.report_file = texts.report.as_ref().filter(|text| !text.in_place());
    of_run.checkpoint = planned.checkpoint.as_ref();
    of_run.warnings = mem::take(&mut told.warnings);
    let mut ran = engine.run(of_run);
    // Whoever reads one of them to its end may read the result after it.
    drop(held);

    let ending = ending(&ran);
    let failed = ran.failed.len();
    let few = (failed > 0).then(|| of_chunks(failed, planned.reads.chunks().len()));
    let why = few.into_iter().chain(ran.unwritten.iter().cloned());
    let why = why.collect::<Vec<_>>().join("; ");
    let mut outcome = ended(shared, &ending, Some(why));
    outcome.result = (ending.has_result()).then(|| to_json(&ran.results).into());
    let is_over = matches!(ending.ended_by, Some(EndedBy::Signal(_)));
    let mut pipes = [&texts.result, &texts.report].into_iter().flatten();
    if !is_over && pipes.any(|text| text.in_place()) {
        shared.deliver();
        if let Err(signal) = deliver(shared, planned, &mut ran, &mut outcome) {
            outcome = ended(shared, &EndedBy::Signal(signal).into(), None);
        }
    }
    outcome.report = Some(ran.report.to_json().into());
    Ok(outcome)
}

/// Writes the result and the report where they go to a pipe or a device.
fn deliver(
    shared: &Shared,
    planned: &Planned<'_>,
    ran: &mut Ended,
    outcome: &mut Outcome,
) -> Result<(), Signal> {
    let (result, report) = (&planned.texts.result, &planned.texts.report);
    let in_place = |text: &'_ &OutputPath| text.in_place();
    let to_place = |outcome: &mut Outcome, text: &OutputPath, content: &str| {
        if let Some(signal) = shared.asked() {
            return Err(signal);
        }
        let Err(error) = write_text(text, content) else {
            return Ok(None);
        };
        let error = error.to_string();
        shared.tell(Event::Error(error.clone()));
        outcome.status = 1;
        if outcome.kind == Kind::Completed {
            (outcome.kind, outcome.error) = (Kind::Incomplete, Some(error.clone()));
        }
        Ok(Some(error))
    };
    if let (Some(content), Some(text)) = (outcome.result.clone(), result.as_ref().filter(in_place))
        && let Some(error) = to_place(outcome, text, &content)?
    {
        ran.report.warning(&error);
        // The engine has written it without that, if it could.
        if ran.unwritten.is_empty()
            && let Some(report) = report.as_ref().filter(|text| !text.in_place())
            && let Err(error) = write_text(report, &ran.report.to_json())
        {
            shared.tell(Event::Error(error.to_string()));
        }
    }
    if let Some(text) = report.as_ref().filter(in_place) {
        to_place(outcome, text, &ran.report.to_json())?;
    }
    Ok(())
}

fn progress_of(step: &Step) -> Progress {
    let part = step.done.chunks as f64 / step.chunks.max(1) as f64;
    Progress {
        percent: if step.is_whole {
            100.0
        } else {
            (100.0 * part).min(99.9999)
        },
        chunks: step.done.chunks,
        of: step.chunks,
        points: step.done.points,
        bytes: step.done.bytes,
        is_last: step.is_last,
    }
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
